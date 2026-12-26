//! Trợ lý AI tự động (giai đoạn 2).
//!
//! Mỗi 4 giây, với các tài khoản bật AI: đọc danh sách hội thoại trên Zalo Web (qua Chrome DevTools,
//! chỉ 127.0.0.1), chọn hội thoại có tin chưa đọc phù hợp cấu hình, chờ đủ thời gian, mở hội thoại,
//! đọc các tin gần nhất, nhờ Ollama soạn câu trả lời rồi:
//!   - chế độ "Chỉ gợi ý": điền sẵn vào ô nhập tin, người dùng tự bấm Enter;
//!   - chế độ "Tự động": gửi luôn (có giới hạn số tin).
//! Không đụng vào tài khoản người dùng đang xem, và không làm gì khi ô nhập tin đang có chữ.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::ai::{AccountAi, AiConfig, Connection, Mode, Schedule};
use crate::broadcast;
use crate::classify::{self, Class};
use crate::handoff;
use crate::cdp::Cdp;
use crate::memory::{self, Profile};
use crate::nurture;
use crate::util::log;

/// Trợ lý AI cho tài khoản Zalo OA (qua API chính thức)
#[path = "oa_bot.rs"]
mod oa_bot;
pub use oa_bot::{send_draft, set_targets as set_oa_targets, start as start_oa};

/// Chiến dịch kết bạn & nhắn tin (Danh sách SĐT)
#[path = "campaign_bot.rs"]
mod campaign_bot;
pub use campaign_bot::reset_draft as reset_campaign_draft;

#[path = "reply_reasoning.rs"]
mod reasoning;

/// Gom tin nhắn dồn dập: luôn chờ khách ngừng nhắn ít nhất chừng này giây.
const MIN_QUIET_SECS: u64 = 4;

pub const WM_BOT_EVENT: u32 = 0x8000 + 12; // WM_APP + 12

#[derive(Clone)]
pub struct Target {
    pub id: String,
    pub name: String,
    pub port: u16,
    /// người dùng đang xem tài khoản này -> AI không thao tác
    pub active: bool,
}

#[derive(Clone)]
pub struct Event {
    pub title: String,
    pub body: String,
}

#[derive(Default)]
struct Shared {
    targets: Vec<Target>,
    events: Vec<Event>,
    /// id tài khoản -> tên hội thoại đang mở trên Zalo Web (cho nút "Tắt AI ở chat này")
    open_convs: HashMap<String, String>,
    /// id tài khoản -> (tên hội thoại viết thường -> lý do) các hội thoại AI đã bàn giao, đang tạm dừng
    paused_view: HashMap<String, HashMap<String, String>>,
    /// yêu cầu "tiếp tục AI" từ giao diện: (id tài khoản, tên hội thoại viết thường)
    resume: Vec<(String, String)>,
}

fn name_key(name: &str) -> String {
    name.trim().to_lowercase()
}

fn is_paused(st: &AccState, name: &str) -> bool {
    st.paused.get(&name_key(name)).map(|i| i.active(nurture::now())).unwrap_or(false)
}

/// Tạm dừng AI ở hội thoại (đã bàn giao cho người thật) và ghi xuống đĩa ngay, để app mở lại vẫn nhớ.
fn pause(st: &mut AccState, acc: &str, name: &str, reason: String) {
    st.paused.insert(name_key(name), handoff::Item { at: nurture::now(), reason });
    handoff::save(acc, &st.paused);
}

/// Lý do AI đang tạm dừng ở hội thoại (đã bàn giao cho người thật), nếu có.
pub fn paused_reason(acc: &str, conv_name: &str) -> Option<String> {
    shared().lock().ok().and_then(|s| s.paused_view.get(acc).and_then(|m| m.get(&name_key(conv_name)).cloned()))
}

/// Cho AI trả lời lại ở hội thoại đã bàn giao.
pub fn request_resume(acc: &str, conv_name: &str) {
    if let Ok(mut s) = shared().lock() {
        s.resume.push((acc.to_string(), name_key(conv_name)));
        if let Some(m) = s.paused_view.get_mut(acc) {
            m.remove(&name_key(conv_name));
        }
    }
}

/// Áp dụng yêu cầu "tiếp tục", bỏ các lần tạm dừng đã hết hạn và công bố danh sách cho giao diện.
fn sync_paused(hwnd: isize, acc: &str, st: &mut AccState) {
    if !st.paused_loaded {
        st.paused_loaded = true;
        st.paused = handoff::load(acc);
        if !st.paused.is_empty() {
            log(&format!("Trợ lý AI: nhớ lại {} hội thoại đã bàn giao cho bạn", st.paused.len()));
        }
    }
    let before = st.paused.len();
    let resume: Vec<String> = match shared().lock() {
        Ok(mut s) => {
            let mine = s.resume.iter().filter(|(a, _)| a == acc).map(|(_, n)| n.clone()).collect();
            s.resume.retain(|(a, _)| a != acc);
            mine
        }
        Err(_) => vec![],
    };
    for n in &resume {
        st.paused.remove(n);
        log(&format!("Trợ lý AI: tiếp tục trả lời ở \"{n}\" theo yêu cầu của bạn"));
    }
    let now = nurture::now();
    st.paused.retain(|_, i| i.active(now));
    if st.paused.len() != before {
        handoff::save(acc, &st.paused);
    }
    let view: HashMap<String, String> = st.paused.iter().map(|(k, i)| (k.clone(), i.reason.clone())).collect();
    let changed = match shared().lock() {
        Ok(mut s) => {
            let old = s.paused_view.get(acc);
            let diff = old.map(|o| o != &view).unwrap_or(!view.is_empty());
            s.paused_view.insert(acc.to_string(), view);
            diff
        }
        Err(_) => false,
    };
    if changed {
        unsafe { PostMessageW(hwnd as HWND, WM_BOT_EVENT, 0, 0) };
    }
}

/// Tên hội thoại đang mở của tài khoản (do start_page_watcher cập nhật).
pub fn open_conversation(acc: &str) -> Option<String> {
    shared().lock().ok().and_then(|s| s.open_convs.get(acc).cloned())
}

/// Cập nhật hội thoại đang mở; đổi thì báo giao diện vẽ lại.
fn publish_open(hwnd: isize, acc: &str, name: Option<&str>) {
    let changed = match shared().lock() {
        Ok(mut s) => {
            let old = s.open_convs.get(acc).cloned();
            match name {
                Some(n) => {
                    s.open_convs.insert(acc.to_string(), n.to_string());
                }
                None => {
                    s.open_convs.remove(acc);
                }
            }
            old.as_deref() != name
        }
        Err(_) => false,
    };
    if changed {
        unsafe { PostMessageW(hwnd as HWND, WM_BOT_EVENT, 0, 0) };
    }
}

/// Tên hội thoại đang mở (chuỗi rỗng nếu chưa mở hội thoại nào).
const OPEN_NAME_JS: &str = r#"(() => {
  const h = document.querySelector('#header .header-title');
  const i = document.querySelector('#richInput');
  return JSON.stringify({ open: (h && i) ? (h.textContent || '').replace(/\s+/g, ' ').trim() : '' });
})()"#;

fn read_open(c: &mut Cdp) -> Result<Option<String>, String> {
    let v = c.eval_json(wjs(c.wa, OPEN_NAME_JS, crate::wa::OPEN_NAME_JS))?;
    Ok(v["open"].as_str().filter(|s| !s.is_empty()).map(|s| s.to_string()))
}

/// Cổng CDP của tài khoản đang chạy (0 = chưa mở).
pub fn account_port(id: &str) -> u16 {
    shared().lock().ok().and_then(|s| s.targets.iter().find(|t| t.id == id).map(|t| t.port)).unwrap_or(0)
}

/// Bạn bè Zalo (đọc từ dữ liệu Zalo Web lưu trong trình duyệt, không cần mở danh bạ).
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Friend {
    pub id: String,
    pub name: String,
    /// 0 = nam, 1 = nữ (theo Zalo), khác = không rõ
    pub g: i32,
    pub year: u32,
    /// id các nhãn "Phân loại"
    pub labels: Vec<u32>,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Label {
    pub id: u32,
    pub name: String,
    pub color: String,
    pub count: usize,
}

/// Dữ liệu Zalo Web lưu trong trình duyệt bị mã hóa (tên bạn bè, tên nhãn), nên đọc từ bộ nhớ của chính ứng dụng
/// Zalo Web: tìm (theo tên hàm, không theo id module vì id đổi theo phiên bản) kho bạn bè `getFriendsSync` và
/// kho nhãn `getChatLabels`. Chỉ đọc, không gọi API mạng, không thay đổi gì.
const FRIENDS_JS: &str = r#"(async () => {
  const wj = window.webpackJsonp;
  if (!wj || !wj.push) return JSON.stringify({ ok: false, why: 'Zalo Web chưa tải xong' });
  let req = null;
  const key = 'mlc_friends_' + Date.now();
  wj.push([[key], { [key]: (m, e, r) => { req = r; } }, [[key]]]);
  if (!req || !req.c) return JSON.stringify({ ok: false, why: 'không truy cập được dữ liệu Zalo Web' });
  const find = (fn) => {
    for (const k of Object.keys(req.c)) {
      const e = req.c[k] && req.c[k].exports;
      if (!e) continue;
      for (const c of [e, e.default]) if (c && typeof c[fn] === 'function') return c;
    }
    return null;
  };
  const fapi = find('getFriendsSync');
  if (!fapi) return JSON.stringify({ ok: false, why: 'Zalo Web đã đổi phiên bản, chưa đọc được danh bạ' });
  let fr = [];
  try { fr = fapi.getFriendsSync() || []; } catch (e) { return JSON.stringify({ ok: false, why: 'lỗi đọc danh bạ: ' + e }); }
  if (!fr.length) return JSON.stringify({ ok: false, why: 'danh bạ chưa tải xong, thử lại sau ít phút' });
  let labels = [];
  try { const lapi = find('getChatLabels'); let v = lapi ? lapi.getChatLabels() : []; if (v && v.then) v = await v; labels = Array.isArray(v) ? v : []; } catch (e) {}
  const dbi = indexedDB.databases ? (await indexedDB.databases()).find(d => d.name && d.name.startsWith('zdb_')) : null;
  const me = dbi ? dbi.name.slice(4) : '';
  const year = (f) => {
    const m = String(f.sdob || '').match(/(19|20)\d\d/);
    if (m) return +m[0];
    const d = f.dob; if (!d) return 0;
    const y = new Date(d > 1e11 ? d : d * 1000).getFullYear(); return y > 1900 && y < 2100 ? y : 0;
  };
  const friends = fr
    .filter(f => f && f.isFr === 1 && !f.isBlocked && !f.type && String(f.userId) !== me)
    .map(f => ({ id: String(f.userId), name: String(f.displayName || f.zaloName || '').trim(), g: typeof f.gender === 'number' ? f.gender : -1,
                 year: year(f), labels: labels.filter(l => (l.conversations || []).includes(String(f.userId))).map(l => l.id) }))
    .filter(f => f.name);
  return JSON.stringify({ ok: true, friends,
    labels: labels.map(l => ({ id: l.id, name: String(l.text || ('Nhãn ' + l.id)), color: String(l.color || '').toLowerCase(), count: (l.conversations || []).length })) });
})()"#;

/// Danh sách bạn bè + nhãn "Phân loại" của tài khoản (đọc tại chỗ, không thay đổi gì trên Zalo).
pub fn read_friends(port: u16) -> Result<(Vec<Friend>, Vec<Label>), String> {
    if port == 0 {
        return Err("tài khoản chưa mở Zalo".into());
    }
    let mut cdp = Cdp::connect(port)?;
    if cdp.wa {
        // WhatsApp: người nhận là các hội thoại trong danh sách chat (WhatsApp không có danh bạ "bạn bè" / nhãn như Zalo)
        let mut friends = crate::wa::read_friends(&mut cdp)?;
        friends.sort_by_key(|f| crate::database_du_an::normalize::fold(&f.name));
        return Ok((friends, vec![]));
    }
    let v = cdp.eval_json(FRIENDS_JS)?;
    if v["ok"] != json!(true) {
        return Err(v["why"].as_str().unwrap_or("không đọc được danh bạ").to_string());
    }
    let mut friends: Vec<Friend> = serde_json::from_value(v["friends"].clone()).map_err(|e| e.to_string())?;
    let labels: Vec<Label> = serde_json::from_value(v["labels"].clone()).map_err(|e| e.to_string())?;
    friends.sort_by_key(|f| crate::database_du_an::normalize::fold(&f.name));
    Ok((friends, labels))
}

/// Luồng nhẹ, riêng, đọc trang của mọi tài khoản đang chạy (kể cả khi luồng trợ lý đang bận soạn câu trả lời):
///   - tài khoản đang xem: 0,5 giây đọc tên hội thoại đang mở một lần, để nút "Tắt AI" / "Chăm khách" luôn đúng;
///   - mọi tài khoản: 2,5 giây quét danh sách hội thoại một lần để báo tin mới (thay cho đọc cửa sổ bằng UI Automation,
///     vốn bắt Chrome dựng cây trợ năng cho cả trang nên làm Zalo chậm đi).
pub fn start_page_watcher(hwnd: isize) {
    const SCAN_EVERY: Duration = Duration::from_millis(2500);
    struct Page {
        port: u16,
        cdp: Cdp,
    }
    std::thread::spawn(move || {
        let mut pages: HashMap<String, Page> = HashMap::new();
        let mut lists: HashMap<String, crate::watcher::ListState> = HashMap::new();
        let mut next_scan: HashMap<String, Instant> = HashMap::new();
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let targets = shared().lock().map(|s| s.targets.clone()).unwrap_or_default();
            let known = |id: &String| targets.iter().any(|t| &t.id == id && t.port != 0);
            pages.retain(|id, _| known(id));
            lists.retain(|id, _| known(id));
            next_scan.retain(|id, _| known(id));
            for t in &targets {
                if t.port == 0 {
                    publish_open(hwnd, &t.id, None);
                    continue;
                }
                let scan_due = next_scan.get(&t.id).map(|n| Instant::now() >= *n).unwrap_or(true);
                if !scan_due && !t.active {
                    continue;
                }
                if pages.get(&t.id).map(|p| p.port != t.port).unwrap_or(true) {
                    match Cdp::connect(t.port) {
                        Ok(mut cdp) => {
                            // một trang bị treo không được giữ chân việc theo dõi các tài khoản khác
                            cdp.set_read_timeout(Duration::from_secs(5));
                            pages.insert(t.id.clone(), Page { port: t.port, cdp });
                        }
                        Err(_) => {
                            // trang chưa sẵn sàng, thử lại sau
                            next_scan.insert(t.id.clone(), Instant::now() + SCAN_EVERY);
                            continue;
                        }
                    }
                }
                let Some(p) = pages.get_mut(&t.id) else { continue };
                let started = Instant::now();
                let ok = if scan_due {
                    next_scan.insert(t.id.clone(), started + SCAN_EVERY);
                    watch_list(hwnd, t, &mut p.cdp, lists.entry(t.id.clone()).or_default())
                } else {
                    read_open(&mut p.cdp).map(|name| publish_open(hwnd, &t.id, name.as_deref()))
                };
                if t.active {
                    crate::stall::page(&t.name, started.elapsed().as_millis());
                }
                if ok.is_err() {
                    pages.remove(&t.id);
                    next_scan.insert(t.id.clone(), Instant::now() + SCAN_EVERY);
                }
            }
        }
    });
}

/// Quét danh sách hội thoại một lần: cập nhật hội thoại đang mở và báo tin mới.
fn watch_list(hwnd: isize, t: &Target, cdp: &mut Cdp, list: &mut crate::watcher::ListState) -> Result<(), String> {
    let scan: Scan = serde_json::from_value(cdp.eval_json(wjs(cdp.wa, SCAN_JS, crate::wa::SCAN_JS))?).map_err(|e| e.to_string())?;
    publish_open(hwnd, &t.id, scan.open.as_ref().map(|o| o.name.as_str()));
    if scan.ready {
        crate::login::page_seen(&t.id, true);
    } else if cdp.wa && crate::wa::shows_qr(cdp)? {
        crate::login::page_seen(&t.id, false);
    }
    if !scan.ready {
        return Ok(());
    }
    let rows: Vec<crate::watcher::Row> = scan
        .items
        .iter()
        .filter(|c| !c.id.is_empty())
        .map(|c| crate::watcher::Row { id: &c.id, name: &c.name, unread: c.unread, preview: &c.preview })
        .collect();
    let new = list.update(&rows, t.active);
    if !new.is_empty() {
        crate::watcher::push(
            hwnd,
            new.into_iter().map(|(title, text)| crate::watcher::Event { id: t.id.clone(), title, text }).collect(),
        );
    }
    Ok(())
}

/// Hội thoại đang mở: (tên, id, là nhóm?) — dùng khi bật "Chăm khách".
const OPEN_INFO_JS: &str = r#"(() => {
  const t = (e) => e ? (e.textContent || '').replace(/\s+/g, ' ').trim() : '';
  const name = t(document.querySelector('#header .header-title'));
  if (!name || !document.querySelector('#richInput')) return JSON.stringify({ name: '' });
  const it = [...document.querySelectorAll('#conversationList .msg-item')]
    .find(i => t(i.querySelector('.conv-item-title__name')) === name);
  const id = it ? (it.getAttribute('anim-data-id') || '') : '';
  const group = id ? id.startsWith('g') : /thành viên/.test(t(document.querySelector('#header')));
  return JSON.stringify({ name, id, group });
})()"#;

pub struct OpenInfo {
    pub name: String,
    pub id: String,
    pub group: bool,
}

pub fn read_open_info(port: u16) -> Option<OpenInfo> {
    if port == 0 {
        return None;
    }
    let mut c = Cdp::connect(port).ok()?;
    let v = c.eval_json(wjs(c.wa, OPEN_INFO_JS, crate::wa::OPEN_INFO_JS)).ok()?;
    let name = v["name"].as_str().unwrap_or("").to_string();
    if name.is_empty() {
        return None;
    }
    Some(OpenInfo { name, id: v["id"].as_str().unwrap_or("").to_string(), group: v["group"].as_bool().unwrap_or(false) })
}

/// Đoạn JS của Zalo hay của WhatsApp, theo trang đang kết nối.
fn wjs(wa: bool, zalo: &'static str, whatsapp: &'static str) -> &'static str {
    if wa {
        whatsapp
    } else {
        zalo
    }
}

fn read_for(wa: bool, n: u32) -> String {
    if wa {
        crate::wa::read_js(n)
    } else {
        read_js(n)
    }
}

/// Mở hội thoại có trong danh sách đang hiện.
fn open_conv(cdp: &mut Cdp, id: &str, name: &str) -> Result<Value, String> {
    if cdp.wa {
        crate::wa::open(cdp, name)
    } else {
        cdp.eval_json(&open_js(id, name))
    }
}

/// Mở hội thoại bằng ô tìm kiếm (khách cũ đã trôi khỏi danh sách đang hiện).
fn search_open(cdp: &mut Cdp, id: &str, name: &str) -> Result<Value, String> {
    if cdp.wa {
        crate::wa::open(cdp, name)
    } else {
        cdp.eval_json(&search_open_js(id, name))
    }
}

/// Mở hội thoại bằng ô tìm kiếm của Zalo Web (khách cũ đã trôi khỏi danh sách đang hiện).
fn search_open_js(id: &str, name: &str) -> String {
    let id = serde_json::to_string(id).unwrap_or_default();
    let name = serde_json::to_string(name).unwrap_or_default();
    format!(
        r#"(async (id, name) => {{
  const t = (e) => e ? (e.textContent || '').replace(/\s+/g, ' ').trim() : '';
  const sleep = (ms) => new Promise(r => setTimeout(r, ms));
  const closeSearch = () => {{
    const b = [...document.querySelectorAll('.z--btn--v2')].find(e => t(e) === 'Đóng' && e.offsetParent);
    if (b) b.click();
  }};
  const inp = document.querySelector('#contact-search-input');
  if (!inp) return JSON.stringify({{ ok: false, why: 'không thấy ô tìm kiếm' }});
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
  inp.focus();
  await sleep(300);
  setter.call(inp, name);
  inp.dispatchEvent(new Event('input', {{ bubbles: true }}));
  let target = null;
  for (let k = 0; k < 25 && !target; k++) {{
    await sleep(200);
    const items = [...document.querySelectorAll('#searchResultList .conv-item')];
    target = items.find(x => id && x.id === 'friend-item-' + id)
          || items.find(x => t(x.querySelector('.conv-item-title__name')) === name);
  }}
  if (!target) {{ closeSearch(); return JSON.stringify({{ ok: false, why: 'tìm không thấy' }}); }}
  target.click();
  let ok = false;
  for (let k = 0; k < 40 && !ok; k++) {{
    await sleep(200);
    ok = t(document.querySelector('#header .header-title')) === name && !!document.querySelector('#richInput');
  }}
  closeSearch();
  await sleep(800);
  return JSON.stringify({{ ok, why: ok ? '' : 'mở hội thoại quá lâu' }});
}})({id}, {name})"#
    )
}

/// Mở "Thông tin tài khoản" của người đang chat, đọc Giới tính / Ngày sinh rồi đóng lại.
const ZALO_PROFILE_JS: &str = r#"(async () => {
  const t = (e) => e ? (e.textContent || '').replace(/\s+/g, ' ').trim() : '';
  const sleep = (ms) => new Promise(r => setTimeout(r, ms));
  const close = async () => {
    const m = document.querySelector('.zl-modal__dialog');
    if (!m) return;
    const x = m.querySelector('.zl-modal__dialog__header [class*="close"], .zl-modal__dialog__header i');
    if (x) (x.closest('div') || x).click();
    await sleep(400);
  };
  const av = document.querySelector('#ava_chat_box_view');
  if (!av || document.querySelector('.zl-modal__dialog')) return JSON.stringify({ ok: false, why: 'không mở được hồ sơ' });
  av.click();
  let m = null;
  for (let i = 0; i < 20 && !m; i++) { await sleep(200); m = document.querySelector('#FRIEND_PROFILE'); }
  if (!m) { await close(); return JSON.stringify({ ok: false, why: 'không thấy hồ sơ' }); }
  await sleep(600);
  const val = (key) => {
    const l = m.querySelector('[data-translate-inner="' + key + '"]');
    const d = l ? l.parentElement.querySelector('.pi-info-item__desc') : null;
    const v = t(d);
    return (!v || v.includes('•')) ? '' : v;
  };
  const gender = val('STR_PROFILE_LABEL_GENDER');
  const birthday = val('STR_PROFILE_LABEL_BIRTHDAY');
  await close();
  return JSON.stringify({ ok: true, gender, birthday, closed: !document.querySelector('.zl-modal__dialog') });
})()"#;

/// Giới tính / ngày sinh của một người theo id, đọc từ dữ liệu Zalo Web trong bộ nhớ (`getProfileFriendByIdSync`):
/// có cả người lạ vừa tìm theo số và người để "ẩn" giới tính trên giao diện hồ sơ (0 = nam, 1 = nữ). Chỉ đọc,
/// không mở cửa sổ, không gọi mạng.
pub(crate) fn zalo_user_js(uid: &str) -> String {
    let id = serde_json::to_string(uid).unwrap_or_else(|_| "\"\"".into());
    format!(
        r#"(() => {{
  const uid = {id};
  const wj = window.webpackJsonp;
  if (!wj || !wj.push || !uid) return JSON.stringify({{ ok: false }});
  let req = null;
  const key = 'mlc_user_' + Date.now();
  try {{ wj.push([[key], {{ [key]: (m, e, r) => {{ req = r; }} }}, [[key]]]); }} catch (e) {{}}
  if (!req || !req.c) return JSON.stringify({{ ok: false }});
  let api = null;
  for (const k of Object.keys(req.c)) {{
    const e = req.c[k] && req.c[k].exports;
    if (!e) continue;
    for (const c of [e, e.default]) {{ try {{ if (c && typeof c.getProfileFriendByIdSync === 'function') {{ api = c; break; }} }} catch (x) {{}} }}
    if (api) break;
  }}
  if (!api) return JSON.stringify({{ ok: false }});
  let p = null;
  try {{ p = api.getProfileFriendByIdSync(uid); }} catch (e) {{}}
  if (!p || String(p.userId) !== String(uid)) return JSON.stringify({{ ok: false }});
  return JSON.stringify({{ ok: true, g: typeof p.gender === 'number' ? p.gender : -1, sdob: String(p.sdob || ''), name: String(p.zaloName || '') }});
}})()"#
    )
}

/// Giới tính theo dữ liệu Zalo: Some("nam" | "nữ"), None nếu không đọc được.
pub(crate) fn zalo_gender(cdp: &mut Cdp, uid: &str) -> Option<&'static str> {
    let v = cdp.eval_json(&zalo_user_js(uid)).ok()?;
    if v["ok"] != json!(true) {
        return None;
    }
    match v["g"].as_i64() {
        Some(0) => Some("nam"),
        Some(1) => Some("nữ"),
        _ => None,
    }
}

/// Đọc giới tính / ngày sinh từ hồ sơ Zalo một lần cho mỗi khách (hội thoại đang mở) và lưu vào hồ sơ khách.
fn read_zalo_profile(cdp: &mut Cdp, t: &Target, c: &Conv, profile: &mut Profile) {
    if cdp.wa {
        return; // WhatsApp không có hồ sơ giới tính / ngày sinh
    }
    if c.group {
        return;
    }
    // giới tính lấy từ dữ liệu Zalo (không cần mở hồ sơ; có cả khi giao diện ẩn giới tính) — cả khách đã đọc trước đây mà chưa có
    if profile.gender.is_none() {
        if let Some(g) = zalo_gender(cdp, &c.id) {
            profile.gender = Some(g.to_string());
            memory::save(&t.id, &c.id, profile);
            log(&format!("Trợ lý AI [{}]: giới tính của \"{}\" theo dữ liệu Zalo: {g}", t.name, c.name));
        }
    }
    if profile.zalo_checked {
        return;
    }
    match cdp.eval_json(ZALO_PROFILE_JS) {
        Ok(v) if v["ok"] == json!(true) => {
            let g = v["gender"].as_str().unwrap_or("").trim().to_lowercase();
            // hồ sơ hiện giới tính thì dùng; ẩn thì giữ giới tính đã lấy từ dữ liệu Zalo
            match g.as_str() {
                "nam" => profile.gender = Some("nam".into()),
                "nữ" => profile.gender = Some("nữ".into()),
                _ => {}
            }
            profile.birthday = v["birthday"].as_str().filter(|s| !s.trim().is_empty()).map(|s| s.trim().to_string());
            profile.zalo_checked = true;
            memory::save(&t.id, &c.id, profile);
            log(&format!(
                "Trợ lý AI [{}]: hồ sơ Zalo của \"{}\": giới tính {}, ngày sinh {}",
                t.name,
                c.name,
                profile.gender.as_deref().unwrap_or("không công khai"),
                profile.birthday.as_deref().unwrap_or("ẩn")
            ));
        }
        Ok(v) => log(&format!("Trợ lý AI [{}]: chưa đọc được hồ sơ Zalo của \"{}\": {}", t.name, c.name, v["why"].as_str().unwrap_or("?"))),
        Err(e) => log(&format!("Trợ lý AI [{}]: lỗi đọc hồ sơ Zalo của \"{}\": {e}", t.name, c.name)),
    }
}

/// Số giây máy tính không có thao tác chuột / bàn phím.
fn idle_secs() -> u64 {
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    unsafe {
        let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        if GetLastInputInfo(&mut li) == 0 {
            return 0;
        }
        (GetTickCount().wrapping_sub(li.dwTime) / 1000) as u64
    }
}

/// Số ngẫu nhiên trong [lo, hi] (đủ dùng cho nhịp gõ / khoảng nghỉ).
fn rnd(lo: u64, hi: u64) -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEED: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
    let mut x = SEED.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed) ^ t;
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    if hi <= lo {
        lo
    } else {
        lo + x % (hi - lo + 1)
    }
}

/// Hội thoại có nằm trong danh sách tắt AI không (so tên, không phân biệt hoa thường).
pub fn is_ai_off(a: &AccountAi, conv_name: &str) -> bool {
    let n = conv_name.trim().to_lowercase();
    a.ignore_chats.iter().any(|x| x.trim().to_lowercase() == n)
}

// ---------------- tự cập nhật: chỉ thay bản mới khi các vòng nhắn tin đang nghỉ giữa hai lượt ----------------

static UPDATE_HOLD: AtomicBool = AtomicBool::new(false);
/// số vòng nhắn tin (Zalo, Zalo OA) đang chạy dở một lượt
static STEPS: AtomicUsize = AtomicUsize::new(0);
/// tin Zalo / WhatsApp chưa gửi xong (bạn chuyển hội thoại giữa chừng…) — nằm trong bộ nhớ, tắt app là mất
static PENDING_SENDS: AtomicUsize = AtomicUsize::new(0);
/// khách Zalo OA đang chờ trả lời
pub(crate) static OA_WAITING: AtomicUsize = AtomicUsize::new(0);

/// Đang chạy một lượt; nhả khi biến bị hủy.
pub(crate) struct StepGuard(());
impl Drop for StepGuard {
    fn drop(&mut self) {
        STEPS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Bắt đầu một lượt nhắn tin; None = đang chờ thay bản mới, bỏ qua lượt này.
pub(crate) fn step_begin() -> Option<StepGuard> {
    if UPDATE_HOLD.load(Ordering::SeqCst) {
        return None;
    }
    STEPS.fetch_add(1, Ordering::SeqCst);
    let g = StepGuard(());
    // tự cập nhật vừa giữ lại đúng lúc này: nhả lượt (g bị hủy) để không chạy song song với việc thay file
    if UPDATE_HOLD.load(Ordering::SeqCst) {
        return None;
    }
    Some(g)
}

/// Tự cập nhật: dừng (true) / cho chạy lại (false) các vòng nhắn tin ở giữa hai lượt.
pub fn hold_for_update(on: bool) {
    UPDATE_HOLD.store(on, Ordering::SeqCst);
}

/// Đang chạy dở một lượt nhắn tin?
pub fn step_running() -> bool {
    STEPS.load(Ordering::SeqCst) > 0
}

/// Có đang dở việc gì mà tắt app sẽ mất không; Err = lý do phải chờ.
pub fn busy_for_update() -> Result<(), &'static str> {
    if STEPS.load(Ordering::SeqCst) > 0 {
        return Err("đang chạy một lượt nhắn tin");
    }
    if PENDING_SENDS.load(Ordering::SeqCst) > 0 {
        return Err("còn tin chờ gửi nốt");
    }
    if OA_WAITING.load(Ordering::SeqCst) > 0 {
        return Err("khách Zalo OA đang chờ trả lời");
    }
    if !crate::ai::ai_idle() {
        return Err("AI đang soạn tin");
    }
    Ok(())
}

/// Số giây máy không có thao tác chuột / bàn phím.
pub fn user_idle_secs() -> u64 {
    idle_secs()
}

fn shared() -> &'static Mutex<Shared> {
    static S: OnceLock<Mutex<Shared>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Shared::default()))
}

pub fn set_targets(t: Vec<Target>) {
    if let Ok(mut s) = shared().lock() {
        s.targets = t;
    }
}

pub fn take_events() -> Vec<Event> {
    shared().lock().map(|mut s| std::mem::take(&mut s.events)).unwrap_or_default()
}

pub(crate) fn push_event(hwnd: isize, title: String, body: String) {
    if let Ok(mut s) = shared().lock() {
        s.events.push(Event { title, body });
    }
    unsafe { PostMessageW(hwnd as HWND, WM_BOT_EVENT, 0, 0) };
}

/// Nhờ giao diện vẽ lại (không kèm thông báo).
pub(crate) fn repaint(hwnd: isize) {
    unsafe { PostMessageW(hwnd as HWND, WM_BOT_EVENT, 0, 0) };
}

// ---------------- dữ liệu đọc từ trang ----------------

#[derive(Deserialize)]
struct Conv {
    id: String,
    name: String,
    group: bool,
    unread: u32,
    preview: String,
    /// tài khoản chính thức (OA: zBusiness, Zalopay, …) — có dấu tích xác thực trên ảnh đại diện
    #[serde(default)]
    oa: bool,
}

/// Hội thoại đang mở trên màn hình.
#[derive(Deserialize)]
struct OpenConv {
    id: String,
    name: String,
    group: bool,
    last_me: bool,
    last_frame: String,
    last_text: String,
    #[serde(default)]
    oa: bool,
}

#[derive(Deserialize)]
struct Scan {
    items: Vec<Conv>,
    open: Option<OpenConv>,
    typing: bool,
    ready: bool,
}

#[derive(Deserialize, Clone)]
struct Msg {
    me: bool,
    sender: String,
    text: String,
    frame: String,
}

/// Danh sách hội thoại đang hiện + ô nhập tin có chữ hay không.
const SCAN_JS: &str = r#"(() => {
  const q = (e, s) => e ? e.querySelector(s) : null;
  const t = (e) => e ? (e.textContent || '').replace(/\s+/g, ' ').trim() : '';
  const items = [...document.querySelectorAll('#conversationList .msg-item')].map(it => {
    const id = it.getAttribute('anim-data-id') || '';
    const badge = q(it, '.z-noti-badge.--counter .z-noti-badge__content') || q(it, '.z-noti-badge__content');
    let unread = 0;
    if (badge) { const s = t(badge); unread = parseInt(s, 10) || 1; }
    if (!unread && q(it, '.--unread')) unread = 1;
    return { id, name: t(q(it, '.conv-item-title__name')), group: id.startsWith('g'), unread,
             preview: t(q(it, '.z-conv-message__preview-message')),
             oa: !!q(it, '[id*="Verified"]') };
  });
  const inp = document.querySelector('#richInput');
  const openName = t(document.querySelector('#header .header-title'));
  let open = null;
  if (openName && inp) {
    const sel = items.find(x => x.name === openName);
    const chats = [...document.querySelectorAll('#messageView .chat-item')];
    const last = chats[chats.length - 1];
    const tc = last ? last.querySelector('.text-message__container') : null;
    open = {
      id: sel ? sel.id : ('open:' + openName),
      name: openName,
      group: sel ? sel.group : /thành viên/.test(t(document.querySelector('#header'))),
      last_me: last ? last.classList.contains('me') : true,
      last_frame: last ? ((last.querySelector('[id^="message-frame_"]') || {}).id || '') : '',
      last_text: tc ? t(tc).slice(0, 500) : '',
      oa: sel ? sel.oa : !!document.querySelector('#header [id*="Verified"]'),
    };
  }
  return JSON.stringify({ items, open, typing: inp ? t(inp).length > 0 : false,
                          ready: !!document.querySelector('#conversationList') });
})()"#;

/// Trạng thái hội thoại đang mở (kiểm tra lại ngay trước khi điền / gửi).
const CHECK_JS: &str = r#"(() => {
  const t = (e) => e ? (e.textContent || '').replace(/\s+/g, ' ').trim() : '';
  const items = [...document.querySelectorAll('#messageView .chat-item')];
  const last = items[items.length - 1];
  const inp = document.querySelector('#richInput');
  return JSON.stringify({ open: t(document.querySelector('#header .header-title')),
                          typing: inp ? t(inp).length > 0 : true,
                          lastMe: last ? last.classList.contains('me') : false,
                          lastFrame: last ? ((last.querySelector('[id^="message-frame_"]') || {}).id || '') : '' });
})()"#;

const FOCUS_JS: &str = r#"(() => {
  const i = document.querySelector('#richInput');
  if (!i) return JSON.stringify({ ok: false });
  i.focus();
  return JSON.stringify({ ok: document.activeElement === i });
})()"#;

fn open_js(id: &str, name: &str) -> String {
    let id = serde_json::to_string(id).unwrap_or_default();
    let name = serde_json::to_string(name).unwrap_or_default();
    format!(
        r#"(async (id, name) => {{
  const it = document.querySelector('#conversationList .msg-item[anim-data-id="' + CSS.escape(id) + '"]');
  if (!it) return JSON.stringify({{ ok: false, why: 'không thấy trong danh sách' }});
  (it.querySelector('.conv-item') || it).click();
  for (let i = 0; i < 40; i++) {{
    await new Promise(r => setTimeout(r, 200));
    const h = document.querySelector('#header .header-title');
    const inp = document.querySelector('#richInput');
    if (h && inp && (h.textContent || '').replace(/\s+/g, ' ').trim() === name) {{
      await new Promise(r => setTimeout(r, 600));
      return JSON.stringify({{ ok: true }});
    }}
  }}
  return JSON.stringify({{ ok: false, why: 'mở hội thoại quá lâu' }});
}})({id}, {name})"#
    )
}

/// `n` tin gần nhất của hội thoại đang mở.
fn read_js(n: u32) -> String {
    format!(
        r#"((n) => {{
  const t = (e) => e ? (e.innerText || e.textContent || '').replace(/[ \t]+/g, ' ').trim() : '';
  let last = '';
  const out = [];
  for (const ci of document.querySelectorAll('#messageView .chat-item')) {{
    const me = ci.classList.contains('me');
    const sn = ci.querySelector('.message-sender-name-wrapper .truncate');
    if (sn) last = t(sn);
    const frame = (ci.querySelector('[id^="message-frame_"]') || {{}}).id || '';
    const tc = ci.querySelector('.text-message__container');
    // tin trả lời (trích dẫn): tách phần trích ra khỏi câu mới
    const qf = ci.querySelector('.message-quote-fragment__container');
    let quote = '';
    if (qf) {{
      const qt = t(qf.querySelector('.message-quote-fragment__title'));
      const qd = t(qf.querySelector('.message-quote-fragment__description')).slice(0, 160);
      quote = '[trả lời tin của ' + (qt || '?') + ': "' + qd + '"] ';
    }}
    const body = (tc && tc.querySelector('[data-component="message-text-content"]')) || tc;
    let text = body ? t(body) : '';
    if (qf && body === tc) text = text.replace(t(qf), '').trim();
    if (!text) {{
      if (ci.querySelector('.link-message')) text = '[Liên kết] ' + t(ci.querySelector('.link-message__link-title'));
      else if (ci.querySelector('.img-msg-v2, .chatImageMessage--audit, .album, .card--group-photo')) text = '[Hình ảnh]';
      else if (ci.querySelector('[class*="sticker"]')) text = '[Sticker]';
      else if (ci.querySelector('img')) text = '[Hình ảnh]';
      else text = '[Tin nhắn không phải chữ]';
    }}
    out.push({{ me, sender: me ? '' : last, text: quote + text, frame }});
  }}
  return JSON.stringify(out.slice(-n));
}})({n})"#
    )
}

// ---------------- thời gian ----------------

struct Now {
    /// 0 = T2 … 6 = CN
    dow: usize,
    minutes: u32,
    ymd: (u16, u16, u16),
}

fn now_local() -> Now {
    unsafe {
        let mut t = std::mem::zeroed();
        GetLocalTime(&mut t);
        Now {
            dow: (t.wDayOfWeek as usize + 6) % 7,
            minutes: t.wHour as u32 * 60 + t.wMinute as u32,
            ymd: (t.wYear, t.wMonth, t.wDay),
        }
    }
}

/// Giờ Việt Nam (UTC+7, không đổi giờ mùa hè) từ mốc ms: (năm, tháng, ngày, giờ, phút).
fn vn_time(ms: u64) -> (i64, u32, u32, u32, u32) {
    let secs = (ms / 1000) as i64 + 7 * 3600;
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    // đổi số ngày từ 1970-01-01 sang ngày dương lịch (thuật toán của Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m, d, (sod / 3600) as u32, ((sod % 3600) / 60) as u32)
}

/// Phần câu mới của một tin (bỏ đoạn "[trả lời tin của …] " ở đầu).
fn own_text(s: &str) -> &str {
    if s.starts_with("[trả lời tin của ") {
        if let Some(i) = s.find("\"] ") {
            return &s[i + 3..];
        }
    }
    s
}

/// Lịch sử chat cho AI: mỗi tin có giờ gửi, đánh dấu ngày mới và khoảng lặng dài (≥ 2 giờ).
fn transcript(msgs: &[Msg], speaker: &dyn Fn(&Msg) -> String) -> String {
    let mut out: Vec<String> = vec![];
    let mut prev: Option<u64> = None;
    for m in msgs {
        let ms = nurture::frame_ms(&m.frame);
        let mut stamp = String::new();
        if let Some(ms) = ms {
            let (y, mo, d, h, mi) = vn_time(ms);
            if let Some(p) = prev {
                let (py, pmo, pd, ..) = vn_time(p);
                let gap = ms.saturating_sub(p) / 1000;
                if (py, pmo, pd) != (y, mo, d) {
                    out.push(format!("— ngày {d:02}/{mo:02}/{y} —"));
                } else if gap >= 2 * 3600 {
                    out.push(format!("— {} giờ sau —", (gap + 1800) / 3600));
                }
            } else {
                out.push(format!("— ngày {d:02}/{mo:02}/{y} —"));
            }
            stamp = format!("[{h:02}:{mi:02}] ");
            prev = Some(ms);
        }
        out.push(format!("{stamp}{}: {}", speaker(m), m.text));
    }
    out.join("\n")
}

fn hhmm(s: &str) -> u32 {
    let mut it = s.trim().split(':');
    let h: u32 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    let m: u32 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    h * 60 + m
}

fn in_work_hours(a: &AccountAi, n: &Now) -> bool {
    if !a.days[n.dow] {
        return false;
    }
    let (f, t) = (hhmm(&a.hours_from), hhmm(&a.hours_to));
    if f <= t {
        n.minutes >= f && n.minutes < t
    } else {
        n.minutes >= f || n.minutes < t // khung giờ qua nửa đêm
    }
}

/// Trong khung giờ chăm khách (mọi ngày trong tuần)?
fn in_nurture_hours(a: &AccountAi, n: &Now) -> bool {
    let (f, t) = (hhmm(&a.nurture_from), hhmm(&a.nurture_to));
    if f <= t {
        n.minutes >= f && n.minutes < t
    } else {
        n.minutes >= f || n.minutes < t
    }
}

/// Hội thoại cá nhân đang bật chăm khách?
fn nurturing(t: &Target, c: &Conv) -> bool {
    !c.group && nurture::is_active(&t.id, &c.name)
}

fn schedule_allows(a: &AccountAi, n: &Now) -> bool {
    match a.schedule {
        Schedule::Always => true,
        Schedule::OutsideHours => !in_work_hours(a, n),
        Schedule::WithinHours => in_work_hours(a, n),
    }
}

// ---------------- trạng thái theo tài khoản ----------------

#[derive(Default)]
struct AccState {
    cdp: Option<Cdp>,
    port: u16,
    /// hội thoại có tin chưa đọc: (dấu hiệu "số tin|xem trước", lúc dấu hiệu đổi lần cuối) — debounce
    first_seen: HashMap<String, (String, Instant)>,
    /// frame id của tin cuối đã xử lý (không xử lý lại cùng một tin)
    handled: HashMap<String, String>,
    /// hội thoại chuyển cho người thật -> tạm dừng
    paused: handoff::Chats,
    /// đã đọc lại danh sách bàn giao từ đĩa chưa
    paused_loaded: bool,
    /// các lần AI đã gửi trong từng hội thoại (để giới hạn / giờ)
    sent: HashMap<String, Vec<Instant>>,
    day: (u16, u16, u16),
    day_count: u32,
    /// số ảnh AI đã gửi hôm nay
    img_count: u32,
    away_sent: HashMap<String, Instant>,
    last_err: String,
    /// (tên hội thoại đang mở, tin cuối lúc mới mở) — chỉ trả lời tin đến SAU mốc này
    open_baseline: Option<(String, String)>,
    /// tin mới trong hội thoại đang mở: frame -> lúc thấy
    open_seen: HashMap<String, Instant>,
    /// chăm khách: số lần chủ động nhắn hôm nay, lượt kế tiếp sớm nhất (giãn cách giữa các khách)
    touch_count: u32,
    next_touch_at: Option<Instant>,
    /// chăm khách: số lần liên tiếp không mở được hội thoại (tên hội thoại viết thường)
    open_fail: HashMap<String, u32>,
    /// gửi tin chủ động: người kế tiếp sớm nhất
    next_bc_at: Option<Instant>,
    /// chiến dịch kết bạn: người kế tiếp sớm nhất
    next_camp_at: Option<Instant>,
    /// tin chưa gửi xong vì bạn chuyển hội thoại / tài khoản giữa chừng
    pending: Vec<PendingSend>,
    /// phân loại khách: lượt đọc tin cuối / gắn thẻ kế tiếp
    next_cls_at: Option<Instant>,
    cls_err: String,
    /// hội thoại đã báo "khách chặn tin người lạ" (báo một lần)
    notice_told: std::collections::HashSet<String>,
    /// tài khoản báo tin: lần thử gửi tin báo kế tiếp
    next_report_at: Option<Instant>,
    /// nhắn lại khách vừa đồng ý kết bạn: lượt kế tiếp sớm nhất
    next_fu_at: Option<Instant>,
    /// chiến dịch: lượt vừa rồi là gửi bù lời mời kết bạn -> lượt sau nhắn khách mới (xen kẽ, gửi bù không chặn nhắn tin)
    last_resend: bool,
    /// chiến dịch: lượt vừa rồi là kiểm tra lại khách chặn tin người lạ -> lượt sau nhắn khách mới (xen kẽ, kiểm tra
    /// lại không chặn nhắn tin khi vừa bật lô mới)
    last_recheck: bool,
}

/// Chế độ Tự động: còn trong giới hạn số tin không?
fn limits_ok(a: &AccountAi, st: &mut AccState, conv_id: &str, mode: Mode) -> bool {
    if mode != Mode::Auto {
        return true;
    }
    if a.max_per_day > 0 && st.day_count >= a.max_per_day {
        return false;
    }
    let times = st.sent.entry(conv_id.to_string()).or_default();
    times.retain(|x| x.elapsed() < Duration::from_secs(3600));
    !(a.max_per_chat_hour > 0 && times.len() as u32 >= a.max_per_chat_hour)
}

const AWAY_EVERY: Duration = Duration::from_secs(12 * 3600);

pub fn start(notify_hwnd: isize) {
    std::thread::spawn(move || {
        log("Trợ lý AI: sẵn sàng (chỉ hoạt động với tài khoản đã bật trong \"Trợ lý AI\")");
        let mut states: HashMap<String, AccState> = HashMap::new();
        loop {
            std::thread::sleep(Duration::from_secs(4));
            // chờ thay bản mới: không bắt đầu lượt nào (giữ suốt các tài khoản của vòng này)
            let Some(_step) = step_begin() else { continue };
            let targets = shared().lock().map(|s| s.targets.clone()).unwrap_or_default();
            states.retain(|id, _| targets.iter().any(|t| &t.id == id));
            PENDING_SENDS.store(states.values().map(|s| s.pending.len()).sum(), Ordering::SeqCst);
            let cfg = AiConfig::load();
            let accounts = crate::config::Config::load().accounts;
            for t in &targets {
                let mut a = cfg.account(&t.id);
                // WhatsApp: theo ô "AI nhắn bằng" của chiến dịch (mặc định tiếng Anh)
                a.default_en = accounts.iter().any(|x| x.id == t.id && x.is_wa()) && crate::campaign::Outreach::load().campaign(&t.id).english();
                let st = states.entry(t.id.clone()).or_default();
                // tài khoản tắt AI nhưng có khách đang chăm thì vẫn chạy (chỉ cho các hội thoại đó)
                if (a.mode == Mode::Off
                    && nurture::active_count(&t.id) == 0
                    && !broadcast::is_running(&t.id)
                    && !crate::campaign::is_running(&t.id)
                    && !classify::has_entries(&t.id)
                    && !crate::report::watches(&t.id)
                    && !crate::hold::is_held(&t.id))
                    || t.port == 0
                {
                    st.cdp = None;
                    continue; // tên hội thoại đang mở do luồng start_page_watcher lo
                }
                match step(t, &a, &cfg.connection, st, notify_hwnd) {
                    Ok(()) => st.last_err.clear(),
                    Err(e) => {
                        if e != st.last_err {
                            log(&format!("Trợ lý AI [{}]: {e}", t.name));
                            st.last_err = e;
                        }
                        st.cdp = None; // kết nối lại ở vòng sau
                    }
                }
            }
            PENDING_SENDS.store(states.values().map(|s| s.pending.len()).sum(), Ordering::SeqCst);
        }
    });
}

fn step(t: &Target, a: &AccountAi, conn: &Connection, st: &mut AccState, hwnd: isize) -> Result<(), String> {
    sync_paused(hwnd, &t.id, st);
    if st.port != t.port {
        st.cdp = None;
        st.port = t.port;
    }
    let mut cdp = match st.cdp.take() {
        Some(c) => c,
        None => Cdp::connect(t.port)?,
    };
    if cdp.wa {
        // khung nhìn ảo lớn khi tài khoản đang ẩn do luồng riêng wa::start_viewport_keeper giữ (đổi ngay khi bạn chọn
        // tài khoản, không phải chờ luồng này xử lý xong các tài khoản khác)
        let relogin = match crate::wa::login(&mut cdp, t)? {
            crate::wa::Login::Loading => {
                st.cdp = Some(cdp);
                return Ok(());
            }
            crate::wa::Login::Out => {
                hold_sending(t, a, hwnd);
                st.cdp = Some(cdp);
                return Ok(()); // màn hình mã QR
            }
            crate::wa::Login::In(mark) => crate::hold::see_session(&t.id, &mark),
        };
        if relogin {
            hold_sending(t, a, hwnd);
        }
        if crate::hold::is_held(&t.id) {
            // vừa đăng nhập lại: không trả lời, không gửi gì tới khi bạn bấm "Cho AI chạy lại". Bỏ tin đang chờ gửi dở
            st.pending.clear();
            st.first_seen.clear();
            st.open_baseline = None;
            st.cdp = Some(cdp);
            return Ok(());
        }
    }
    let off = crate::power::is_off(&t.id);
    if !cdp.wa && !off && may_reset_list(t) {
        // trước khi quét: danh sách Zalo là danh sách ảo, đang cuộn xuống thì không thấy hội thoại mới ở đầu
        list_to_top(&mut cdp);
    }
    let r = step_inner(&mut cdp, t, a, conn, st, hwnd);
    if !cdp.wa && !off && may_reset_list(t) {
        // sau lượt: AI vừa mở khách cũ (Zalo cuộn danh sách tới đó) -> đưa về đầu để bạn vào là thấy tin mới nhất
        list_to_top(&mut cdp);
    }
    if r.is_ok() {
        st.cdp = Some(cdp);
    }
    r
}

/// WhatsApp phải đăng nhập lại: dừng mọi việc gửi của tài khoản (chiến dịch, gửi tin chủ động, chăm khách, tự trả lời).
/// Tài khoản không có việc gì đang chạy (ví dụ mới thêm) thì không cần dừng.
fn hold_sending(t: &Target, a: &AccountAi, hwnd: isize) {
    let (camp, bc) = (crate::campaign::is_running(&t.id), broadcast::is_running(&t.id));
    if a.mode == Mode::Off && !camp && !bc && nurture::active_count(&t.id) == 0 {
        return;
    }
    if camp {
        crate::campaign::update_run(&t.id, |r| {
            r.running = false;
            r.last = "Đã dừng vì WhatsApp phải đăng nhập lại. Các số chưa nhắn vẫn còn; bấm \"Bắt đầu chạy\" khi sẵn sàng.".into();
        });
        reset_campaign_draft(&t.id);
    }
    if bc {
        let _ = broadcast::update(&t.id, |j| j.running = false);
    }
    if crate::hold::set(&t.id) {
        log(&format!("WhatsApp [{}]: phải đăng nhập lại — AI dừng mọi việc gửi tới khi bạn cho chạy lại", t.name));
        push_event(
            hwnd,
            format!("{} · AI đã dừng", t.name),
            "WhatsApp phải đăng nhập lại. AI và chiến dịch không tự chạy tiếp; khi sẵn sàng, bấm \"Cho AI chạy lại\" trên thanh trên.".into(),
        );
    }
}

/// AI vừa bị tắt trong lúc đang soạn cho khách `c`: bỏ câu trả lời. Hội thoại đã được mở nên không còn "chưa đọc", bật AI
/// lại cũng không tự thấy tin này nữa -> báo để bạn trả lời.
fn switched_off(t: &Target, c: &Conv, st: &mut AccState, hwnd: isize) -> Result<(), String> {
    st.handled.remove(&c.id);
    log(&format!("Trợ lý AI [{}]: AI vừa tắt trong lúc soạn cho \"{}\" — chưa gửi gì", t.name, c.name));
    push_event(hwnd, format!("{} · khách chưa được trả lời", t.name), format!("{}: AI vừa tắt khi đang soạn. Bạn trả lời giúp khách này nhé.", c.name));
    Ok(())
}

/// Được đưa danh sách hội thoại về đầu không: bạn không đang xem tài khoản này, hoặc đã rời máy 5 phút
/// (không giật danh sách khi bạn đang cuộn tìm hội thoại).
fn may_reset_list(t: &Target) -> bool {
    !t.active || idle_secs() >= 300
}

/// Cuộn danh sách hội thoại của Zalo Web lên đầu (khung cuộn là thẻ cha của #conversationList, danh sách ảo
/// ReactVirtualized). Chỉ đổi khi đang không ở đầu; không mở / đọc hội thoại nào.
const LIST_TOP_JS: &str = r#"(() => {
  const list = document.querySelector('#conversationList');
  if (!list) return JSON.stringify({ ok: false });
  for (let el = list; el && el !== document.body; el = el.parentElement) {
    if (el.querySelector('#messageView')) break; // đã ra khỏi cột danh sách
    if (el.scrollHeight > el.clientHeight + 2 && /auto|scroll|overlay/.test(getComputedStyle(el).overflowY)) {
      const was = el.scrollTop;
      if (was > 0) {
        el.scrollTop = 0;
        el.dispatchEvent(new Event('scroll')); // danh sách ảo vẽ lại ngay cả khi cửa sổ đang ẩn
      }
      return JSON.stringify({ ok: true, was });
    }
  }
  return JSON.stringify({ ok: false });
})()"#;

fn list_to_top(cdp: &mut Cdp) {
    let _ = cdp.eval_json(LIST_TOP_JS);
}

/// Chữ thường, khoảng trắng chuẩn (Zalo hay chèn &nbsp; trong tên).
fn norm_space(s: &str) -> String {
    s.replace('\u{a0}', " ").to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Dòng xem trước có @nhắc tên mình không — kể cả khi Zalo cắt cụt ("Vinh: @Lâm ...").
fn mentions_me(preview: &str, my_name: &str) -> bool {
    let p = norm_space(preview);
    let name = norm_space(my_name);
    if name.is_empty() {
        return false;
    }
    if p.contains(&format!("@{name}")) {
        return true;
    }
    p.match_indices('@').any(|(i, _)| {
        let rest = &p[i + 1..];
        // chỉ chấp nhận phần đầu tên khi dòng bị cắt ngay sau đó
        let Some(cut) = rest.find("...").or_else(|| rest.find('…')) else { return false };
        let head = rest[..cut].trim();
        head.chars().count() >= 2 && name.starts_with(head)
    })
}

fn eligible(c: &Conv, a: &AccountAi, t: &Target) -> bool {
    if is_zalo_notice(&c.preview) {
        return false;
    }
    // không trả lời tài khoản chính thức (quảng cáo, thông báo hệ thống) và hội thoại đã tắt AI
    if c.oa || is_ai_off(a, &c.name) || crate::report::is_pair(&t.id, &c.name) {
        return false;
    }
    // khách đang chăm: AI lo trọn hội thoại, không cần từ khóa
    if nurturing(t, c) {
        return true;
    }
    if a.mode == Mode::Off {
        return false;
    }
    let preview = c.preview.to_lowercase();
    if c.group {
        // nhóm: chỉ khi được @nhắc tên (dựa vào dòng xem trước của tin mới nhất; mở ra rồi handle() kiểm tra lại đủ tên)
        if !a.reply_group_mention || !mentions_me(&preview, &t.name) {
            return false;
        }
    } else if !a.reply_private {
        return false;
    }
    if !a.trigger_keywords.is_empty() && !a.trigger_keywords.iter().any(|k| preview.contains(&k.to_lowercase())) {
        return false;
    }
    true
}

fn step_inner(cdp: &mut Cdp, t: &Target, a: &AccountAi, conn: &Connection, st: &mut AccState, hwnd: isize) -> Result<(), String> {
    let scan: Scan = serde_json::from_value(cdp.eval_json(wjs(cdp.wa, SCAN_JS, crate::wa::SCAN_JS))?).map_err(|e| e.to_string())?;
    if !scan.ready {
        return Ok(());
    }
    // phân loại khách đã nhắn chủ động (không mở hội thoại, chạy cả khi AI trả lời đang tắt)
    let off = crate::power::is_off(&t.id);
    if !cdp.wa && !off && classify::has_entries(&t.id) {
        if let Err(e) = classify_step(cdp, t, a, conn, st, hwnd) {
            if e != st.cls_err {
                log(&format!("Phân loại khách [{}]: {e}", t.name));
                st.cls_err = e;
            }
        }
    }
    // báo khách chiến dịch phản hồi: tài khoản chiến dịch chỉ được ĐỌC; tài khoản báo tin gửi tin tổng hợp
    report_observe(t, &scan);
    if !cdp.wa && report_step(cdp, t, st, &scan, hwnd)? {
        return Ok(());
    }
    if off {
        // tài khoản đang tắt AI: chỉ theo dõi để báo khách phản hồi (ở trên), không soạn / gửi gì. Tin gửi dở thì bỏ
        if !st.pending.is_empty() {
            log(&format!("Trợ lý AI [{}]: AI vừa tắt, bỏ {} tin đang chờ gửi nốt", t.name, st.pending.len()));
            st.pending.clear();
        }
        st.first_seen.clear();
        st.open_seen.clear();
        st.open_baseline = None;
        return Ok(());
    }
    if !cdp.wa && followup_step(cdp, t, a, conn, st, &scan, hwnd)? {
        return Ok(());
    }
    let now = now_local();
    let sched_ok = a.mode != Mode::Off && schedule_allows(a, &now);
    let away_possible = a.mode != Mode::Off && !in_work_hours(a, &now) && !a.away_message.trim().is_empty();
    let n_hours = in_nurture_hours(a, &now);
    let any_nurture = nurture::active_count(&t.id) > 0;
    let any_broadcast = broadcast::is_running(&t.id);
    let any_campaign = crate::campaign::is_running(&t.id);
    if !sched_ok && !away_possible && !(any_nurture && n_hours) && !any_broadcast && !any_campaign {
        st.first_seen.clear();
        return Ok(());
    }
    if st.day != now.ymd {
        st.day = now.ymd;
        st.day_count = 0;
        st.touch_count = 0;
        st.img_count = 0;
    }
    // khách đang chăm: trả lời trong khung giờ chăm, luôn tự gửi; hội thoại khác theo cấu hình tài khoản
    let may = |c: &Conv| if nurturing(t, c) { n_hours } else { sched_ok || away_possible };
    let mode_for = |c: &Conv| if nurturing(t, c) { Mode::Auto } else { a.mode };
    let sched_for = |c: &Conv| if nurturing(t, c) { n_hours } else { sched_ok };
    // hội thoại hết "chưa đọc" (người dùng đã đọc / trả lời) thì bỏ khỏi hàng chờ
    st.first_seen.retain(|id, _| scan.items.iter().any(|c| &c.id == id && c.unread > 0));
    // tin bị ngắt giữa chừng: gửi nốt trước (khi bạn đã rời tài khoản / ngừng thao tác)
    if deliver_pending(cdp, t, st, &scan, hwnd)? {
        return Ok(());
    }
    if scan.typing {
        return Ok(()); // ô nhập đang có chữ (bạn đang gõ / còn bản nháp)
    }

    // 1) Hội thoại đang mở: tin mới của người khác đến sau lúc mở (Zalo tự đánh dấu đã đọc nên
    //    không nằm trong danh sách "chưa đọc"). Làm cả khi bạn đang xem tài khoản này.
    if let Some(o) = &scan.open {
        let same_conv = st.open_baseline.as_ref().map(|(n, _)| n == &o.name).unwrap_or(false);
        if !same_conv {
            // vừa mở hội thoại khác: lấy tin cuối hiện tại làm mốc, không trả lời tin cũ —
            // trừ khi tin cuối là tin mới (< 15 phút) của người khác chưa ai trả lời: tin đó đến lúc bạn đang xem
            // tài khoản nên AI chưa được mở hội thoại; giờ bạn mở ra thì AI trả lời như tin mới (bạn gõ chữ thì AI bỏ qua)
            let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
            let fresh = !o.last_me
                && nurture::frame_ms(&o.last_frame).map(|ms| now_ms.saturating_sub(ms) < 15 * 60 * 1000).unwrap_or(false)
                && st.handled.get(&o.id) != Some(&o.last_frame);
            let base = if fresh { String::new() } else { o.last_frame.clone() };
            if fresh {
                log(&format!("Trợ lý AI [{}]: vừa mở \"{}\" — tin cuối chưa ai trả lời, AI sẽ xử lý", t.name, o.name));
            }
            st.open_baseline = Some((o.name.clone(), base));
            st.open_seen.clear();
        } else if o.last_me {
            // bạn (hoặc AI) vừa trả lời: dời mốc
            st.open_baseline = Some((o.name.clone(), o.last_frame.clone()));
            st.open_seen.clear();
        } else {
            let baseline = st.open_baseline.as_ref().map(|(_, f)| f.clone()).unwrap_or_default();
            let is_new = !o.last_frame.is_empty()
                && !is_zalo_notice(&o.last_text)
                && o.last_frame != baseline
                && st.handled.get(&o.id) != Some(&o.last_frame);
            let conv = Conv {
                id: o.id.clone(),
                name: o.name.clone(),
                group: o.group,
                unread: 1,
                preview: o.last_text.clone(),
                oa: o.oa,
            };
            let paused = is_paused(st, &conv.name);
            if is_new && !paused && eligible(&conv, a, t) && may(&conv) && limits_ok(a, st, &conv.id, mode_for(&conv)) {
                if !st.open_seen.contains_key(&o.last_frame) {
                    log(&format!(
                        "Trợ lý AI [{}]: tin mới trong \"{}\", chờ {} giây (bạn trả lời hoặc gõ chữ thì AI bỏ qua)",
                        t.name, o.name, a.delay_secs
                    ));
                }
                // khóa theo tin cuối: khách nhắn thêm -> tin cuối đổi -> đồng hồ chạy lại (debounce)
                let seen = *st.open_seen.entry(o.last_frame.clone()).or_insert_with(Instant::now);
                if seen.elapsed() >= Duration::from_secs((a.delay_secs as u64).max(MIN_QUIET_SECS)) {
                    let so = sched_for(&conv);
                    return handle(cdp, t, a, conn, st, &conv, &now, so, hwnd, true);
                }
                return Ok(()); // đang chờ: không chuyển sang hội thoại khác
            }
        }
    }

    // 2) Hội thoại khác có tin chưa đọc: phải mở ra -> không làm khi bạn đang xem tài khoản này
    //    (bạn đang xem tài khoản nhưng đã rời chuột / bàn phím ≥ 60 giây thì AI vẫn được mở hội thoại để trả lời)
    let busy_here = t.active && idle_secs() < 60;
    let unread: Vec<&Conv> = if busy_here { vec![] } else { scan.items.iter().filter(|c| c.unread > 0 && !c.id.is_empty()).collect() };
    for c in unread {
        if !eligible(c, a, t) || !may(c) {
            continue;
        }
        // debounce: khách nhắn thêm (số tin / dòng xem trước đổi) thì đếm lại từ đầu
        let sig = format!("{}|{}", c.unread, c.preview);
        let entry = st.first_seen.entry(c.id.clone()).or_insert_with(|| (sig.clone(), Instant::now()));
        if entry.0 != sig {
            *entry = (sig, Instant::now());
        }
        if entry.1.elapsed() < Duration::from_secs((a.delay_secs as u64).max(MIN_QUIET_SECS)) {
            continue;
        }
        if is_paused(st, &c.name) {
            continue;
        }
        if !limits_ok(a, st, &c.id, mode_for(c)) {
            continue;
        }
        // xử lý tối đa một hội thoại mỗi vòng
        let so = sched_for(c);
        return handle(cdp, t, a, conn, st, c, &now, so, hwnd, false);
    }

    // 3) Gửi tin chủ động cho khách đã kết bạn (đợt gửi đang chạy)
    if any_broadcast && broadcast_step(cdp, t, a, conn, st, &scan, &now, hwnd)? {
        return Ok(());
    }

    // 3b) Chiến dịch kết bạn & nhắn tin cho Danh sách SĐT (WhatsApp: nhắn tin theo số, không có kết bạn)
    if any_campaign {
        let acted = if cdp.wa {
            campaign_bot::step_wa(cdp, t, conn, st, &now, hwnd)?
        } else {
            campaign_bot::step(cdp, t, conn, st, &now, hwnd)?
        };
        if acted {
            return Ok(());
        }
    }

    // 4) Chăm khách: chủ động nhắn khách đến lượt
    if any_nurture && n_hours {
        return nurture_step(cdp, t, a, conn, st, &scan, &now, hwnd);
    }
    Ok(())
}

/// Ghi nhận khách chiến dịch nhắn tới (hội thoại chưa đọc, hoặc tin mới trong hội thoại đang mở) — chỉ đọc.
fn report_observe(t: &Target, scan: &Scan) {
    // khách chiến dịch vừa đồng ý kết bạn (thẻ "[Thiệp] Gửi lời chào …"): không báo như phản hồi, hẹn nhắn lại.
    // Cả thẻ đã đọc (bạn lỡ bấm vào hội thoại) — tin cuối vẫn là thẻ nghĩa là chưa ai nhắn gì sau khi kết bạn.
    for c in scan.items.iter().filter(|c| !c.group && accepted_card(&c.preview)) {
        if let Some(phone) = crate::report::trailing_phone(&c.name) {
            if crate::report::contact_name(&t.id, &phone).is_some()
                && crate::followup::schedule(&t.id, &phone, &c.name, crate::campaign::unix_now())
            {
                log(&format!(
                    "Nhắn sau kết bạn [{}]: \"{}\" vừa đồng ý kết bạn — hẹn nhắn lại sau {} phút",
                    t.name,
                    c.name,
                    crate::followup::DELAY_SECS / 60
                ));
            }
        }
    }
    for c in scan.items.iter().filter(|c| c.unread > 0 && !c.group && !c.oa && !is_zalo_notice(&c.preview)) {
        let shown = if wordless(&c.preview) { "(khách gửi sticker / hình)" } else { c.preview.as_str() };
        crate::report::observe(&t.id, &t.name, &c.name, &format!("u|{}|{}", c.unread, c.preview), shown);
    }
    if let Some(o) = &scan.open {
        if !o.group && !o.oa && !o.last_me && !o.last_frame.is_empty() && !is_zalo_notice(&o.last_text) {
            let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
            let recent = nurture::frame_ms(&o.last_frame).map(|ms| now_ms.saturating_sub(ms) < 15 * 60 * 1000).unwrap_or(false);
            if recent {
                let shown = if wordless(&o.last_text) { "(khách gửi sticker / hình)" } else { o.last_text.as_str() };
                crate::report::observe(&t.id, &t.name, &o.name, &format!("f|{}", o.last_frame), shown);
            }
        }
    }
}

/// Nhắn lại khách chiến dịch 1 tiếng sau khi họ đồng ý kết bạn (một tin ngắn khơi chuyện). Bỏ qua nếu sau khi kết bạn
/// đã có ai nhắn (bạn / trợ lý AI / khách) — tránh nhắn trùng. Không nhắn trong giờ nghỉ.
fn followup_step(cdp: &mut Cdp, t: &Target, a: &AccountAi, conn: &Connection, st: &mut AccState, scan: &Scan, hwnd: isize) -> Result<bool, String> {
    if st.next_fu_at.map(|x| Instant::now() < x).unwrap_or(false) || scan.typing || (t.active && idle_secs() < 60) {
        return Ok(false);
    }
    let now = now_local();
    let n = crate::followup::backfill(&t.id, crate::campaign::unix_now());
    if n > 0 {
        log(&format!("Nhắn sau kết bạn [{}]: {n} khách đã đồng ý kết bạn trước đó nhưng chưa được nhắn — xếp lịch nhắn", t.name));
    }
    let Some(it) = crate::followup::due_for(&t.id, crate::campaign::unix_now(), now.minutes) else { return Ok(false) };
    st.next_fu_at = Some(Instant::now() + Duration::from_secs(90));
    use crate::followup::{finish, SENT, SKIPPED};
    log(&format!("Nhắn sau kết bạn [{}]: mở \"{}\" ({})", t.name, it.name, it.phone));
    let v = cdp.eval_json(&campaign_bot::search_phone_js(&it.phone))?;
    if v["limited"] == json!(true) {
        return Ok(true);
    }
    if v["ok"] != json!(true) {
        let why = v["why"].as_str().unwrap_or("?").to_string();
        if why.contains("hộp thoại") {
            return Ok(false);
        }
        finish(&t.id, &it.phone, SKIPPED, &format!("không mở được hội thoại ({why})"));
        return Ok(true);
    }
    if v["stranger"] == json!(true) {
        finish(&t.id, &it.phone, SKIPPED, "khách chưa là bạn (có thể đã hủy kết bạn)");
        return Ok(true);
    }
    let name = v["name"].as_str().unwrap_or("").to_string();
    let uid = v["uid"].as_str().unwrap_or("").to_string();
    std::thread::sleep(Duration::from_millis(800));
    let msgs: Vec<Msg> = serde_json::from_value(cdp.eval_json(&read_for(cdp.wa, 20))?).unwrap_or_default();
    // tin từ lúc khách đồng ý kết bạn (lùi 5 phút cho chắc)
    let since_ms = it.accepted.saturating_sub(300) * 1000;
    let after = |m: &Msg| nurture::frame_ms(&m.frame).map(|ms| ms >= since_ms).unwrap_or(false);
    if msgs.iter().any(|m| m.me && after(m)) {
        finish(&t.id, &it.phone, SKIPPED, "sau khi kết bạn đã có tin nhắn của mình — không nhắn trùng");
        log(&format!("Nhắn sau kết bạn [{}]: \"{name}\" đã được nhắn sau khi kết bạn, bỏ qua", t.name));
        return Ok(true);
    }
    if msgs.iter().any(|m| !m.me && after(m) && !wordless(&m.text) && !is_zalo_notice(&m.text)) {
        finish(&t.id, &it.phone, SKIPPED, "khách đã tự nhắn sau khi kết bạn");
        log(&format!("Nhắn sau kết bạn [{}]: \"{name}\" đã tự nhắn, để trợ lý AI / bạn trả lời", t.name));
        return Ok(true);
    }
    // tin chào mời trước không tới khách (khách chặn tin người lạ) -> giới thiệu ngắn dự án
    let blocked = msgs.iter().any(|m| !m.me && is_zalo_notice(&m.text) && !accepted_card(&m.text)) || !msgs.iter().any(|m| m.me);
    let conv = Conv { id: uid.clone(), name: name.clone(), group: false, unread: 0, preview: String::new(), oa: false };
    let mut profile = memory::load(&t.id, &conv.id);
    read_zalo_profile(cdp, t, &conv, &mut profile);
    // dữ liệu dự án: dự án chiến dịch đã chào khách này; chưa rõ thì dự án của trợ lý, trợ lý chưa chọn thì của chiến dịch
    let mut a2 = a.clone();
    if let Some(p) = crate::campaign::pitched_project(&t.id, &it.phone) {
        a2.project_ids = vec![p.clone()];
        a2.project_id = p;
    } else if a2.project_ids.is_empty() {
        let pid = crate::campaign::Outreach::load().campaign(&t.id).project_id;
        if !pid.is_empty() {
            a2.project_ids = vec![pid];
        }
    }
    log(&format!("Nhắn sau kết bạn [{}]: đang viết tin cho \"{name}\"", t.name));
    let out = generate(conn, &a2, t, &conv, &msgs, &profile, &Task::Accepted { blocked_pitch: blocked }, &[])?;
    if crate::power::is_off(&t.id) {
        return Ok(true); // vừa tắt AI trong lúc soạn: để lại, bật lên nhắn sau
    }
    let who = callee(&conv, &profile);
    let given = reply_given(&conv, &profile);
    let replies: Vec<String> = thank_for_friend(drop_blocked_talk(polish(
        fit_replies(&out.reply_messages, a.max_chars.min(400), 2, "")
            .iter()
            .map(|r| fix_em_name(&fix_reply_name(&fix_address(r, who), &given), &given, who))
            .collect(),
        &msgs,
    )));
    if out.handoff_to_human || replies.is_empty() {
        let why = if out.handoff_reason.trim().is_empty() { "AI thấy không nên nhắn".to_string() } else { out.handoff_reason.trim().to_string() };
        finish(&t.id, &it.phone, SKIPPED, &why);
        log(&format!("Nhắn sau kết bạn [{}]: không nhắn \"{name}\" — {why}", t.name));
        return Ok(true);
    }
    let chk = cdp.eval_json(wjs(cdp.wa, CHECK_JS, crate::wa::CHECK_JS))?;
    if chk["open"].as_str().unwrap_or("") != name || chk["typing"] == json!(true) {
        return Ok(true); // bạn vừa chuyển hội thoại / đang gõ: thử lại sau
    }
    if cdp.eval_json(wjs(cdp.wa, FOCUS_JS, crate::wa::FOCUS_JS))?["ok"] != json!(true) {
        return Err("không đặt được con trỏ vào ô nhập tin".into());
    }
    let (sent, intr) = send_messages(cdp, t, &name, &replies, hwnd)?;
    if let Some(i) = intr {
        queue_pending(st, t, hwnd, &conv.id, &name, i.rest, vec![], i.partial, String::new(), false, None, "Nhắn sau kết bạn", i.fill_failed);
    } else if sent == 0 {
        return Ok(true);
    }
    let text = replies.join(" / ");
    finish(&t.id, &it.phone, SENT, &text.chars().take(300).collect::<String>());
    classify::on_sent(&t.id, &conv.id, &name, &replies.join("\n"), nurture::now());
    log(&format!("Nhắn sau kết bạn [{}]: đã nhắn \"{name}\": {}", t.name, text.chars().take(160).collect::<String>()));
    st.next_fu_at = Some(Instant::now() + Duration::from_secs(rnd(60, 150)));
    Ok(true)
}

/// Tài khoản báo tin: tới lượt thì mở hội thoại người nhận và gửi MỘT tin tổng hợp các khách vừa phản hồi.
fn report_step(cdp: &mut Cdp, t: &Target, st: &mut AccState, scan: &Scan, hwnd: isize) -> Result<bool, String> {
    let cfg = crate::report::cfg();
    if !cfg.enabled || t.id != cfg.from_acc || cfg.to_name.is_empty() {
        return Ok(false);
    }
    if st.next_report_at.map(|x| Instant::now() < x).unwrap_or(false) || scan.typing || (t.active && idle_secs() < 60) {
        return Ok(false);
    }
    if !crate::report::due() {
        return Ok(false);
    }
    let Some((text, n)) = crate::report::compose() else { return Ok(false) };
    st.next_report_at = Some(Instant::now() + Duration::from_secs(60));
    let to = cfg.to_name.clone();
    if scan.open.as_ref().map(|o| o.name != to).unwrap_or(true) {
        let v = match scan.items.iter().find(|c| (!cfg.to_uid.is_empty() && c.id == cfg.to_uid) || c.name == to) {
            Some(c) => open_conv(cdp, &c.id, &c.name)?,
            None => search_open(cdp, &cfg.to_uid, &to)?,
        };
        if v["ok"] != json!(true) {
            log(&format!("Báo phản hồi [{}]: không mở được hội thoại \"{to}\" ({}) — thử lại sau 1 phút", t.name, v["why"].as_str().unwrap_or("?")));
            return Ok(true);
        }
    }
    let chk = cdp.eval_json(wjs(cdp.wa, CHECK_JS, crate::wa::CHECK_JS))?;
    if chk["open"].as_str().unwrap_or("") != to || chk["typing"] == json!(true) {
        return Ok(true);
    }
    if cdp.eval_json(wjs(cdp.wa, FOCUS_JS, crate::wa::FOCUS_JS))?["ok"] != json!(true) {
        return Ok(true);
    }
    let (sent, intr) = send_messages(cdp, t, &to, &[text.clone()], hwnd)?;
    if let Some(i) = intr {
        queue_pending(st, t, hwnd, &cfg.to_uid, &to, i.rest, vec![], i.partial, String::new(), false, None, "Báo phản hồi", i.fill_failed);
        crate::report::take(n);
    } else if sent == 1 {
        crate::report::take(n);
        log(&format!("Báo phản hồi [{}]: đã báo {n} khách cho \"{to}\"", t.name));
        st.next_report_at = Some(Instant::now() + Duration::from_secs(20));
    } else {
        log(&format!("Báo phản hồi [{}]: chưa gửi được tin báo cho \"{to}\" — thử lại sau 1 phút", t.name));
    }
    Ok(true)
}

/// Báo khi khách đổi phân loại; khách không quan tâm thì dừng chăm khách.
fn announce_class(t: &Target, hwnd: isize, name: &str, c: Class, why: &str) {
    log(&format!("Phân loại khách [{}]: \"{name}\" -> {} ({why})", t.name, c.label()));
    match c {
        Class::Interested => push_event(hwnd, format!("{} · khách quan tâm", t.name), format!("{name}: {}", short(why, 140))),
        Class::NotInterested => {
            if nurture::is_active(&t.id, name) {
                nurture::update(&t.id, name, |x| x.stopped = "khách báo không quan tâm".into());
            }
            push_event(hwnd, format!("{} · khách không quan tâm", t.name), format!("{name}: {} — không nhắn chủ động nữa.", short(why, 120)))
        }
        Class::NoReply => {}
    }
}

#[derive(Deserialize)]
struct ClsWatch {
    ok: bool,
    #[serde(default)]
    why: String,
    #[serde(default)]
    previews: Vec<classify::Preview>,
    #[serde(default)]
    labels: HashMap<String, String>,
    #[serde(default)]
    tagged: Vec<ClsTagged>,
}

#[derive(Deserialize)]
struct ClsTagged {
    id: String,
    tag: String,
}

/// Phân loại khách (classify.rs): đọc tin cuối của các khách đã nhắn chủ động trong bộ nhớ Zalo Web,
/// xếp loại tin trả lời mới, theo thẻ bạn tự đổi trên Zalo, rồi gắn thẻ phân loại.
fn classify_step(cdp: &mut Cdp, t: &Target, a: &AccountAi, conn: &Connection, st: &mut AccState, hwnd: isize) -> Result<(), String> {
    if st.next_cls_at.map(|x| Instant::now() < x).unwrap_or(false) {
        return Ok(());
    }
    st.next_cls_at = Some(Instant::now() + Duration::from_secs(15));
    let book = classify::load(&t.id);
    let ids: Vec<String> = book.entries.iter().map(|e| e.user_id.clone()).collect();
    let w: ClsWatch = serde_json::from_value(cdp.eval_json(&classify::watch_js(&ids))?).map_err(|e| e.to_string())?;
    if !w.ok {
        st.next_cls_at = Some(Instant::now() + Duration::from_secs(300));
        return Err(w.why);
    }
    let now_s = memory::now_str();

    // 1) thẻ bạn tự đổi / tự gắn trên Zalo: theo bạn, không tự đổi nữa
    classify::update(&t.id, |b| {
        for e in b.entries.iter_mut() {
            let cur = w.labels.get(&e.user_id).cloned().unwrap_or_default();
            let cur_c = Class::from_tag(&cur);
            if !e.tag_note.is_empty() && cur.is_empty() {
                e.tag_note.clear(); // thẻ cũ (ví dụ "Môi giới") đã bỏ: gắn lại được
            }
            let changed = match e.tagged {
                Some(tg) => cur_c != Some(tg),
                None => cur_c.is_some() && cur_c != Some(e.class),
            };
            if changed {
                if let Some(c) = cur_c {
                    e.class = c;
                    e.reason = "bạn tự gắn thẻ trên Zalo".into();
                } else {
                    e.reason = format!("bạn đã đổi thẻ trên Zalo{}", if cur.is_empty() { String::new() } else { format!(" (\"{cur}\")") });
                }
                e.manual = true;
                e.at = now_s.clone();
                log(&format!("Phân loại khách [{}]: \"{}\" — {}, hệ thống không tự đổi nữa", t.name, e.name, e.reason));
            }
            e.tagged = cur_c;
        }
        for x in &w.tagged {
            if b.get(&x.id).is_none() {
                if let Some(c) = Class::from_tag(&x.tag) {
                    b.entries.push(classify::Entry {
                        user_id: x.id.clone(),
                        class: c,
                        reason: "bạn tự gắn thẻ trên Zalo".into(),
                        at: now_s.clone(),
                        manual: true,
                        tagged: Some(c),
                        ..Default::default()
                    });
                }
            }
        }
    });

    // 2) khách nhắn lại sau lần nhắn chủ động: xếp loại (mỗi lượt một khách, vì phải hỏi AI)
    let book = classify::load(&t.id);
    let fresh = w.previews.iter().find(|p| {
        !p.me
            && !classify::is_system(p.kind)
            && book
                .get(&p.id)
                .map(|e| !e.manual && e.last_out > 0 && p.time > e.last_in_ms && p.time / 1000 + 120 >= e.last_out)
                .unwrap_or(false)
    });
    if let Some(p) = fresh {
        let e = book.get(&p.id).cloned().unwrap_or_default();
        let (class, why) = classify::judge(conn, &e.last_out_text, &p.text);
        if crate::power::is_off(&t.id) {
            return Ok(()); // AI vừa bị tắt giữa chừng: xếp loại lại khi bật
        }
        if let Some(nc) = classify::set_class(&t.id, &p.id, &e.name, class, &why, p.time) {
            announce_class(t, hwnd, &e.name, nc, &why);
        }
    }

    // 3) gắn thẻ trên Zalo (tối đa 10 khách / lượt)
    if !a.classify_tags {
        return Ok(());
    }
    let jobs: Vec<(String, Class)> = classify::load(&t.id).tag_jobs().into_iter().take(10).collect();
    if jobs.is_empty() {
        return Ok(());
    }
    let v = cdp.eval_json(&classify::tag_js(&jobs))?;
    if v["ok"] != json!(true) {
        st.next_cls_at = Some(Instant::now() + Duration::from_secs(300));
        return Err(v["why"].as_str().unwrap_or("không gắn được thẻ").to_string());
    }
    let mut failed = String::new();
    let mut later = false;
    classify::update(&t.id, |b| {
        for r in v["res"].as_array().cloned().unwrap_or_default() {
            let id = r["id"].as_str().unwrap_or("");
            let Some(e) = b.entries.iter_mut().find(|e| e.user_id == id) else { continue };
            if r["ok"] == json!(true) {
                e.tagged = Some(e.class);
                e.tag_note.clear();
            } else if r["later"] == json!(true) {
                later = true;
            } else if let Some(keep) = r["keep"].as_str() {
                e.tag_note = format!("đang có thẻ \"{keep}\" — giữ nguyên");
            } else {
                let why = r["why"].as_str().unwrap_or("?").to_string();
                if why.contains("đủ") {
                    e.tag_note = why.clone();
                }
                failed = why;
            }
        }
    });
    let ok = v["res"].as_array().map(|a| a.iter().filter(|r| r["ok"] == json!(true)).count()).unwrap_or(0);
    if ok > 0 {
        log(&format!("Phân loại khách [{}]: đã gắn thẻ cho {ok} khách", t.name));
    }
    if later {
        log(&format!("Phân loại khách [{}]: đã tạo thẻ phân loại mới trên Zalo, gắn cho khách ở lượt sau", t.name));
        st.next_cls_at = Some(Instant::now() + Duration::from_secs(60));
    }
    if !failed.is_empty() {
        st.next_cls_at = Some(Instant::now() + Duration::from_secs(120));
        return Err(format!("gắn thẻ lỗi: {failed}"));
    }
    Ok(())
}

/// Gửi tin chủ động (broadcast.rs): mở hội thoại người kế tiếp, AI viết lại tin (giữ nguyên thông tin trọng tâm),
/// gửi chữ rồi ảnh. Trả về true nếu lượt này có làm gì (để không chạy thêm việc khác trong cùng vòng).
#[allow(clippy::too_many_arguments)]
fn broadcast_step(
    cdp: &mut Cdp,
    t: &Target,
    a: &AccountAi,
    conn: &Connection,
    st: &mut AccState,
    scan: &Scan,
    now: &Now,
    hwnd: isize,
) -> Result<bool, String> {
    let job = broadcast::load(&t.id);
    if !job.running {
        return Ok(false);
    }
    let Some(r) = job.recipients.iter().find(|r| r.status == broadcast::Status::Pending).cloned() else {
        let j = broadcast::update(&t.id, |j| j.running = false)?;
        let (ok, bad) = (j.count(broadcast::Status::Sent), j.count(broadcast::Status::Failed));
        log(&format!("Gửi tin chủ động [{}]: xong — đã gửi {ok} người, lỗi {bad}", t.name));
        push_event(hwnd, format!("{} · đã gửi xong tin chủ động", t.name), format!("Đã gửi {ok} người, lỗi {bad}."));
        return Ok(false);
    };
    let (f, to) = (hhmm(&job.hours_from), hhmm(&job.hours_to));
    let in_hours = if f <= to { now.minutes >= f && now.minutes < to } else { now.minutes >= f || now.minutes < to };
    let day = format!("{:04}-{:02}-{:02}", now.ymd.0, now.ymd.1, now.ymd.2);
    if !in_hours || (job.per_day > 0 && job.sent_today(&day) >= job.per_day) {
        return Ok(false);
    }
    if st.next_bc_at.map(|x| Instant::now() < x).unwrap_or(false) || (t.active && idle_secs() < 120) {
        return Ok(false);
    }
    if classify::is_not_interested(&t.id, &r.user_id) {
        let _ = broadcast::update(&t.id, |j| {
            if let Some(x) = j.recipients.iter_mut().find(|x| x.user_id == r.user_id) {
                x.status = broadcast::Status::Skipped;
                x.detail = "khách đã báo không quan tâm".into();
                x.at = memory::now_str();
            }
        });
        return Ok(true);
    }
    let mark = |status: broadcast::Status, detail: String, text: String| {
        let _ = broadcast::update(&t.id, |j| {
            if let Some(x) = j.recipients.iter_mut().find(|x| x.user_id == r.user_id) {
                x.status = status;
                x.detail = detail.clone();
                x.text = text.clone();
                x.at = memory::now_str();
            }
            if status == broadcast::Status::Sent {
                let n = j.sent_today(&day) + 1;
                j.today = (day.clone(), n);
            }
        });
    };

    // mở hội thoại (bạn bè chưa từng nhắn vẫn mở được qua ô tìm kiếm)
    let is_open = scan.open.as_ref().map(|o| o.name == r.name).unwrap_or(false);
    if !is_open {
        let v = match scan.items.iter().find(|c| !r.user_id.is_empty() && c.id == r.user_id) {
            Some(c) => open_conv(cdp, &c.id, &c.name)?,
            None => search_open(cdp, &r.user_id, &r.name)?,
        };
        if v["ok"] != json!(true) {
            let why = v["why"].as_str().unwrap_or("?").to_string();
            log(&format!("Gửi tin chủ động [{}]: không mở được \"{}\" ({why})", t.name, r.name));
            mark(broadcast::Status::Failed, format!("không mở được hội thoại ({why})"), String::new());
            st.next_bc_at = Some(Instant::now() + Duration::from_secs(20));
            return Ok(true);
        }
    }
    let chk = cdp.eval_json(wjs(cdp.wa, CHECK_JS, crate::wa::CHECK_JS))?;
    let open_name = chk["open"].as_str().unwrap_or("").to_string();
    if open_name != r.name {
        // không mở lại liên tục: đánh dấu lỗi, sang người kế tiếp
        mark(broadcast::Status::Failed, format!("mở ra \"{open_name}\" thay vì \"{}\"", r.name), String::new());
        st.next_bc_at = Some(Instant::now() + Duration::from_secs(20));
        return Ok(true);
    }
    if chk["typing"] == json!(true) {
        st.next_bc_at = Some(Instant::now() + Duration::from_secs(60)); // ô nhập đang có bản nháp: chờ
        return Ok(false);
    }

    let conv = Conv { id: r.user_id.clone(), name: r.name.clone(), group: false, unread: 0, preview: String::new(), oa: false };
    let profile = Profile {
        gender: match r.gender.as_str() {
            "nam" | "nữ" => Some(r.gender.clone()),
            _ => None,
        },
        birthday: (r.birth_year > 0).then(|| format!("01 tháng 01, {}", r.birth_year)),
        ..Default::default()
    };
    let who = callee(&conv, &profile);
    let me = a.address_style.split('-').next().map(|x| x.trim()).filter(|x| !x.is_empty()).unwrap_or("em").to_string();
    let variant = job.count(broadcast::Status::Sent) as u32;
    log(&format!("Gửi tin chủ động [{}]: đang soạn cho \"{}\"", t.name, r.name));
    let (msgs, note) = broadcast::compose(conn, &job, &r.name, who, &me, variant);
    let msgs: Vec<String> = msgs.iter().map(|m| fix_address(m, who)).filter(|m| !m.trim().is_empty()).collect();
    if crate::power::is_off(&t.id) {
        return Ok(true); // vừa tắt AI trong lúc soạn: người này vẫn chờ, bật lên gửi sau
    }

    // trong lúc AI viết, bạn có thể đã tạm dừng / sửa đợt gửi hoặc mở hội thoại khác
    let fresh = broadcast::load(&t.id);
    if !fresh.running || !fresh.recipients.iter().any(|x| x.user_id == r.user_id && x.status == broadcast::Status::Pending) {
        return Ok(true);
    }
    let chk = cdp.eval_json(wjs(cdp.wa, CHECK_JS, crate::wa::CHECK_JS))?;
    if chk["open"].as_str().unwrap_or("") != r.name || chk["typing"] == json!(true) {
        log(&format!("Gửi tin chủ động [{}]: \"{}\" thay đổi trong lúc AI viết, để lượt sau", t.name, r.name));
        return Ok(true);
    }
    if cdp.eval_json(wjs(cdp.wa, FOCUS_JS, crate::wa::FOCUS_JS))?["ok"] != json!(true) {
        return Err("không đặt được con trỏ vào ô nhập tin".into());
    }
    let files: Vec<String> = fresh.images.iter().filter(|p| std::path::Path::new(p).is_file()).cloned().collect();
    let (sent, intr) = send_messages(cdp, t, &r.name, &msgs, hwnd)?;
    if let Some(i) = intr {
        queue_pending(st, t, hwnd, &r.user_id, &r.name, i.rest, files, i.partial, String::new(), true, None, "Gửi tin chủ động", i.fill_failed);
        mark(broadcast::Status::Sent, "đang chờ gửi nốt (bạn chuyển hội thoại giữa chừng)".into(), msgs.join("\n"));
        st.next_bc_at = Some(Instant::now() + Duration::from_secs(rnd(fresh.delay_min.max(1) as u64 * 60, fresh.delay_max.max(fresh.delay_min).max(1) as u64 * 60)));
        return Ok(true);
    }
    if sent == 0 {
        mark(broadcast::Status::Failed, "không gửi được tin".into(), String::new());
        st.next_bc_at = Some(Instant::now() + Duration::from_secs(60));
        return Ok(true);
    }
    let mut detail = note;
    if !files.is_empty() {
        std::thread::sleep(Duration::from_millis(rnd(1500, 3500)));
        match send_files(cdp, t, &r.name, &files) {
            Ok(n) => detail.push_str(&format!(" + {n} ảnh")),
            Err(e) => detail.push_str(&format!("; ảnh lỗi: {e}")),
        }
    }
    mark(broadcast::Status::Sent, detail.clone(), msgs.join("\n"));
    classify::on_sent(&t.id, &r.user_id, &r.name, &msgs.join("\n"), nurture::now());
    st.day_count += 1;
    let (lo, hi) = (fresh.delay_min.max(1) as u64 * 60, fresh.delay_max.max(fresh.delay_min).max(1) as u64 * 60);
    st.next_bc_at = Some(Instant::now() + Duration::from_secs(rnd(lo, hi)));
    log(&format!("Gửi tin chủ động [{}]: đã gửi \"{}\" ({sent} tin; {detail})", t.name, r.name));
    Ok(true)
}

/// Chăm khách: chọn một khách đến lượt, mở hội thoại, nhờ AI viết tin hỏi thăm và gửi như người thật.
#[allow(clippy::too_many_arguments)]
fn nurture_step(
    cdp: &mut Cdp,
    t: &Target,
    a: &AccountAi,
    conn: &Connection,
    st: &mut AccState,
    scan: &Scan,
    now: &Now,
    hwnd: isize,
) -> Result<(), String> {
    let nowu = nurture::now();
    // khách không phản hồi sau hết các lượt nhắn lại -> dừng, báo bạn
    for c in nurture::list(&t.id).into_iter().filter(|c| c.active() && nurture::next_due(c, a).is_none()) {
        let why = format!("khách chưa trả lời sau {} lần nhắn", c.unanswered);
        nurture::update(&t.id, &c.name, |x| x.stopped = why.clone());
        log(&format!("Chăm khách [{}]: dừng \"{}\" — {why}", t.name, c.name));
        push_event(hwnd, format!("{} · dừng chăm khách", t.name), format!("{}: {why}.", c.name));
    }
    if a.nurture_max_per_day > 0 && st.touch_count >= a.nurture_max_per_day {
        return Ok(());
    }
    if st.next_touch_at.map(|x| Instant::now() < x).unwrap_or(false) {
        return Ok(());
    }
    let Some(n) = nurture::list(&t.id)
        .into_iter()
        .filter(|c| c.active() && !is_ai_off(a, &c.name) && !is_paused(st, &c.name) && !classify::is_not_interested(&t.id, &c.conv_id))
        .filter_map(|c| nurture::next_due(&c, a).filter(|d| *d <= nowu).map(|d| (d, c)))
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| c)
    else {
        return Ok(());
    };

    // mở hội thoại (không giành màn hình khi bạn đang dùng tài khoản này)
    let is_open = scan.open.as_ref().map(|o| o.name == n.name).unwrap_or(false);
    if !is_open {
        if t.active && idle_secs() < 120 {
            return Ok(());
        }
        let in_list = scan.items.iter().find(|c| c.name == n.name && !c.id.is_empty()).map(|c| c.id.clone());
        let r = match &in_list {
            Some(id) => open_conv(cdp, id, &n.name)?,
            None => search_open(cdp, &n.conv_id, &n.name)?,
        };
        if r["ok"] != json!(true) {
            let k = n.name.to_lowercase();
            let fails = st.open_fail.entry(k.clone()).or_default();
            *fails += 1;
            log(&format!("Chăm khách [{}]: không mở được \"{}\" ({})", t.name, n.name, r["why"].as_str().unwrap_or("?")));
            if *fails >= 3 {
                st.open_fail.remove(&k);
                nurture::update(&t.id, &n.name, |x| x.stopped = "không tìm thấy hội thoại (khách đổi tên?)".into());
                push_event(hwnd, format!("{} · dừng chăm khách", t.name), format!("{}: không tìm thấy hội thoại.", n.name));
            }
            st.next_touch_at = Some(Instant::now() + Duration::from_secs(600));
            return Ok(());
        }
        st.open_fail.remove(&n.name.to_lowercase());
    }
    let conv_id = scan
        .items
        .iter()
        .find(|c| c.name == n.name && !c.id.is_empty())
        .map(|c| c.id.clone())
        .or_else(|| (!n.conv_id.is_empty()).then(|| n.conv_id.clone()))
        .unwrap_or_else(|| format!("open:{}", n.name));
    let conv = Conv { id: conv_id, name: n.name.clone(), group: false, unread: 0, preview: String::new(), oa: false };

    let ctx = a.context_messages.clamp(1, 100) + 5;
    let msgs: Vec<Msg> = serde_json::from_value(cdp.eval_json(&read_for(cdp.wa, ctx))?).map_err(|e| e.to_string())?;
    let last = msgs.last().cloned();
    if let Some(l) = &last {
        // khách đã nhắn mà chưa ai trả lời -> trả lời trước
        if !l.me && st.handled.get(&conv.id) != Some(&l.frame) {
            return handle(cdp, t, a, conn, st, &conv, now, true, hwnd, true);
        }
        // sau lần AI nhắn trước, đã có người nhắn thêm (bạn tự nhắn / khách) -> tính lại từ bây giờ
        // (so theo thời điểm gửi trong frame id; tin của chính lượt chăm trước có thời điểm ≈ last_touch)
        let newer = match nurture::frame_time(&l.frame) {
            Some(ft) => ft > n.last_touch + 60,
            None => l.frame != n.last_frame,
        };
        if n.last_touch > 0 && !l.frame.is_empty() && newer {
            let at = nurture::frame_time(&l.frame).unwrap_or(nowu);
            let frame = l.frame.clone();
            nurture::update(&t.id, &n.name, |x| {
                x.unanswered = 0;
                x.last_activity = at.max(x.last_touch);
                x.last_frame = frame;
            });
            log(&format!("Chăm khách [{}]: \"{}\" đã có trao đổi mới, dời lượt hỏi thăm", t.name, n.name));
            return Ok(());
        }
        // hội thoại vừa có tin trong 20 giờ qua (ai nhắn cũng vậy): chưa cần hỏi thăm, để tới lượt sau
        if let Some(ft) = nurture::frame_time(&l.frame) {
            if nowu.saturating_sub(ft) < 20 * 3600 {
                let frame = l.frame.clone();
                nurture::update(&t.id, &n.name, |x| {
                    x.last_activity = x.last_activity.max(ft);
                    if x.last_touch == 0 {
                        x.last_touch = ft;
                    }
                    x.unanswered = 0;
                    x.last_frame = frame;
                });
                log(&format!("Chăm khách [{}]: \"{}\" vừa có trao đổi gần đây, để hỏi thăm sau", t.name, n.name));
                return Ok(());
            }
        }
    }
    let since = last
        .as_ref()
        .and_then(|l| nurture::frame_time(&l.frame))
        .map(|x| nurture::ago(nowu.saturating_sub(x)))
        .unwrap_or_else(|| "không rõ".into());

    let mut profile = memory::load(&t.id, &conv.id);
    if profile.outreach_opt_out {
        stop_nurture(t, &conv);
        return Ok(());
    }
    if profile.conversation.is_empty() {
        profile.conversation = conv.name.clone();
    }
    read_zalo_profile(cdp, t, &conv, &mut profile);
    log(&format!("Chăm khách [{}]: đang viết tin hỏi thăm \"{}\" (lần {})", t.name, n.name, n.touches + 1));
    // lượt cuối: khách đã im qua hết các mốc nhắn lại (sau lượt này sẽ tự dừng)
    let last_try = n.unanswered > 0 && n.unanswered as usize >= a.nurture_followups.len();
    let own = for_customer(a, t, &conv.name);
    let a: &AccountAi = own.as_ref().unwrap_or(a);
    let topic = a.nurture_topic(n.touches + 1);
    let offer = nurture_offer(a, &profile, st, topic.as_deref(), &msgs);
    let task = Task::Nurture { nth: n.touches + 1, unanswered: n.unanswered, since, last: last_try, topic };
    let out = generate(conn, a, t, &conv, &msgs, &profile, &task, &offer)?;
    if crate::power::is_off(&t.id) {
        return Ok(()); // vừa tắt AI trong lúc soạn: để lượt sau khi bật lại
    }
    if out.parsed {
        memory::merge(&mut profile, &out.name, &out.needs, &out.budget, &out.timeline, &out.key_notes, &out.lead_intent);
        memory::save(&t.id, &conv.id, &profile);
    }
    let who = callee(&conv, &profile);
    let replies: Vec<String> =
        polish(fit_replies(&out.reply_messages, a.max_chars.min(450), 2, "").iter().map(|r| fix_address(r, who)).collect(), &msgs);
    let left_today = if a.images_per_day == 0 { u32::MAX } else { a.images_per_day.saturating_sub(st.img_count) };
    let picks = pick_images(&out.images, &offer, a.nurture_images, left_today);
    if out.handoff_to_human || replies.is_empty() {
        let why = if out.handoff_reason.trim().is_empty() { "AI thấy không nên nhắn tiếp".to_string() } else { out.handoff_reason.trim().to_string() };
        nurture::update(&t.id, &n.name, |x| x.stopped = why.clone());
        log(&format!("Chăm khách [{}]: dừng \"{}\" — {why}", t.name, n.name));
        push_event(hwnd, format!("{} · dừng chăm khách", t.name), format!("{}: {why}", n.name));
        return Ok(());
    }

    // trong lúc AI viết, bạn có thể đã tắt chăm khách / tắt AI ở hội thoại này
    let fresh = AiConfig::load().account(&t.id);
    if !nurture::is_active(&t.id, &n.name) || is_ai_off(&fresh, &n.name) {
        log(&format!("Chăm khách [{}]: \"{}\" vừa được tắt, bỏ tin", t.name, n.name));
        return Ok(());
    }
    let chk = cdp.eval_json(wjs(cdp.wa, CHECK_JS, crate::wa::CHECK_JS))?;
    if chk["open"].as_str().unwrap_or("") != n.name || chk["typing"] == json!(true) || chk["lastFrame"].as_str() != last.as_ref().map(|l| l.frame.as_str()) {
        log(&format!("Chăm khách [{}]: \"{}\" thay đổi trong lúc AI viết, để lượt sau", t.name, n.name));
        return Ok(());
    }
    if cdp.eval_json(wjs(cdp.wa, FOCUS_JS, crate::wa::FOCUS_JS))?["ok"] != json!(true) {
        return Err("không đặt được con trỏ vào ô nhập tin".into());
    }
    let (sent, intr) = send_messages(cdp, t, &n.name, &replies, hwnd)?;
    if let Some(i) = intr {
        let files: Vec<String> = picks.iter().filter_map(|id| crate::images::file_any(&a.projects(), id)).map(|f| f.to_string_lossy().to_string()).collect();
        let lf = last.as_ref().map(|l| l.frame.clone()).unwrap_or_default();
        queue_pending(st, t, hwnd, &conv.id, &n.name, i.rest, files, i.partial, lf, false, None, "Chăm khách", i.fill_failed);
        return Ok(());
    }
    if sent == 0 {
        return Ok(());
    }
    // ảnh gửi sau câu dẫn
    let mut img_sent = 0;
    if !picks.is_empty() {
        std::thread::sleep(Duration::from_millis(rnd(1500, 3500)));
        match send_images(cdp, t, &n.name, &a.projects(), &picks) {
            Ok(k) => {
                img_sent = k;
                st.img_count += k as u32;
                let mut p = memory::load(&t.id, &conv.id);
                for id in &picks {
                    if !p.sent_images.contains(id) {
                        p.sent_images.push(id.clone());
                    }
                }
                memory::save(&t.id, &conv.id, &p);
            }
            Err(e) => log(&format!("Chăm khách [{}]: gửi ảnh cho \"{}\" lỗi: {e}", t.name, n.name)),
        }
    }
    std::thread::sleep(Duration::from_millis(1500));
    let frame = cdp.eval_json(wjs(cdp.wa, CHECK_JS, crate::wa::CHECK_JS))?["lastFrame"].as_str().unwrap_or("").to_string();
    let now2 = nurture::now();
    nurture::update(&t.id, &n.name, |x| {
        x.touches += 1;
        x.unanswered += 1;
        x.last_touch = now2;
        x.last_activity = now2;
        x.last_frame = frame;
        if !conv.id.starts_with("open:") {
            x.conv_id = conv.id.clone();
        }
    });
    classify::on_sent(&t.id, &conv.id, &n.name, &replies.join("\n"), now2);
    st.touch_count += 1;
    st.day_count += 1;
    // giãn cách 3–8 phút trước khi nhắn khách khác (tránh nhắn dồn dập)
    st.next_touch_at = Some(Instant::now() + Duration::from_secs(rnd(180, 480)));
    let text = replies.join(" ");
    log(&format!(
        "Chăm khách [{}]: đã nhắn \"{}\" ({} tin{}; {} lượt chăm hôm nay)",
        t.name,
        n.name,
        sent,
        if img_sent > 0 { format!(" + {img_sent} ảnh") } else { String::new() },
        st.touch_count
    ));
    push_event(hwnd, format!("{} · đã chăm khách", t.name), format!("{}: {}", n.name, short(&text, 140)));
    Ok(())
}

/// Chọn các tin sẽ gửi theo tổng độ dài cho phép: tin không đủ chỗ thì bỏ hẳn (không cắt giữa câu);
/// riêng tin đầu quá dài thì cắt ở ranh giới từ. Thêm chữ ký vào tin cuối.
fn fit_replies(raw: &[String], max_chars: u32, max_msgs: usize, signature: &str) -> Vec<String> {
    let mut budget = max_chars.max(50) as usize;
    let mut replies: Vec<String> = vec![];
    for m in raw.iter().map(|m| clean(m)).filter(|m| !m.is_empty()).take(max_msgs) {
        let len = m.chars().count();
        if len <= budget {
            budget -= len;
            replies.push(m);
        } else if replies.is_empty() {
            let cut: String = m.chars().take(budget.saturating_sub(1)).collect();
            let cut = match cut.rfind(' ') {
                Some(i) if i > cut.len() / 2 => cut[..i].to_string(),
                _ => cut,
            };
            replies.push(format!("{}…", cut.trim_end_matches([',', ';', ':', ' '])));
            break;
        } else {
            break;
        }
    }
    if !signature.trim().is_empty() {
        if let Some(last) = replies.last_mut() {
            last.push(' ');
            last.push_str(signature.trim());
        }
    }
    replies
}

/// Hội thoại đang mở, ô nhập có đang được focus không (tự focus lại nếu mất), chữ đang có trong ô nhập.
const INPUT_STATE_JS: &str = r#"(() => {
  const t = (e) => e ? (e.textContent || '').replace(/\s+/g, ' ').trim() : '';
  const i = document.querySelector('#richInput');
  if (i && document.activeElement !== i) i.focus();
  return JSON.stringify({ open: t(document.querySelector('#header .header-title')),
                          focused: !!i && document.activeElement === i,
                          text: i ? (i.innerText || '') : '' });
})()"#;

/// Số ký tự (bỏ khoảng trắng / xuống dòng) — để so chữ trong ô nhập với tin định gửi.
fn solid_len(s: &str) -> usize {
    s.chars().filter(|c| !c.is_whitespace()).count()
}

/// Chèn một đoạn chữ; "\n" thành Shift+Enter (xuống dòng, không gửi).
fn insert_lines(cdp: &mut Cdp, text: &str) -> Result<(), String> {
    for (j, seg) in text.split('\n').enumerate() {
        if j > 0 {
            cdp.shift_enter()?;
            // Zalo cần một nhịp để tạo dòng mới — gõ ngay thì mất ký tự đầu dòng / mất dòng trống
            std::thread::sleep(Duration::from_millis(150));
        }
        if !seg.is_empty() {
            cdp.insert_text(seg)?;
        }
    }
    Ok(())
}

/// Gõ chữ như người thật: từng cụm nhỏ, có nhịp — phía khách thấy "đang soạn tin…".
/// Trước MỖI cụm kiểm tra vẫn đúng hội thoại `conv_name` và con trỏ còn ở ô nhập: bạn bấm sang hội thoại /
/// tài khoản khác thì dừng ngay (không gõ nhầm chỗ) và trả về false để gửi nốt sau.
fn type_human(cdp: &mut Cdp, conv_name: &str, text: &str) -> Result<bool, String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return Ok(true);
    }
    let total = (chars.len() as u64 * rnd(35, 55)).clamp(800, 9000);
    let step = (chars.len() / 30).max(3); // tối đa ~30 lần gõ
    let pieces: Vec<String> = chars.chunks(step).map(|c| c.iter().collect()).collect();
    let pause = total / pieces.len() as u64;
    for p in &pieces {
        let v = cdp.eval_json(wjs(cdp.wa, INPUT_STATE_JS, crate::wa::INPUT_STATE_JS))?;
        if v["open"].as_str().unwrap_or("") != conv_name {
            return Ok(false);
        }
        if v["focused"] != json!(true) {
            return Err("không đặt được con trỏ vào ô nhập tin".into());
        }
        insert_lines(cdp, p)?;
        std::thread::sleep(Duration::from_millis(pause.saturating_sub(20) + rnd(0, 40)));
    }
    Ok(true)
}

/// Tin chưa gửi xong: bạn chuyển sang hội thoại / tài khoản khác giữa chừng, hoặc ô nhập không nhận đủ chữ.
pub(crate) struct Interrupted {
    /// các tin còn lại (kể cả tin đang gõ dở)
    pub rest: Vec<String>,
    /// trong ô nhập của hội thoại đó có thể còn phần AI gõ dở
    pub partial: bool,
    /// điền nhiều lần mà ô nhập vẫn thiếu chữ (không phải do bạn chuyển hội thoại) — thử lại sau, có giới hạn
    pub fill_failed: bool,
}

/// Số lần điền lại ngay khi ô nhập thiếu chữ (mỗi lần chờ lâu hơn).
const FILL_REFILLS: u64 = 3;

/// Chẩn đoán khi ô nhập không nhận đủ chữ: con trỏ đang ở đâu, có hộp thoại nào che, trang có focus không.
const FILL_DIAG_JS: &str = r#"(() => {
  const d = (e) => e ? (e.tagName.toLowerCase() + (e.id ? '#' + e.id : '') +
    (typeof e.className === 'string' && e.className.trim() ? '.' + e.className.trim().split(/\s+/).slice(0, 3).join('.') : '')) : '-';
  const i = document.querySelector('#richInput');
  const a = document.activeElement;
  const modal = [...document.querySelectorAll('.zl-modal__dialog, [role="dialog"], .zl-popover, .popover')]
    .filter(e => e.offsetParent).map(d).slice(0, 3);
  return JSON.stringify({ active: d(a), inInput: !!(i && a && i.contains(a)), pageFocus: document.hasFocus(),
    vis: document.visibilityState, inputs: document.querySelectorAll('#richInput').length, modal });
})()"#;

/// Gửi lần lượt các tin vào hội thoại `conv_name` đang mở (tin có thể nhiều dòng).
/// Trả về (số tin đã gửi, phần bị ngắt nếu bạn chuyển hội thoại giữa chừng).
fn send_messages(
    cdp: &mut Cdp,
    t: &Target,
    conv_name: &str,
    replies: &[String],
    hwnd: isize,
) -> Result<(usize, Option<Interrupted>), String> {
    let mut sent = 0usize;
    let cut = |i: usize, partial: bool| Some(Interrupted { rest: replies[i..].to_vec(), partial, fill_failed: false });
    for (i, msg) in replies.iter().enumerate() {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(rnd(700, 1800)));
            let v = cdp.eval_json(wjs(cdp.wa, CHECK_JS, crate::wa::CHECK_JS))?;
            if v["open"].as_str().unwrap_or("") != conv_name {
                log(&format!("Trợ lý AI [{}]: bạn vừa chuyển khỏi \"{conv_name}\" — giữ {} tin để gửi nốt", t.name, replies.len() - i));
                return Ok((sent, cut(i, false)));
            }
            if v["typing"] == json!(true) {
                log(&format!("Trợ lý AI [{}]: \"{}\" có người đang gõ, dừng gửi các tin còn lại", t.name, conv_name));
                break;
            }
        }
        if !type_human(cdp, conv_name, msg)? {
            log(&format!("Trợ lý AI [{}]: bạn vừa chuyển khỏi \"{conv_name}\" khi AI đang gõ — giữ tin để gửi nốt", t.name));
            return Ok((sent, cut(i, true)));
        }
        std::thread::sleep(Duration::from_millis(rnd(300, 700)));
        // đủ chữ chưa? (mất focus giữa chừng có thể làm rơi vài cụm) — thiếu thì xóa, điền lại một lần
        let v = cdp.eval_json(wjs(cdp.wa, INPUT_STATE_JS, crate::wa::INPUT_STATE_JS))?;
        if v["open"].as_str().unwrap_or("") != conv_name {
            return Ok((sent, cut(i, true)));
        }
        let want = solid_len(msg);
        let enough = |got: usize| got * 100 >= want * 90;
        let mut got = solid_len(v["text"].as_str().unwrap_or(""));
        if !enough(got) {
            log(&format!(
                "Trợ lý AI [{}]: chữ trong ô nhập \"{conv_name}\" thiếu so với tin AI soạn ({got}/{want} ký tự) — điền lại",
                t.name
            ));
            let mut last_text = v["text"].as_str().unwrap_or("").to_string();
            // điền lại vài lần, mỗi lần: đặt lại con trỏ (INPUT_STATE_JS tự focus), xóa sạch, chèn cả tin, chờ lâu dần
            for k in 1..=FILL_REFILLS {
                let s = cdp.eval_json(wjs(cdp.wa, INPUT_STATE_JS, crate::wa::INPUT_STATE_JS))?;
                if s["open"].as_str().unwrap_or("") != conv_name {
                    return Ok((sent, cut(i, true)));
                }
                if s["focused"] != json!(true) {
                    std::thread::sleep(Duration::from_millis(300 * k));
                    continue;
                }
                cdp.clear_focused()?;
                std::thread::sleep(Duration::from_millis(200));
                insert_lines(cdp, msg)?;
                std::thread::sleep(Duration::from_millis(400 * k));
                let s = cdp.eval_json(wjs(cdp.wa, INPUT_STATE_JS, crate::wa::INPUT_STATE_JS))?;
                if s["open"].as_str().unwrap_or("") != conv_name {
                    return Ok((sent, cut(i, true)));
                }
                last_text = s["text"].as_str().unwrap_or("").to_string();
                got = solid_len(&last_text);
                if enough(got) {
                    log(&format!("Trợ lý AI [{}]: điền lại lần {k} cho \"{conv_name}\" đã đủ chữ", t.name));
                    break;
                }
            }
            if !enough(got) {
                // ghi đủ thông tin để lần sau biết vì sao ô nhập không nhận chữ
                let diag = if cdp.wa {
                    String::from("(WhatsApp)")
                } else {
                    cdp.eval_json(FILL_DIAG_JS).map(|d| d.to_string()).unwrap_or_else(|e| format!("không chẩn đoán được: {e}"))
                };
                log(&format!(
                    "Trợ lý AI [{}]: không điền đủ tin cho \"{conv_name}\" sau {FILL_REFILLS} lần ({got}/{want} ký tự) — chẩn đoán: {diag} | tin AI: \"{}\" | ô nhập có: \"{}\"",
                    t.name,
                    short(msg, 300).replace('\n', " / "),
                    short(&last_text, 300).replace('\n', " / ")
                ));
                return Ok((sent, Some(Interrupted { rest: replies[i..].to_vec(), partial: true, fill_failed: true })));
            }
        }
        cdp.press_enter()?;
        std::thread::sleep(Duration::from_millis(1200));
        let v = cdp.eval_json(wjs(cdp.wa, CHECK_JS, crate::wa::CHECK_JS))?;
        if v["typing"] == json!(true) && v["open"].as_str().unwrap_or("") == conv_name {
            log(&format!("Trợ lý AI [{}]: gửi tới \"{}\" chưa thành công, để lại bản nháp", t.name, conv_name));
            push_event(hwnd, format!("{} · AI chưa gửi được", t.name), format!("{conv_name}: tin vẫn nằm trong ô nhập."));
            break;
        }
        sent += 1;
    }
    Ok((sent, None))
}

/// Tin AI đã soạn nhưng chưa gửi xong (bạn chuyển hội thoại / tài khoản giữa chừng) — gửi nốt khi rảnh tay.
#[derive(Clone)]
struct PendingSend {
    conv_id: String,
    conv_name: String,
    msgs: Vec<String>,
    files: Vec<String>,
    partial: bool,
    /// tin cuối của hội thoại lúc giữ lại: hội thoại có tin mới (khách nhắn / bạn tự trả lời) thì bỏ, AI xử lý theo luồng thường
    last_frame: String,
    /// true: chiến dịch / chủ động — vẫn gửi dù khách đã nhắn thêm
    keep_if_new: bool,
    /// chiến dịch: (số điện thoại) để ghi "Đã nhắn tin" khi gửi xong
    phone: Option<String>,
    label: String,
    since: Instant,
    tries: u32,
    warned: bool,
    /// số lượt gửi mà ô nhập không nhận đủ chữ — tới FILL_MAX_ROUNDS thì thôi, báo bạn gửi tay
    fill_fails: u32,
    /// chưa thử lại trước lúc này (sau lượt điền hỏng: chờ rồi mới thử)
    not_before: Option<Instant>,
}

const PENDING_MAX_AGE: Duration = Duration::from_secs(2 * 3600);
/// Tổng số lượt gửi (lượt đầu + gửi nốt) khi ô nhập cứ không nhận đủ chữ.
const FILL_MAX_ROUNDS: u32 = 3;
/// Chờ giữa hai lượt điền hỏng (nhân theo số lượt đã hỏng).
const FILL_RETRY_GAP: Duration = Duration::from_secs(30);
/// bạn đang xem tài khoản: chờ bạn ngừng thao tác chừng này rồi mới mở lại hội thoại để gửi nốt
const PENDING_IDLE_SECS: u64 = 20;

#[allow(clippy::too_many_arguments)]
fn queue_pending(
    st: &mut AccState,
    t: &Target,
    hwnd: isize,
    conv_id: &str,
    conv_name: &str,
    msgs: Vec<String>,
    files: Vec<String>,
    partial: bool,
    last_frame: String,
    keep_if_new: bool,
    phone: Option<String>,
    label: &str,
    fill_failed: bool,
) {
    if msgs.is_empty() && files.is_empty() {
        return;
    }
    let prev_fails = st.pending.iter().find(|p| p.conv_name == conv_name).map(|p| p.fill_fails).unwrap_or(0);
    let fill_fails = prev_fails + fill_failed as u32;
    st.pending.retain(|p| p.conv_name != conv_name);
    if fill_failed {
        push_event(
            hwnd,
            format!("{} · AI chưa điền được tin", t.name),
            format!(
                "{conv_name}: ô nhập Zalo không nhận đủ chữ. AI sẽ thử gửi lại sau khoảng {} giây (khi bạn ngừng thao tác {PENDING_IDLE_SECS} giây).",
                FILL_RETRY_GAP.as_secs() * fill_fails as u64
            ),
        );
    }
    st.pending.push(PendingSend {
        conv_id: conv_id.to_string(),
        conv_name: conv_name.to_string(),
        msgs,
        files,
        partial,
        last_frame,
        keep_if_new,
        phone,
        label: label.to_string(),
        since: Instant::now(),
        tries: 0,
        warned: false,
        fill_fails,
        not_before: if fill_fails > 0 { Some(Instant::now() + FILL_RETRY_GAP * fill_fails) } else { None },
    });
    if !fill_failed {
        push_event(
            hwnd,
            format!("{} · AI sẽ gửi nốt", t.name),
            format!(
                "{conv_name}: bạn chuyển hội thoại khi AI đang gửi. AI sẽ mở lại và gửi nốt khi bạn rời tài khoản này hoặc ngừng thao tác {PENDING_IDLE_SECS} giây."
            ),
        );
    }
}

/// Gửi nốt tin bị ngắt. Trả về true nếu lượt này đã thao tác trên trang.
fn deliver_pending(cdp: &mut Cdp, t: &Target, st: &mut AccState, scan: &Scan, hwnd: isize) -> Result<bool, String> {
    if st.pending.is_empty() {
        return Ok(false);
    }
    // quá hạn: báo để bạn tự gửi
    let old: Vec<PendingSend> = st.pending.iter().filter(|p| p.since.elapsed() > PENDING_MAX_AGE).cloned().collect();
    for p in old {
        st.pending.retain(|x| x.conv_name != p.conv_name);
        log(&format!("{} [{}]: bỏ tin chờ gửi nốt cho \"{}\" (quá 2 giờ)", p.label, t.name, p.conv_name));
        push_event(hwnd, format!("{} · AI không gửi nốt được", t.name), format!("{}: quá 2 giờ chưa gửi được, bạn gửi tay nhé.", p.conv_name));
    }
    // tin vừa điền hỏng thì chờ một lúc rồi mới thử lại
    let now = Instant::now();
    let Some(mut p) = st.pending.iter().find(|p| p.not_before.is_none_or(|nb| now >= nb)).cloned() else { return Ok(false) };
    if t.active && idle_secs() < PENDING_IDLE_SECS {
        return Ok(false); // bạn đang dùng tài khoản này
    }
    let open_name = scan.open.as_ref().map(|o| o.name.clone()).unwrap_or_default();
    if open_name != p.conv_name {
        if scan.typing {
            return Ok(false); // hội thoại đang mở có bản nháp của bạn: không chuyển đi
        }
        let v = match scan.items.iter().find(|c| (!p.conv_id.is_empty() && c.id == p.conv_id) || c.name == p.conv_name) {
            Some(c) => open_conv(cdp, &c.id, &c.name)?,
            None => search_open(cdp, &p.conv_id, &p.conv_name)?,
        };
        if v["ok"] != json!(true) {
            p.tries += 1;
            let why = v["why"].as_str().unwrap_or("?").to_string();
            if p.tries >= 3 {
                st.pending.retain(|x| x.conv_name != p.conv_name);
                log(&format!("{} [{}]: không mở lại được \"{}\" để gửi nốt ({why})", p.label, t.name, p.conv_name));
                push_event(hwnd, format!("{} · AI không gửi nốt được", t.name), format!("{}: không mở lại được hội thoại ({why}).", p.conv_name));
            } else if let Some(x) = st.pending.iter_mut().find(|x| x.conv_name == p.conv_name) {
                x.tries = p.tries;
            }
            return Ok(true);
        }
    }
    let chk = cdp.eval_json(wjs(cdp.wa, CHECK_JS, crate::wa::CHECK_JS))?;
    if chk["open"].as_str().unwrap_or("") != p.conv_name {
        return Ok(true);
    }
    let frame = chk["lastFrame"].as_str().unwrap_or("").to_string();
    if p.keep_if_new && chk["lastMe"] != json!(true) {
        let messages: Vec<Msg> = serde_json::from_value(cdp.eval_json(&read_for(cdp.wa, 1))?).map_err(|e| e.to_string())?;
        if messages.last().is_some_and(|m| !m.me && reasoning::asks_to_stop(&m.text)) {
            let conv = Conv { id: p.conv_id.clone(), name: p.conv_name.clone(), group: false, unread: 0, preview: String::new(), oa: false };
            record_outreach_opt_out(t, &conv, st, hwnd);
            return Ok(true);
        }
    }
    if !p.keep_if_new && !p.last_frame.is_empty() && frame != p.last_frame && chk["lastMe"] != json!(true) {
        st.pending.retain(|x| x.conv_name != p.conv_name);
        log(&format!("{} [{}]: \"{}\" đã có tin mới, bỏ tin chờ gửi nốt (AI trả lời theo tin mới)", p.label, t.name, p.conv_name));
        return Ok(true);
    }
    if chk["typing"] == json!(true) {
        if p.partial {
            // phần AI gõ dở còn trong ô nhập: xóa rồi gửi lại đầy đủ
            if cdp.eval_json(wjs(cdp.wa, FOCUS_JS, crate::wa::FOCUS_JS))?["ok"] == json!(true) {
                cdp.clear_focused()?;
                std::thread::sleep(Duration::from_millis(400));
            }
            if cdp.eval_json(wjs(cdp.wa, CHECK_JS, crate::wa::CHECK_JS))?["typing"] == json!(true) {
                return Ok(true);
            }
        } else {
            if !p.warned {
                if let Some(x) = st.pending.iter_mut().find(|x| x.conv_name == p.conv_name) {
                    x.warned = true;
                }
                push_event(hwnd, format!("{} · AI chờ gửi nốt", t.name), format!("{}: ô nhập đang có chữ của bạn, AI chờ.", p.conv_name));
            }
            return Ok(true);
        }
    }
    if cdp.eval_json(wjs(cdp.wa, FOCUS_JS, crate::wa::FOCUS_JS))?["ok"] != json!(true) {
        return Err("không đặt được con trỏ vào ô nhập tin".into());
    }
    let total = p.msgs.len();
    let (sent, intr) = send_messages(cdp, t, &p.conv_name, &p.msgs, hwnd)?;
    if let Some(i) = intr {
        let mut give_up: Option<(u32, Vec<String>)> = None;
        if let Some(x) = st.pending.iter_mut().find(|x| x.conv_name == p.conv_name) {
            x.msgs = i.rest;
            x.partial = i.partial;
            if i.fill_failed {
                x.fill_fails += 1;
                x.not_before = Some(Instant::now() + FILL_RETRY_GAP * x.fill_fails);
                if x.fill_fails >= FILL_MAX_ROUNDS {
                    give_up = Some((x.fill_fails, x.msgs.clone()));
                } else {
                    log(&format!(
                        "{} [{}]: ô nhập \"{}\" vẫn không nhận đủ chữ (lượt {}/{FILL_MAX_ROUNDS}), thử lại sau {} giây",
                        p.label,
                        t.name,
                        p.conv_name,
                        x.fill_fails,
                        FILL_RETRY_GAP.as_secs() * x.fill_fails as u64
                    ));
                }
            }
        }
        if let Some((n, msgs)) = give_up {
            st.pending.retain(|x| x.conv_name != p.conv_name);
            let text = msgs.join("\n");
            log(&format!(
                "{} [{}]: thôi gửi nốt cho \"{}\" — ô nhập không nhận đủ chữ sau {n} lượt. Tin chưa gửi: \"{}\"",
                p.label,
                t.name,
                p.conv_name,
                short(&text, 1500).replace('\n', " / ")
            ));
            push_event(
                hwnd,
                format!("{} · AI không gửi được, bạn gửi tay giúp", t.name),
                format!("{}: Zalo không nhận chữ AI điền ({n} lượt). Tin AI đã soạn:\n{}", p.conv_name, short(&text, 600)),
            );
        }
        return Ok(true);
    }
    st.pending.retain(|x| x.conv_name != p.conv_name);
    let mut imgs = 0;
    if sent == total && !p.files.is_empty() {
        std::thread::sleep(Duration::from_millis(rnd(1500, 3500)));
        match send_files(cdp, t, &p.conv_name, &p.files) {
            Ok(n) => imgs = n,
            Err(e) => log(&format!("{} [{}]: gửi nốt ảnh cho \"{}\" lỗi: {e}", p.label, t.name, p.conv_name)),
        }
    }
    if let Some(phone) = &p.phone {
        if sent == total {
            crate::campaign::set_stage(&t.id, phone, crate::contacts::Stage::Messaged, &format!("đã gửi nốt tin{}", if imgs > 0 { format!(" + {imgs} ảnh") } else { String::new() }));
        }
    }
    log(&format!(
        "{} [{}]: đã gửi nốt cho \"{}\" ({sent}/{total} tin{})",
        p.label,
        t.name,
        p.conv_name,
        if imgs > 0 { format!(" + {imgs} ảnh") } else { String::new() }
    ));
    Ok(true)
}

// ---------------- gửi ảnh ----------------

/// Toạ độ nút "Gửi hình ảnh" (chỉ hợp lệ khi đúng nút nằm trên cùng tại điểm đó — không bấm nhầm thứ khác).
const PHOTO_BTN_JS: &str = r#"(() => {
  const b = document.querySelector('[data-translate-title="STR_SEND_PHOTO"]');
  if (!b) return JSON.stringify({ ok: false, why: 'không thấy nút gửi ảnh' });
  b.scrollIntoView({ block: 'nearest' });
  const r = b.getBoundingClientRect();
  const x = r.x + r.width / 2, y = r.y + r.height / 2;
  const hit = document.elementFromPoint(x, y);
  return JSON.stringify({ ok: r.width > 0 && !!hit && b.contains(hit), x, y, why: 'nút gửi ảnh đang bị che hoặc ẩn' });
})()"#;

/// Tin cuối của hội thoại đang mở có phải ảnh của mình không.
const IMG_CHECK_JS: &str = r#"(() => {
  const t = (e) => e ? (e.textContent || '').replace(/\s+/g, ' ').trim() : '';
  const items = [...document.querySelectorAll('#messageView .chat-item')];
  const last = items[items.length - 1];
  return JSON.stringify({ open: t(document.querySelector('#header .header-title')),
                          lastMe: last ? last.classList.contains('me') : false,
                          lastFrame: last ? ((last.querySelector('[id^="message-frame_"]') || {}).id || '') : '',
                          img: !!(last && last.querySelector('.img-msg-v2, .chatImageMessage--audit, .album, .card--group-photo')),
                          done: /Đã gửi|Đã nhận|Đã xem/.test(t(last && last.querySelector('.bubble-message-status'))) });
})()"#;

/// Ảnh AI được phép chọn trong lượt này: có Kho ảnh, chat 1-1, chưa gửi cho khách này, còn hạn mức trong ngày.
fn image_offer(a: &AccountAi, c: &Conv, msgs: &[Msg], profile: &Profile, st: &AccState, mode: Mode) -> Vec<crate::images::ImageItem> {
    let projects = a.projects();
    if !a.send_images || c.group || projects.is_empty() || mode == Mode::Off || a.images_per_turn == 0 {
        return vec![];
    }
    if a.images_per_day > 0 && st.img_count >= a.images_per_day {
        return vec![];
    }
    let fresh = crate::images::usable_many(&projects).into_iter().filter(|i| !profile.sent_images.contains(&i.id)).collect();
    crate::images::rank(fresh, &recent_customer_text(msgs), 40)
}

/// Ảnh được phép gửi kèm lượt chủ động: chưa gửi cho khách này, xếp theo chủ đề lượt + nhu cầu khách.
fn nurture_offer(a: &AccountAi, profile: &Profile, st: &AccState, topic: Option<&str>, msgs: &[Msg]) -> Vec<crate::images::ImageItem> {
    let projects = a.projects();
    if a.nurture_images == 0 || projects.is_empty() || (a.images_per_day > 0 && st.img_count >= a.images_per_day) {
        return vec![];
    }
    let query = [
        topic.unwrap_or_default().to_string(),
        profile.needs.clone().unwrap_or_default(),
        profile.key_notes.join(". "),
        recent_customer_text(msgs),
    ]
    .join("\n");
    let fresh = crate::images::usable_many(&projects).into_iter().filter(|i| !profile.sent_images.contains(&i.id)).collect();
    crate::images::rank(fresh, &query, 40)
}

/// Vài tin gần nhất của khách (để chọn ảnh liên quan khi kho có nhiều ảnh).
fn recent_customer_text(msgs: &[Msg]) -> String {
    let mut v: Vec<&str> = msgs.iter().rev().filter(|m| !m.me).take(3).map(|m| m.text.as_str()).collect();
    v.reverse();
    v.join("\n")
}

/// Các tin mới của khách (sau tin cuối của mình) có xin ảnh / hình không.
fn asks_image(msgs: &[Msg]) -> bool {
    msgs.iter().rev().take_while(|m| !m.me).any(|m| {
        let t = own_text(&m.text).to_lowercase();
        // không dò "anh" không dấu: trùng với "anh" (xưng hô)
        t.contains("ảnh") || t.contains("hình") || t.contains("hinh")
    })
}

/// Tin có hỏi về cọc / chuyển khoản / thanh toán không.
/// Khách hỏi giá / tầm tiền / so sánh sản phẩm.
fn asks_price(text: &str) -> bool {
    let l = format!(" {} ", text.to_lowercase());
    ["giá", "bao nhiêu", "bn ", "nhiêu tiền", "tầm tiền", "rẻ nhất", "tỷ", "tỉ", "triệu", "ngân sách", "tài chính", "vay"]
        .iter()
        .any(|k| l.contains(k))
}

/// Các dự án (trong `ids`) được nhắc tên / khu vực trong câu ("Cần Giờ", "Global City", "Sài Gòn Park"…).
fn named_projects(text: &str, ids: &[String]) -> Vec<String> {
    let found: Vec<(String, String)> =
        crate::database_du_an::project_names().into_iter().filter(|(id, _)| ids.contains(id)).collect();
    let list: Vec<ProjectText> = found
        .iter()
        .map(|(_, n)| {
            let (pairs, singles) = project_keys(n);
            ProjectText { pairs, singles, name: n.clone(), text: String::new() }
        })
        .collect();
    projects_in(text, &list).into_iter().map(|i| found[i].0.clone()).collect()
}

fn asks_payment(text: &str) -> bool {
    let l = format!("{} ", text.to_lowercase());
    ["cọc", "chuyển khoản", "ck ", "stk", "số tài khoản", "thanh toán", "giữ chỗ", "đặt chỗ", "booking"].iter().any(|k| l.contains(k))
}

/// Nguyên văn các chunk thuộc tài liệu có tiêu đề chứa "cọc" (vd "Thông tin đặt cọc") của các dự án.
fn deposit_info(projects: &[String]) -> String {
    let mut out = vec![];
    for pid in projects {
        let Some(p) = crate::database_du_an::store::load_meta(pid) else { continue };
        for d in p.documents.iter().filter(|d| d.title.to_lowercase().contains("cọc")) {
            // tên mục cũng là nội dung (dòng VIẾT HOA như "SỐ TÀI KHOẢN NHẬN CỌC: …" bị coi là tiêu đề)
            let text: Vec<String> = p
                .chunks
                .iter()
                .filter(|c| c.doc_id == d.id)
                .map(|c| if c.section.trim().is_empty() { c.text.clone() } else { format!("{}\n{}", c.section.trim(), c.text) })
                .collect();
            if !text.is_empty() {
                out.push(format!("[{} — {}]\n{}", p.name, d.title, text.join("\n")));
            }
        }
    }
    out.join("\n\n")
}

/// Thêm hội thoại vào "Hội thoại tắt AI" của tài khoản. Trả về true nếu vừa thêm.
fn mark_private(acc: &str, conv_name: &str) -> bool {
    let mut cfg = AiConfig::load();
    let Some(a) = cfg.accounts.get_mut(acc) else { return false };
    let key = conv_name.trim().to_lowercase();
    if a.ignore_chats.iter().any(|x| x.trim().to_lowercase() == key) {
        return false;
    }
    a.ignore_chats.push(conv_name.trim().to_string());
    cfg.save();
    true
}

/// Mã căn kiểu "AS48-40", "TL12A-149", "ĐLCV2-22" xuất hiện trong văn bản (viết hoa, giữ thứ tự, không trùng).
fn unit_codes(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for raw in text.split(|c: char| !(c.is_alphanumeric() || c == '-')) {
        let w = raw.trim_matches('-').to_uppercase();
        let Some((head, tail)) = w.split_once('-') else { continue };
        let letters = head.chars().take_while(|c| c.is_alphabetic()).count();
        let ok = (1..=6).contains(&letters)
            && head.chars().skip(letters).any(|c| c.is_ascii_digit())
            && head.chars().skip(letters).all(|c| c.is_ascii_alphanumeric())
            && !tail.is_empty()
            && tail.chars().all(|c| c.is_ascii_alphanumeric())
            && tail.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false);
        if ok && !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

/// Ảnh chỉ căn đúng mã căn được nhắc trong câu trả lời (mô tả ảnh có "căn <mã>") — dùng khi người hỏi xin ảnh.
fn code_images(projects: &[String], replies: &[String], max: usize) -> Vec<String> {
    let codes = unit_codes(&replies.join("\n"));
    if codes.is_empty() || max == 0 {
        return vec![];
    }
    let items = crate::images::usable_many(projects);
    let mut out = vec![];
    for code in codes {
        let needle = format!("căn {}", code.to_lowercase());
        if let Some(i) = items.iter().find(|i| {
            let cap = i.caption.to_lowercase();
            cap.find(&needle).map(|p| !cap[p + needle.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '-')).unwrap_or(false)
        }) {
            out.push(i.id.clone());
        }
        if out.len() >= max {
            break;
        }
    }
    out
}

/// Lọc lựa chọn của AI: chỉ id có trong danh sách được phép, không trùng, không quá hạn mức.
fn pick_images(chosen: &[String], offer: &[crate::images::ImageItem], per_turn: u32, left_today: u32) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for id in chosen {
        let id = id.trim();
        if offer.iter().any(|i| i.id == id) && !out.iter().any(|x| x == id) {
            out.push(id.to_string());
        }
    }
    out.truncate(per_turn.min(left_today).min(5) as usize);
    out
}

/// Gửi ảnh vào hội thoại đang mở qua nút "Gửi hình ảnh" của Zalo (Zalo gửi ngay khi chọn file).
/// Trả về số ảnh đã gửi.
fn send_images(cdp: &mut Cdp, t: &Target, conv_name: &str, project_ids: &[String], ids: &[String]) -> Result<usize, String> {
    let files: Vec<String> = ids
        .iter()
        .filter_map(|id| crate::images::file_any(project_ids, id))
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    send_files(cdp, t, conv_name, &files)
}

fn send_files(cdp: &mut Cdp, t: &Target, conv_name: &str, files: &[String]) -> Result<usize, String> {
    if files.is_empty() {
        return Ok(0);
    }
    if cdp.wa {
        return crate::wa::send_files(cdp, &t.name, conv_name, files);
    }
    let before = cdp.eval_json(wjs(cdp.wa, IMG_CHECK_JS, crate::wa::IMG_CHECK_JS))?;
    if before["open"].as_str().unwrap_or("") != conv_name {
        return Err("hội thoại đã đổi trước khi gửi ảnh".into());
    }
    let btn = cdp.eval_json(PHOTO_BTN_JS)?;
    if btn["ok"] != json!(true) {
        return Err(btn["why"].as_str().unwrap_or("không bấm được nút gửi ảnh").to_string());
    }
    let (x, y) = (btn["x"].as_f64().unwrap_or(0.0), btn["y"].as_f64().unwrap_or(0.0));
    cdp.choose_files(x, y, files)?;
    // Zalo hiện ngay ảnh đang tải lên (tin cuối là ảnh của mình, khác tin cuối lúc trước), rồi báo "Đã gửi"
    let start = Instant::now();
    let mut shown = false;
    while start.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(1000));
        let v = cdp.eval_json(wjs(cdp.wa, IMG_CHECK_JS, crate::wa::IMG_CHECK_JS))?;
        let is_new = v["lastMe"] == json!(true) && v["img"] == json!(true) && v["lastFrame"] != before["lastFrame"];
        shown |= is_new;
        if is_new && v["done"] == json!(true) {
            log(&format!("Trợ lý AI [{}]: đã gửi {} ảnh cho \"{}\" ({} giây)", t.name, files.len(), conv_name, start.elapsed().as_secs()));
            return Ok(files.len());
        }
    }
    if shown {
        log(&format!("Trợ lý AI [{}]: ảnh cho \"{conv_name}\" đã hiện nhưng chưa thấy báo \"Đã gửi\" sau 60 giây", t.name));
        return Ok(files.len());
    }
    Err("đã chọn ảnh nhưng chưa thấy ảnh hiện trong hội thoại sau 60 giây".into())
}

fn stop_nurture(t: &Target, c: &Conv) {
    nurture::update(&t.id, &c.name, |x| {
        if x.conv_id.is_empty() || x.conv_id == c.id {
            x.stopped = "khách yêu cầu dừng liên hệ".into();
        }
    });
}

fn record_outreach_opt_out(t: &Target, c: &Conv, st: &mut AccState, hwnd: isize) {
    let mut profile = memory::load(&t.id, &c.id);
    let first = !profile.outreach_opt_out;
    profile.outreach_opt_out = true;
    memory::save(&t.id, &c.id, &profile);
    stop_nurture(t, c);
    st.pending.retain(|p| p.conv_id != c.id);
    if first {
        push_event(hwnd, format!("{} · dừng chăm khách", t.name), format!("{}: khách yêu cầu dừng liên hệ.", c.name));
    }
}

#[allow(clippy::too_many_arguments)]
/// Khách chiến dịch: trợ lý dùng đúng dự án chiến dịch đã chào khách (tài khoản chạy nhiều dự án theo từng lô).
/// None = không phải khách chiến dịch / chưa rõ dự án / trùng cấu hình trợ lý.
fn for_customer(a: &AccountAi, t: &Target, conv_name: &str) -> Option<AccountAi> {
    let phone = crate::report::trailing_phone(conv_name)?;
    let p = crate::campaign::pitched_project(&t.id, &phone)?;
    if a.project_ids.len() == 1 && a.project_ids[0] == p {
        return None;
    }
    let mut a2 = a.clone();
    a2.project_ids = vec![p.clone()];
    a2.project_id = p;
    Some(a2)
}

fn handle(
    cdp: &mut Cdp,
    t: &Target,
    a: &AccountAi,
    conn: &Connection,
    st: &mut AccState,
    c: &Conv,
    now: &Now,
    sched_ok: bool,
    hwnd: isize,
    already_open: bool,
) -> Result<(), String> {
    // khách chiến dịch: trả lời theo đúng dự án đã chào khách
    let own = for_customer(a, t, &c.name);
    let a: &AccountAi = own.as_ref().unwrap_or(a);
    st.first_seen.remove(&c.id);
    if !already_open {
        let r = open_conv(cdp, &c.id, &c.name)?;
        if r["ok"] != json!(true) {
            return Err(format!("không mở được hội thoại \"{}\": {}", c.name, r["why"].as_str().unwrap_or("?")));
        }
    }
    let n = a.context_messages.clamp(1, 100) + 5;
    let msgs: Vec<Msg> = serde_json::from_value(cdp.eval_json(&read_for(cdp.wa, n))?).map_err(|e| e.to_string())?;
    let Some(last) = msgs.last().cloned() else { return Ok(()) };
    if last.me {
        log(&format!("Trợ lý AI [{}]: \"{}\" — bạn đã trả lời, bỏ qua", t.name, c.name));
        return Ok(());
    }
    if !last.frame.is_empty() && st.handled.get(&c.id) == Some(&last.frame) {
        return Ok(());
    }
    st.handled.insert(c.id.clone(), last.frame.clone());
    // thông báo hệ thống của Zalo (khách chặn tin người lạ…): không phải khách nhắn — không trả lời, báo bạn một lần
    if is_zalo_notice(&last.text) {
        if st.notice_told.insert(c.id.clone()) {
            log(&format!("Trợ lý AI [{}]: \"{}\" chặn tin nhắn từ người lạ — tin không tới được, AI ngừng nhắn", t.name, c.name));
            push_event(
                hwnd,
                format!("{} · khách chặn tin người lạ", t.name),
                format!("{}: Zalo báo người này chặn tin nhắn từ người lạ. AI ngừng nhắn; khi khách đồng ý kết bạn thì nhắn được.", c.name),
            );
        }
        return Ok(());
    }
    let msgs: Vec<Msg> = msgs.into_iter().filter(|m| m.me || !is_zalo_notice(&m.text)).collect();
    if !c.group && reasoning::asks_to_stop(&last.text) {
        record_outreach_opt_out(t, c, st, hwnd);
        return Ok(());
    }
    // khách đang chăm: AI lo trọn hội thoại (luôn tự gửi); khách đã trả lời -> đếm lại lịch hỏi thăm
    let nurt = nurturing(t, c);
    // nhóm: dòng xem trước có thể bị cắt — kiểm tra các tin mới thật sự @nhắc đủ tên mình
    if c.group && !nurt {
        let tag = format!("@{}", norm_space(&t.name));
        if !msgs.iter().rev().take_while(|m| !m.me).any(|m| norm_space(own_text(&m.text)).contains(&tag)) {
            log(&format!("Trợ lý AI [{}]: \"{}\" — tin mới không nhắc tên {}, bỏ qua", t.name, c.name, t.name));
            return Ok(());
        }
    }
    let mode = if nurt { Mode::Auto } else { a.mode };
    if nurt {
        nurture::update(&t.id, &c.name, |x| {
            x.unanswered = 0;
            x.last_activity = nurture::now();
        });
    }

    // khách đang được phân loại (đã nhắn chủ động): xếp loại tin trả lời ngay
    if !c.group {
        if let Some(e) = classify::load(&t.id).get(&c.id).cloned() {
            let in_ms = nurture::frame_ms(&last.frame).unwrap_or(0);
            if !e.manual && (in_ms == 0 || in_ms > e.last_in_ms) {
                let reply: Vec<String> = msgs.iter().rev().take_while(|m| !m.me).map(|m| m.text.clone()).collect::<Vec<_>>().into_iter().rev().collect();
                let ours = msgs.iter().rev().skip_while(|m| !m.me).take_while(|m| m.me).map(|m| m.text.clone()).collect::<Vec<_>>();
                let ours: String = ours.into_iter().rev().collect::<Vec<_>>().join("\n");
                let ours = if ours.trim().is_empty() { e.last_out_text.clone() } else { ours };
                let (class, why) = classify::judge(conn, &ours, &reply.join("\n"));
                if crate::power::is_off(&t.id) {
                    return switched_off(t, c, st, hwnd);
                }
                if let Some(nc) = classify::set_class(&t.id, &c.id, &c.name, class, &why, in_ms.max(1)) {
                    announce_class(t, hwnd, &c.name, nc, &why);
                }
            }
        }
    }

    // tin mới của khách (sau tin cuối cùng của mình)
    let incoming: String =
        msgs.iter().rev().take_while(|m| !m.me).map(|m| m.text.to_lowercase()).collect::<Vec<_>>().join("\n");
    if let Some(k) = a.handoff_keywords.iter().find(|k| !k.trim().is_empty() && incoming.contains(&k.to_lowercase())) {
        if nurt {
            nurture::update(&t.id, &c.name, |x| x.stopped = format!("khách nhắn từ khóa \"{k}\" — bạn nên tự liên hệ"));
        }
        pause(st, &t.id, &c.name, format!("Khách nhắn từ khóa \"{k}\""));
        log(&format!("Trợ lý AI [{}]: \"{}\" có từ khóa chuyển người thật — tạm dừng 12 giờ", t.name, c.name));
        push_event(
            hwnd,
            format!("{} · cần người thật trả lời", t.name),
            format!("{}: có từ khóa \"{}\". AI tạm dừng ở hội thoại này 12 giờ.", c.name, k),
        );
        return Ok(());
    }

    // ---------- soạn trả lời (luồng A) ----------
    let use_away = !nurt
        && a.mode != Mode::Off
        && !in_work_hours(a, now)
        && !a.away_message.trim().is_empty()
        && st.away_sent.get(&c.id).map(|x| x.elapsed() > AWAY_EVERY).unwrap_or(true);
    let mut profile = memory::load(&t.id, &c.id);
    if profile.conversation.is_empty() {
        profile.conversation = c.name.clone();
    }
    if !use_away && sched_ok {
        read_zalo_profile(cdp, t, c, &mut profile); // để xưng hô đúng giới tính / tuổi
    }
    let offer = if use_away { vec![] } else { image_offer(a, c, &msgs, &profile, st, mode) };
    let out = if use_away {
        BotOutput { reply_messages: vec![a.away_message.trim().to_string()], ..Default::default() }
    } else if sched_ok {
        log(&format!("Trợ lý AI [{}]: đang soạn trả lời cho \"{}\" ({})", t.name, c.name, conn.model));
        let started = Instant::now();
        let r = generate(conn, a, t, c, &msgs, &profile, &Task::Reply { nurturing: nurt }, &offer);
        if crate::power::is_off(&t.id) {
            return switched_off(t, c, st, hwnd);
        }
        let o = r?;
        log(&format!(
            "Trợ lý AI [{}]: soạn xong sau {} giây — {} tin{}, ý định: {}{}{}",
            t.name,
            started.elapsed().as_secs(),
            o.reply_messages.len(),
            if o.images.is_empty() { String::new() } else { format!(" + {} ảnh", o.images.len()) },
            if o.lead_intent.is_empty() { "?" } else { &o.lead_intent },
            if o.handoff_to_human { ", ĐỀ NGHỊ BÀN GIAO" } else { "" },
            if o.parsed { "" } else { " (không đúng JSON, dùng nguyên văn)" }
        ));
        o
    } else {
        return Ok(());
    };

    // chat riêng tư của người dùng (bạn bè, người thân…): không trả lời, từ nay tắt AI ở hội thoại này
    if !use_away && !c.group && !nurt && out.parsed && out.conversation_type == "rieng_tu" {
        let added = mark_private(&t.id, &c.name);
        log(&format!(
            "Trợ lý AI [{}]: \"{}\" là chat riêng tư ({}) — không trả lời{}",
            t.name,
            c.name,
            short(out.analysis.trim(), 160),
            if added { ", đã thêm vào danh sách tắt AI" } else { "" }
        ));
        if added {
            push_event(
                hwnd,
                format!("{} · AI bỏ qua chat riêng tư", t.name),
                format!("{}: AI thấy đây là chuyện riêng, không trả lời và đã tắt AI ở hội thoại này. Muốn AI trả lời lại: mở chat đó, bấm \"Bật AI\".", c.name),
            );
        }
        return Ok(());
    }

    // ---------- cập nhật hồ sơ khách (luồng B) ----------
    if !use_away && out.parsed {
        memory::merge(&mut profile, &out.name, &out.needs, &out.budget, &out.timeline, &out.key_notes, &out.lead_intent);
        if out.handoff_to_human {
            profile.last_handoff_reason = out.handoff_reason.clone();
        }
        memory::save(&t.id, &c.id, &profile);
    }

    // ---------- các tin sẽ gửi ----------
    let who = callee(c, &profile);
    let given = reply_given(c, &profile);
    let replies: Vec<String> = polish(
        fit_replies(&out.reply_messages, a.max_chars, 4, &a.signature)
            .iter()
            .map(|r| {
                if foreign(&msgs, a.default_en) {
                    r.clone() // tin tiếng Anh / ngôn ngữ khác: không sửa cách xưng hô tiếng Việt
                } else if c.group {
                    fix_address(r, who)
                } else {
                    fix_em_name(&fix_reply_name(&fix_address(r, who), &given), &given, who)
                }
            })
            .collect(),
        &msgs,
    );
    let hot = matches!(out.lead_intent.trim(), "quan tâm sâu" | "cần hỗ trợ gấp");
    let left_today = if a.images_per_day == 0 { u32::MAX } else { a.images_per_day.saturating_sub(st.img_count) };
    let mut picks = pick_images(&out.images, &offer, a.images_per_turn, left_today);
    // người hỏi xin ảnh: gửi ảnh chỉ căn đúng mã căn AI vừa nêu (cả trong nhóm, không cần AI tự chọn)
    if a.send_images && asks_image(&msgs) {
        let max = (a.images_per_turn.max(1).min(left_today) as usize).min(5);
        for id in code_images(&a.projects(), &replies, max) {
            if picks.len() < max && !picks.contains(&id) {
                picks.push(id);
            }
        }
    }
    let all_imgs = crate::images::usable_many(&a.projects());
    let pick_names = || -> String {
        picks
            .iter()
            .filter_map(|id| offer.iter().chain(all_imgs.iter()).find(|i| &i.id == id))
            .map(|i| format!("\"{}\"", short(&i.caption, 40)))
            .collect::<Vec<_>>()
            .join(", ")
    };

    // AI đề nghị bàn giao cho người thật
    if out.handoff_to_human {
        let reason = if out.handoff_reason.trim().is_empty() { "AI đề nghị chuyển cho bạn".to_string() } else { out.handoff_reason.trim().to_string() };
        if nurt {
            nurture::update(&t.id, &c.name, |x| x.stopped = format!("bàn giao cho bạn: {reason}"));
        }
        pause(st, &t.id, &c.name, reason);
        log(&format!("Trợ lý AI [{}]: \"{}\" cần người thật: {} — tạm dừng 12 giờ", t.name, c.name, out.handoff_reason));
        push_event(
            hwnd,
            format!("{} · cần người thật trả lời", t.name),
            format!(
                "{}: {}{}",
                c.name,
                if out.handoff_reason.trim().is_empty() { "AI đề nghị chuyển cho bạn." } else { out.handoff_reason.trim() },
                if mode == Mode::Suggest && !replies.is_empty() { "\nAI đã soạn sẵn một câu để bạn tham khảo." } else { "" }
            ),
        );
        if mode != Mode::Suggest || replies.is_empty() {
            return Ok(()); // chế độ Tự động: không gửi khi đã bàn giao
        }
    }
    if replies.is_empty() && picks.is_empty() {
        if out.reply_messages.iter().any(|r| !r.trim().is_empty()) {
            // AI có soạn, nhưng lặp lại y câu đã gửi trước đó -> không gửi lặp, báo cho bạn biết
            log(&format!(
                "Trợ lý AI [{}]: AI soạn lại gần y câu đã gửi trước trong \"{}\" — không gửi lặp: {}",
                t.name,
                c.name,
                short(&out.reply_messages.join(" "), 160)
            ));
            push_event(
                hwnd,
                format!("{} · AI không trả lời được", t.name),
                format!("{}: AI chỉ lặp lại câu hỏi cũ nên không gửi. Bạn trả lời giúp nhé (hoặc kiểm tra AI đã được tích dự án chưa).", c.name),
            );
            return Ok(());
        }
        log(&format!("Trợ lý AI [{}]: AI trả về rỗng cho \"{}\"", t.name, c.name));
        return Ok(());
    }

    // trong lúc AI soạn, bạn có thể đã tắt AI cho hội thoại này (hoặc tắt hẳn): đọc lại cấu hình
    let fresh = AiConfig::load().account(&t.id);
    let still_on = if nurt { nurture::is_active(&t.id, &c.name) } else { fresh.mode != Mode::Off };
    if !still_on || crate::power::is_off(&t.id) || is_ai_off(&fresh, &c.name) {
        log(&format!("Trợ lý AI [{}]: \"{}\" vừa được tắt AI, bỏ câu trả lời", t.name, c.name));
        return Ok(());
    }

    // kiểm tra lại ngay trước khi điền: vẫn đúng hội thoại, ô nhập trống, chưa ai trả lời
    let chk = cdp.eval_json(wjs(cdp.wa, CHECK_JS, crate::wa::CHECK_JS))?;
    let pick_files = || -> Vec<String> {
        picks.iter().filter_map(|id| crate::images::file_any(&a.projects(), id)).map(|f| f.to_string_lossy().to_string()).collect()
    };
    if chk["open"].as_str().unwrap_or("") != c.name && mode == Mode::Auto && (!replies.is_empty() || !picks.is_empty()) {
        // bạn mở hội thoại khác trong lúc AI soạn: không bỏ câu trả lời — gửi nốt khi bạn rảnh tay
        log(&format!("Trợ lý AI [{}]: bạn đã mở hội thoại khác trong lúc AI soạn cho \"{}\" — giữ câu trả lời để gửi nốt", t.name, c.name));
        let lf = msgs.last().map(|m| m.frame.clone()).unwrap_or_default();
        queue_pending(st, t, hwnd, &c.id, &c.name, replies.clone(), pick_files(), false, lf, false, None, "Trợ lý AI", false);
        return Ok(());
    }
    if chk["open"].as_str().unwrap_or("") != c.name || chk["typing"] == json!(true) || chk["lastMe"] == json!(true) {
        log(&format!("Trợ lý AI [{}]: \"{}\" đã thay đổi trong lúc soạn, bỏ qua", t.name, c.name));
        return Ok(());
    }
    let f = cdp.eval_json(wjs(cdp.wa, FOCUS_JS, crate::wa::FOCUS_JS))?;
    if f["ok"] != json!(true) {
        return Err("không đặt được con trỏ vào ô nhập tin".into());
    }

    match mode {
        Mode::Suggest => {
            let draft = replies.join(" ");
            if !draft.is_empty() {
                cdp.insert_text(&draft)?;
            }
            log(&format!("Trợ lý AI [{}]: đã điền gợi ý cho \"{}\"", t.name, c.name));
            // chế độ gợi ý không tự gửi ảnh: chỉ báo ảnh nên gửi để bạn tự chọn
            let img_hint =
                if picks.is_empty() { String::new() } else { format!("\nAI gợi ý gửi kèm ảnh (Kho ảnh dự án): {}", pick_names()) };
            if !out.handoff_to_human {
                push_event(
                    hwnd,
                    format!("{} · AI đã soạn sẵn trả lời{}", t.name, if hot { " (khách quan tâm)" } else { "" }),
                    format!("{}: {}{img_hint}\nMở tài khoản để xem, sửa và bấm Enter để gửi.", c.name, short(&draft, 120)),
                );
            }
        }
        Mode::Auto => {
            let (sent, intr) = if replies.is_empty() { (0, None) } else { send_messages(cdp, t, &c.name, &replies, hwnd)? };
            if let Some(i) = intr {
                let lf = msgs.last().map(|m| m.frame.clone()).unwrap_or_default();
                queue_pending(st, t, hwnd, &c.id, &c.name, i.rest, pick_files(), i.partial, lf, false, None, "Trợ lý AI", i.fill_failed);
                return Ok(());
            }
            // ảnh gửi sau câu dẫn (chỉ khi câu dẫn đã gửi được, hoặc lượt này AI chỉ gửi ảnh)
            let mut img_sent = 0;
            if !picks.is_empty() && (sent > 0 || replies.is_empty()) {
                std::thread::sleep(Duration::from_millis(rnd(1500, 3500)));
                match send_images(cdp, t, &c.name, &a.projects(), &picks) {
                    Ok(n) => {
                        img_sent = n;
                        st.img_count += n as u32;
                        let mut p = memory::load(&t.id, &c.id);
                        for id in &picks {
                            if !p.sent_images.contains(id) {
                                p.sent_images.push(id.clone());
                            }
                        }
                        memory::save(&t.id, &c.id, &p);
                    }
                    Err(e) => {
                        log(&format!("Trợ lý AI [{}]: gửi ảnh cho \"{}\" lỗi: {e}", t.name, c.name));
                        push_event(
                            hwnd,
                            format!("{} · AI chưa gửi được ảnh", t.name),
                            format!("{}: {e}. Ảnh định gửi: {}. Bạn kiểm tra và gửi tay nhé.", c.name, pick_names()),
                        );
                    }
                }
            }
            if sent > 0 || img_sent > 0 {
                st.day_count += 1;
                st.sent.entry(c.id.clone()).or_default().push(Instant::now());
                if use_away {
                    st.away_sent.insert(c.id.clone(), Instant::now());
                }
                if nurt {
                    std::thread::sleep(Duration::from_millis(1500));
                    let frame = cdp.eval_json(wjs(cdp.wa, CHECK_JS, crate::wa::CHECK_JS))?["lastFrame"].as_str().unwrap_or("").to_string();
                    let now = nurture::now();
                    nurture::update(&t.id, &c.name, |x| {
                        x.last_activity = now;
                        x.last_frame = frame;
                        // AI vừa trò chuyện với khách: tính là đã "chạm" — không gửi thêm tin hỏi thăm ngay sau
                        if x.last_touch == 0 {
                            x.last_touch = now;
                        }
                        x.unanswered = 0;
                    });
                }
                log(&format!(
                    "Trợ lý AI [{}]: đã tự trả lời \"{}\" ({} tin{}; {} lượt hôm nay)",
                    t.name,
                    c.name,
                    sent,
                    if img_sent > 0 { format!(" + {img_sent} ảnh, {} ảnh hôm nay", st.img_count) } else { String::new() },
                    st.day_count
                ));
                if hot {
                    push_event(
                        hwnd,
                        format!("{} · khách đang quan tâm", t.name),
                        format!("{}: {} — AI đã trả lời, bạn nên theo dõi.", c.name, out.lead_intent),
                    );
                }
            }
        }
        Mode::Off => {}
    }
    Ok(())
}

fn short(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        format!("{t}…")
    } else {
        t
    }
}

// ---------------- prompt & kết quả AI ----------------

/// Prompt hệ thống mặc định (người dùng sửa ở %LOCALAPPDATA%\MinhlandChat\ai-system-prompt.md)
const DEFAULT_PROMPT: &str = include_str!("../res/ai-system-prompt.md");

pub fn prompt_path() -> std::path::PathBuf {
    crate::util::data_root().join("ai-system-prompt.md")
}

/// Tạo file prompt mặc định nếu chưa có; trả về đường dẫn.
pub fn ensure_prompt_file() -> std::path::PathBuf {
    let p = prompt_path();
    if !p.exists() {
        let _ = std::fs::write(&p, DEFAULT_PROMPT);
    }
    p
}

fn load_prompt() -> String {
    let p = ensure_prompt_file();
    std::fs::read_to_string(p).ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| DEFAULT_PROMPT.to_string())
}

#[derive(Default)]
struct BotOutput {
    decision: reasoning::Decision,
    /// AI tự phân tích trước khi viết (khách không thấy)
    analysis: String,
    /// khach_hang | noi_bo | rieng_tu (chat riêng tư của người dùng: AI không trả lời)
    conversation_type: String,
    reply_messages: Vec<String>,
    handoff_to_human: bool,
    handoff_reason: String,
    lead_intent: String,
    name: String,
    needs: String,
    budget: String,
    timeline: String,
    key_notes: Vec<String>,
    /// id ảnh trong Kho ảnh AI muốn gửi kèm
    images: Vec<String>,
    /// AI đối chiếu tài chính khách với sản phẩm (để xem lại trong log)
    budget_check: String,
    /// AI trả về đúng JSON
    parsed: bool,
}

/// Cấu trúc JSON ép Ollama trả về (structured output). `image_ids`: ảnh được phép gửi lượt này
/// (trống = không có trường images_to_send).
fn output_schema(image_ids: &[String], max_images: usize) -> Value {
    let mut v = json!({
        "type": "object",
        "properties": {
            // serde_json xếp khóa theo bảng chữ cái: "analysis" đứng đầu nên AI phân tích trước rồi mới viết
            "analysis": { "type": "string", "minLength": 40 },
            // xếp ngay sau "analysis": AI đối chiếu tài chính khách với giá sản phẩm trước khi viết
            "budget_check": {
                "type": "object",
                "properties": {
                    "money_said": { "type": "string" },
                    "money_type": { "type": "string", "enum": ["tien_khach_dang_co", "gia_can_khach_muon", "thu_nhap", "chua_noi"] },
                    "products_in_range": { "type": "array", "items": { "type": "string" }, "maxItems": 4 }
                },
                "required": ["money_said", "money_type", "products_in_range"]
            },
            // xếp sau "analysis": AI hiểu mạch hội thoại rồi mới phân loại
            "conversation_type": { "type": "string", "enum": ["khach_hang", "noi_bo", "rieng_tu"] },
            "reply_messages": { "type": "array", "items": { "type": "string" } },
            "handoff_to_human": { "type": "boolean" },
            "handoff_reason": { "type": "string" },
            "lead_intent": { "type": "string" },
            "extracted_memory": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "needs": { "type": "string" },
                    "budget_or_range": { "type": "string" },
                    "timeline": { "type": "string" },
                    "key_notes": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["name", "needs", "budget_or_range", "timeline", "key_notes"]
            }
        },
        "required": ["analysis", "budget_check", "conversation_type", "reply_messages", "handoff_to_human", "handoff_reason", "lead_intent", "extracted_memory"]
    });
    if !image_ids.is_empty() {
        // "images_to_send" đứng trước "reply_messages" (thứ tự chữ cái): AI chọn ảnh rồi mới viết câu dẫn
        v["properties"]["images_to_send"] =
            json!({ "type": "array", "items": { "type": "string", "enum": image_ids }, "maxItems": max_images });
        v["required"].as_array_mut().map(|r| r.push(json!("images_to_send")));
    }
    v
}

fn strip_think(s: &str) -> String {
    let mut t = s.to_string();
    while let (Some(a), Some(b)) = (t.find("<think>"), t.find("</think>")) {
        if b <= a {
            break;
        }
        t.replace_range(a..b + "</think>".len(), "");
    }
    t
}

/// Khoảng trắng / gạch nối "lạ" của model (gpt-oss hay viết "5\u{202f}tỷ", "0,9\u{2011}1,4") -> ký tự thường,
/// để bộ kiểm tra số liệu nhận ra con số và đơn vị.
pub(crate) fn norm_ws(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\u{a0}' | '\u{202f}' | '\u{2009}' | '\u{2007}' | '\u{2002}' | '\u{2003}' => ' ',
            '\u{2010}' | '\u{2011}' | '\u{2012}' => '-',
            '\u{200b}' | '\u{feff}' => '\u{0}',
            c => c,
        })
        .filter(|c| *c != '\u{0}')
        .collect()
}

/// Đọc kết quả AI (dễ dãi: chấp nhận null, chuỗi thay cho mảng, JSON bọc trong ```).
fn parse_output(raw: &str) -> BotOutput {
    let t = norm_ws(&strip_think(raw));
    if let (Some(a), Some(b)) = (t.find('{'), t.rfind('}')) {
        if b > a {
            if let Ok(v) = serde_json::from_str::<Value>(&t[a..=b]) {
                let strs = |x: &Value| -> Vec<String> {
                    match x {
                        Value::Array(arr) => arr.iter().filter_map(|e| e.as_str().map(|s| s.to_string())).collect(),
                        Value::String(s) => vec![s.clone()],
                        _ => vec![],
                    }
                };
                let s = |x: &Value| x.as_str().unwrap_or("").to_string();
                let m = &v["extracted_memory"];
                return BotOutput {
                    decision: reasoning::Decision::parse(&v["decision"]),
                    analysis: s(&v["analysis"]),
                    conversation_type: s(&v["conversation_type"]),
                    reply_messages: strs(&v["reply_messages"]),
                    handoff_to_human: v["handoff_to_human"].as_bool().unwrap_or(false),
                    handoff_reason: s(&v["handoff_reason"]),
                    lead_intent: s(&v["lead_intent"]),
                    name: s(&m["name"]),
                    needs: s(&m["needs"]),
                    budget: s(&m["budget_or_range"]),
                    timeline: s(&m["timeline"]),
                    key_notes: strs(&m["key_notes"]),
                    images: strs(&v["images_to_send"]),
                    budget_check: budget_check_text(&v["budget_check"]),
                    parsed: true,
                };
            }
        }
    }
    // JSON hỏng (thiếu dấu ngoặc kép…): cứu lấy mảng reply_messages; tuyệt đối không gửi nguyên văn JSON cho khách
    if t.contains("\"reply_messages\"") {
        return BotOutput { reply_messages: salvage_replies(&t), ..Default::default() };
    }
    BotOutput { reply_messages: vec![t.trim().to_string()], ..Default::default() }
}

/// "5 tỷ (tien_khach_dang_co) → 1PN 4,4–4,7 tỷ; 2PN 6,6–7,1 tỷ" — rỗng khi khách chưa nói tài chính.
fn budget_check_text(v: &Value) -> String {
    let said = v["money_said"].as_str().unwrap_or("").trim();
    let kind = v["money_type"].as_str().unwrap_or("");
    if said.is_empty() || kind == "chua_noi" {
        return String::new();
    }
    let items: Vec<&str> = v["products_in_range"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
    format!("{said} ({kind}) → {}", if items.is_empty() { "(chưa có sản phẩm khớp)".to_string() } else { items.join("; ") })
}

/// Lấy các chuỗi trong `"reply_messages": [ "…", "…" ]` từ một JSON bị hỏng ở chỗ khác.
fn salvage_replies(t: &str) -> Vec<String> {
    let Some(k) = t.find("\"reply_messages\"") else { return vec![] };
    let rest = &t[k..];
    let Some(open) = rest.find('[') else { return vec![] };
    let mut out = vec![];
    let mut chars = rest[open + 1..].chars();
    while let Some(ch) = chars.next() {
        match ch {
            ']' => break,
            '"' => {
                let mut s = String::from('"');
                let mut esc = false;
                for c in chars.by_ref() {
                    s.push(c);
                    if esc {
                        esc = false;
                    } else if c == '\\' {
                        esc = true;
                    } else if c == '"' {
                        break;
                    }
                }
                if let Ok(v) = serde_json::from_str::<String>(&s) {
                    out.push(v);
                }
            }
            _ => {}
        }
    }
    out
}

/// Đoán cách gọi khách từ tên Zalo: "Bùi Văn Trường" -> (Some("anh"), "Trường"),
/// "Nguyễn Thị Lan" -> (Some("chị"), "Lan"), "Ngọc Phước - Hoàng Thịnh-0908…" -> (None, "Phước").
fn address_hint(name: &str) -> (Option<&'static str>, String) {
    let head = name.split(['-', '|', '(', ',', '/']).next().unwrap_or(name);
    let words: Vec<&str> = head.split_whitespace().filter(|w| w.chars().all(|c| c.is_alphabetic())).collect();
    let lower: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
    let gender = if lower.iter().any(|w| w == "thị") {
        Some("chị")
    } else if lower.iter().any(|w| w == "văn") {
        Some("anh")
    } else {
        None
    };
    // tên kiểu nước ngoài, họ đứng cuối ("Tung Nguyen", "Thao Nguyen", "Dat Pham"): tên gọi là chữ đầu, không phải họ
    let is_surname = |w: &str| SURNAMES.contains(&w.to_lowercase().as_str());
    let given = match (words.first(), words.last()) {
        (Some(f), Some(l)) if words.len() >= 2 && is_surname(l) && !is_surname(f) => f.to_string(),
        (_, Some(l)) => l.to_string(),
        _ => String::new(),
    };
    (gender, given)
}

/// Họ phổ biến của người Việt (có dấu và không dấu).
const SURNAMES: [&str; 46] = [
    "nguyễn", "nguyen", "trần", "tran", "lê", "le", "phạm", "pham", "hoàng", "hoang", "huỳnh", "huynh", "phan", "vũ", "vu",
    "võ", "vo", "đặng", "dang", "bùi", "bui", "đỗ", "do", "hồ", "ho", "ngô", "ngo", "dương", "duong", "lý", "ly", "trương",
    "truong", "đinh", "dinh", "đào", "dao", "lương", "luong", "quách", "quach", "tạ", "ta", "châu", "chau", "thái",
];

/// Thông báo hệ thống của Zalo hiện trong hội thoại như tin của khách (vd. khách chặn tin nhắn từ người lạ) —
/// không phải khách nhắn: AI không trả lời.
pub(crate) fn is_zalo_notice(text: &str) -> bool {
    let t = text.to_lowercase();
    accepted_card(text)
        || t.contains("chưa thể gửi tin nhắn đến người này")
        || t.contains("không nhận tin nhắn từ người lạ")
        || t.contains("chặn không nhận tin nhắn")
}

/// Thẻ Zalo tự tạo khi khách đồng ý kết bạn ("[Thiệp] Gửi lời chào …", "Bạn và … đã trở thành bạn") — không phải khách nhắn.
pub(crate) fn accepted_card(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    t.starts_with("[thiệp]") || t.contains("đã trở thành bạn")
}

/// Cách gọi khách đã xác định được: "anh" / "chị" / "chú" / "cô" (None = chưa rõ).
fn callee(c: &Conv, profile: &Profile) -> Option<&'static str> {
    if c.group {
        return None;
    }
    let (name_gender, _) = address_hint(profile.name.as_deref().filter(|x| !x.trim().is_empty()).unwrap_or(&c.name));
    let gender = match profile.gender.as_deref() {
        Some("nam") => Some("anh"),
        Some("nữ") => Some("chị"),
        _ => name_gender,
    }?;
    let age = profile.birth_parts().and_then(|(_, _, y)| y).map(|y| now_local().ymd.0 as i32 - y as i32);
    Some(match (gender, age) {
        ("anh", Some(x)) if (55..110).contains(&x) => "chú",
        ("chị", Some(x)) if (55..110).contains(&x) => "cô",
        (g, _) => g,
    })
}

/// Lưới an toàn: AI vẫn lỡ viết "anh/chị" thì thay bằng cách gọi đúng (chưa rõ thì bỏ gạch chéo).
fn fix_address(text: &str, who: Option<&str>) -> String {
    let mut s = text.to_string();
    // chưa rõ giới tính: giữ "anh/chị" (không đoán, không đổi thành "anh chị" như nói với hai người)
    if who.is_none() {
        return s;
    }
    for pat in ["anh/chị", "anh / chị", "Anh/chị", "Anh / chị", "Anh/Chị", "ANH/CHỊ"] {
        while let Some(i) = s.find(pat) {
            let upper = pat.starts_with(|ch: char| ch.is_uppercase());
            let w = who.unwrap_or("anh chị");
            let rep = if upper {
                let mut cs = w.chars();
                cs.next().map(|f| f.to_uppercase().collect::<String>() + cs.as_str()).unwrap_or_default()
            } else {
                w.to_string()
            };
            s.replace_range(i..i + pat.len(), &rep);
        }
    }
    // đã biết anh / chị: AI tự đoán khác ("chào chị Elsa … Anh Elsa quan tâm") thì đổi cho thống nhất
    match who {
        Some(w) => crate::campaign::unify_address(&s, w),
        None => s,
    }
}

/// Số tin lịch sử tối đa đưa vào prompt cho hội thoại 1-1 (từ sổ hội thoại lưu trên máy).
const HISTORY_PROMPT_MAX: usize = 400;

/// Quy tắc nhắn tin 1-1 cho tự nhiên: gọi đúng tên, xin lỗi khi trả lời muộn, không chào lặp lại.
/// Tên gọi khách khi trả lời: khách chiến dịch (tên gợi nhớ "Tên SĐT") -> theo tên Zalo thật đã dò được lúc nhắn
/// (đúng dấu, không lấy nhầm tên trong danh sách); còn lại -> tên gọi theo hồ sơ / tên hội thoại. Rỗng = không gọi tên.
fn reply_given(c: &Conv, profile: &Profile) -> String {
    if c.group {
        return String::new();
    }
    if let Some(phone) = crate::report::trailing_phone(&c.name) {
        let all: Vec<crate::contacts::Contact> = crate::contacts::Store::load().contacts.into_iter().filter(|x| x.phone == phone).collect();
        if let Some(ct) = all.first() {
            // số có thể nằm ở danh sách nhiều tài khoản: lấy tên Zalo đã dò được ở bất kỳ tài khoản nào
            let z = all
                .iter()
                .flat_map(|c| c.progress.values())
                .find_map(|p| p.detail.split("Zalo: ").nth(1).and_then(|r| r.split(';').next()).map(|x| x.trim().to_string()))
                .filter(|x| !x.is_empty());
            return match z {
                Some(z) => crate::campaign::call_name(&ct.name, &z),
                None => crate::campaign::given_name(&ct.name),
            };
        }
    }
    let base = profile.name.as_deref().filter(|x| !x.trim().is_empty()).unwrap_or(&c.name);
    crate::campaign::given_name(&crate::campaign::zalo_clean_name(base))
}

/// Tin của khách chỉ là sticker / ảnh / thứ không phải chữ (không có câu nào để trả lời).
fn wordless(text: &str) -> bool {
    let t = text.trim();
    t.is_empty() || ["[Sticker]", "[Hình ảnh]", "[Tin nhắn không phải chữ]"].iter().any(|p| t == *p)
}

/// Lưới an toàn sau khi AI viết: chỗ gọi khách bằng tên KHÁC tên gọi đúng ("anh Quỳnh" khi khách tên Quyền) -> sửa;
/// không biết tên thì bỏ tên AI tự đặt. Chỉ xét chữ viết hoa đứng ngay sau cách gọi (anh / chị / cô / chú / bác).
/// AI gọi khách là "em <tên khách>" ("Dạ tối em Khoa") — khách là người được gọi anh / chị: đổi "em" thành cách gọi đúng.
fn fix_em_name(text: &str, given: &str, who: Option<&str>) -> String {
    if given.is_empty() {
        return text.to_string();
    }
    let w = who.unwrap_or("anh/chị");
    let gu = unaccent(given);
    let toks: Vec<&str> = text.split(' ').collect();
    let mut out: Vec<String> = Vec::with_capacity(toks.len());
    for (i, tok) in toks.iter().enumerate() {
        let next: String = toks.get(i + 1).map(|n| n.chars().take_while(|c| c.is_alphabetic()).collect()).unwrap_or_default();
        let head = tok.rsplit('\n').next().unwrap_or(tok);
        // chỉ tên viết hoa: "Em đang …" với khách tên "Dang" không phải gọi khách là em
        let cap = next.chars().next().map_or(false, |c| c.is_uppercase());
        if head.eq_ignore_ascii_case("em") && cap && unaccent(&next) == gu {
            let w2 = if head.starts_with('E') {
                let mut cs = w.chars();
                cs.next().map(|f| f.to_uppercase().collect::<String>() + cs.as_str()).unwrap_or_default()
            } else {
                w.to_string()
            };
            out.push(format!("{}{w2}", &tok[..tok.len() - head.len()]));
            continue;
        }
        out.push(tok.to_string());
    }
    out.join(" ")
}

fn fix_reply_name(text: &str, given: &str) -> String {
    const ADDR: [&str; 7] = ["anh", "chị", "anh/chị", "cô", "chú", "bác", "em"];
    let toks: Vec<&str> = text.split(' ').collect();
    let mut out: Vec<String> = Vec::with_capacity(toks.len());
    let gu = unaccent(given);
    for (i, tok) in toks.iter().enumerate() {
        let prev = if i > 0 { toks[i - 1] } else { "" };
        // cách gọi đứng liền trước, không ngăn bởi dấu câu ("anh, Em gửi" thì bỏ qua)
        let prev_addr = !prev.is_empty()
            && prev.chars().last().map_or(false, |c| c.is_alphabetic())
            && ADDR.contains(&prev.rsplit('\n').next().unwrap_or(prev).to_lowercase().as_str())
            && !prev.eq_ignore_ascii_case("em");
        let core: String = tok.chars().take_while(|c| c.is_alphabetic()).collect();
        let next_cap = toks.get(i + 1).and_then(|n| n.chars().next()).map_or(false, |c| c.is_uppercase());
        let is_name = prev_addr
            && core.chars().count() >= 2
            && core.chars().next().map_or(false, |c| c.is_uppercase())
            && core.chars().skip(1).any(|c| c.is_lowercase())
            && !next_cap;
        if is_name && unaccent(&core) != gu {
            let rest = &tok[core.len()..];
            if given.is_empty() {
                // bỏ tên AI tự đặt: "anh Quỳnh, em …" -> "anh, em …"
                out.push(rest.to_string());
                continue;
            }
            out.push(format!("{given}{rest}"));
            continue;
        }
        out.push(tok.to_string());
    }
    // ghép lại; chữ rỗng (tên vừa bỏ) không để thừa khoảng trắng
    let mut s = String::new();
    for t in out {
        if t.is_empty() {
            continue;
        }
        if !s.is_empty() && !t.starts_with([',', '.', '!', '?', ':', ';']) {
            s.push(' ');
        }
        s.push_str(&t);
    }
    s
}

/// Ngôn ngữ của một đoạn chữ: "vi" (kể cả tiếng Việt không dấu), "en" (chữ Latin, không phải tiếng Việt), "khác"
/// (chữ không phải Latin: Trung, Hàn, Nhật, Nga…); None khi quá ít chữ để biết.
fn lang_of(text: &str) -> Option<&'static str> {
    let letters: Vec<char> = text.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() < 4 {
        return None;
    }
    const VI: &str = "ăâđêôơưáàảãạấầẩẫậắằẳẵặéèẻẽẹếềểễệíìỉĩịóòỏõọốồổỗộớờởỡợúùủũụứừửữựýỳỷỹỵ";
    let vi = letters.iter().filter(|c| c.to_lowercase().next().map_or(false, |l| VI.contains(l))).count();
    if vi * 25 >= letters.len() {
        return Some("vi");
    }
    let latin = letters.iter().filter(|c| c.is_ascii_alphabetic()).count();
    if latin * 10 < letters.len() * 8 {
        return Some("khác");
    }
    // tiếng Việt không dấu ("gia dinh nghi duong", "anh muon xem can ho")
    const VI_WORDS: [&str; 58] = [
        "anh", "chi", "em", "khong", "ko", "dc", "duoc", "minh", "bao", "nhieu", "toi", "oi", "nhe", "roi", "thi", "nha",
        "gia", "muon", "cam", "vay", "nao", "giup", "lien", "dien", "thoai", "ty", "trieu", "cua", "voi", "biet", "lam",
        "nhu", "nay", "day", "dau", "sdt", "zalo", "mk", "ban", "qua", "nua", "chua", "xem", "dinh", "nghi", "duong",
        "nhung", "hoi", "tu", "van", "mua", "thue", "coc", "bn", "hcm", "sai", "gon", "uh",
    ];
    let words: Vec<String> =
        text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w.to_lowercase()).collect();
    let hits = words.iter().filter(|w| VI_WORDS.contains(&w.as_str())).count();
    if !words.is_empty() && hits * 10 >= words.len() * 3 {
        return Some("vi");
    }
    Some("en")
}

/// Ngôn ngữ khách đang dùng (theo các tin gần nhất của khách có chữ). None = chưa rõ (mặc định tiếng Việt).
fn customer_lang(msgs: &[Msg], default_en: bool) -> Option<&'static str> {
    let lang = |me: bool| {
        let text: Vec<&str> = msgs
            .iter()
            .rev()
            .filter(|m| m.me == me)
            .map(|m| own_text(&m.text))
            .filter(|t| !t.trim().is_empty() && !t.trim_start().starts_with('['))
            .take(4)
            .collect();
        lang_of(&text.join(" "))
    };
    // khách chưa nhắn chữ / chỉ nhắn "ok", ảnh…: WhatsApp mặc định tiếng Anh (kể cả trước đó lỡ chào tiếng Việt);
    // còn lại theo ngôn ngữ mình đã nhắn
    lang(false).or_else(|| if default_en { Some("en") } else { lang(true) })
}

/// Khách nhắn bằng ngôn ngữ khác tiếng Việt.
fn foreign(msgs: &[Msg], default_en: bool) -> bool {
    customer_lang(msgs, default_en).map_or(false, |l| l != "vi")
}

fn chat_style(a: &AccountAi, c: &Conv, msgs: &[Msg], profile: &Profile, proactive: bool) -> String {
    let mut s = String::from(
        "\n# CÁCH NHẮN (bắt buộc)\n\
         - LỊCH SỬ là cuộc trò chuyện với khách TỪ ĐẦU (kể cả tin chào mời, tin bạn nhắn trước đó): đọc hết trước khi viết. \
         KHÔNG hỏi lại điều khách đã trả lời, KHÔNG nói trái với điều bạn đã nói / đã báo giá trước đó, KHÔNG lặp lại câu \
         đã gửi; bám đúng chủ đề khách đang hỏi, không lạc sang chuyện khác.\n",
    );
    let lang = customer_lang(msgs, a.default_en);
    let is_foreign = lang.map_or(false, |l| l != "vi");
    if is_foreign {
        let which = if lang == Some("en") { "tiếng Anh" } else { "một ngôn ngữ khác tiếng Việt" };
        s.push_str(&format!(
            "- NGÔN NGỮ (ưu tiên hơn MỌI quy định khác về ngôn ngữ, kể cả \"viết tiếng Việt\"): khách đang nhắn bằng {which}. \
             Viết TOÀN BỘ reply_messages bằng ĐÚNG ngôn ngữ khách đang dùng — tự nhiên, lịch sự, như chuyên viên tư vấn bất động sản \
             nhắn tin. Không dùng anh/chị/em; xưng \"I\" (hoặc tương đương), gọi khách bằng tên nếu khách đã cho biết tên, \
             không thì không cần gọi tên. Giá giữ ĐÚNG số trong tài liệu, chỉ đổi đơn vị: \"tỷ\" = \"billion VND\", \"triệu\" = \
             \"million VND\" — KHÔNG tự quy đổi sang USD hay tiền khác. Tên dự án giữ nguyên. Riêng \"analysis\" vẫn viết tiếng Việt.\n"
        ));
    }
    let (name_gender, _) = address_hint(profile.name.as_deref().filter(|x| !x.trim().is_empty()).unwrap_or(&c.name));
    let given = reply_given(c, profile);
    // ưu tiên giới tính thật trên hồ sơ Zalo, sau đó mới đoán theo tên đệm (Văn / Thị)
    let gender = match profile.gender.as_deref() {
        Some("nam") => Some("anh"),
        Some("nữ") => Some("chị"),
        _ => name_gender,
    };
    let today = now_local();
    let birth = profile.birth_parts();
    let age = birth.and_then(|(_, _, y)| y).map(|y| today.ymd.0 as i32 - y as i32).filter(|a| (10..110).contains(a));
    if let Some(g) = profile.gender.as_deref() {
        s.push_str(&format!("- Hồ sơ Zalo: giới tính {g}{}.\n", age.map(|a| format!(", khoảng {a} tuổi")).unwrap_or_default()));
    }
    if let Some((d, m, _)) = birth {
        if d == today.ymd.2 as u32 && m == today.ymd.1 as u32 {
            s.push_str("- HÔM NAY LÀ SINH NHẬT KHÁCH: mở đầu bằng một lời chúc mừng sinh nhật ngắn, chân thành.\n");
        }
    }
    let style = a.address_style.to_lowercase();
    if !is_foreign && (style.contains("anh") || style.contains("chị") || style.trim().is_empty()) {
        // khách lớn tuổi: gợi ý "chú / cô"
        let elder = match (gender, age) {
            (Some("anh"), Some(x)) if x >= 55 => Some("chú"),
            (Some("chị"), Some(x)) if x >= 55 => Some("cô"),
            _ => None,
        };
        match (gender, given.is_empty()) {
            (Some(p), false) => match elder {
                Some(e) => s.push_str(&format!(
                    "- Khách đã {} tuổi: gọi \"{e} {given}\", xưng \"con\" hoặc \"cháu\" — trừ khi lịch sử cho thấy hai bên \
                     đã quen xưng \"{p} - em\" thì giữ nguyên.\n",
                    age.unwrap_or(0)
                )),
                None => s.push_str(&format!("- Gọi khách là \"{p} {given}\", xưng \"em\".\n")),
            },
            // chưa rõ giới tính: KHÔNG đoán theo tên (dễ sai: "Quyen" -> "anh Quỳnh")
            (None, false) => s.push_str(&format!(
                "- Tên gọi của khách: \"{given}\". Hồ sơ chưa rõ giới tính: gọi \"anh/chị {given}\", KHÔNG tự đoán anh hay chị.\n"
            )),
            (Some(p), true) => s.push_str(&format!("- Chưa biết tên khách: chỉ gọi \"{p}\", KHÔNG tự đặt tên cho khách.\n")),
            (None, true) => s.push_str("- Chưa biết tên và giới tính: gọi \"anh/chị\", KHÔNG tự đặt tên cho khách.\n"),
        }
        if !given.is_empty() {
            s.push_str(&format!(
                "- Viết tên gọi ĐÚNG NGUYÊN VĂN \"{given}\" — không tự thêm / đổi dấu, không đổi sang tên khác, không lấy tên trong \
                 tên Zalo hay tin cũ.\n"
            ));
        }
        if gender.is_some() {
            s.push_str("- TUYỆT ĐỐI không viết \"anh/chị\" (kiểu gạch chéo) — người thật không nhắn như vậy.\n");
        }
    }
    // khách chỉ gửi sticker / ảnh (thường là "Xin chào" sau khi đồng ý kết bạn): đáp như người thật
    let tail: Vec<&Msg> = msgs.iter().rev().take_while(|m| !m.me).collect();
    if !tail.is_empty() && tail.iter().all(|m| wordless(&m.text)) {
        s.push_str(
            "- Khách chỉ gửi sticker / hình, không có chữ: coi đó là lời chào / tín hiệu thân thiện (thường là vừa đồng ý \
             kết bạn). Đáp lại tự nhiên như người thật: chào, cảm ơn đã kết bạn / phản hồi, rồi gợi mở đúng MỘT câu theo \
             tin chào mời trước đó. TUYỆT ĐỐI không nhắc tới chữ \"sticker\", \"hình\", \"ảnh\" khách gửi.\n",
        );
    }
    s.push_str(
        "- Chỉ chào ở đầu tin đầu tiên, và chỉ khi trong lịch sử gần đây bạn chưa chào. Không bắt đầu tin bằng \"Chào\" lặp lại; \
         không hỏi lại câu bạn vừa hỏi ở tin trước.\n\
         - Không hứa \"em sẽ kiểm tra rồi gửi lại\" khi RAG_CONTEXT đã có câu trả lời. Khách nhắc tới một dự án / loại sản phẩm \
         (dù chỉ vài chữ như \"thông tin về global\", \"nhà phố 15 tỷ\") thì đó KHÔNG phải tin mơ hồ: tư vấn ngay theo mục CÁCH TƯ VẤN. \
         Chỉ khi khách không nêu dự án, sản phẩm hay nhu cầu nào (ví dụ chỉ \"alo em\") mới hỏi lại MỘT câu.\n",
    );
    if !proactive {
        // khách nhắn đã lâu mà giờ mới trả lời -> xin lỗi ngắn như người thật
        if let Some(ft) = msgs.iter().rev().take_while(|m| !m.me).last().and_then(|m| nurture::frame_time(&m.frame)) {
            let waited = nurture::now().saturating_sub(ft);
            if waited > 2 * 3600 {
                s.push_str(&format!(
                    "- Khách nhắn cách đây {} mà giờ bạn mới trả lời: mở đầu bằng một lời xin lỗi ngắn vì phản hồi chậm.\n",
                    nurture::ago(waited)
                ));
            }
        }
    }
    s
}

/// Luật chọn sản phẩm đúng tầm tài chính khách (chat 1-1, có tài liệu dự án).
const ADVISE_BY_BUDGET: &str = "\n# TƯ VẤN ĐÚNG TẦM TÀI CHÍNH (bắt buộc — lỗi ở đây làm mất khách)\n\
- Tài liệu có 4 LOẠI SỐ TIỀN khác nhau, TUYỆT ĐỐI không lẫn: (1) TỔNG GIÁ CĂN (giá bán, giá all-in, \"giá từ…\"); \
(2) VỐN TỰ CÓ / vốn ban đầu = phần khách tự trả khi vay ngân hàng (ví dụ căn 3 tỷ vay 70% thì vốn tự có 0,9 tỷ); \
(3) booking / giữ chỗ / cọc / thanh toán đợt đầu; (4) trả góp hàng tháng. Bảng \"khả năng chi trả\" thường có cột \
vốn tự có, số tiền vay, trả góp — đọc đúng cột TỔNG GIÁ.\n\
- Giới thiệu sản phẩm LUÔN nêu TỔNG GIÁ CĂN trước. Vốn tự có chỉ nêu kèm tổng giá và tỷ lệ vay \
(\"căn 2PN 6,6 tỷ, vay 70% thì anh chỉ cần tự có khoảng 2 tỷ\").\n\
- \"Anh có X tỷ / tài chính X tỷ / ngân sách X tỷ\" = số tiền khách ĐANG CÓ. Đề xuất theo mục TÀI CHÍNH KHÁCH: \
trước hết 1–2 sản phẩm mua thẳng được, sát số tiền đó; sau đó (nếu hợp) 1 lựa chọn lớn hơn nhờ vay, nói rõ cần vay \
khoảng bao nhiêu % theo chính sách vay trong tài liệu. KHÔNG chào căn rẻ hơn nhiều so với tài chính khách như lựa chọn chính \
— khách sẽ thấy mình bị đánh giá thấp.\n\
- So sánh giữa CÁC dự án trong danh sách, không chỉ dự án đầu tiên tìm thấy: dự án nào có sản phẩm đúng tầm thì nêu.\n\
- Mỗi đoạn RAG_CONTEXT ghi rõ \"(nguồn: dự án …)\": giá / diện tích / loại căn của dự án nào thì CHỈ nói cho dự án đó. \
TUYỆT ĐỐI không lấy giá của dự án này gán cho dự án khác (ví dụ giá nhà phố Hóc Môn nói thành giá Cần Giờ).\n\
- Khách đã nói tài chính rồi hỏi một dự án / khu vực cụ thể (\"Ở Cần Giờ có không em\"): trả lời NGAY mức TỔNG GIÁ thấp nhất \
của dự án đó (lấy từ đoạn ghi đúng dự án đó) và so với tài chính khách: mua thẳng được, hay cần vay khoảng bao nhiêu % \
(dự án hỗ trợ vay tối đa bao nhiêu theo tài liệu). KHÔNG hỏi lại ngân sách.\n\
- Sản phẩm rẻ nhất của dự án đó vẫn nằm trong mức \"vay 50% / vay 70%\" ở mục TÀI CHÍNH KHÁCH (và dự án có cho vay mức đó): \
KHÔNG nói \"không phù hợp\" — nói anh/chị vay thêm khoảng 50% (hoặc 70%) là sở hữu được, kèm 1 câu nhắc trả góp; \
rồi vẫn gợi ý thêm 1 lựa chọn mua thẳng nếu có. Chỉ dùng các tỷ lệ vay có sẵn, không tự tính ra % lẻ.\n\
- Dự án / khu vực khách hỏi không có sản phẩm trong tầm tiền: nói thật mức thấp nhất hiện có (tổng giá) và khách cần \
vay khoảng bao nhiêu, hoặc gợi ý dự án khác trong danh sách hợp tầm hơn. CẤM hứa \"em tìm căn hộ / nhà nhỏ hơn trong dự án\" \
khi tài liệu không có loại sản phẩm đó.\n\
- Khách phản hồi bạn tư vấn sai / lệch (\"sao anh có 5 tỷ em lại tư vấn căn 900 triệu\"): nhận lỗi thật lòng bằng MỘT câu \
ngắn (\"Dạ em xin lỗi anh, em nhầm số vốn tự có thành giá căn\"), TUYỆT ĐỐI không nói khách nhầm, không cãi, không giải thích \
vòng vo; rồi đưa NGAY các lựa chọn đúng tầm kèm tổng giá.\n";

/// Luật về giao dịch: AI không tự làm được lock / cọc / hợp đồng / chuyển tiền nên không được nói là đã làm.
/// (Nhật ký 11/2026 có các câu "em đã ghi nhận lock cho anh", "em sẽ chuẩn bị hợp đồng", "em đang chuẩn bị chuyển khoản".)
const DEAL_RULES: &str = "\n# GIAO DỊCH & CAM KẾT (tuyệt đối — sai ở đây là mất tiền, mất uy tín)\n\
- Bạn KHÔNG tự làm được các việc giao dịch: lock / giữ căn, nhận hay xác nhận tiền cọc, chuyển khoản, soạn / gửi hợp đồng, \
gửi mã QR, chốt giá / chiết khấu thêm, đặt lịch với chủ nhà / chủ đầu tư. Vì vậy TUYỆT ĐỐI không viết rằng bạn đã / đang / sẽ \
làm các việc đó (cấm kiểu \"em đã ghi nhận lock\", \"em chuẩn bị hợp đồng\", \"em đang chuyển khoản\", \"em gửi mã QR mới\").\n\
- Khách chốt mua, đòi lock / giữ căn, báo đã chuyển tiền / đã cọc, gửi ảnh biên lai, hỏi hợp đồng, xin giảm giá thêm: \
handoff_to_human = true (handoff_reason ghi rõ khách muốn gì) và chỉ viết MỘT câu ngắn không hứa hẹn, \
ví dụ \"Dạ em nhận tin rồi anh, em kiểm tra lại rồi nhắn anh liền nha.\"\n\
- Chữ ngắn như \"chốt\", \"ok\", \"lock nha\" phải hiểu theo mạch ngay trước: chỉ là chốt giao dịch khi các tin trước đang bàn \
về căn, giá hay cọc.\n\
- Gửi thông tin đặt cọc chính thức khi khách hỏi vẫn được (theo mục TIỀN BẠC & TÀI KHOẢN), nhưng không bao giờ xác nhận \
đã nhận tiền.\n";

/// Cụm từ cho thấy AI đang nhận là mình đã / sẽ tự làm một việc giao dịch (chỉ người thật làm được).
const DEAL_CLAIMS: [&str; 36] = [
    // lock / giữ căn
    "ghi nhận lock",
    "đã lock",
    "lock cho anh",
    "lock cho chị",
    "lock cho mình",
    "lock căn cho",
    "lock giúp",
    "giữ căn cho",
    "giữ chỗ cho",
    "đã giữ căn",
    "đã giữ chỗ",
    // chốt
    "ghi nhận chốt",
    "xác nhận chốt",
    "quyết định chốt",
    "chốt cho anh",
    "chốt cho chị",
    "chốt giá cho",
    // hợp đồng
    "chuẩn bị hợp đồng",
    "soạn hợp đồng",
    "gửi hợp đồng",
    "làm hợp đồng",
    "lên hợp đồng",
    // tiền
    "chuẩn bị chuyển khoản",
    "em chuyển khoản",
    "chuyển tiền cho anh",
    "chuyển tiền cho chị",
    "đã nhận cọc",
    "nhận được cọc",
    "đã nhận tiền",
    "nhận được tiền",
    "nhận được khoản",
    "hoàn cọc cho",
    // mã QR
    "mã qr mới",
    "gửi mã qr",
    "gửi qr",
    "gửi lại qr",
];

/// Câu trả lời có nhận là đã / sẽ tự làm việc giao dịch không — trả về cụm từ bị bắt (để ghi nhật ký).
fn deal_claim(text: &str) -> Option<&'static str> {
    let t = norm_space(&norm_ws(text).to_lowercase());
    DEAL_CLAIMS.iter().copied().find(|p| t.contains(p))
}

/// Cụm từ sáo rỗng / máy móc: cấm trong prompt và lọc bỏ cả câu chứa chúng nếu AI vẫn viết.
const BANNED: [&str; 14] = [
    "sticker",
    "nhãn dán",
    "hy vọng thông tin",
    "hi vọng thông tin",
    "rất vui được hỗ trợ",
    "rất vui được giúp",
    "tóm lại",
    "nếu có bất kỳ câu hỏi",
    "nếu còn thắc mắc gì",
    "còn thắc mắc gì",
    "đừng ngần ngại",
    "cảm ơn bạn đã liên hệ",
    "cảm ơn anh đã liên hệ",
    "cảm ơn chị đã liên hệ",
];

const WEEKDAY: [&str; 7] = ["Thứ Hai", "Thứ Ba", "Thứ Tư", "Thứ Năm", "Thứ Sáu", "Thứ Bảy", "Chủ Nhật"];

/// Kỹ năng nhắn tin dùng cho mọi lượt: người bán là ai (chỉ dùng sự thật được cấp), ràng buộc loại trừ,
/// hội thoại mẫu (few-shot) và bước tự phân tích trước khi viết (ghi vào trường "analysis").
fn craft_rules(a: &AccountAi, t: &Target, c: &Conv, msgs: &[Msg]) -> String {
    let mut s = String::new();
    // các câu hỏi bạn vừa hỏi mà khách chưa trả lời: nhắc rõ để AI không hỏi lại y như cũ
    let asked: Vec<String> = msgs
        .iter()
        .rev()
        .filter(|m| m.me)
        .take(4)
        .flat_map(|m| sentences(&m.text))
        .filter(|x| x.trim_end().ends_with('?'))
        .collect();
    if !asked.is_empty() {
        s.push_str(
            "\n# CÂU BẠN ĐÃ HỎI GẦN ĐÂY (KHÔNG hỏi lại các câu này, kể cả đổi vài chữ; khách chưa trả lời thì đổi hướng \
             khác hoặc thôi không hỏi)\n",
        );
        for q in asked {
            s.push_str(&format!("- {q}\n"));
        }
    }
    let now = now_local();
    let mut st = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    s.push_str(&format!(
        "\n# BÂY GIỜ\n{} {:02}/{:02}/{} lúc {:02}:{:02} (giờ Việt Nam). Chào / chúc theo đúng buổi nếu cần.\n",
        WEEKDAY[now.dow], st.wDay, st.wMonth, st.wYear, st.wHour, st.wMinute
    ));

    s.push_str(&format!("\n# VỀ BẠN (người bán — tài khoản Zalo \"{}\")\n", t.name));
    if a.seller_info.trim().is_empty() {
        s.push_str(
            "Chưa có thông tin cá nhân nào về bạn — bạn KHÔNG biết giới tính, tuổi, số năm làm nghề, công ty của chính mình.\n\
             - Khách hỏi bạn là nam hay nữ / con trai hay con gái: KHÔNG được nói nam, nữ, trai, gái; đùa khéo kiểu \
             \"Dạ anh đoán thử xem 😄\" rồi lái về nhu cầu.\n\
             - Khách hỏi làm nghề bao lâu: KHÔNG nêu con số; nói kiểu \"Dạ em theo nghề cũng một thời gian rồi anh\".\n\
             - Mọi câu hỏi khác về bản thân (tuổi, thu nhập, công ty…): trả lời vui, chung chung, không chi tiết cụ thể.\n",
        );
    } else {
        s.push_str(a.seller_info.trim());
        s.push_str(
            "\n→ Chỉ dùng đúng các ý trên khi nói về bản thân; điều gì không có ở đây thì trả lời chung chung, không tự thêm \
             con số hay chi tiết.\n",
        );
    }

    s.push_str(
        "\n# KỸ NĂNG NHẮN TIN (bắt buộc)\n\
         - Mỗi lượt có MỘT mục đích rõ: trả lời đúng điều khách hỏi, rồi (nếu hợp) đẩy nhẹ tới bước tiếp theo bằng MỘT câu hỏi \
         dễ trả lời. Không phải tin nào cũng cần kết bằng câu hỏi; khách đang nói lời chào / cảm ơn / \"để suy nghĩ\" thì đáp gọn.\n\
         - KHÔNG lặp lại câu hay ý bạn đã nhắn trong các tin trước (đặc biệt câu hỏi đuôi kiểu \"anh còn thắc mắc gì không ạ\").\n\
         - Khách hỏi đời tư / trêu / thử (thu nhập, tuổi, có người yêu chưa, sao phải mua của em…): đáp vui, có duyên, ngắn, \
         rồi lái về nhu cầu mua nhà. Không từ chối khô khan kiểu \"em không công khai…\".\n\
         - \"Vì sao mua của em / qua em\": đây là lúc chào hàng — nói giá trị bạn mang lại (theo sát chọn căn, giấy tờ, \
         vay ngân hàng, nhận nhà…) rồi mời một bước nhỏ. KHÔNG bàn giao, KHÔNG chuyển cho người khác.\n\
         - Bị chê chậm: xin lỗi ngắn, KHÔNG bịa lý do (\"vừa kiểm tra thông tin\", \"đang dẫn khách\"…).\n\
         - Không tự nhắc tới chuyện AI / máy / bot, kể cả để đùa. Chỉ khi khách hỏi thẳng là người hay máy thì KHÔNG chối: \
         nói bạn có dùng trợ lý để trả lời nhanh, còn tư vấn vẫn do bạn trực tiếp lo.\n\
         - Không mở đầu hai tin liên tiếp giống nhau (\"Haha…\", \"Dạ câu này hay…\"); đổi cách vào câu mỗi lượt.\n\
         - Viết như chat Zalo: câu ngắn, khẩu ngữ tự nhiên (\"dạ\", \"nha\", \"nè\" vừa phải), tối đa một emoji mỗi lượt, \
         không gạch đầu dòng, không markdown, không văn mẫu.\n\
         - CẤM các câu sáo rỗng: \"Hy vọng thông tin này hữu ích\", \"Rất vui được hỗ trợ\", \"Tóm lại\", \
         \"Nếu có bất kỳ câu hỏi nào\", \"Anh còn thắc mắc gì không ạ\", \"Đừng ngần ngại\", \"Cảm ơn anh đã liên hệ\".\n",
    );

    if !c.group {
        let ex = if a.examples.trim().is_empty() { crate::ai::DEFAULT_EXAMPLES } else { a.examples.trim() };
        s.push_str(&format!(
            "\n# VÍ DỤ GIỌNG NHẮN (học nhịp điệu và cách phản xạ; KHÔNG chép nguyên văn, KHÔNG lấy dữ kiện trong ví dụ; \
             thay \"anh\" bằng cách gọi đúng của khách này)\n{ex}\n"
        ));
    }

    s.push_str(
        "\n# TRƯỚC KHI VIẾT (bắt buộc — đây là bước hiểu khách, làm kỹ)\n\
         1) \"analysis\" (BẮT BUỘC bằng tiếng Việt, 2–5 câu, khách không thấy; không được bỏ trống hay viết tiếng Anh): \
         khách thật sự muốn gì (ở / đầu tư / cho thuê; khu vực; loại căn; gia đình mấy người…) và đang lo điều gì; \
         tin mới nối tiếp chuyện nào; mục đích lượt này; sẽ dùng dữ kiện nào (chỉ từ HỒ SƠ, LỊCH SỬ, RAG, VỀ BẠN — \
         điều gì về bản thân không có trong VỀ BẠN thì không được nói); câu hỏi đuôi có trùng tin trước không.\n\
         2) \"budget_check\": money_said = số tiền khách đã nói (nguyên văn, trống nếu chưa nói); money_type = khách đang có \
         bao nhiêu tiền / giá căn khách muốn / thu nhập / chưa nói; products_in_range = 2–4 sản phẩm trong RAG_CONTEXT có \
         TỔNG GIÁ hợp tài chính đó, mỗi mục \"dự án – loại căn – tổng giá – mua thẳng hay cần vay bao nhiêu %\". \
         Không có sản phẩm nào hợp thì để [] và nói thật trong tin.\n\
         3) Rồi mới viết reply_messages theo đúng phân tích đó.\n",
    );
    s
}

/// Danh sách ảnh được phép gửi + quy tắc chọn ảnh (trường "images_to_send").
fn image_rules(a: &AccountAi, offer: &[crate::images::ImageItem], profile: &Profile, max: usize) -> String {
    let ids = a.projects();
    let names: Vec<String> = crate::database_du_an::project_names()
        .into_iter()
        .filter(|(id, _)| ids.contains(id))
        .map(|(_, n)| format!("\"{n}\""))
        .collect();
    let project = match names.len() {
        0 => "dự án bạn đang tư vấn".to_string(),
        1 => format!("dự án {}", names[0]),
        _ => format!("các dự án {}", names.join(", ")),
    };
    let mut s = format!(
        "\n# ẢNH CÓ THỂ GỬI KÈM — ảnh thật của {project} (chính là dự án bạn đang bán; chọn bằng id trong trường \
         \"images_to_send\")\n"
    );
    // nhiều dự án: ghi tên dự án trước mô tả để AI không gửi nhầm ảnh dự án khác
    let owner: Vec<(String, String)> = if names.len() > 1 {
        crate::database_du_an::project_names()
            .into_iter()
            .filter(|(id, _)| ids.contains(id))
            .flat_map(|(pid, pname)| crate::images::list(&pid).into_iter().map(move |im| (im.id, pname.clone())))
            .collect()
    } else {
        vec![]
    };
    for i in offer {
        let tag = owner.iter().find(|(id, _)| *id == i.id).map(|(_, n)| format!("[{n}] ")).unwrap_or_default();
        s.push_str(&format!("- {}: {tag}{}\n", i.id, short(i.caption.trim(), 140)));
    }
    if !profile.sent_images.is_empty() && !ids.is_empty() {
        let all = crate::images::list_many(&ids);
        let sent: Vec<String> = profile
            .sent_images
            .iter()
            .filter_map(|id| all.iter().find(|i| &i.id == id))
            .map(|i| short(i.caption.trim(), 60))
            .collect();
        if !sent.is_empty() {
            s.push_str(&format!("Đã gửi cho khách này trước đây (KHÔNG gửi lại): {}\n", sent.join("; ")));
        }
    }
    s.push_str(&format!(
        "Quy tắc gửi ảnh:\n\
         - Chỉ chọn ảnh khi khách hỏi / muốn xem (ảnh, hình, mặt bằng, nhà mẫu, thực tế, tiến độ, vị trí…) hoặc khách đang \
         quan tâm sâu tới đúng thứ ảnh thể hiện. Chào hỏi, trêu đùa, hỏi chung chung, chưa rõ nhu cầu: images_to_send = [].\n\
         - Khách xin xem đúng thứ đã có ảnh khớp mô tả: GỬI LUÔN trong lượt này, không hỏi lại dự án / khu vực trước \
         (muốn hỏi thêm nhu cầu thì hỏi SAU câu dẫn).\n\
         - Tối đa {max} ảnh, chỉ ảnh có mô tả khớp đúng điều khách hỏi; không gửi cho đủ số, không gửi ảnh \"cho vui\".\n\
         - Khi có gửi ảnh: reply_messages có một câu dẫn ngắn (ví dụ \"Dạ em gửi anh ảnh mặt bằng căn 2PN nè\"); chỉ nói \
         những gì có trong mô tả ảnh. Ảnh được gửi SAU các tin chữ.\n\
         - Khách xin ảnh mà không có ảnh khớp: images_to_send = [], hỏi rõ khách muốn xem gì hoặc hẹn gửi sau — KHÔNG nói \
         là đã gửi.\n"
    ));
    s
}

/// Lọc lần cuối: bỏ câu chứa cụm sáo rỗng và câu hỏi đuôi đã gửi y hệt ở các tin trước (nếu tin còn lại nội dung).
fn polish(replies: Vec<String>, msgs: &[Msg]) -> Vec<String> {
    let norm = |s: &str| -> String {
        s.to_lowercase().chars().filter(|c| c.is_alphanumeric() || c.is_whitespace()).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let mine: Vec<String> = msgs.iter().rev().filter(|m| m.me).take(4).map(|m| m.text.clone()).collect();
    let sent: Vec<String> = mine.iter().flat_map(|m| sentences(m)).map(|x| norm(&x)).filter(|x| x.len() > 12).collect();
    // gần trùng: phần lớn các chữ của câu ngắn hơn nằm trong câu kia (đổi vài chữ vẫn là hỏi lại)
    let similar = |a: &str, b: &str| -> bool {
        let wa: std::collections::HashSet<&str> = a.split_whitespace().collect();
        let wb: std::collections::HashSet<&str> = b.split_whitespace().collect();
        let small = wa.len().min(wb.len());
        small >= 5 && wa.intersection(&wb).count() as f32 / small as f32 >= 0.75
    };
    // model đôi khi lẫn chữ Hán / Nhật / Hàn ("Cho em xin大致 khu vực…"): bỏ, trừ khi khách viết chữ đó
    let cust_cjk = msgs.iter().any(|m| !m.me && m.text.chars().any(is_cjk));
    let mut out = vec![];
    for r in replies {
        let r = if cust_cjk { r } else { strip_cjk(&r) };
        let parts = sentences(&r);
        let keep: Vec<String> = parts
            .iter()
            .filter(|p| {
                let n = norm(p);
                !BANNED.iter().any(|b| n.contains(b)) && !(n.len() > 12 && sent.iter().any(|x| *x == n || similar(x, &n)))
            })
            .cloned()
            .collect();
        let joined = keep.join(" ").trim().to_string();
        if !joined.is_empty() {
            out.push(joined);
        } else if parts.len() == 1 && out.is_empty() {
            // tin chỉ có một câu bị lọc: thà gửi còn hơn im lặng
            out.push(r);
        }
    }
    out
}

/// Tách câu theo . ! ? (giữ dấu câu và emoji đi kèm).
/// Chữ Hán / kana / Hangul.
fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF01..=0xFF5E)
}

fn strip_cjk(s: &str) -> String {
    if !s.chars().any(is_cjk) {
        return s.to_string();
    }
    let t: String = s.chars().map(|c| if is_cjk(c) { ' ' } else { c }).collect();
    t.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ").replace(" ,", ",").replace(" .", ".")
}

/// Câu nhắc chuyện tin trước bị chặn / không tới / "giờ em nhắn lại" — khách không cần biết, nghe như máy.
fn blocked_talk(s: &str) -> bool {
    // (không dùng "không tới" — "cách Thủ Thiêm không tới 10 phút" là câu bình thường)
    const K: [&str; 19] = [
        "bị chặn", "chặn tin", "chặn người lạ", "chưa nhận được",
        "không nhận được", "chưa thấy tin", "tin trước", "tin cũ", "tin lúc trước", "tin hôm trước", "tin em gửi lúc",
        "em nhắn lại", "con nhắn lại", "nhắn lại trực tiếp", "nhắn lại luôn", "giờ mới nói chuyện", "giờ mới nhắn",
        "nói chuyện trực tiếp", "nhắn trực tiếp",
    ];
    let n = s.to_lowercase();
    K.iter().any(|k| n.contains(k))
}

/// Bỏ các câu / vế câu (ngắt bằng " — ") nói chuyện tin trước bị chặn; viết hoa lại chữ đầu phần còn lại.
fn drop_blocked_talk(replies: Vec<String>) -> Vec<String> {
    let cap = |s: &str| -> String {
        let mut c = s.chars();
        match c.next() {
            Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
            None => String::new(),
        }
    };
    replies
        .into_iter()
        .filter_map(|r| {
            let mut keep: Vec<String> = vec![];
            for sen in sentences(&r) {
                let parts: Vec<&str> = sen.split(" — ").filter(|p| !blocked_talk(p)).collect();
                if parts.is_empty() {
                    continue;
                }
                let s = parts.join(" — ").replace("giới thiệu lại", "giới thiệu").replace("gọn lại", "gọn");
                keep.push(cap(s.trim()));
            }
            let s = keep.join(" ").trim().to_string();
            (!s.is_empty()).then_some(s)
        })
        .collect()
}

/// "cảm ơn anh đã đồng ý kết bạn" -> "cảm ơn anh đã kết bạn với em" (xưng "con" / "cháu" nếu tin đang xưng vậy).
fn thank_for_friend(replies: Vec<String>) -> Vec<String> {
    let all = replies.join(" ").to_lowercase();
    let words: Vec<String> = all.split(|c: char| !c.is_alphanumeric()).map(str::to_string).collect();
    let count = |w: &str| words.iter().filter(|x| *x == w).count();
    let me = if count("con") > count("em") && count("con") > 0 {
        "con"
    } else if count("cháu") > count("em") && count("cháu") > 0 {
        "cháu"
    } else {
        "em"
    };
    replies
        .into_iter()
        .map(|r| {
            let mut r = r
                .replace("đã đồng ý kết bạn", "đã kết bạn")
                .replace("đã chấp nhận kết bạn", "đã kết bạn")
                .replace("đã accept", "đã kết bạn")
                .replace("đã kết bạn với mình", "đã kết bạn");
            // "đã kết bạn" chưa có "với …" -> thêm "với em"
            let mut out = String::new();
            while let Some(i) = r.find("đã kết bạn") {
                let end = i + "đã kết bạn".len();
                out.push_str(&r[..end]);
                if !r[end..].starts_with(" với") {
                    out.push_str(" với ");
                    out.push_str(me);
                }
                r = r[end..].to_string();
            }
            out.push_str(&r);
            out
        })
        .collect()
}

fn sentences(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let chars: Vec<char> = s.chars().collect();
    for (i, ch) in chars.iter().enumerate() {
        cur.push(*ch);
        // emoji (😄 🙏 …) đứng cuối một ý cũng coi như hết câu
        let end = matches!(ch, '.' | '!' | '?') || (*ch as u32) >= 0x1F300;
        if end && chars.get(i + 1).map(|n| n.is_whitespace()).unwrap_or(false) {
            // dấu chấm trong số ("3.1 tỷ") không có khoảng trắng phía sau nên không bị tách
            out.push(cur.trim().to_string());
            cur.clear();
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// Ghi lại mỗi lượt AI soạn (để xem lại, chấm điểm, làm dữ liệu fine-tune sau này) — chỉ lưu trên máy.
fn log_turn(t: &Target, c: &Conv, task: &str, latest: &[String], out: &BotOutput) {
    if t.port == 0 || !crate::util::valid_id(&t.id) {
        return; // chạy thử
    }
    let now = now_local();
    let dir = crate::util::profiles_dir().join(&t.id).join("ai-log");
    let _ = std::fs::create_dir_all(&dir);
    let line = json!({
        "time": memory::now_str(),
        "conversation": c.name,
        "task": task,
        "customer": latest,
        "analysis": out.analysis,
        "type": out.conversation_type,
        "reply": out.reply_messages,
        "handoff": out.handoff_to_human,
        "handoff_reason": out.handoff_reason,
        "intent": out.lead_intent,
        "images": out.images,
        "budget_check": out.budget_check,
        "action": out.decision.action.map(reasoning::Action::as_str),
        "source_ids": out.decision.source_ids,
    });
    let path = dir.join(format!("{:04}-{:02}.jsonl", now.ymd.0, now.ymd.1));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        use std::io::Write;
        let _ = writeln!(f, "{line}");
    }
}

/// Việc AI cần làm trong lượt này.
enum Task {
    /// trả lời tin mới của khách (`nurturing` = khách đang bật chăm khách)
    Reply { nurturing: bool },
    /// chủ động nhắn hỏi thăm khách cũ: lần thứ `nth`, `unanswered` lần trước khách chưa trả lời,
    /// tin cuối trong hội thoại cách đây `since`
    /// `topic`: chủ đề lượt này theo kịch bản nhắn (None = AI tự chọn chủ đề chưa gửi)
    Nurture { nth: u32, unanswered: u32, since: String, last: bool, topic: Option<String> },
    /// khách chiến dịch vừa đồng ý kết bạn (~1 tiếng trước), chưa nhắn gì: nhắn một tin ngắn khơi chuyện.
    /// `blocked_pitch` = tin chào mời trước không tới khách (khách chặn tin người lạ)
    Accepted { blocked_pitch: bool },
}

/// Gọi Ollama /api/chat với prompt hệ thống (có hồ sơ khách, lịch sử, RAG) và ép đầu ra JSON.
fn generate(
    conn: &Connection,
    a: &AccountAi,
    t: &Target,
    c: &Conv,
    msgs: &[Msg],
    profile: &Profile,
    task: &Task,
    offer: &[crate::images::ImageItem],
) -> Result<BotOutput, String> {
    // sổ hội thoại lưu trên máy: đủ từ đầu cuộc trò chuyện (Zalo Web chỉ hiện vài chục tin cuối) — AI nhớ hết những gì
    // đã nói với khách, không hỏi lại / nói trái điều trước đó. Nhóm: chỉ dùng các tin đang hiện.
    let full: Vec<Msg> = if !c.group && t.port != 0 {
        let now: Vec<memory::HistMsg> = msgs
            .iter()
            .map(|m| memory::HistMsg { me: m.me, sender: m.sender.clone(), text: m.text.clone(), frame: m.frame.clone() })
            .collect();
        memory::history_update(&t.id, &c.id, &now)
            .into_iter()
            .map(|m| Msg { me: m.me, sender: m.sender, text: m.text, frame: m.frame })
            .collect()
    } else {
        msgs.to_vec()
    };
    let n = if c.group { a.context_messages.clamp(1, 100) as usize } else { full.len().clamp(1, HISTORY_PROMPT_MAX) };
    let recent = &full[full.len().saturating_sub(n)..];
    let speaker = |m: &Msg| -> String {
        if m.me {
            "Bạn".to_string()
        } else if c.group && !m.sender.is_empty() {
            m.sender.clone()
        } else if c.group {
            "Thành viên nhóm".to_string()
        } else {
            c.name.clone()
        }
    };
    // lịch sử k tin gần nhất (rút bớt khi prompt quá dài so với ngữ cảnh của model)
    let hist_of = |k: usize| -> String { transcript(&recent[recent.len().saturating_sub(k)..], &speaker) };
    // các tin khách gửi liên tiếp kể từ tin cuối của mình (đã gom nhờ thời gian chờ)
    let proactive = matches!(task, Task::Nurture { .. } | Task::Accepted { .. });
    let use_reasoning = !proactive && !c.group;
    let mut latest: Vec<String> =
        if proactive { vec![] } else { msgs.iter().rev().take_while(|m| !m.me).map(|m| m.text.clone()).collect() };
    latest.reverse();
    // tài chính khách (code tự đọc từ tin khách / hồ sơ): để AI chọn sản phẩm đúng tầm giá
    let older_cust: Vec<String> =
        msgs.iter().rev().filter(|m| !m.me).skip(latest.len()).take(12).map(|m| own_text(&m.text).to_string()).collect();
    let upfront_confirmed = use_reasoning && reasoning::upfront_concern_confirmed(&older_cust.iter().map(String::as_str).collect::<Vec<_>>(), &latest);
    let (money, income, money_fresh) =
        crate::budget::of_customer(&latest, &older_cust, profile.budget_or_range.as_deref().unwrap_or(""));
    let money_brief = crate::budget::brief(money.as_ref(), income.as_ref());
    let profile_json = serde_json::to_string_pretty(&json!({
        "conversation": profile.conversation,
        "name": profile.name,
        "needs": profile.needs,
        "budget_or_range": profile.budget_or_range,
        "timeline": profile.timeline,
        "key_notes": profile.key_notes,
        "lead_intent": profile.lead_intent,
        "previous_turns": profile.turns,
    }))
    .unwrap_or_default();
    // RAG: tìm trong Database dự án theo các tin mới của khách (+ tin trước đó nếu câu hỏi quá ngắn)
    let mut rag_parts: Vec<String> = vec![];
    if !a.knowledge.trim().is_empty() {
        rag_parts.push(a.knowledge.trim().to_string());
    }
    let mut rag_found: Vec<crate::database_du_an::Found> = vec![];
    let projects = if matches!(task, Task::Nurture { .. }) && !a.nurture_share_info { vec![] } else { a.projects() };
    let topic = match task {
        Task::Nurture { topic, .. } => topic.clone(),
        _ => None,
    };
    if !projects.is_empty() {
        let mut query = latest.join("\n");
        if proactive {
            // tin chủ động: tìm theo nhu cầu đã biết của khách + các tin gần nhất của khách
            let recent_cust: Vec<&str> = msgs.iter().rev().filter(|m| !m.me).take(3).map(|m| m.text.as_str()).collect();
            query = [
                topic.clone().unwrap_or_default(),
                profile.needs.clone().unwrap_or_default(),
                profile.budget_or_range.clone().unwrap_or_default(),
                profile.key_notes.join(". "),
                recent_cust.join("\n"),
            ]
            .iter()
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
            if query.trim().is_empty() {
                query = "thông tin mới, ưu đãi, tiến độ dự án".into();
            }
        } else if crate::database_du_an::normalize::word_count(&query) < 6 {
            if let Some(prev) = msgs.iter().rev().filter(|m| !m.me).nth(latest.len()) {
                query = format!("{}\n{query}", prev.text);
            }
        }
        if !proactive {
            // hỏi cọc / thanh toán: luôn kéo đoạn thông tin đặt cọc (không để AI tự nghĩ ra số tài khoản)
            if asks_payment(&query) {
                query.push_str("\nthông tin đặt cọc: số tài khoản nhận cọc, ngân hàng, chủ tài khoản, nội dung chuyển khoản, số tiền cọc");
            }
        }
        if !proactive {
            // tin ngắn / có "căn đó, dự án này…": thêm chủ đề đang bàn (câu trả lời gần nhất của mình, mã căn vừa nhắc)
            let lower = query.to_lowercase();
            let refers = ["đó", "này", "kia", "nó", "vậy", "còn", "căn trên", "ở trên"].iter().any(|w| lower.split_whitespace().any(|x| x.trim_matches(|c: char| !c.is_alphanumeric()) == *w));
            if refers || crate::database_du_an::normalize::word_count(&query) < 12 {
                let before: Vec<&Msg> = msgs.iter().rev().skip(latest.len()).take(6).collect();
                if let Some(mine) = before.iter().find(|m| m.me) {
                    query.push('\n');
                    query.push_str(&short(own_text(&mine.text), 300));
                }
                let codes = unit_codes(&before.iter().map(|m| m.text.as_str()).collect::<Vec<_>>().join("\n"));
                if !codes.is_empty() {
                    query.push('\n');
                    query.push_str(&codes.join(" "));
                }
            }
        }
        match crate::database_du_an::retrieve_many(&projects, &query, &conn.ollama_url, &conn.embed_model, 5) {
            Ok(found) if !found.is_empty() => {
                log(&format!(
                    "Trợ lý AI [{}]: lấy {} đoạn từ Database dự án (độ khớp cao nhất {:.2})",
                    t.name,
                    found.len(),
                    found.iter().map(|f| f.cosine).fold(0f32, f32::max)
                ));
                rag_found = found;
            }
            Ok(_) => log(&format!("Trợ lý AI [{}]: Database dự án không có đoạn nào liên quan", t.name)),
            Err(e) => log(&format!("Trợ lý AI [{}]: lỗi tìm Database dự án: {e}", t.name)),
        }
        // khách đã nói tài chính: kéo thêm bảng giá (tổng giá từng loại căn) của các dự án để AI so đúng tầm
        if let Some(m) = money.as_ref().filter(|m| m.kind != crate::budget::Kind::Income && !c.group) {
            // khách đang hỏi một dự án / khu vực cụ thể ("Ở Cần Giờ có k em"): lấy bảng giá của đúng dự án đó
            let named = named_projects(&latest.join("\n"), &projects);
            let (targets, names) = if named.is_empty() {
                (projects.clone(), String::new())
            } else {
                let names = crate::database_du_an::project_names()
                    .into_iter()
                    .filter(|(id, _)| named.contains(id))
                    .map(|(_, n)| n)
                    .collect::<Vec<_>>()
                    .join(", ");
                (named, names)
            };
            let q = format!(
                "bảng giá {names} tổng giá bán từng loại căn: studio, 1 phòng ngủ, 2 phòng ngủ, 3 phòng ngủ, nhà phố liền kề, \
                 biệt thự song lập — giá từ bao nhiêu tỷ một căn, căn rẻ nhất, khoảng {}",
                crate::budget::fmt(m.hi)
            );
            let kk = if names.is_empty() { 4 } else { 3 };
            if let Ok(extra) = crate::database_du_an::retrieve_many(&targets, &q, &conn.ollama_url, &conn.embed_model, kk) {
                let extra: Vec<_> = extra.into_iter().filter(|e| !rag_found.iter().any(|f| f.text == e.text)).collect();
                if !extra.is_empty() {
                    log(&format!(
                        "Trợ lý AI [{}]: khách nói tài chính {} — lấy thêm {} đoạn bảng giá",
                        t.name,
                        crate::budget::fmt(m.hi),
                        extra.len()
                    ));
                    // xen bảng giá vào sau 3 đoạn khớp nhất để khi rút gọn prompt vẫn còn
                    let tail = rag_found.split_off(rag_found.len().min(3));
                    let mut ex = extra.into_iter();
                    rag_found.extend(ex.by_ref().take(2));
                    rag_found.extend(tail);
                    rag_found.extend(ex);
                }
            }
        }
    }
    let rag_empty = rag_parts.is_empty() && rag_found.is_empty();
    // kho kịch bản tư vấn: tình huống giống tin khách nhất (khách chê giá, hỏi vợ, sợ pháp lý…) làm mẫu cách xử lý
    let playbook: Vec<crate::playbook::Unit> = if c.group || proactive || latest.is_empty() {
        vec![]
    } else {
        let mut q = latest.join("
");
        if crate::database_du_an::normalize::word_count(&q) < 5 {
            if let Some(prev) = msgs.iter().rev().filter(|m| !m.me).nth(latest.len()) {
                q = format!("{}
{q}", own_text(&prev.text));
            }
        }
        let found = crate::playbook::find(&q, &conn.ollama_url, &conn.embed_model, 3);
        if !found.is_empty() {
            log(&format!(
                "Trợ lý AI [{}]: dùng kịch bản: {}",
                t.name,
                found.iter().map(|u| u.label.as_str()).collect::<Vec<_>>().join(" | ")
            ));
        }
        found
    };
    // khách hỏi cọc / thanh toán: ghim nguyên văn tài liệu đặt cọc của các dự án (không phụ thuộc thứ hạng tìm kiếm)
    let deposit = if !proactive && asks_payment(&latest.join("\n")) { deposit_info(&projects) } else { String::new() };
    let is_gpt_oss = conn.model.contains("gpt-oss");
    // khách vừa nói tài chính / hỏi giá: cần so sánh nhiều sản phẩm -> cho gpt-oss nghĩ kỹ hơn ("medium")
    let deep = !proactive && !c.group && (money_fresh || asks_price(&latest.join("\n")));
    let think = if conn.think.is_empty() && is_gpt_oss {
        if deep { "medium".to_string() } else { "low".to_string() }
    } else {
        conn.think.clone()
    };
    let num_predict = conn.max_tokens.max(300) + match think.as_str() { "" | "off" | "false" | "none" => 0, "medium" | "high" => 2500, _ => 1000 };
    // Ollama cắt prompt dài hơn ngữ cảnh (bỏ mất phần đầu: vai trò, lịch sử, tài liệu) -> tự rút gọn cho vừa
    let budget = model_ctx(conn).saturating_sub(num_predict as usize + 300);
    let all_projects = a.projects();
    // mức 0: đầy đủ; 1: danh mục chỉ còn tên; 2: 3 đoạn tài liệu; 3: 60 tin lịch sử; 4: 2 đoạn, 16 tin
    let mut level = 0usize;
    let (sys, user_msg, rag, catalog, history, source_count) = loop {
    let history = hist_of(match level { 0..=2 => n, 3 => n.min(60), _ => n.min(16) });
    let k = match level { 0 | 1 => 8, 2 | 3 => 4, _ => 3 };
    let mut parts = rag_parts.clone();
    if !rag_found.is_empty() {
        parts.push(crate::database_du_an::format_context(&rag_found[..k.min(rag_found.len())]));
    }
    let rag = if parts.is_empty() { "(trống)".to_string() } else { parts.join("\n\n") };
    let catalog = project_catalog(&all_projects, conn, level == 0);

    let mut sys = load_prompt()
        .replace("{{CUSTOMER_PROFILE_JSON}}", &profile_json)
        .replace("{{CHAT_HISTORY}}", &format!("\n{history}\n"))
        .replace("{{RAG_CONTEXT}}", &format!("\n{rag}\n"))
        .replace(
            "{{LATEST_USER_MESSAGE}}",
            &if proactive {
                "\n(Không có tin mới — lượt này bạn CHỦ ĐỘNG nhắn chăm sóc khách, xem mục NHIỆM VỤ ở cuối)\n".to_string()
            } else {
                format!("\n{}\n", latest.join("\n"))
            },
        );
    sys.push_str(&format!(
        "\n\n# VAI TRÒ RIÊNG CỦA TÀI KHOẢN NÀY\n{}\n- Kênh: Zalo, bạn nhắn thay cho tài khoản \"{}\" trong {} \"{}\".\n- Cách xưng hô: {}.\n- Tổng độ dài các tin trả lời tối đa {} ký tự; không dùng markdown.\n{}",
        a.persona.trim(),
        t.name,
        if c.group { "nhóm" } else { "cuộc trò chuyện với" },
        c.name,
        if a.address_style.trim().is_empty() {
            "phù hợp ngữ cảnh".to_string()
        } else {
            // "em - anh/chị" là cài đặt, không phải chữ để chép nguyên văn vào tin nhắn
            a.address_style.trim().replace("anh/chị", "anh hoặc chị (tùy giới tính khách, không viết gạch chéo)")
        },
        a.max_chars,
        if c.group { "- Trong nhóm: chỉ trả lời người vừa nhắc tên bạn, ngắn gọn.\n" } else { "" }
    ));
    sys.push_str(
        "\n# QUY TẮC BÀN GIAO (ưu tiên cao nhất)\n\
         - Chỉ đặt handoff_to_human = true khi đúng một trong các điều kiện ở mục ĐIỀU KIỆN BÀN GIAO.\n\
         - Câu hỏi kiến thức chung, đời thường (du lịch, học tập, văn hóa, sức khỏe thường thức, mẹo vặt, chào hỏi…) \
         KHÔNG phải thông tin nội bộ: hãy tự trả lời bằng kiến thức nền, handoff_to_human = false.\n\
         - RAG_CONTEXT trống chỉ có nghĩa là chưa có tài liệu dự án; KHÔNG được vì thế mà bàn giao các câu hỏi chung.\n\
         - Câu hỏi đời tư, trêu đùa, thử thách (\"sao phải mua của em\", \"em kiếm bao nhiêu\", \"sao trả lời chậm\") \
         KHÔNG phải đàm phán hay phàn nàn: tự trả lời, handoff_to_human = false.\n\
         - Bàn giao nghĩa là chính bạn (người bán) sẽ tự nhắn tiếp sau: tin trong reply_messages viết kiểu \
         \"Dạ để em xem kỹ rồi nhắn anh liền nha\", KHÔNG nói \"chuyển cho người phụ trách / chuyên viên khác\".\n",
    );
    sys.push_str(DEAL_RULES);
    if !c.group {
        sys.push_str(&chat_style(a, c, msgs, profile, proactive));
    }
    sys.push_str(&craft_rules(a, t, c, recent));
    if !c.group && !proactive {
        // prompt dài quá phải rút gọn: bớt kịch bản trước
        let keep = match level { 0..=2 => playbook.len(), 3 => 1, _ => 0 };
        sys.push_str(&crate::playbook::section(&playbook[..keep.min(playbook.len())]));
    }
    // danh mục dự án đang bán: để trả lời được "em bán dự án gì" và không nhận vơ khu vực / dự án không có
    if !catalog.is_empty() {
        sys.push_str(&format!(
            "\n# DỰ ÁN BẠN ĐANG PHÂN PHỐI (chỉ các dự án này — không có dự án, khu vực nào khác)\n{catalog}\n\
             - Khách hỏi khu vực / dự án KHÔNG có trong danh sách (ví dụ một quận khác): nói thật là hiện bên em chưa phân phối ở đó, \
             rồi giới thiệu dự án gần / hợp nhu cầu nhất trong danh sách. TUYỆT ĐỐI không nhận là có.\n"
        ));
    }
    if !proactive {
        sys.push_str(&format!(
            "\n# HIỂU MẠCH HỘI THOẠI (bắt buộc, làm trong \"analysis\" trước khi viết)\n\
             - Trong LỊCH SỬ: \"Bạn\" là tin của chính bạn (tài khoản \"{me}\"); tên khác là người đang chat. [giờ:phút] là giờ gửi, \
             \"— ngày … —\" / \"— X giờ sau —\" đánh dấu khoảng thời gian; \"[trả lời tin của X: \"…\"]\" là đoạn được trích để trả lời \
             — câu mới nằm sau đoạn đó.\n\
             - Đọc CẢ mạch gần nhất rồi mới hiểu tin mới: tin mới thường nối tiếp chuyện vừa nói. Từ ngắn như \"chốt\", \"ok\", \
             \"được\", \"đi\", \"căn đó\", \"nó\", \"vậy còn…\" phải hiểu theo các tin ngay trước, KHÔNG hiểu tách rời \
             (ví dụ đang bàn đi nhà sách mà người ta nhắn \"Chốt!\" là chốt đi nhà sách, không phải chốt mua nhà).\n\
             - Trong \"analysis\" ghi rõ: tin mới đang nối tiếp chuyện gì, các chữ \"đó / này / nó\" chỉ cái gì (mã căn, dự án…).\n\
             - Tin cách đây nhiều giờ / nhiều ngày là chuyện cũ: chỉ dùng làm bối cảnh, trả lời chuyện mới nhất.\n\
             \n# LOẠI HỘI THOẠI (trường \"conversation_type\")\n\
             - \"khach_hang\": người đang hỏi / quan tâm mua, thuê, đầu tư bất động sản, hoặc khách cũ.\n\
             - \"noi_bo\": đồng nghiệp, sale, quản lý trao đổi công việc (giỏ hàng, giá, chính sách, khách…).\n\
             - \"rieng_tu\": bạn bè, người thân, chuyện đời thường không liên quan công việc (ăn uống, đi chơi, mua sắm, \
             sinh nhật, hỏi thăm riêng…). Khi \"rieng_tu\": reply_messages = [] — KHÔNG trả lời thay người dùng chuyện riêng.\n\
             - Phân loại theo CẢ lịch sử, không theo một tin lẻ.\n\
             \n# TIỀN BẠC & TÀI KHOẢN (tuyệt đối)\n\
             - Số tài khoản, ngân hàng, tên chủ tài khoản, nội dung chuyển khoản, số tiền / % đặt cọc, lịch thanh toán: \
             CHỈ nêu đúng nguyên văn như trong RAG_CONTEXT. Không có trong tài liệu thì nói \"em gửi anh thông tin cọc chính thức \
             ngay\" (bàn giao cho người thật) — CẤM tự đặt ra hay đoán, kể cả làm ví dụ.\n",
            me = t.name
        ));
        if !deposit.is_empty() {
            sys.push_str(&format!(
                "\n# THÔNG TIN ĐẶT CỌC CHÍNH THỨC (khách đang hỏi cọc / thanh toán: dùng NGUYÊN VĂN số tài khoản, ngân hàng, \
                 chủ tài khoản, nội dung chuyển khoản dưới đây; điều gì không có ở đây như số tiền / % cọc thì không tự nêu)\n{deposit}\n\
                 → Khi hướng dẫn cọc phải gửi ĐỦ 4 ý: SỐ TÀI KHOẢN, chủ tài khoản, ngân hàng, nội dung chuyển khoản (thay <mã căn> \
                 bằng mã căn khách chốt).\n"
            ));
        }
    }
    if !proactive && c.group {
        sys.push_str(
            "\n# TRẢ LỜI TRONG NHÓM (người hỏi là đồng nghiệp / sale hỏi về giỏ hàng — bắt buộc)\n\
             - Trả lời THẲNG vào câu hỏi bằng dữ liệu trong RAG_CONTEXT: mã căn, phân khu, loại căn, diện tích, hướng, \
             giá, tình trạng. KHÔNG hỏi lại mục đích mua, ngân sách, khu vực như hỏi khách; không chào hỏi dài.\n\
             - \"Rẻ nhất / đắt nhất / dưới X tỷ / còn căn nào…\": tra Bảng giá tóm tắt (đã sắp theo giá) và nêu đúng căn, \
             nhiều căn thì liệt kê tối đa 5 căn, mỗi căn một dòng ngắn: mã căn – loại – diện tích đất – giá – tình trạng.\n\
             - Hỏi phiếu tính giá / link: chép NGUYÊN VĂN đường link có trong tài liệu, không sửa chữ nào.\n\
             - Hỏi ảnh căn: nêu đúng mã căn trong câu trả lời, hệ thống sẽ tự gửi ảnh chỉ căn đó kèm theo — \
             không nói \"em không gửi được ảnh\".\n\
             - Với yêu cầu rõ như \"căn rẻ nhất\", tìm căn còn hàng có giá thấp nhất. Nếu có nhiều mã căn phù hợp với câu khách nhắc, hỏi lại mã căn.\n\
             - Căn \"Đang lock\" / \"Đã bán\" vẫn nêu đúng tình trạng, không giới thiệu như căn còn hàng.\n\
             - Dữ liệu không có thì nói thẳng là giỏ hàng hiện chưa có thông tin đó.\n",
        );
    } else if !proactive {
        if rag_empty && catalog.is_empty() {
            sys.push_str(
                "\n# CHƯA CÓ DỮ LIỆU DỰ ÁN\nBạn chưa được cấp tài liệu dự án nào: CẤM nêu tên dự án, khu vực, loại hình, giá, diện tích \
                 hay bất kỳ con số nào về sản phẩm. Hỏi nhu cầu của khách (khu vực, mục đích, tài chính) và nói sẽ gửi thông tin phù hợp.\n",
            );
        } else {
            sys.push_str(
                "\n# CÁCH TƯ VẤN (như một sale giỏi — bắt buộc)\n\
                 - Khách hỏi chung (\"bên em bán dự án gì\"): giới thiệu ngắn 2–3 dự án trong danh sách, mỗi dự án một điểm nổi bật \
                 cụ thể (vị trí, loại hình, tầm giá nếu có trong RAG_CONTEXT), rồi hỏi khách quan tâm khu nào / mua để ở hay đầu tư.\n\
                 - Khách hỏi về một dự án / phân khu / loại sản phẩm: ĐƯA THÔNG TIN TRƯỚC — 2–4 dữ kiện cụ thể nhất lấy từ RAG_CONTEXT \
                 (vị trí, chủ đầu tư, loại hình, diện tích, giá / khoảng giá, tiến độ, chính sách thanh toán…). Sau đó mới hỏi MỘT câu \
                 để khoanh nhu cầu. Không được chỉ hỏi suông khi RAG_CONTEXT đã có thông tin.\n\
                 - Khách đã nêu tài chính / loại sản phẩm (ví dụ \"nhà phố 15 tỷ\"): đề xuất ngay 1–2 lựa chọn khớp nhất trong \
                 RAG_CONTEXT kèm con số; không có cái khớp đúng thì nói thật và đưa lựa chọn gần nhất.\n\
                 - Khách đã quan tâm rõ: mời một bước tiếp theo cụ thể (gửi bảng giá / ảnh / mặt bằng, hẹn xem nhà mẫu, gọi điện).\n\
                 - MỌI con số (giá, diện tích, số phòng, số tầng, %, năm bàn giao…) phải lấy đúng từ RAG_CONTEXT hoặc danh sách dự án. \
                 Không có thì KHÔNG đoán — nói sẽ gửi bảng giá / thông tin chi tiết.\n\
                 - Có thể dùng 2 tin: tin đầu là thông tin, tin sau là câu hỏi / lời mời.\n",
            );
            sys.push_str(&money_brief);
            sys.push_str(ADVISE_BY_BUDGET);
        }
    } else if proactive && !money_brief.is_empty() {
        sys.push_str(&money_brief);
    }
    if use_reasoning {
        sys.push_str(reasoning::RULES);
        if upfront_confirmed {
            sys.push_str("\nKhách đã xác nhận đang lo KHOẢN ĐÓNG BAN ĐẦU. Bám đúng điểm đó. Đừng hỏi lại khách lo tổng giá, khoản đóng ban đầu hay khoản trả hàng tháng. Nếu cần thêm dữ kiện, chỉ hỏi chi tiết còn thiếu để đối chiếu khoản đóng ban đầu.\n");
        }
    }
    let max_images = if proactive { a.nurture_images.clamp(1, 5) } else { a.images_per_turn.clamp(1, 5) } as usize;
    if !offer.is_empty() {
        sys.push_str(&image_rules(a, offer, profile, max_images));
    }
    let goal =if a.nurture_goal.trim().is_empty() { crate::ai::DEFAULT_NURTURE_GOAL } else { a.nurture_goal.trim() };
    let human_style = "- Nhắn như một tư vấn viên thật đang chat Zalo: câu ngắn, tự nhiên, có cảm xúc, đúng xưng hô; \
         gọi tên khách nếu biết; không liệt kê gạch đầu dòng, không giọng quảng cáo, không chào hỏi sáo rỗng.\n\
         - Không bịa giá, ưu đãi, pháp lý ngoài RAG_CONTEXT.\n";
    let user_msg = match task {
        Task::Reply { nurturing: true } => {
            sys.push_str(&format!(
                "\n# KHÁCH ĐANG ĐƯỢC CHĂM SÓC\nĐây là khách cũ đang được chăm sóc lại. Trả lời đúng câu khách hỏi trước, \
                 rồi khéo léo hỏi thêm một câu để hiểu nhu cầu, hướng tới mục tiêu: {goal}\n{human_style}"
            ));
            "Hãy trả lời tin nhắn mới nhất của khách. Chỉ trả về đúng một đối tượng JSON theo định dạng đã quy định."
        }
        Task::Reply { nurturing: false } => {
            "Hãy trả lời tin nhắn mới nhất của khách. Chỉ trả về đúng một đối tượng JSON theo định dạng đã quy định."
        }
        Task::Nurture { nth, unanswered, since, last, topic } => {
            let topic_line = match topic {
                Some(t) => format!("- CHỦ ĐỀ LƯỢT NÀY (theo kịch bản của người bán): {t}\n"),
                None => "- Kịch bản đã hết: tự chọn MỘT chủ đề hữu ích chưa từng gửi (xem LỊCH SỬ), hợp nhu cầu khách.\n".into(),
            };
            let share = if a.nurture_share_info && !rag_empty {
                "- ĐƯA THÔNG TIN TRƯỚC, HỎI SAU: tin đầu chia sẻ thông tin CỤ THỂ đúng chủ đề lấy từ RAG_CONTEXT (con số, mốc \
                 thời gian, tên phân khu / loại căn…), 1–2 ý ngắn, không chép nguyên đoạn; sau đó mới hỏi một câu. \
                 Không chỉ hỏi suông. RAG_CONTEXT không có gì đúng chủ đề thì chọn ý khác trong RAG_CONTEXT hợp nhu cầu khách.\n"
            } else {
                ""
            };
            let photos = if offer.is_empty() {
                String::new()
            } else {
                format!(
                    "- Lượt chủ động này ĐƯỢC gửi ảnh dù khách chưa hỏi (khác quy tắc gửi ảnh ở trên): chọn tối đa {max_images} ảnh \
                     khớp đúng chủ đề / nhu cầu khách trong \"images_to_send\" và nhắc ngắn trong tin (\"em gửi anh ảnh … nha\"). \
                     Không có ảnh khớp thì để [].\n"
                )
            };
            sys.push_str(&format!(
                "\n# NHIỆM VỤ: CHỦ ĐỘNG CHĂM SÓC KHÁCH CŨ\n\
                 - Lượt này KHÔNG có tin mới của khách: bạn chủ động nhắn trước (lần chăm thứ {nth}). \
                 Tin cuối cùng trong hội thoại cách đây {since}. Số lần bạn đã nhắn chăm mà khách chưa trả lời: {unanswered}.\n\
                 - Mục tiêu: {goal}\n\
                 {topic_line}{share}{photos}\
                 - Đọc kỹ LỊCH SỬ và HỒ SƠ KHÁCH: nhắc đúng chuyện cụ thể khách từng hỏi / quan tâm; \
                 RAG_CONTEXT trống thì TUYỆT ĐỐI không nêu tin tức, tiến độ, giá hay ưu đãi nào — chỉ hỏi thăm và hỏi nhu cầu. \
                 Kết thúc bằng một câu hỏi mở, dễ trả lời.\n\
                 - Viết 1–2 tin, tổng dưới 400 ký tự. KHÔNG lặp lại nội dung các tin bạn đã gửi trước đó.\n\
                 - Khách càng nhiều lần chưa trả lời thì nhắn càng ngắn, nhẹ nhàng, không nhắc lại y nguyên lời mời cũ.\n\
                 {}\
                 - Nếu lịch sử cho thấy khách đã mua xong, đã từ chối rõ ràng, khó chịu hoặc bảo đừng nhắn nữa: \
                 reply_messages = [] và handoff_to_human = true, handoff_reason nêu lý do. Ngoài ra handoff_to_human = false.\n\
                 {human_style}{}",
                if rag_empty {
                    "- Bạn KHÔNG có tin tức mới nào về dự án: CẤM nói dự án \"vừa có\", \"mới cập nhật\", \"có tiện ích mới\" \
                     hay bất cứ điều gì mới. Chỉ hỏi thăm kế hoạch / nhu cầu hiện tại của khách.\n"
                } else {
                    ""
                },
                if *last {
                    "- ĐÂY LÀ LẦN NHẮN CUỐI: hỏi thăm thật ngắn và nói khéo rằng nếu anh/chị chưa có nhu cầu thì \
                     em không làm phiền nữa, khi cần cứ nhắn em.\n"
                } else {
                    ""
                }
            ));
            "Hãy viết tin nhắn chủ động chăm sóc khách theo mục NHIỆM VỤ. Chỉ trả về đúng một đối tượng JSON theo định dạng đã quy định."
        }
        Task::Accepted { blocked_pitch } => {
            sys.push_str(&format!(
                "\n# NHIỆM VỤ: KHÁCH VỪA ĐỒNG Ý KẾT BẠN\n\
                 - Khách vừa đồng ý lời mời kết bạn của bạn (khoảng 1 tiếng trước) nhưng chưa nhắn gì. Bạn chủ động nhắn MỘT tin \
                 ngắn, tự nhiên như người thật (dưới 300 ký tự): mở đầu đúng kiểu \"cảm ơn anh/chị đã kết bạn với em\"                  (gọi chú/cô thì \"với con\"; KHÔNG viết \"đồng ý kết bạn\" hay \"accept\"), {}, rồi kết thúc bằng ĐÚNG MỘT câu hỏi \
                 mở, dễ trả lời (ví dụ tìm hiểu để ở hay đầu tư, có muốn em gửi mặt bằng / bảng giá phù hợp không).\n\
                 - TUYỆT ĐỐI KHÔNG nhắc chuyện tin trước / tin cũ bị chặn, không tới, chưa nhận được, không xin lỗi vì nhắn, \
                 không viết \"nhắn lại\", \"giờ mới nói chuyện được\", \"nhắn trực tiếp cho dễ trao đổi\" — khách không cần biết \
                 chuyện đó, nghe rất máy móc. Viết như tin đầu tiên tự nhiên sau khi kết bạn.\n\
                 - KHÔNG lặp lại nguyên văn tin chào mời cũ, không liệt kê dài, không markdown, không nhắc tới thiệp / sticker.\n\
                 - RAG_CONTEXT trống thì không nêu giá, ưu đãi hay con số nào.\n\
                 - Nếu lịch sử cho thấy khách đã từ chối / khó chịu / bảo đừng nhắn: reply_messages = [] và handoff_to_human = true, \
                 handoff_reason nêu lý do. Ngoài ra handoff_to_human = false.\n{human_style}",
                if *blocked_pitch {
                    "khách CHƯA đọc tin giới thiệu nào của bạn, nên giới thiệu thật gọn 1–2 ý nổi bật nhất của dự án lấy từ \
                     RAG_CONTEXT, như lần đầu nói chuyện (không nói vì sao bây giờ mới giới thiệu)"
                } else {
                    "nhắc thật gọn ý chính của tin chào mời bạn đã gửi (xem LỊCH SỬ), không chép lại"
                }
            ));
            "Hãy viết tin nhắn theo mục NHIỆM VỤ. Chỉ trả về đúng một đối tượng JSON theo định dạng đã quy định."
        }
    };
    let est = est_tokens(&sys) + est_tokens(user_msg);
    if est <= budget || level >= 4 {
        if level > 0 {
            log(&format!(
                "Trợ lý AI [{}]: prompt dài, đã rút gọn mức {level} (~{est} token, ngữ cảnh còn {budget}){}",
                t.name,
                if est > budget { " — vẫn dài, nên tăng OLLAMA_CONTEXT_LENGTH" } else { "" }
            ));
        }
        break (sys, user_msg, rag, catalog, history, k.min(rag_found.len()));
    }
    level += 1;
    };

    let messages = json!([
        { "role": "system", "content": sys },
        { "role": "user", "content": user_msg }
    ]);
    // Ollama làm từng yêu cầu một: lượt này có thể phải xếp hàng sau lượt của tài khoản khác / chiến dịch
    let timeout = crate::ai::call_timeout(conn).max(Duration::from_secs(240));
    // nghĩ kỹ ("medium") lâu hơn: nới thời gian chờ để không bị cắt giữa chừng
    let timeout = if think == "medium" || think == "high" { timeout.max(Duration::from_secs(300)) } else { timeout };
    // gpt-oss luôn suy nghĩ trước khi trả lời: mặc định mức "low" và chừa thêm token cho phần suy nghĩ
    // (think / num_predict tính ở trên), nếu không câu trả lời có thể bị cắt mất
    let max_images = if proactive { a.nurture_images.clamp(1, 5) } else { a.images_per_turn.clamp(1, 5) } as usize;
    let image_ids: Vec<String> = offer.iter().map(|i| i.id.clone()).collect();
    let call = |messages: &Value, with_format: bool| -> Result<(u16, String), String> {
        let mut body = json!({
            "model": conn.model,
            "messages": messages,
            "stream": false,
            "options": {
                "temperature": conn.temperature,
                "top_p": conn.top_p.clamp(0.05, 1.0),
                "repeat_penalty": conn.repeat_penalty.clamp(1.0, 2.0),
                "num_predict": num_predict
            }
        });
        if with_format {
            let mut schema = output_schema(&image_ids, max_images);
            if use_reasoning {
                schema["properties"]["decision"] = reasoning::Decision::schema();
                if let Some(required) = schema["required"].as_array_mut() {
                    required.push(json!("decision"));
                }
            }
            body["format"] = schema;
        }
        if !think.is_empty() {
            body["think"] = crate::ai::think_value(&think);
        }
        crate::ai::chat_call(conn, &body, timeout)
    };
    // hàng đợi AI: khách đang chờ được ưu tiên; giữ lượt tới khi soạn xong (kể cả các lần soạn lại)
    let _slot = crate::ai::ai_slot(
        if proactive { crate::ai::Prio::Normal } else { crate::ai::Prio::High },
        &format!("{} {} [{}]", if proactive { "chăm khách" } else { "trả lời" }, c.name, t.name),
    );
    let (mut status, mut resp) = call(&messages, true)?;
    if status != 200 {
        // một số model không hỗ trợ ép cấu trúc: thử lại không ép, vẫn đọc JSON trong câu trả lời
        log(&format!("Trợ lý AI: Ollama từ chối format JSON ({status}), thử lại không ép"));
        (status, resp) = call(&messages, false)?;
    }
    if status != 200 {
        return Err(format!("Ollama trả về {status}: {}", short(&resp, 200)));
    }
    let v: Value = serde_json::from_str(&resp).map_err(|e| format!("đọc phản hồi Ollama lỗi: {e}"))?;
    if let Some(pt) = v["prompt_eval_count"].as_u64() {
        log(&format!(
            "Trợ lý AI [{}]: prompt {pt} token (ước lượng {}, ngữ cảnh model {})",
            t.name,
            est_tokens(&sys) + est_tokens(user_msg),
            model_ctx(conn)
        ));
    }
    let mut out = parse_output(v["message"]["content"].as_str().unwrap_or(""));
    if !out.parsed {
        // JSON sai: hỏi lại một lần (lần sau thường đúng); vẫn sai thì dùng phần cứu được
        log(&format!("Trợ lý AI [{}]: AI trả về JSON sai, soạn lại", t.name));
        if let Ok((200, resp2)) = call(&messages, true) {
            if let Ok(v2) = serde_json::from_str::<Value>(&resp2) {
                let again = parse_output(v2["message"]["content"].as_str().unwrap_or(""));
                if again.parsed || out.reply_messages.is_empty() {
                    out = again;
                }
            }
        }
    }
    if !out.parsed && out.reply_messages.iter().any(|r| r.contains("\"reply_messages\"") || r.trim_start().starts_with('{')) {
        return Err("AI trả về JSON hỏng, bỏ lượt này".into());
    }
    // chặn số liệu bịa: giá / diện tích / số phòng… không có trong tài liệu, lịch sử hay hồ sơ -> soạn lại một lần,
    // vẫn bịa thì bỏ các câu đó
    let sources = format!(
        "{rag}\n{catalog}\n{history}\n{profile_json}\n{}\n{}\n{}\n{deposit}\n{money_brief}",
        a.seller_info,
        a.knowledge,
        latest.join("\n")
    );
    let bad = invented_numbers(&out.reply_messages.join("\n"), &sources);
    // số có thật nhưng của dự án khác (ví dụ giá nhà phố Hóc Môn gán cho Cần Giờ)
    let ptexts = if rag_found.is_empty() { vec![] } else { project_texts(&all_projects) };
    let attrib_extra = format!("{}\n{money_brief}\n{}", latest.join("\n"), a.knowledge);
    let wrong = wrong_project_numbers(&out.reply_messages, &ptexts, &attrib_extra);
    if !bad.is_empty() || !wrong.is_empty() {
        let mut fix = String::new();
        if !bad.is_empty() {
            log(&format!("Trợ lý AI [{}]: AI nêu số liệu không có trong tài liệu ({}), soạn lại", t.name, bad.join(", ")));
            fix.push_str(&format!(
                "- Lần soạn trước bạn đã nêu các con số KHÔNG có trong RAG_CONTEXT / danh sách dự án: {}. \
                 Chỉ dùng con số có thật trong tài liệu; không có thì không nêu số, nói sẽ gửi thông tin chi tiết.\n",
                bad.join(", ")
            ));
        }
        for (sen, nums, names) in &wrong {
            log(&format!("Trợ lý AI [{}]: AI gán số {} cho {} nhưng tài liệu dự án đó không có, soạn lại", t.name, nums.join(", "), names));
            fix.push_str(&format!(
                "- Câu \"{}\": các con số {} KHÔNG có trong tài liệu của {} (đó là số của dự án khác). Mỗi giá / diện tích phải lấy \
                 từ đoạn RAG_CONTEXT ghi đúng \"dự án …\" đó; dự án này không có sản phẩm ở mức giá đó thì nói thật mức thấp nhất của nó.\n",
                short(sen, 160),
                nums.join(", "),
                names
            ));
        }
        let mut sys2 = sys.clone();
        sys2.push_str(&format!("\n# SỬA LỖI (bắt buộc)\n{fix}Viết lại cho đúng.\n"));
        let messages2 = json!([{ "role": "system", "content": sys2 }, { "role": "user", "content": user_msg }]);
        if let Ok((200, resp2)) = call(&messages2, true) {
            if let Ok(v2) = serde_json::from_str::<Value>(&resp2) {
                let again = parse_output(v2["message"]["content"].as_str().unwrap_or(""));
                if again.parsed && !again.reply_messages.is_empty() {
                    out = again;
                }
            }
        }
        let still = invented_numbers(&out.reply_messages.join("\n"), &sources);
        let still_wrong: Vec<String> =
            wrong_project_numbers(&out.reply_messages, &ptexts, &attrib_extra).into_iter().map(|(s, _, _)| s).collect();
        if !still.is_empty() || !still_wrong.is_empty() {
            log(&format!(
                "Trợ lý AI [{}]: vẫn còn số liệu sai ({}{}), bỏ các câu đó",
                t.name,
                still.join(", "),
                if still_wrong.is_empty() { String::new() } else { format!("; {} câu gán sai dự án", still_wrong.len()) }
            ));
            out.reply_messages = out
                .reply_messages
                .iter()
                .map(|m| {
                    sentences(m)
                        .into_iter()
                        .filter(|s| invented_numbers(s, &sources).is_empty() && !still_wrong.contains(s))
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .filter(|m| !m.trim().is_empty())
                .collect();
        }
    }
    // khách vừa nói số tiền mình có mà AI chỉ nêu các khoản nhỏ hơn nhiều (nhầm vốn tự có / booking với giá căn,
    // hoặc chào căn quá rẻ): soạn lại một lần với lời nhắc cụ thể
    if let Some(m) = money.as_ref().filter(|m| m.kind == crate::budget::Kind::Cash && money_fresh && !c.group && !proactive) {
        let said = latest.join(" ").to_lowercase();
        let asks_small = ["booking", "cọc", "giữ chỗ", "góp", "vay", "tháng", "phí", "lãi"].iter().any(|w| said.contains(w));
        if let Some(max) = crate::budget::too_low(&out.reply_messages.join("\n"), m.hi).filter(|_| !asks_small) {
            log(&format!(
                "Trợ lý AI [{}]: khách có {} mà AI chỉ nêu tới {} — soạn lại cho đúng tầm",
                t.name,
                crate::budget::fmt(m.hi),
                crate::budget::fmt(max)
            ));
            let mut sys2 = sys.clone();
            sys2.push_str(&format!(
                "\n# SỬA LỖI (bắt buộc)\nKhách có khoảng {} nhưng lần soạn trước bạn chỉ nêu các khoản tới {} — đó là nhầm \
                 \"vốn tự có / booking / thanh toán đợt đầu\" thành giá căn, hoặc chào căn quá rẻ so với tài chính khách. \
                 Viết lại: giới thiệu 2–3 sản phẩm có TỔNG GIÁ đúng tầm theo mục TÀI CHÍNH KHÁCH (ghi rõ tổng giá từng loại; \
                 khoản vốn tự có chỉ nêu kèm tổng giá và tỷ lệ vay).\n",
                crate::budget::fmt(m.hi),
                crate::budget::fmt(max)
            ));
            let messages2 = json!([{ "role": "system", "content": sys2 }, { "role": "user", "content": user_msg }]);
            if let Ok((200, resp2)) = call(&messages2, true) {
                if let Ok(v2) = serde_json::from_str::<Value>(&resp2) {
                    let again = parse_output(v2["message"]["content"].as_str().unwrap_or(""));
                    let again_bad = invented_numbers(&again.reply_messages.join("\n"), &sources);
                    if again.parsed && !again.reply_messages.is_empty() && again_bad.is_empty() {
                        out = again;
                    } else if !again_bad.is_empty() {
                        log(&format!("Trợ lý AI [{}]: bản soạn lại có số liệu bịa ({}), giữ bản cũ", t.name, again_bad.join(", ")));
                    }
                }
            }
        }
    }
    // không bao giờ nói khách "nhầm"
    out.reply_messages = out
        .reply_messages
        .iter()
        .map(|m| sentences(m).into_iter().filter(|x| !crate::budget::blames_customer(x)).collect::<Vec<_>>().join(" "))
        .filter(|m| !m.trim().is_empty())
        .collect();
    if use_reasoning {
        out.decision.source_ids.retain(|&id| (1..=source_count as u64).contains(&id));
        if out.decision.action == Some(reasoning::Action::Handoff) && !out.handoff_reason.trim().is_empty() {
            out.handoff_to_human = true;
        }
        let lacks_payment_source = source_count == 0 && deposit.trim().is_empty() && a.knowledge.trim().is_empty() && a.seller_info.trim().is_empty();
        if lacks_payment_source {
            reasoning::remove_unsupported_payment_claims(&mut out.reply_messages);
        }
        if upfront_confirmed {
            reasoning::remove_repeated_payment_question(&mut out.reply_messages);
            if lacks_payment_source && !out.handoff_to_human && matches!(out.conversation_type.as_str(), "khach_hang") {
                let has_unit = !unit_codes(&history).is_empty();
                out.reply_messages = vec![if has_unit {
                    "Dạ, khoản đóng ban đầu của căn này cần đối chiếu với bảng thanh toán trước khi mình tính tiếp ạ.".into()
                } else {
                    "Dạ, mình xem riêng khoản đóng ban đầu nha anh. Anh đang xem mã căn nào để em đối chiếu với bảng thanh toán ạ?".into()
                }];
                out.decision.action = Some(if has_unit { reasoning::Action::Answer } else { reasoning::Action::Clarify });
                out.images.clear();
            }
        }
        if out.decision.action == Some(reasoning::Action::Clarify) {
            reasoning::keep_one_question(&mut out.reply_messages);
        }
    }
    // AI nhận là đã / sẽ tự làm việc giao dịch (lock, cọc, hợp đồng, chuyển tiền, mã QR): không để tin đó tự gửi đi —
    // bật bàn giao (chế độ Tự động: không gửi, tạm dừng hội thoại, báo bạn; chế độ Gợi ý: vẫn điền bản nháp để bạn sửa)
    if let Some(p) = deal_claim(&out.reply_messages.join("\n")) {
        log(&format!("Trợ lý AI [{}]: câu trả lời cho \"{}\" nhận làm việc giao dịch (\"{p}\") — chuyển người thật", t.name, c.name));
        out.handoff_to_human = true;
        let why = format!("AI định nhắn \"{p}\" — việc giao dịch cần bạn tự xác nhận");
        out.handoff_reason =
            if out.handoff_reason.trim().is_empty() { why } else { format!("{} ({why})", out.handoff_reason.trim()) };
    }
    if !out.analysis.trim().is_empty() {
        log(&format!("Trợ lý AI [{}]: phân tích \"{}\": {}", t.name, c.name, short(out.analysis.trim(), 300)));
    }
    if !out.budget_check.is_empty() {
        log(&format!("Trợ lý AI [{}]: đối chiếu tài chính: {}", t.name, short(&out.budget_check, 300)));
    }
    let kind = match task {
        Task::Reply { nurturing: true } => "reply-nurture",
        Task::Reply { nurturing: false } => "reply",
        Task::Nurture { .. } => "nurture",
        Task::Accepted { .. } => "accepted",
    };
    log_turn(t, c, kind, &latest, &out);
    Ok(out)
}

/// Danh mục dự án của tài khoản: tên + một đoạn tổng quan (vị trí, chủ đầu tư, loại hình, giá) lấy từ Database dự án.
/// Đoạn tổng quan được nhớ lại theo (id, số đoạn) để không tìm lại mỗi lượt.
fn project_catalog(ids: &[String], conn: &Connection, with_overview: bool) -> String {
    static CACHE: OnceLock<Mutex<HashMap<String, (usize, String)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let all = crate::database_du_an::store::list();
    let mut out = String::new();
    for id in ids {
        let Some((_, name, _, chunks)) = all.iter().find(|(pid, ..)| pid == id) else { continue };
        if !with_overview {
            out.push_str(&format!("- {name}\n"));
            continue;
        }
        let cached = cache.lock().ok().and_then(|c| c.get(id).filter(|(n, _)| n == chunks).map(|(_, s)| s.clone()));
        let overview = match cached {
            Some(s) => s,
            None => {
                let q = "tổng quan dự án vị trí chủ đầu tư quy mô loại hình sản phẩm giá bán";
                let s = crate::database_du_an::retrieve(id, q, &conn.ollama_url, &conn.embed_model, 1)
                    .ok()
                    .and_then(|f| f.into_iter().next())
                    .map(|f| {
                        let t: String = f.text.split_whitespace().collect::<Vec<_>>().join(" ");
                        short(&t, 500)
                    })
                    .unwrap_or_default();
                if let Ok(mut c) = cache.lock() {
                    c.insert(id.clone(), (*chunks, s.clone()));
                }
                s
            }
        };
        out.push_str(&format!("- {name}{}\n", if overview.is_empty() { String::new() } else { format!(": {overview}") }));
    }
    out
}

/// Ngữ cảnh (token) của model đang nạp trong Ollama; chưa nạp thì theo OLLAMA_CONTEXT_LENGTH, mặc định 8192.
/// Nhớ 10 phút để không hỏi Ollama mỗi lượt.
fn model_ctx(conn: &Connection) -> usize {
    static CACHE: Mutex<Option<(String, usize, Instant)>> = Mutex::new(None);
    if let Ok(c) = CACHE.lock() {
        if let Some((m, n, at)) = c.as_ref() {
            if *m == conn.model && at.elapsed() < Duration::from_secs(600) {
                return *n;
            }
        }
    }
    let from_ps = crate::http::get(&format!("{}/api/ps", conn.ollama_url.trim_end_matches('/')), Duration::from_secs(3))
        .ok()
        .and_then(|(_, b)| serde_json::from_str::<Value>(&b).ok())
        .and_then(|v| {
            v["models"].as_array().and_then(|a| {
                a.iter()
                    .find(|m| m["name"].as_str() == Some(conn.model.as_str()) || m["model"].as_str() == Some(conn.model.as_str()))
                    .and_then(|m| m["context_length"].as_u64())
            })
        })
        .map(|n| n as usize);
    let n = from_ps
        .or_else(|| std::env::var("OLLAMA_CONTEXT_LENGTH").ok().and_then(|s| s.trim().parse().ok()))
        .unwrap_or(8192)
        .max(2048);
    if from_ps.is_some() {
        if let Ok(mut c) = CACHE.lock() {
            *c = Some((conn.model.clone(), n, Instant::now()));
        }
    }
    n
}

/// Ước lượng số token (tiếng Việt có dấu ~2,5 ký tự / token với bộ tách từ của gpt-oss — ước lượng hơi dư cho an toàn).
fn est_tokens(s: &str) -> usize {
    s.chars().count() * 10 / 25 + 1
}

/// Đơn vị cho biết một con số là dữ kiện sản phẩm (giá, diện tích, số phòng…). Có cả đơn vị tiếng Anh (tin nhắn
/// khách nước ngoài): chuẩn hóa về đơn vị tiếng Việt để so với tài liệu ("9 billion" phải có "9 tỷ").
const FACT_UNITS: &[&str] = &[
    "tỷ", "tỉ", "triệu", "tr ", "m2", "m²", "ha", "%", "phòng", "pn", "tầng", "lầu", "căn", "km", "phút", "năm", "billion", "bn",
    "million", "mil", "sqm", "sq.m", "square meters", "square metres", "hectares", "hectare", "minutes", "minute", "mins", "years",
    "year", "bedrooms", "bedroom", "floors", "storeys", "units",
];

/// Đơn vị ngay sau một con số (bỏ qua khoảng trắng, dấu nối khoảng "5-8", "5 đến 8"): trả về đơn vị đã chuẩn hóa.
fn unit_after(rest: &str) -> Option<&'static str> {
    let mut r = rest;
    loop {
        let before = r.len();
        r = r.trim_start_matches(|c: char| c.is_ascii_digit() || " -–‑~,.".contains(c));
        for w in ["đến", "tới"] {
            r = r.strip_prefix(w).unwrap_or(r);
        }
        if r.len() == before {
            break;
        }
    }
    // đơn vị phải đứng riêng: "tr)" / "tr," được, "trong" thì không
    FACT_UNITS
        .iter()
        .find(|u| {
            let u = u.trim_end();
            r.starts_with(u) && !r[u.len()..].chars().next().map(|c| c.is_alphabetic()).unwrap_or(false)
        })
        .map(|u| match u.trim_end() {
            "tỉ" | "billion" | "bn" => "tỷ",
            "tr" | "million" | "mil" => "triệu",
            "m²" | "sqm" | "sq.m" | "square meters" | "square metres" => "m2",
            "hectares" | "hectare" => "ha",
            "minutes" | "minute" | "mins" => "phút",
            "years" | "year" => "năm",
            "bedrooms" | "bedroom" => "phòng",
            "floors" | "storeys" => "tầng",
            "units" => "căn",
            x => x,
        })
}

/// Giá và diện tích: con số phải đi kèm ĐÚNG đơn vị đó trong tài liệu ("15 ngày" không chứng minh được "15 tỷ").
const STRICT_UNITS: [&str; 4] = ["tỷ", "triệu", "m2", "ha"];

/// Các con số kèm đơn vị trong `text` mà không xuất hiện trong `sources` (tài liệu, lịch sử, hồ sơ).
pub(crate) fn invented_numbers(text: &str, sources: &str) -> Vec<String> {
    let text = &norm_ws(text);
    let src: Vec<char> = norm_ws(sources).to_lowercase().chars().collect();
    // ranh giới số: "5" không khớp phần "5" của "25,5" hay "5,2"
    let num_at = |j: usize| -> bool {
        src.get(j).map(|c| c.is_ascii_digit()).unwrap_or(false)
            || (src.get(j).map(|c| *c == ',' || *c == '.').unwrap_or(false)
                && j > 0
                && src[j - 1].is_ascii_digit()
                && src.get(j + 1).map(|c| c.is_ascii_digit()).unwrap_or(false))
    };
    // có `tok` trong nguồn không; `unit` = Some(đơn vị) thì sau số đó trong nguồn phải là đúng đơn vị này
    let has = |tok: &str, unit: Option<&str>| -> bool {
        let t: Vec<char> = tok.chars().collect();
        if t.is_empty() || src.len() < t.len() {
            return false;
        }
        (0..=src.len() - t.len()).any(|i| {
            if src[i..i + t.len()] != t[..] || (i > 0 && num_at(i - 1)) || num_at(i + t.len()) {
                return false;
            }
            match unit {
                None => true,
                Some(u) => {
                    let e = i + t.len();
                    let rest: String = src[e..src.len().min(e + 40)].iter().collect();
                    unit_after(&rest) == Some(u)
                }
            }
        })
    };
    let lower: Vec<char> = text.to_lowercase().chars().collect();
    let mut out: Vec<String> = vec![];
    let mut i = 0;
    while i < lower.len() {
        if !lower[i].is_ascii_digit() || (i > 0 && (lower[i - 1].is_alphabetic() || lower[i - 1] == ':' || lower[i - 1] == '/')) {
            i += 1;
            continue;
        }
        let start = i;
        while i < lower.len() && (lower[i].is_ascii_digit() || ((lower[i] == '.' || lower[i] == ',') && lower.get(i + 1).map(|c| c.is_ascii_digit()).unwrap_or(false))) {
            i += 1;
        }
        let tok: String = lower[start..i].iter().collect();
        let rest: String = lower[i..lower.len().min(i + 24)].iter().collect();
        let unit = unit_after(&rest);
        // dãy số dài (số tài khoản, số điện thoại, giá viết liền) luôn phải có thật trong tài liệu
        let long_digits = tok.chars().all(|c| c.is_ascii_digit()) && tok.len() >= 6;
        if unit.is_some() || long_digits {
            let strict = unit.filter(|u| STRICT_UNITS.contains(u));
            let alt = if tok.contains(',') { tok.replace(',', ".") } else { tok.replace('.', ",") };
            if !has(&tok, strict) && !has(&alt, strict) && !out.contains(&tok) {
                out.push(tok);
            }
        }
    }
    out
}

/// Bỏ dấu tiếng Việt, chữ thường ("Cần Giờ" -> "can gio").
fn unaccent(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    s.to_lowercase()
        .nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .map(|c| if c == 'đ' { 'd' } else { c })
        .collect()
}

/// Tên dự án -> các cụm nhận diện khi nhắc tới trong câu ("green paradise", "can gio", "sola"…).
fn project_keys(name: &str) -> (Vec<String>, Vec<String>) {
    const STOP: [&str; 8] = ["vinhomes", "vinhome", "the", "database", "du", "an", "khu", "do"];
    let mut pairs = vec![];
    let mut singles = vec![];
    let n = unaccent(name);
    let words: Vec<String> = n
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !STOP.contains(w))
        .map(|w| w.to_string())
        .collect();
    for w in words.windows(2) {
        pairs.push(format!("{} {}", w[0], w[1]));
    }
    // đoạn tên chỉ có một chữ riêng ("SOLA – The Global City" -> "sola")
    for seg in n.split(['–', '-', '|', '(', ')']) {
        let ws: Vec<&str> = seg.split_whitespace().filter(|w| !STOP.contains(w)).collect();
        if ws.len() == 1 && ws[0].chars().count() >= 3 {
            singles.push(ws[0].to_string());
        }
    }
    (pairs, singles)
}

/// Nội dung các dự án của tài khoản để đối chiếu số liệu theo từng dự án: (cụm đôi, chữ đơn, tên, toàn văn).
pub(crate) struct ProjectText {
    pairs: Vec<String>,
    singles: Vec<String>,
    name: String,
    text: String,
}

pub(crate) fn project_texts(ids: &[String]) -> Vec<ProjectText> {
    ids.iter()
        .filter_map(|id| crate::database_du_an::store::load_meta(id))
        .map(|p| {
            let (pairs, singles) = project_keys(&p.name);
            let text = p.chunks.iter().map(|c| c.text.as_str()).collect::<Vec<_>>().join("\n");
            ProjectText { pairs, singles, name: p.name.clone(), text }
        })
        .collect()
}

/// Câu nhắc tới dự án nào (chỉ số trong danh sách).
fn projects_in(sentence: &str, list: &[ProjectText]) -> Vec<usize> {
    let u = unaccent(sentence);
    let squeezed = u.replace(' ', "");
    let words: Vec<&str> = u.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    list.iter()
        .enumerate()
        .filter(|(_, p)| {
            p.pairs.iter().any(|k| u.contains(k.as_str()) || squeezed.contains(&k.replace(' ', "")))
                || p.singles.iter().any(|k| words.contains(&k.as_str()))
        })
        .map(|(i, _)| i)
        .collect()
}

/// Giá / diện tích trong câu gán cho một dự án mà tài liệu của dự án đó không có (thường là số của dự án khác).
/// Dự án của câu = dự án được nhắc trong câu, không nhắc thì theo câu trước. `extra`: tin khách, tài chính tính sẵn.
/// Trả về (câu, các số sai, tên dự án).
pub(crate) fn wrong_project_numbers(replies: &[String], list: &[ProjectText], extra: &str) -> Vec<(String, Vec<String>, String)> {
    let mut out = vec![];
    if list.len() < 2 {
        return out; // một dự án: không thể gán nhầm sang dự án khác
    }
    let mut ctx: Vec<usize> = vec![];
    for r in replies {
        for sen in sentences(r) {
            let here = projects_in(&sen, list);
            if !here.is_empty() {
                ctx = here;
            }
            if ctx.is_empty() || ctx.len() == list.len() {
                continue;
            }
            let src = format!("{}\n{extra}", ctx.iter().map(|i| list[*i].text.as_str()).collect::<Vec<_>>().join("\n"));
            let lower = norm_ws(&sen).to_lowercase();
            let bad: Vec<String> = invented_numbers(&sen, &src)
                .into_iter()
                .filter(|tok| {
                    // chỉ giá / diện tích (tỷ, triệu, m2, ha)
                    lower.match_indices(tok.as_str()).any(|(i, _)| {
                        let rest: String = lower[i + tok.len()..].chars().take(24).collect();
                        unit_after(&rest).map_or(false, |u| STRICT_UNITS.contains(&u))
                    })
                })
                .collect();
            if !bad.is_empty() {
                let names = ctx.iter().map(|i| list[*i].name.clone()).collect::<Vec<_>>().join(" / ");
                out.push((sen.clone(), bad, names));
            }
        }
    }
    out
}

/// Làm sạch một tin: bỏ phần suy nghĩ, markdown, xuống dòng thành khoảng trắng.
fn clean(s: &str) -> String {
    // gạch nối không ngắt dòng / gạch ngang dài của model -> gạch thường (Zalo/console hay làm mất)
    let t = strip_think(s).replace("**", "").replace('\r', "").replace(['\u{2010}', '\u{2011}', '\u{2012}', '\u{2013}'], "-");
    t.split('\n')
        .map(|l| l.trim().trim_start_matches(['-', '*', '•', '#']).trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches('"')
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GỬI THẬT trên WhatsApp Web: mở hội thoại MLC_CONV (nên là chat "tin nhắn cho chính mình"), gửi 2 tin thử (có xuống dòng)
    /// và một ảnh MLC_IMG nếu có. `$env:MLC_PORT="…"; $env:MLC_CONV="+84 …"; cargo test --release live_wa_send -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_wa_send() {
        let port: u16 = std::env::var("MLC_PORT").unwrap().parse().unwrap();
        let conv = std::env::var("MLC_CONV").unwrap();
        let mut cdp = Cdp::connect(port).unwrap();
        assert!(cdp.wa, "không phải trang WhatsApp");
        cdp.set_big_viewport(true).unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        let r = open_conv(&mut cdp, "", &conv).unwrap();
        println!("mở: {r}");
        assert_eq!(r["ok"], json!(true));
        assert_eq!(cdp.eval_json(wjs(true, FOCUS_JS, crate::wa::FOCUS_JS)).unwrap()["ok"], json!(true));
        let t = Target { id: "test".into(), name: "thử".into(), port, active: false };
        let msgs = vec![
            "Minhland Chat: thử gửi tin trên WhatsApp (tin 1) ✅".to_string(),
            "Tin 2 có xuống dòng:\nDòng thứ hai\nDòng thứ ba".to_string(),
        ];
        let (sent, intr) = send_messages(&mut cdp, &t, &conv, &msgs, 0).unwrap();
        println!("đã gửi {sent} tin, bị ngắt: {}", intr.is_some());
        if let Ok(img) = std::env::var("MLC_IMG") {
            std::thread::sleep(Duration::from_millis(1500));
            println!("ảnh: {:?}", send_files(&mut cdp, &t, &conv, &[img]));
        }
        std::thread::sleep(Duration::from_millis(1500));
        let v = cdp.eval_json(&read_for(true, 4)).unwrap();
        println!("{}", serde_json::to_string_pretty(&v).unwrap());
    }

    #[test]
    fn language_detect() {
        assert_eq!(lang_of("Hello, you're Vietnamese, aren't you?"), Some("en"));
        assert_eq!(lang_of("May I ask if you're looking for a property to live in?"), Some("en"));
        assert_eq!(lang_of("Cho anh xin giá căn 2 phòng ngủ"), Some("vi"));
        assert_eq!(lang_of("anh muon xem can ho 2pn gia bao nhieu"), Some("vi"));
        assert_eq!(lang_of("Gia dinh nghi duong cuoi tuan"), Some("vi"));
        assert_eq!(lang_of("你好，请问价格多少"), Some("khác"));
        assert_eq!(lang_of("ok"), None);
    }

    #[test]
    fn address_hints() {
        assert_eq!(address_hint("Bùi Văn Trường"), (Some("anh"), "Trường".to_string()));
        assert_eq!(address_hint("Nguyễn Thị Lan"), (Some("chị"), "Lan".to_string()));
        assert_eq!(address_hint("Ngọc Phước - Hoàng Thịnh-0901110001"), (None, "Phước".to_string()));
        assert_eq!(address_hint("Hồng Linh-0901110002"), (None, "Linh".to_string()));
        assert_eq!(address_hint("Tung Nguyen"), (None, "Tung".to_string()));
        assert_eq!(address_hint("Thao Nguyen"), (None, "Thao".to_string()));
        assert_eq!(address_hint("Nguyễn Hồng Sử"), (None, "Sử".to_string()));
        let p = |b: &str| Profile { birthday: Some(b.into()), ..Default::default() }.birth_parts();
        assert_eq!(p("20 tháng 09, 1960"), Some((20, 9, Some(1960))));
        assert_eq!(p("20 tháng 09"), Some((20, 9, None)));
        assert_eq!(p("20/09/1960"), Some((20, 9, Some(1960))));
        assert_eq!(p("abc"), None);
        assert_eq!(fix_address("Cô Linh ơi, anh/chị cần căn nào? Anh/chị cứ nhắn", Some("cô")), "Cô Linh ơi, cô cần căn nào? Cô cứ nhắn");
        assert_eq!(fix_address("anh/chị ơi", None), "anh/chị ơi");
        // tên AI tự đặt sai -> tên gọi đúng; không biết tên -> bỏ tên tự đặt
        assert_eq!(
            fix_reply_name("Dạ anh Quỳnh, em thấy anh vừa nhắn. Anh Quỳnh quan tâm loại nào?", "Quyền"),
            "Dạ anh Quyền, em thấy anh vừa nhắn. Anh Quyền quan tâm loại nào?"
        );
        assert_eq!(fix_reply_name("Dạ chị Lan ơi, chị Lan khỏe không", "Lan"), "Dạ chị Lan ơi, chị Lan khỏe không");
        assert_eq!(fix_reply_name("Dạ anh Quỳnh, em gửi anh", ""), "Dạ anh, em gửi anh");
        // không đụng địa danh / tên riêng nhiều chữ, chữ sau dấu câu
        assert_eq!(fix_reply_name("anh Hà Nội hay chị, Em gửi", "Quyền"), "anh Hà Nội hay chị, Em gửi");
        // AI gọi khách là "em <tên>"
        assert_eq!(fix_em_name("Dạ tối em Khoa 🙏 em gửi anh nha", "Khoa", Some("anh")), "Dạ tối anh Khoa 🙏 em gửi anh nha");
        assert_eq!(fix_em_name("Em Khoa ơi", "Khoa", None), "Anh/chị Khoa ơi");
        assert_eq!(fix_em_name("em gửi Khoa bảng giá", "Khoa", Some("anh")), "em gửi Khoa bảng giá");
        assert!(wordless("[Sticker]") && wordless("") && !wordless("Xin chào"));
    }

    /// Soạn thử (không gửi) một câu hỏi trong nhóm: `MLC_ACC=<id> MLC_Q="@Vũ cho căn rẻ nhất và ảnh căn đó" cargo test live_group_ask -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_group_ask() {
        let acc = std::env::var("MLC_ACC").expect("MLC_ACC");
        let q = std::env::var("MLC_Q").expect("MLC_Q");
        let cfg = crate::ai::AiConfig::load();
        let a = cfg.account(&acc);
        let t = Target { id: acc.clone(), name: "Lâm Tuấn Vũ".into(), port: 0, active: false };
        let group = std::env::var("MLC_GROUP").map(|v| v != "0").unwrap_or(true);
        let peer = std::env::var("MLC_PEER").unwrap_or_else(|_| "Dương Hữu Phước Vinh".into());
        let c = Conv { id: "gtest".into(), name: if group { "Nhóm sale thử".into() } else { peer.clone() }, group, unread: 1, preview: q.clone(), oa: false };
        // "a || Bạn: b || c": tin bắt đầu bằng "Bạn:" là của mình; mỗi tin cách nhau 1 phút, tin cuối là bây giờ
        let parts: Vec<&str> = q.split(" || ").collect();
        let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        let msgs: Vec<Msg> = parts
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let me = s.starts_with("Bạn:");
                let text = s.trim_start_matches("Bạn:").trim().to_string();
                let frame = format!("message-frame_{}", now_ms - (parts.len() - 1 - i) as u64 * 60_000);
                Msg { me, sender: if me { String::new() } else { peer.clone() }, text, frame }
            })
            .collect();
        let started = Instant::now();
        let out = generate(&cfg.connection, &a, &t, &c, &msgs, &Profile::default(), &Task::Reply { nurturing: false }, &[]).expect("generate");
        println!("RAW: {:?}", out.reply_messages);
        let replies = polish(fit_replies(&out.reply_messages, a.max_chars, 4, &a.signature), &msgs);
        println!("--- {} giây · loại: {} · phân tích: {}", started.elapsed().as_secs(), out.conversation_type, out.analysis);
        for r in &replies {
            println!(">>> {r}");
        }
        if asks_image(&msgs) {
            let imgs = crate::images::usable_many(&a.projects());
            for id in code_images(&a.projects(), &replies, 3) {
                println!("ẢNH: {}", imgs.iter().find(|i| i.id == id).map(|i| i.caption.as_str()).unwrap_or("?"));
            }
        }
    }

    #[test]
    fn context_transcript() {
        // 2026-11-29 14:50 giờ VN = 07:50 UTC
        let base = 1795945800000u64; // kiểm tra lại bằng vn_time bên dưới
        let (y, mo, d, h, mi) = vn_time(base);
        assert_eq!((y, mo), (2026, 11));
        assert!(d >= 1 && h < 24 && mi < 60);
        assert_eq!(vn_time(0), (1970, 1, 1, 7, 0));
        assert_eq!(vn_time(951_782_400_000), (2000, 2, 29, 7, 0)); // năm nhuận
        let fm = |me: bool, s: &str, ms: u64| Msg { me, sender: String::new(), text: s.into(), frame: format!("message-frame_{ms}") };
        let msgs = vec![
            fm(false, "Vô nhà sách kiếm cuốn nào hay hay!", base),
            fm(true, "ok ý hay", base + 60_000),
            fm(false, "Chốt!", base + 3 * 3600_000),
            fm(false, "[trả lời tin của Lâm Tuấn Vũ: \"mai sinh nhật\"] Chưa Vũ ơi!", base + 86_400_000),
        ];
        let tr = transcript(&msgs, &|m: &Msg| if m.me { "Bạn".into() } else { "Vinh".into() });
        println!("{tr}");
        assert!(tr.contains("Vinh: Vô nhà sách"));
        assert!(tr.contains("— 2 giờ sau —") || tr.contains("— 3 giờ sau —"));
        assert!(tr.matches("— ngày").count() == 2);
        assert_eq!(own_text("[trả lời tin của Lâm Tuấn Vũ: \"mai sinh nhật\"] Chưa Vũ ơi!"), "Chưa Vũ ơi!");
        assert_eq!(own_text("bình thường"), "bình thường");
    }

    #[test]
    fn deal_claims() {
        // các câu AI thật đã gửi trong nhật ký 11/2026
        for bad in [
            "Dạ anh Vinh, em đã ghi nhận lock cho anh rồi nha. Em sẽ chuẩn bị thông tin chi tiết và gửi lại anh ngay",
            "Dạ anh Vinh, cảm ơn anh đã quyết định chốt. Em sẽ chuẩn bị hợp đồng và gửi cho anh xem ngay nhé.",
            "Dạ, em sẽ gửi mã QR mới cho anh ngay nhé",
            "Dạ anh, em đang chuẩn bị chuyển khoản luôn, cảm ơn anh đã chờ nhé.",
            "Dạ em giữ căn cho anh tới chiều nay nha",
            "Dạ em đã nhận\u{a0}được cọc của chị rồi ạ",
            // AI không gửi được file hợp đồng: hứa gửi cũng là hứa suông
            "Anh muốn em gửi hợp đồng mẫu để tham khảo trước không ạ?",
        ] {
            assert!(deal_claim(bad).is_some(), "phải bắt: {bad}");
        }
        // câu bình thường: không được bắt nhầm
        for ok in [
            "Dạ anh chuyển khoản vào STK 0123456789 Vietcombank, chủ TK Công ty ABC, nội dung chuyển khoản: AS82-36 Nguyen Van A",
            "Căn AS82-36 đang lock anh nhé, em gửi anh căn khác cùng giá nha",
            "Hợp đồng mua bán ký trực tiếp với chủ đầu tư anh nhé",
            "Dạ em gửi anh bảng giá Ivy Park nha",
            "Dạ em nhận tin rồi anh, em kiểm tra lại rồi nhắn anh liền nha.",
            "Anh chốt được ngày đi xem nhà mẫu chưa ạ?",
        ] {
            assert_eq!(deal_claim(ok), None, "không được bắt: {ok}");
        }
    }

    #[test]
    fn handoff_keywords_default() {
        let hit = |s: &str| crate::ai::DEFAULT_HANDOFF_KEYWORDS.iter().find(|k| s.to_lowercase().contains(*k)).copied();
        assert_eq!(hit("Anh đã chuyển khoản rồi nha em"), Some("đã chuyển khoản"));
        assert_eq!(hit("Chị đặt cọc rồi đó"), Some("cọc rồi"));
        assert_eq!(hit("Ok đã ck em ơi"), Some("đã ck"));
        assert_eq!(hit("Em check rồi gửi anh nhé"), None);
        assert_eq!(hit("Cọc bao nhiêu vậy em"), None);
        assert_eq!(hit("Giá bao nhiêu em"), None);
    }

    #[test]
    fn group_mentions() {
        assert!(mentions_me("Dương Hữu Phước Vinh: @Lâm ...", "Lâm Tuấn Vũ"));
        assert!(mentions_me("Vinh: @Lâm\u{a0}Tuấn Vũ cho căn rẻ nhất", "Lâm Tuấn Vũ"));
        assert!(mentions_me("Vinh: @Lâm Tuấn…", "Lâm Tuấn Vũ"));
        assert!(!mentions_me("Vinh: @Lâm Thị Hoa xin chào", "Lâm Tuấn Vũ"));
        assert!(!mentions_me("Vinh: @L ...", "Lâm Tuấn Vũ"));
        assert!(!mentions_me("Vinh: hello mọi người", "Lâm Tuấn Vũ"));
    }

    #[test]
    fn unit_code_detection() {
        assert_eq!(
            unit_codes("Căn rẻ nhất là AS82-36 (5,87 tỷ), sau đó TL12A-143 và đlcv2-22; ngày 29-11 không phải mã"),
            vec!["AS82-36", "TL12A-143", "ĐLCV2-22"]
        );
        let m = |me: bool, s: &str| Msg { me, sender: String::new(), text: s.into(), frame: String::new() };
        assert!(asks_image(&[m(true, "dạ"), m(false, "@Vũ cho căn rẻ nhất và ảnh căn đó")]));
        assert!(!asks_image(&[m(false, "gửi ảnh nhé"), m(true, "dạ đây ạ"), m(false, "giá bao nhiêu")]));
    }

    #[test]
    fn invented_account_check() {
        let src = "SỐ TÀI KHOẢN NHẬN CỌC: 20118888 - Chủ TK: Công ty CP Kinh doanh BĐS Mayhomes - Vietinbank. Giá 5,95 tỷ";
        let bad = invented_numbers("chuyển cọc 5% (≈ 297 tr) vào Techcombank: 0123456789 - Công ty Vinhome", src);
        assert!(bad.contains(&"0123456789".to_string()), "{bad:?}");
        assert!(bad.contains(&"297".to_string()), "{bad:?}");
        assert!(invented_numbers("Anh chuyển vào STK 20118888 Vietinbank nhé, căn 5,95 tỷ", src).is_empty());
        assert!(invented_numbers("căn này trong khu", src).is_empty());
    }

    #[test]
    fn wrong_project_check() {
        let list = vec![
            ProjectText {
                pairs: project_keys("Vinhomes Green Paradise Cần Giờ").0,
                singles: vec![],
                name: "Cần Giờ".into(),
                text: "Liền kề 75 m², tổng giá 12,8 tỷ – 13,8 tỷ. Vay 80%.".into(),
            },
            ProjectText {
                pairs: project_keys("Vinhomes Saigon Park Hóc Môn").0,
                singles: vec![],
                name: "Hóc Môn".into(),
                text: "Nhà phố từ 4 tỷ, căn hộ từ 3,2 tỷ".into(),
            },
            ProjectText {
                pairs: project_keys("SOLA – The Global City").0,
                singles: project_keys("SOLA – The Global City").1,
                name: "SOLA".into(),
                text: "giá dự kiến từ 59 tỷ/căn".into(),
            },
        ];
        assert_eq!(list[2].singles, vec!["sola"]);
        let r = vec!["Dạ ở Cần Giờ em có Vinhomes Green Paradise. Nhà phố liền kề từ 4 tỷ, liền kề 75 m² 12,8 tỷ nha.".to_string()];
        let w = wrong_project_numbers(&r, &list, "");
        assert_eq!(w.len(), 1, "{w:?}");
        assert_eq!(w[0].1, vec!["4"]);
        // đúng dự án: không báo
        let ok = vec!["Saigon Park có nhà phố từ 4 tỷ, còn Cần Giờ liền kề từ 12,8 tỷ.".to_string()];
        assert!(wrong_project_numbers(&ok, &list, "").is_empty());
        let ok2 = vec!["Sài Gòn Park căn hộ từ 3,2 tỷ anh nha".to_string()];
        assert!(wrong_project_numbers(&ok2, &list, "").is_empty());
        // gpt-oss viết "4\u{202f}tỷ"
        let nb = vec!["Ở Cần Giờ nhà phố từ 4\u{202f}tỷ nha.".to_string()];
        assert_eq!(wrong_project_numbers(&nb, &list, "").len(), 1);
        assert_eq!(invented_numbers("giá 7\u{202f}tỷ", "giá 5 tỷ"), vec!["7"]);
        // "số là" không phải SOLA
        assert!(projects_in("con số là 5 tỷ", &list).is_empty());
    }

    #[test]
    fn lang_follows_own_messages() {
        let m = |me: bool, s: &str| Msg { me, sender: String::new(), text: s.into(), frame: String::new() };
        let en = "Hi Khoa, I'd like to share the latest update on The Global City townhouses. Would you like the floor plans?";
        let vi = "Dạ em chào anh Khoa, em gửi anh thông tin nhà phố The Global City ạ. Anh muốn xem mặt bằng không ạ?";
        // khách chỉ nhắn "ok" / gửi ảnh: theo ngôn ngữ mình đã nhắn
        assert_eq!(customer_lang(&[m(true, en), m(false, "ok")], false), Some("en"));
        assert_eq!(customer_lang(&[m(true, vi), m(false, "ok")], false), Some("vi"));
        // WhatsApp: mặc định tiếng Anh dù trước đó lỡ chào tiếng Việt; khách viết tiếng Việt thì vẫn tiếng Việt
        assert_eq!(customer_lang(&[m(true, vi), m(false, "ok")], true), Some("en"));
        assert_eq!(customer_lang(&[m(true, vi), m(false, "Cho em xin bảng giá với ạ")], true), Some("vi"));
        // khách đã nhắn chữ thì theo khách
        assert_eq!(customer_lang(&[m(true, en), m(false, "Cho em xin bảng giá căn 2 phòng ngủ với ạ")], false), Some("vi"));
        assert!(foreign(&[m(true, en)], false));
        assert!(!foreign(&[m(true, vi)], false));
    }

    #[test]
    fn update_hold_gate() {
        // bình thường: được chạy lượt, nhả lượt khi hết phạm vi
        let g = step_begin();
        assert!(g.is_some());
        assert!(busy_for_update().is_err());
        drop(g);
        assert_eq!(STEPS.load(Ordering::SeqCst), 0);
        // đang chờ thay bản mới: không bắt đầu lượt mới, không giữ lượt
        hold_for_update(true);
        assert!(step_begin().is_none());
        assert_eq!(STEPS.load(Ordering::SeqCst), 0);
        hold_for_update(false);
        assert!(step_begin().is_some());
        assert_eq!(STEPS.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn invented_number_check() {
        let src = "Nhà phố The Global City giá từ 25,5 tỷ, diện tích 7x20m. Căn hộ CT1 2 phòng ngủ. Khách: nhà phố 15 tỷ";
        // giá bịa "5-8 tỉ", "2-3 phòng ngủ" (3 không có)
        assert_eq!(invented_numbers("Quận 7 có căn hộ 2-3 phòng ngủ, giá khoảng 5‑8 tỉ", src), vec!["3", "5", "8"]);
        assert!(invented_numbers("Nhà phố giá từ 25.5 tỷ anh nha, CT1 có 2 phòng ngủ", src).is_empty());
        assert!(invented_numbers("Tầm 15 tỷ thì em gợi ý anh xem căn hộ", src).is_empty());
        // giá phải đi kèm đúng đơn vị: "15 ngày", "30 phút" trong tài liệu không chứng minh "15-30 tỷ"
        let sola = "TT chuẩn: 7 ngày 10% | 15 ngày sau 10%. 30 phút đến sân bay. Giá dự kiến từ 59 tỷ. Song lập 26,4 – 28,9 tỷ. Diện tích 60–150 m²";
        assert_eq!(invented_numbers("giá villa khoảng 15-30 tỷ đồng", sola), vec!["15", "30"]);
        assert!(invented_numbers("giá dự kiến từ 59 tỷ, song lập 26,4 tỷ đến 28,9 tỉ, nhà 60 m2", sola).is_empty());
        assert!(invented_numbers("15 ngày sau trả 10%, 30 phút ra sân bay", sola).is_empty());
        // số không kèm đơn vị sản phẩm thì bỏ qua (giờ, quận…)
        assert!(invented_numbers("Quận 7 nè, 14:30 em gọi anh, hotline 0909", src).is_empty());
        // tin tiếng Anh: đơn vị tiếng Anh so với đơn vị tiếng Việt trong tài liệu
        assert!(invented_numbers("Expected from 59 billion VND, semi-detached 26.4 to 28.9 billion, 30 minutes to the airport, 60 m²", sola).is_empty());
        assert_eq!(invented_numbers("Villas from 15 billion VND, around 45 minutes away", sola), vec!["15", "45"]);
        // "15 ngày" không chứng minh được "15 billion"
        assert_eq!(invented_numbers("only 15 billion", sola), vec!["15"]);
    }

    #[test]
    fn em_before_name_only() {
        // khách tên "Dang": "Em đang …" giữ nguyên, "em Dang" mới đổi
        assert_eq!(fix_em_name("Cảm ơn anh Dang. Em đang phụ trách SOLA.", "Dang", Some("anh")), "Cảm ơn anh Dang. Em đang phụ trách SOLA.");
        assert_eq!(fix_em_name("Dạ tối em Dang ơi", "Dang", Some("anh")), "Dạ tối anh Dang ơi");
    }

    #[test]
    fn no_cjk() {
        assert_eq!(strip_cjk("Cho em xin大致 khu vực quan tâm với tầm tài chính."), "Cho em xin khu vực quan tâm với tầm tài chính.");
        assert_eq!(strip_cjk("Dạ anh, 3.1 tỷ nha 😄"), "Dạ anh, 3.1 tỷ nha 😄");
    }

    #[test]
    fn thank_wording() {
        let one = |s: &str| thank_for_friend(vec![s.to_string()]);
        assert_eq!(one("Dạ em chào anh Zimi, cảm ơn anh đã đồng ý kết bạn nha."), vec!["Dạ em chào anh Zimi, cảm ơn anh đã kết bạn với em nha."]);
        assert_eq!(one("Cảm ơn anh đã kết bạn nha 👍"), vec!["Cảm ơn anh đã kết bạn với em nha 👍"]);
        assert_eq!(one("Dạ cảm ơn anh Hải đã accept nha 🙏"), vec!["Dạ cảm ơn anh Hải đã kết bạn với em nha 🙏"]);
        assert_eq!(
            one("Dạ chào chú Tung, cảm ơn chú đã đồng ý kết bạn nha. Con lọc căn gửi chú, con gửi trước nhé."),
            vec!["Dạ chào chú Tung, cảm ơn chú đã kết bạn với con nha. Con lọc căn gửi chú, con gửi trước nhé."]
        );
        assert_eq!(one("Cảm ơn chị đã kết bạn với em nha."), vec!["Cảm ơn chị đã kết bạn với em nha."]);
    }

    #[test]
    fn no_blocked_talk() {
        let one = |s: &str| drop_blocked_talk(vec![s.to_string()]);
        assert_eq!(
            one("Anh Huỳnh ơi, cảm ơn anh đã đồng ý kết bạn nha. Tin trước em gửi chắc bị chặn nên không tới nơi, giờ em nhắn lại trực tiếp cho dễ trao đổi."),
            vec!["Anh Huỳnh ơi, cảm ơn anh đã đồng ý kết bạn nha."]
        );
        assert_eq!(
            one("Dạ cảm ơn anh Hậu đã đồng ý kết bạn nha. Tin trước em gửi chắc bị chặn nên không tới được 😅 Em giới thiệu nhanh thôi: SOLA có 426 căn. Anh đang tìm hiểu để ở hay đầu tư vậy ạ?"),
            vec!["Dạ cảm ơn anh Hậu đã đồng ý kết bạn nha. Em giới thiệu nhanh thôi: SOLA có 426 căn. Anh đang tìm hiểu để ở hay đầu tư vậy ạ?"]
        );
        assert_eq!(
            one("Dạ cảm ơn anh Quyết đã kết bạn nha. Tin trước em gửi chắc bị chặn nên anh chưa thấy — em giới thiệu gọn lại nè: SOLA là biệt thự vườn. Anh đang tìm hiểu để ở hay đầu tư ạ?"),
            vec!["Dạ cảm ơn anh Quyết đã kết bạn nha. Em giới thiệu gọn nè: SOLA là biệt thự vườn. Anh đang tìm hiểu để ở hay đầu tư ạ?"]
        );
        assert_eq!(
            one("Dạ chú Tuan, cảm ơn chú đã đồng ý kết bạn nha. Tin cũ bên con gửi chú không nhận được nên giờ con nhắn lại luôn cho tiện ạ. Chú đang tìm hiểu để ở hay đầu tư ạ?"),
            vec!["Dạ chú Tuan, cảm ơn chú đã đồng ý kết bạn nha. Chú đang tìm hiểu để ở hay đầu tư ạ?"]
        );
        // tin bình thường giữ nguyên
        let ok = "Cảm ơn anh đã đồng ý kết bạn nha 👍 Em vừa gửi anh thông tin SOLA hôm nọ, không biết anh có xem qua chưa? Anh đang tính để ở hay đầu tư vậy ạ?";
        assert_eq!(one(ok), vec![ok]);
    }

    #[test]
    fn polish_filters() {
        let m = |me: bool, s: &str| Msg { me, sender: String::new(), text: s.into(), frame: String::new() };
        let msgs = vec![
            m(true, "Em là con trai ạ. Anh Trường còn thắc mắc gì về dự án Vinhomes không ạ?"),
            m(false, "Em làm bao lâu rồi"),
        ];
        // câu hỏi đuôi lặp lại + câu sáo rỗng bị bỏ, phần còn lại giữ nguyên
        let out = polish(
            vec!["Dạ em theo nghề cũng lâu rồi anh. Anh Trường còn thắc mắc gì về dự án Vinhomes không ạ?".into(), "Hy vọng thông tin này hữu ích ạ!".into()],
            &msgs,
        );
        assert_eq!(out, vec!["Dạ em theo nghề cũng lâu rồi anh.".to_string()]);
        // giá có dấu chấm thập phân không bị tách câu
        assert_eq!(sentences("Căn 2PN giá 3.1 tỷ anh nhé. Anh xem nha"), vec!["Căn 2PN giá 3.1 tỷ anh nhé.", "Anh xem nha"]);
        // mở đầu lặp lại (ngắt bằng emoji) và câu hỏi gần trùng cũng bị bỏ
        let msgs2 = vec![m(true, "Haha anh hỏi khó em quá 😄 Em là nam, còn anh Trường đang quan tâm mua nhà để ở hay đầu tư nhỉ?")];
        let out = polish(vec!["Haha anh hỏi khó em quá 😄 Em theo nghề vài năm rồi anh. Anh đang quan tâm mua nhà để ở hay đầu tư nhỉ?".into()], &msgs2);
        assert_eq!(out, vec!["Em theo nghề vài năm rồi anh.".to_string()]);
        // JSON hỏng: cứu lấy tin nhắn, không bao giờ trả nguyên văn JSON
        let broken = r#"{ "reply_messages": [ "Haha đủ sống anh ạ 😄", "Anh mua ở hay \"đầu tư\"?" ], "lead_intent": "khám phá", "x": { "timeline: null } }"#;
        let o = parse_output(broken);
        assert!(!o.parsed);
        assert_eq!(o.reply_messages, vec!["Haha đủ sống anh ạ 😄".to_string(), "Anh mua ở hay \"đầu tư\"?".to_string()]);
        // tin duy nhất bị lọc hết thì vẫn giữ để không im lặng
        assert_eq!(polish(vec!["Rất vui được hỗ trợ anh!".into()], &[]), vec!["Rất vui được hỗ trợ anh!".to_string()]);
    }

    /// Chăm khách chủ động theo kịch bản: lượt 1, 2, 4 (KHÔNG gửi gì).
    /// `$env:MLC_NTH="1,2,4"; cargo test live_nurture_script -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_nurture_script() {
        let cfg = AiConfig::load();
        let a = cfg.account("acc1a211fde9d5");
        let t = Target { id: "acc1a211fde9d5".into(), name: "Đặng Nam".into(), port: 0, active: false };
        let c = Conv { id: "x".into(), name: "Đặng Nam CNTT".into(), group: false, unread: 0, preview: String::new(), oa: false };
        let base = (nurture::now() - 3 * 86400) * 1000;
        let fm = |me: bool, s: &str, k: u64| Msg { me, sender: String::new(), text: s.into(), frame: format!("message-frame_{}", base + k * 60_000) };
        let msgs = vec![
            fm(true, "Cũng muốn biết mua để ở hay đầu tư để em gửi thông tin phù hợp nhé", 0),
            fm(false, "Đầu tư đii", 20),
            fm(true, "Dạ chị muốn đầu tư, em hỏi chút nhé: chị dự tính ngân sách khoảng bao nhiêu ạ?", 22),
            fm(false, "100 tỷ", 24),
            fm(false, "Chị muốn 3pn Em kiếm cho chị đi, giá bn vậy", 900),
        ];
        let profile = Profile {
            needs: Some("căn 3 phòng ngủ để đầu tư, gần trung tâm".into()),
            budget_or_range: Some("100 tỷ".into()),
            zalo_checked: true,
            ..Default::default()
        };
        let st = AccState::default();
        let nths: Vec<u32> = std::env::var("MLC_NTH").unwrap_or_else(|_| "1,2,4".into()).split(',').filter_map(|x| x.trim().parse().ok()).collect();
        println!("dự án: {:?}, ảnh tối đa/lượt: {}, chia sẻ thông tin: {}", a.projects(), a.nurture_images, a.nurture_share_info);
        for nth in nths {
            let topic = a.nurture_topic(nth);
            let offer = nurture_offer(&a, &profile, &st, topic.as_deref(), &msgs);
            let task = Task::Nurture { nth, unanswered: 0, since: "3 ngày".into(), last: false, topic: topic.clone() };
            let started = Instant::now();
            let o = generate(&cfg.connection, &a, &t, &c, &msgs, &profile, &task, &offer).expect("generate");
            println!("\n=== lượt {nth}: {} ===", topic.unwrap_or_else(|| "(AI tự chọn)".into()));
            for r in fit_replies(&o.reply_messages, a.max_chars.min(450), 2, "") {
                println!("  > {}", fix_address(&r, callee(&c, &profile)));
            }
            for id in pick_images(&o.images, &offer, a.nurture_images, 100) {
                println!("  [ảnh] {}", offer.iter().find(|i| i.id == id).map(|i| i.caption.as_str()).unwrap_or("?"));
            }
            println!("  ({} giây)", started.elapsed().as_secs());
        }
    }

    /// Thử viết tin chăm khách (KHÔNG gửi gì lên Zalo): `cargo test live_nurture -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_nurture() {
        let cfg = AiConfig::load();
        // dùng đúng cấu hình đang chạy của tài khoản Đặng Nam
        let a = cfg.account("acc1a211fde9d5");
        let t = Target { id: "test".into(), name: "Đặng Nam".into(), port: 0, active: false };
        let c = Conv { id: "x".into(), name: "Bùi Văn Trường".into(), group: false, unread: 0, preview: String::new(), oa: false };
        let m = |me: bool, s: &str| Msg { me, sender: String::new(), text: s.into(), frame: String::new() };
        let msgs = vec![
            m(false, "Em ơi bên Grand Park còn căn 2 phòng ngủ không"),
            m(true, "Dạ còn anh ạ, căn 2PN 65m2 giá khoảng 3,1 tỷ, view công viên ạ"),
            m(false, "Ok để anh bàn với vợ đã, cuối năm anh tính"),
            m(true, "Dạ vâng anh, có gì anh nhắn em nhé"),
        ];
        let profile = Profile { needs: Some("căn 2 phòng ngủ Grand Park".into()), timeline: Some("cuối năm".into()), ..Default::default() };
        // đúng tình huống thật: khách nhắn "Ơ", "Mua Vinhomes" từ hôm qua, giờ AI mới trả lời
        let yday = (nurture::now() - 18 * 3600) * 1000;
        let fm = |me: bool, s: &str, ms: u64| Msg { me, sender: String::new(), text: s.into(), frame: format!("message-frame_{ms}") };
        let real = vec![fm(false, "[Sticker]", yday - 60_000), fm(false, "Ơ", yday - 30_000), fm(false, "Mua Vinhomes", yday)];
        let o = generate(&cfg.connection, &a, &t, &c, &real, &Profile::default(), &Task::Reply { nurturing: true }, &[]).expect("reply");
        println!("\n=== trả lời \"Mua Vinhomes\" (18 giờ trước) ===");
        for r in fit_replies(&o.reply_messages, 500, 4, "") {
            println!("  > {r}");
        }
        // tên không đoán được giới tính, nhưng hồ sơ Zalo ghi Nữ, sinh 1962
        let c2 = Conv { name: "Hồng Linh-0901110002".into(), ..Conv { id: "y".into(), name: String::new(), group: false, unread: 0, preview: String::new(), oa: false } };
        let p2 = Profile { gender: Some("nữ".into()), birthday: Some("12 tháng 03, 1962".into()), zalo_checked: true, ..Default::default() };
        let msgs2 = vec![fm(false, "Căn hộ bên em còn không", (nurture::now() - 600) * 1000)];
        let o = generate(&cfg.connection, &a, &t, &c2, &msgs2, &p2, &Task::Reply { nurturing: false }, &[]).expect("reply2");
        println!("\n=== \"Hồng Linh\" (hồ sơ Zalo: nữ, 1962) ===");
        for r in fit_replies(&o.reply_messages, 500, 4, "") {
            println!("  > {}", fix_address(&r, callee(&c2, &p2)));
        }
        for (nth, un, last) in [(1, 0, false), (3, 2, true)] {
            let task = Task::Nurture { nth, unanswered: un, since: "12 ngày".into(), last, topic: a.nurture_topic(nth) };
            let o = generate(&cfg.connection, &a, &t, &c, &msgs, &profile, &task, &[]).expect("generate");
            println!("\n=== lần {nth}, chưa trả lời {un} ===\nparsed={} handoff={} intent={}", o.parsed, o.handoff_to_human, o.lead_intent);
            for r in fit_replies(&o.reply_messages, 350, 2, "") {
                println!("  > {r}");
            }
        }
    }

    /// Mô phỏng lại hội thoại thật (KHÔNG gửi gì): từng tin khách → AI trả lời như handle(),
    /// câu trả lời được đưa lại vào lịch sử. `cargo test live_replay -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_replay() {
        let cfg = AiConfig::load();
        let a = cfg.account("acc1a211fde9d5");
        let t = Target { id: "test".into(), name: "Đặng Nam".into(), port: 0, active: false };
        let c = Conv { id: "x".into(), name: "Bùi Văn Trường".into(), group: false, unread: 0, preview: String::new(), oa: false };
        let mut profile = Profile { zalo_checked: true, ..Default::default() };
        let base = (nurture::now() - 3600) * 1000;
        let mut msgs: Vec<Msg> = vec![];
        let mut ms = base;
        let mut push = |msgs: &mut Vec<Msg>, me: bool, s: &str, gap: u64| {
            ms += gap * 1000;
            msgs.push(Msg { me, sender: String::new(), text: s.into(), frame: format!("message-frame_{ms}") });
        };
        let customer = [
            "Em là con trai hay con gái",
            "Em làm bất động sản bao nhiêu năm",
            "Tại sao em trả lời chậm thế",
            "Em kiếm được bao nhiêu tiền",
            "Tại sao Anh phải mua nhà của Em",
        ];
        println!("\n===== MÔ PHỎNG: Đặng Nam ↔ Bùi Văn Trường =====");
        for q in customer {
            push(&mut msgs, false, q, 60);
            println!("\nKHÁCH: {q}");
            let started = Instant::now();
            let o = generate(&cfg.connection, &a, &t, &c, &msgs, &profile, &Task::Reply { nurturing: false }, &[]).expect("generate");
            if o.parsed {
                memory::merge(&mut profile, &o.name, &o.needs, &o.budget, &o.timeline, &o.key_notes, &o.lead_intent);
            }
            let who = callee(&c, &profile);
            let replies: Vec<String> =
                polish(fit_replies(&o.reply_messages, a.max_chars, 4, &a.signature).iter().map(|r| fix_address(r, who)).collect(), &msgs);
            println!("       [phân tích] {}", o.analysis.trim());
            for r in &replies {
                println!("AI:    {r}");
                push(&mut msgs, true, r, 20);
            }
            println!(
                "       ({} giây, ý định: {}{})",
                started.elapsed().as_secs(),
                o.lead_intent,
                if o.handoff_to_human { format!(", BÀN GIAO: {}", o.handoff_reason) } else { String::new() }
            );
        }
    }

    /// So sánh mô hình AI (KHÔNG gửi gì): viết tin chào mời chiến dịch + trả lời vài câu khách, ghi thời gian.
    /// `$env:MLC_MODEL="qwen4:35b-a3b"; $env:MLC_THINK="off"; cargo test live_model_compare -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_model_compare() {
        let cfg = AiConfig::load();
        let mut conn = cfg.connection.clone();
        conn.provider = String::new();
        if let Ok(m) = std::env::var("MLC_MODEL") {
            conn.model = m;
        }
        conn.think = std::env::var("MLC_THINK").unwrap_or_default();
        conn.timeout_secs = conn.timeout_secs.max(300);
        let acc = std::env::var("MLC_ACC").unwrap_or_else(|_| "acc1a211d647e1".into());
        println!("
######## MÔ HÌNH: {} (think: {:?}) · tài khoản {acc} ########", conn.model, conn.think);

        // 1) tin chào mời chiến dịch (cấu hình chiến dịch thật của tài khoản)
        let camp = crate::campaign::Outreach::load().campaigns.get(&acc).cloned().expect("chiến dịch");
        let mut recent: Vec<String> = vec![];
        let mut total = 0u64;
        for (i, (who, note)) in [("Trần Minh Khoa", ""), ("Lê Thị Mai", "Giới tính theo hồ sơ Zalo: nữ — gọi \"chị\"."), ("Quyền", "")]
            .iter()
            .enumerate()
        {
            let t0 = Instant::now();
            let r = crate::campaign::write_varied(&conn, &camp, who, note, i as u32 + 3, &recent);
            let secs = t0.elapsed().as_secs();
            total += secs;
            match r {
                Ok(d) => {
                    println!("
===== CHÀO MỜI: {who} · {secs} giây · {} ký tự =====", d.first_message.chars().count());
                    println!("KẾT BẠN: {}", d.friend_request);
                    println!("{}", d.first_message);
                    recent.push(d.first_message);
                }
                Err(e) => println!("
===== CHÀO MỜI: {who} · {secs} giây · LỖI: {e}"),
            }
        }
        println!("
[chào mời] tổng {total} giây cho 3 tin");

        // 2) trả lời khách (đúng đường xử lý handle(): generate -> fit_replies -> fix_address -> polish)
        let a = cfg.account(&acc);
        let t = Target { id: acc.clone(), name: acc.clone(), port: 0, active: false };
        let pitch = recent.first().cloned().unwrap_or_else(|| "Dạ em chào anh, em gửi anh thông tin dự án SOLA – The Global City ạ.".into());
        let mut total = 0u64;
        for (cust, q) in [
            ("Trần Minh Khoa", "Giá căn biệt thự bên SOLA bao nhiêu em"),
            ("Trần Minh Khoa", "Có hỗ trợ vay không em, anh muốn trả góp"),
            ("Lê Thị Mai", "Pháp lý dự án sao rồi em, có sổ chưa"),
            ("Trần Minh Khoa", "Anh ở Bình Dương qua đó xa không"),
            ("Út Quyền", "[Sticker]"),
        ] {
            let c = Conv { id: "x".into(), name: cust.into(), group: false, unread: 0, preview: String::new(), oa: false };
            let profile = Profile { zalo_checked: true, gender: (cust == "Lê Thị Mai").then(|| "nữ".to_string()), ..Default::default() };
            let ms = (nurture::now() - 120) * 1000;
            let msgs = vec![
                Msg { me: true, sender: String::new(), text: pitch.clone(), frame: format!("message-frame_{ms}") },
                Msg { me: false, sender: String::new(), text: q.into(), frame: format!("message-frame_{}", ms + 60_000) },
            ];
            let offer = image_offer_for_test(&a, &profile, &msgs);
            let t0 = Instant::now();
            let r = generate(&conn, &a, &t, &c, &msgs, &profile, &Task::Reply { nurturing: false }, &offer);
            let secs = t0.elapsed().as_secs();
            total += secs;
            println!("
----- KHÁCH {cust}: {q}  ({secs} giây)");
            match r {
                Ok(o) => {
                    let who = callee(&c, &profile);
                    let given = reply_given(&c, &profile);
                    let replies: Vec<String> = polish(
                        fit_replies(&o.reply_messages, a.max_chars, 4, &a.signature).iter().map(|r| fix_em_name(&fix_reply_name(&fix_address(r, who), &given), &given, who)).collect(),
                        &msgs,
                    );
                    println!("       [JSON hợp lệ: {} · ý định: {}]", o.parsed, o.lead_intent);
                    for r in &replies {
                        println!("AI:    {r}");
                    }
                }
                Err(e) => println!("       LỖI: {e}"),
            }
        }
        println!("
[trả lời] tổng {total} giây cho 5 câu");
    }

    /// Hỏi thử một câu như khách mới nhắn qua Zalo (KHÔNG gửi gì), chạy đúng đường xử lý của handle():
    /// generate → fit_replies → fix_address → polish.
    /// `$env:MLC_Q="câu hỏi"; $env:MLC_ACC="acc…"; cargo test live_ask -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_ask() {
        let q = std::env::var("MLC_Q").expect("MLC_Q");
        let acc = std::env::var("MLC_ACC").unwrap_or_else(|_| "acc1a211fde9d5".into());
        let cust = std::env::var("MLC_CUSTOMER").unwrap_or_else(|_| "Nguyễn Văn Hùng".into());
        let cfg = AiConfig::load();
        let mut a = cfg.account(&acc);
        // MLC_PROJECTS=all: thử với mọi dự án trong Database dự án (không đổi cấu hình thật)
        // MLC_PROJECTS=prj…,prj…: chỉ các dự án này
        match std::env::var("MLC_PROJECTS").as_deref() {
            Ok("all") => a.project_ids = crate::database_du_an::project_names().into_iter().map(|(id, _)| id).collect(),
            Ok(list) if !list.trim().is_empty() => a.project_ids = list.split(',').map(|s| s.trim().to_string()).collect(),
            _ => {}
        }
        let t = Target { id: acc.clone(), name: acc.clone(), port: 0, active: false };
        let c = Conv { id: "x".into(), name: cust.clone(), group: false, unread: 0, preview: String::new(), oa: false };
        let profile = Profile { zalo_checked: true, ..Default::default() };
        let ms = (nurture::now() - 60) * 1000;
        // nhiều lượt: "tin khách || B: tin của mình || tin khách…"
        let msgs: Vec<Msg> = q
            .split("||")
            .enumerate()
            .map(|(i, part)| {
                let part = part.trim();
                let (me, text) = match part.strip_prefix("B:") { Some(x) => (true, x.trim()), None => (false, part) };
                Msg { me, sender: String::new(), text: text.to_string(), frame: format!("message-frame_{}", ms + i as u64 * 1000) }
            })
            .collect();
        let offer = image_offer_for_test(&a, &profile, &msgs);
        if !offer.is_empty() {
            println!("       [ảnh gợi ý cho AI] {}", offer.iter().take(6).map(|i| i.caption.as_str()).collect::<Vec<_>>().join(" | "));
        }
        let started = Instant::now();
        // MLC_TASK=accepted: thử tin "nhắn sau khi khách đồng ý kết bạn" (MLC_BLOCKED=1: tin chào mời trước bị chặn)
        let task = match std::env::var("MLC_TASK").as_deref() {
            Ok("accepted") => Task::Accepted { blocked_pitch: std::env::var("MLC_BLOCKED").is_ok() },
            _ => Task::Reply { nurturing: false },
        };
        let offer = if matches!(task, Task::Accepted { .. }) { vec![] } else { offer };
        let o = generate(&cfg.connection, &a, &t, &c, &msgs, &profile, &task, &offer).expect("generate");
        let who = callee(&c, &profile);
        let given = reply_given(&c, &profile);
        let mut replies: Vec<String> = polish(
            fit_replies(&o.reply_messages, a.max_chars, 4, &a.signature)
                .iter()
                .map(|r| fix_em_name(&fix_reply_name(&fix_address(r, who), &given), &given, who))
                .collect(),
            &msgs,
        );
        if matches!(task, Task::Accepted { .. }) {
            for r in &o.reply_messages {
                println!("[AI viết] {r}");
            }
            replies = thank_for_friend(drop_blocked_talk(replies));
        }
        println!("\n===== {acc} · khách \"{cust}\" =====");
        println!("KHÁCH: {q}");
        println!("       [phân tích] {}", o.analysis.trim());
        println!("       [tài chính] {}", o.budget_check);
        for r in &replies {
            println!("AI:    {r}");
        }
        println!(
            "       ({} giây, JSON hợp lệ: {}, ý định: {}{}, ảnh: {:?})",
            started.elapsed().as_secs(),
            o.parsed,
            o.lead_intent,
            if o.handoff_to_human { format!(", BÀN GIAO: {}", o.handoff_reason) } else { String::new() },
            o.images
        );
    }

    fn image_offer_for_test(a: &crate::ai::AccountAi, profile: &Profile, msgs: &[Msg]) -> Vec<crate::images::ImageItem> {
        if !a.send_images || a.projects().is_empty() {
            return vec![];
        }
        let fresh = crate::images::usable_many(&a.projects()).into_iter().filter(|i| !profile.sent_images.contains(&i.id)).collect();
        crate::images::rank(fresh, &recent_customer_text(msgs), 40)
    }

    fn img(id: &str, caption: &str) -> crate::images::ImageItem {
        crate::images::ImageItem { id: id.into(), caption: caption.into(), ..Default::default() }
    }

    #[test]
    fn image_picking() {
        let offer = vec![img("img1", "Mặt bằng căn 2PN"), img("img2", "Phối cảnh"), img("img3", "Hồ bơi")];
        let ch = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // id lạ, trùng lặp bị bỏ; giới hạn theo lượt và theo hạn mức còn lại trong ngày
        assert_eq!(pick_images(&ch(&["img2", "imgX", "img2", "img1"]), &offer, 3, 100), ch(&["img2", "img1"]));
        assert_eq!(pick_images(&ch(&["img1", "img2", "img3"]), &offer, 2, 100), ch(&["img1", "img2"]));
        assert_eq!(pick_images(&ch(&["img1", "img2", "img3"]), &offer, 3, 1), ch(&["img1"]));
        assert!(pick_images(&ch(&["img1"]), &[], 3, 100).is_empty());
        // schema: có trường images_to_send (enum id) chỉ khi có ảnh được phép
        let s = output_schema(&ch(&["img1", "img2"]), 2);
        assert_eq!(s["properties"]["images_to_send"]["items"]["enum"], json!(["img1", "img2"]));
        assert!(s["required"].as_array().unwrap().contains(&json!("images_to_send")));
        assert!(output_schema(&[], 3)["properties"].get("images_to_send").is_none());
        let o = parse_output(r#"{"analysis":"x","images_to_send":["img1"],"reply_messages":["Dạ em gửi anh nè"]}"#);
        assert_eq!(o.images, ch(&["img1"]));
    }

    /// AI có chọn đúng ảnh không (KHÔNG gửi gì). `cargo test live_images -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_images() {
        let cfg = AiConfig::load();
        let a = cfg.account("acc1a211fde9d5");
        let t = Target { id: "test".into(), name: "Đặng Nam".into(), port: 0, active: false };
        let c = Conv { id: "x".into(), name: "Bùi Văn Trường".into(), group: false, unread: 0, preview: String::new(), oa: false };
        let offer = vec![
            img("img1", "Phối cảnh tổng thể dự án nhìn từ trên cao"),
            img("img2", "Mặt bằng căn hộ 2 phòng ngủ 65m2"),
            img("img3", "Mặt bằng căn hộ 3 phòng ngủ 82m2"),
            img("img4", "Hồ bơi và khu tiện ích tầng 5"),
            img("img5", "Nhà mẫu căn 2 phòng ngủ - phòng khách"),
        ];
        let profile = Profile { zalo_checked: true, ..Default::default() };
        for q in [
            "Chào em",
            "Em gửi anh xem mặt bằng căn 2 phòng ngủ với",
            "Dự án có hồ bơi không em, có hình không",
            "Có ảnh sổ hồng không em",
        ] {
            let msgs = vec![Msg { me: false, sender: String::new(), text: q.into(), frame: "message-frame_1".into() }];
            let started = Instant::now();
            let o = generate(&cfg.connection, &a, &t, &c, &msgs, &profile, &Task::Reply { nurturing: false }, &offer).expect("generate");
            let picks = pick_images(&o.images, &offer, a.images_per_turn.max(1), 100);
            println!("\nKHÁCH: {q}");
            println!("       [phân tích] {}", o.analysis.trim());
            for r in &o.reply_messages {
                println!("AI:    {r}");
            }
            let names: Vec<&str> = picks.iter().filter_map(|id| offer.iter().find(|i| &i.id == id)).map(|i| i.caption.as_str()).collect();
            println!("ẢNH:   {:?}   ({} giây)", names, started.elapsed().as_secs());
        }
    }

    /// Gửi thử ảnh qua Zalo Web — CHỈ vào hội thoại "My Documents" (cloud của chính tài khoản) đang mở.
    /// `$env:MLC_PORT=<cổng DevTools>; $env:MLC_IMAGES="a.jpg;b.jpg"; cargo test live_send_image -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_send_image() {
        let port: u16 = std::env::var("MLC_PORT").expect("MLC_PORT").parse().unwrap();
        let files: Vec<String> = std::env::var("MLC_IMAGES").expect("MLC_IMAGES").split(';').map(|s| s.to_string()).collect();
        let mut cdp = Cdp::connect(port).expect("connect");
        let open = cdp.eval_json(wjs(cdp.wa, IMG_CHECK_JS, crate::wa::IMG_CHECK_JS)).unwrap()["open"].as_str().unwrap_or("").to_string();
        assert!(open.replace(char::is_whitespace, "") == "MyDocuments", "chỉ thử trong My Documents, đang mở: {open}");
        let t = Target { id: "test".into(), name: "thử".into(), port, active: false };
        let started = Instant::now();
        let n = send_files(&mut cdp, &t, &open, &files).expect("send");
        println!("ĐÃ GỬI {n} ảnh sau {} giây", started.elapsed().as_secs());
    }
}

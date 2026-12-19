//! WhatsApp Web (web.whatsapp.com): tài khoản WhatsApp chạy trong Minhland Chat như tài khoản Zalo.
//!
//! Mỗi tài khoản WhatsApp mở web.whatsapp.com trong vùng dữ liệu trình duyệt riêng (quét QR một lần).
//! Trợ lý AI, kiến thức dự án, nhớ hội thoại, chăm khách và gửi ảnh dùng CHUNG với Zalo (bot.rs): tệp này chỉ
//! chứa phần thao tác riêng của trang WhatsApp Web. Các đoạn JS trả về đúng định dạng của bản Zalo
//! (danh sách hội thoại, hội thoại đang mở, các tin, ô nhập) để phần còn lại chạy y nguyên.
//! Thao tác bấm / gõ đều bằng chuột và bàn phím thật (CDP Input) — WhatsApp bỏ qua cú bấm giả lập.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::bot::Target;
use crate::cdp::Cdp;
use crate::util::log;

/// JS chạy một lần: `(async () => { <phần chung> <thân> })()`.
macro_rules! wa_js {
    ($body:literal) => {
        concat!("(async () => {\n", include_str!("wa_pre.js"), "\n", $body, "\n})()")
    };
}

/// JS nhận một tham số `ARG` (chuỗi JSON nối vào khi gọi): `(async (ARG) => { … })`.
macro_rules! wa_fn {
    ($body:literal) => {
        concat!("(async (ARG) => {\n", include_str!("wa_pre.js"), "\n", $body, "\n})")
    };
}

fn call(f: &str, arg: &impl serde::Serialize) -> String {
    format!("{f}({})", serde_json::to_string(arg).unwrap_or_else(|_| "null".into()))
}

/// Trạng thái trang: đã đăng nhập (thấy danh sách hội thoại) hay đang ở màn hình mã QR.
const STATE_JS: &str = wa_js!(r#"return JSON.stringify({ logged: !!pane, title: document.title });"#);

/// Danh sách hội thoại + hội thoại đang mở + ô nhập có chữ không (cùng định dạng SCAN_JS của Zalo).
pub const SCAN_JS: &str = wa_js!(
    r#"
  const items = rows().map(r => {
    const name = rowName(r);
    let unread = 0;
    const lab = [...r.querySelectorAll('[aria-label]')].map(e => e.getAttribute('aria-label') || '').find(a => /unread|chưa đọc/i.test(a));
    if (lab) { const m = lab.match(/\d+/); unread = m ? parseInt(m[0], 10) : 1; }
    const prev = [...r.querySelectorAll('span[title]')].map(s => clean(s.getAttribute('title'))).filter(x => x && x !== name)[0] || '';
    return { id: convId(name), name, group: isGroupRow(r), unread, preview: prev.slice(0, 300), oa: isOfficial(name, r) };
  }).filter(x => x.name);
  let open = null;
  const openName = headerName();
  if (openName && compose()) {
    const sel = items.find(x => x.name === openName);
    const ms = readMsgs();
    const last = ms[ms.length - 1];
    open = {
      id: sel ? sel.id : convId(openName),
      name: openName,
      group: sel ? sel.group : isGroupOpen(),
      last_me: last ? last.me : true,
      last_frame: last ? last.frame : '',
      last_text: last ? last.text.slice(0, 500) : '',
      oa: sel ? sel.oa : isOfficial(openName, document.querySelector('#main header')),
    };
  }
  return JSON.stringify({ items, open, typing: composeText().length > 0, ready: !!pane });
"#
);

/// Trạng thái hội thoại đang mở (kiểm tra lại ngay trước khi điền / gửi).
pub const CHECK_JS: &str = wa_js!(
    r#"
  const ms = readMsgs();
  const last = ms[ms.length - 1];
  const c = compose();
  return JSON.stringify({ open: c ? headerName() : '', typing: c ? composeText().length > 0 : true,
                          lastMe: last ? last.me : false, lastFrame: last ? last.frame : '' });
"#
);

pub const FOCUS_JS: &str = wa_js!(
    r#"
  const c = compose();
  if (!c) return JSON.stringify({ ok: false });
  c.focus();
  return JSON.stringify({ ok: document.activeElement === c || c.contains(document.activeElement) });
"#
);

/// Hội thoại đang mở, ô nhập có focus không (tự focus lại nếu mất), chữ đang có trong ô nhập.
pub const INPUT_STATE_JS: &str = wa_js!(
    r#"
  const c = compose();
  if (c && !(document.activeElement === c || c.contains(document.activeElement))) c.focus();
  return JSON.stringify({ open: c ? headerName() : '', focused: !!c && (document.activeElement === c || c.contains(document.activeElement)),
                          text: c ? (c.innerText || '').trim() : '' });
"#
);

pub const OPEN_NAME_JS: &str = wa_js!(r#"return JSON.stringify({ open: compose() ? headerName() : '' });"#);

pub const OPEN_INFO_JS: &str = wa_js!(
    r#"
  const name = headerName();
  if (!name || !compose()) return JSON.stringify({ name: '' });
  return JSON.stringify({ name, id: convId(name), group: isGroupOpen() });
"#
);

/// `ARG` tin gần nhất của hội thoại đang mở.
const READ_FN: &str = wa_fn!(r#"return JSON.stringify(readMsgs().slice(-ARG).map(m => ({ me: m.me, sender: m.sender, text: m.text, frame: m.frame })));"#);

pub fn read_js(n: u32) -> String {
    call(READ_FN, &n)
}

/// Tin cuối của hội thoại đang mở có phải ảnh của mình không, đã gửi đi chưa (không còn đồng hồ chờ).
pub const IMG_CHECK_JS: &str = wa_js!(
    r#"
  const ms = readMsgs();
  const last = ms[ms.length - 1];
  const rs = msgRows();
  const lr = rs[rs.length - 1];
  const pending = !!(lr && lr.querySelector('[data-icon="msg-time"], [aria-label="Pending"], [aria-label="Đang chờ"]'));
  return JSON.stringify({ open: headerName(), lastMe: last ? last.me : false, lastFrame: last ? last.frame : '',
                          img: !!(last && last.img), done: !!(last && last.me && !pending) });
"#
);

/// Toạ độ hàng của hội thoại `ARG` trong danh sách (cuộn tới nếu cần).
const ROW_POS_FN: &str = wa_fn!(
    r#"
  const r = rows().find(x => rowName(x) === ARG);
  if (!r) return JSON.stringify({ ok: false });
  r.scrollIntoView({ block: 'center' });
  await sleep(250);
  const p = center(r);
  return JSON.stringify({ ok: vis(r), x: p.x, y: p.y });
"#
);

/// Toạ độ ô tìm kiếm hội thoại (cột trái).
const SEARCH_BOX_JS: &str = wa_js!(
    r#"
  const s = [...document.querySelectorAll('#side [contenteditable="true"], #side input[type="text"], [aria-label*="earch"][contenteditable="true"], [aria-label*="ìm kiếm"][contenteditable="true"]')].find(vis);
  if (!s) return JSON.stringify({ ok: false });
  const p = center(s);
  return JSON.stringify({ ok: true, x: p.x, y: p.y });
"#
);

/// Toạ độ nút "Đính kèm" (Attach) trong ô nhập.
const ATTACH_BTN_JS: &str = wa_js!(
    r#"
  const b = [...document.querySelectorAll('#main footer button[aria-label], #main footer [role="button"][aria-label], #main footer [title]')]
    .find(e => /^(Attach|Đính kèm)$/i.test(e.getAttribute('aria-label') || e.getAttribute('title') || ''));
  if (!b || !vis(b)) return JSON.stringify({ ok: false, why: 'không thấy nút Đính kèm' });
  const p = center(b);
  return JSON.stringify({ ok: true, x: p.x, y: p.y });
"#
);

/// Toạ độ mục "Ảnh & video" trong menu Đính kèm.
const PHOTOS_ITEM_JS: &str = wa_js!(
    r#"
  const b = [...document.querySelectorAll('[role="menuitem"], li, [role="button"]')]
    .find(e => vis(e) && /^(Photos & videos|Photos & Videos|Ảnh & video|Ảnh và video|Hình ảnh & video)$/i.test(e.getAttribute('aria-label') || t(e)));
  if (!b) return JSON.stringify({ ok: false, why: 'không thấy mục "Photos & videos" trong menu Đính kèm' });
  const p = center(b);
  return JSON.stringify({ ok: true, x: p.x, y: p.y });
"#
);

/// Khung xem trước ảnh trước khi gửi: toạ độ nút Gửi (không nằm trong ô nhập của hội thoại).
const MEDIA_SEND_JS: &str = wa_js!(
    r#"
  const footer = document.querySelector('#main footer');
  const cands = [...document.querySelectorAll('[role="button"][aria-label], button[aria-label], div[aria-label], span[data-icon]')]
    .filter(e => vis(e) && !(footer && footer.contains(e)))
    .filter(e => /^(Send|Gửi)$/i.test(e.getAttribute('aria-label') || '') || /^(send|wds-ic-send-filled|send-light)$/.test(e.getAttribute('data-icon') || ''));
  if (!cands.length) return JSON.stringify({ ok: false });
  const b = cands[cands.length - 1];
  const p = center(b);
  return JSON.stringify({ ok: true, x: p.x, y: p.y });
"#
);

/// Người nhận cho "Gửi tin chủ động": các hội thoại 1-1 trong danh sách chat (cuộn hết danh sách vì WhatsApp chỉ vẽ
/// các dòng đang hiện, rồi cuộn về chỗ cũ). Bỏ nhóm, kênh, tài khoản hệ thống và chat với chính mình. Tên lấy đúng
/// như WhatsApp hiển thị (vd "+1 (647) 218-1478") để mở lại hội thoại được bằng `open`. Chỉ đọc, không gửi gì.
const FRIENDS_JS: &str = wa_js!(
    r#"
  if (!pane) return JSON.stringify({ ok: false, why: 'WhatsApp chưa đăng nhập hoặc chưa tải xong' });
  for (let k = 0; k < 20 && !window.__mlcGroups; k++) await sleep(100);
  const seen = new Map();
  const grab = () => {
    for (const r of rows()) {
      const name = rowName(r);
      if (name && !seen.has(name)) seen.set(name, { name, skip: isGroupRow(r) || isOfficial(name, r) });
    }
  };
  const start = pane.scrollTop;
  pane.scrollTop = 0;
  await sleep(400);
  grab();
  for (let k = 0; k < 300; k++) {
    const before = pane.scrollTop;
    pane.scrollTop = before + Math.max(200, pane.clientHeight * 0.7);
    await sleep(350);
    grab();
    if (pane.scrollTop === before) break;
  }
  pane.scrollTop = start;
  const friends = [...seen.values()].filter(x => !x.skip)
    .map(x => ({ id: convId(x.name), name: x.name, g: -1, year: 0, labels: [] }));
  if (!friends.length) return JSON.stringify({ ok: false, why: 'chưa thấy hội thoại nào trong danh sách chat WhatsApp' });
  return JSON.stringify({ ok: true, friends });
"#
);

/// Danh sách người nhận (hội thoại 1-1) của tài khoản WhatsApp, cùng định dạng bạn bè Zalo.
pub fn read_friends(cdp: &mut Cdp) -> Result<Vec<crate::bot::Friend>, String> {
    let v = cdp.eval_json(FRIENDS_JS)?;
    if v["ok"] != json!(true) {
        return Err(v["why"].as_str().unwrap_or("không đọc được danh sách chat WhatsApp").to_string());
    }
    serde_json::from_value(v["friends"].clone()).map_err(|e| e.to_string())
}

fn wait_open(cdp: &mut Cdp, name: &str, secs: u64) -> Result<bool, String> {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(250));
        let v = cdp.eval_json(CHECK_JS)?;
        if v["open"].as_str().unwrap_or("") == name {
            std::thread::sleep(Duration::from_millis(700));
            return Ok(true);
        }
    }
    Ok(false)
}

fn press_escape(cdp: &mut Cdp) -> Result<(), String> {
    for t in ["rawKeyDown", "keyUp"] {
        cdp.call(
            "Input.dispatchKeyEvent",
            json!({ "type": t, "key": "Escape", "code": "Escape", "windowsVirtualKeyCode": 27, "nativeVirtualKeyCode": 27 }),
        )?;
    }
    Ok(())
}

/// Mở hội thoại `name` (bấm vào hàng trong danh sách; không thấy thì tìm bằng ô tìm kiếm).
/// Trả về `{ ok, why }` như open_js của Zalo.
pub fn open(cdp: &mut Cdp, name: &str) -> Result<Value, String> {
    if cdp.eval_json(CHECK_JS)?["open"].as_str().unwrap_or("") == name {
        return Ok(json!({ "ok": true }));
    }
    let p = cdp.eval_json(&call(ROW_POS_FN, &name))?;
    if p["ok"] == json!(true) {
        cdp.click(p["x"].as_f64().unwrap_or(0.0), p["y"].as_f64().unwrap_or(0.0))?;
        if wait_open(cdp, name, 8)? {
            return Ok(json!({ "ok": true }));
        }
    }
    // tìm bằng ô tìm kiếm
    let s = cdp.eval_json(SEARCH_BOX_JS)?;
    if s["ok"] != json!(true) {
        return Ok(json!({ "ok": false, "why": "không thấy trong danh sách, không thấy ô tìm kiếm" }));
    }
    cdp.click(s["x"].as_f64().unwrap_or(0.0), s["y"].as_f64().unwrap_or(0.0))?;
    std::thread::sleep(Duration::from_millis(300));
    cdp.clear_focused()?;
    cdp.insert_text(name)?;
    let mut opened = false;
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(300));
        let p = cdp.eval_json(&call(ROW_POS_FN, &name))?;
        if p["ok"] == json!(true) {
            cdp.click(p["x"].as_f64().unwrap_or(0.0), p["y"].as_f64().unwrap_or(0.0))?;
            opened = wait_open(cdp, name, 8)?;
            break;
        }
    }
    // xóa ô tìm kiếm để danh sách hội thoại trở lại bình thường
    if let Ok(s) = cdp.eval_json(SEARCH_BOX_JS) {
        if s["ok"] == json!(true) {
            let _ = cdp.click(s["x"].as_f64().unwrap_or(0.0), s["y"].as_f64().unwrap_or(0.0));
            std::thread::sleep(Duration::from_millis(200));
            let _ = cdp.clear_focused();
            let _ = press_escape(cdp);
        }
    }
    Ok(if opened { json!({ "ok": true }) } else { json!({ "ok": false, "why": "tìm không thấy hội thoại" }) })
}

/// Gửi ảnh (đường dẫn file) vào hội thoại `conv_name` đang mở: Đính kèm → Ảnh & video → chọn file → Gửi.
pub fn send_files(cdp: &mut Cdp, acc_name: &str, conv_name: &str, files: &[String]) -> Result<usize, String> {
    if files.is_empty() {
        return Ok(0);
    }
    let before = cdp.eval_json(IMG_CHECK_JS)?;
    if before["open"].as_str().unwrap_or("") != conv_name {
        return Err("hội thoại đã đổi trước khi gửi ảnh".into());
    }
    let b = cdp.eval_json(ATTACH_BTN_JS)?;
    if b["ok"] != json!(true) {
        return Err(b["why"].as_str().unwrap_or("không bấm được nút Đính kèm").to_string());
    }
    cdp.click(b["x"].as_f64().unwrap_or(0.0), b["y"].as_f64().unwrap_or(0.0))?;
    let mut item = json!({ "ok": false });
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(250));
        item = cdp.eval_json(PHOTOS_ITEM_JS)?;
        if item["ok"] == json!(true) {
            break;
        }
    }
    if item["ok"] != json!(true) {
        let _ = press_escape(cdp);
        return Err(item["why"].as_str().unwrap_or("không mở được menu Đính kèm").to_string());
    }
    cdp.choose_files(item["x"].as_f64().unwrap_or(0.0), item["y"].as_f64().unwrap_or(0.0), files)?;
    // khung xem trước hiện ra -> bấm Gửi
    let mut sent_click = false;
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(300));
        let s = cdp.eval_json(MEDIA_SEND_JS)?;
        if s["ok"] == json!(true) {
            std::thread::sleep(Duration::from_millis(400));
            cdp.click(s["x"].as_f64().unwrap_or(0.0), s["y"].as_f64().unwrap_or(0.0))?;
            sent_click = true;
            break;
        }
    }
    if !sent_click {
        let _ = press_escape(cdp);
        return Err("đã chọn ảnh nhưng không thấy nút Gửi trong khung xem trước".into());
    }
    let start = Instant::now();
    let mut shown = false;
    while start.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(1000));
        let v = cdp.eval_json(IMG_CHECK_JS)?;
        let is_new = v["lastMe"] == json!(true) && v["img"] == json!(true) && v["lastFrame"] != before["lastFrame"];
        shown |= is_new;
        if is_new && v["done"] == json!(true) {
            log(&format!("Trợ lý AI [{acc_name}]: đã gửi {} ảnh cho \"{conv_name}\" ({} giây)", files.len(), start.elapsed().as_secs()));
            return Ok(files.len());
        }
    }
    if shown {
        log(&format!("Trợ lý AI [{acc_name}]: ảnh cho \"{conv_name}\" đã hiện nhưng chưa thấy gửi xong sau 60 giây"));
        return Ok(files.len());
    }
    Err("đã bấm gửi ảnh nhưng chưa thấy ảnh hiện trong hội thoại sau 60 giây".into())
}

static LAST: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// Ghi nhật ký khi trạng thái của tài khoản đổi (không lặp lại mỗi vòng).
fn note(t: &Target, state: &str, msg: &str) {
    let mut g = LAST.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if m.get(&t.id).map(|s| s.as_str()) != Some(state) {
        m.insert(t.id.clone(), state.to_string());
        log(&format!("WhatsApp [{}]: {msg}", t.name));
    }
}

/// Trang WhatsApp đã đăng nhập và sẵn sàng cho trợ lý AI chưa (ghi nhật ký khi đổi trạng thái).
pub fn ready(cdp: &mut Cdp, t: &Target) -> Result<bool, String> {
    let v = cdp.eval_json(STATE_JS)?;
    if v["logged"] != json!(true) {
        note(t, "qr", "chưa đăng nhập — quét mã QR bằng WhatsApp trên điện thoại (Thiết bị đã liên kết)");
        return Ok(false);
    }
    note(t, "ok", "đã đăng nhập, trợ lý AI sẵn sàng");
    Ok(true)
}

/// Tài khoản WhatsApp đang mở (id, cổng DevTools) và tài khoản người dùng đang nhìn thấy trên màn hình.
static VIEW: Mutex<(Vec<(String, u16)>, Option<String>)> = Mutex::new((Vec::new(), None));

/// Giao diện cập nhật (mỗi nhịp đồng hồ) danh sách tài khoản WhatsApp và tài khoản đang hiện trên màn hình.
pub fn set_view(accounts: Vec<(String, u16)>, shown: Option<String>) {
    if let Ok(mut v) = VIEW.lock() {
        *v = (accounts, shown);
    }
}

/// Luồng riêng giữ khung nhìn của các trang WhatsApp: tài khoản ẩn -> khung nhìn ảo lớn (WhatsApp chỉ vẽ phần nằm
/// trong khung nhìn, cửa sổ ẩn rất nhỏ nên trợ lý AI cần "mở rộng" ảo mới đọc đủ tin); tài khoản đang hiện -> kích
/// thước thật, áp dụng ngay khi bạn chọn tài khoản. Luồng trợ lý AI xử lý lần lượt từng tài khoản và có thể bận cả
/// phút khi soạn tin, nên không đổi khung nhìn ở đó (trước đây trang WhatsApp đang xem bị kẹt ở 1100×2400: mất ô
/// nhập tin và các tin cuối vì nằm dưới mép cửa sổ). Khung nhìn ảo gắn với kết nối DevTools của luồng này, nên chỉ
/// luồng này được đặt / bỏ.
pub fn start_viewport_keeper() {
    std::thread::spawn(|| {
        let mut conns: HashMap<String, (u16, Cdp)> = HashMap::new();
        let mut retry: HashMap<String, Instant> = HashMap::new();
        loop {
            std::thread::sleep(Duration::from_millis(300));
            let (accounts, shown) = VIEW.lock().map(|v| v.clone()).unwrap_or_default();
            // tài khoản đã đóng / đổi cổng: bỏ kết nối (Chrome tự bỏ khung nhìn ảo khi kết nối đóng)
            conns.retain(|id, (port, _)| accounts.iter().any(|(i, p)| i == id && p == port));
            for (id, port) in &accounts {
                if *port == 0 {
                    continue;
                }
                if !conns.contains_key(id) {
                    if retry.get(id).map(|t| t.elapsed() < Duration::from_secs(5)).unwrap_or(false) {
                        continue;
                    }
                    retry.insert(id.clone(), Instant::now());
                    match Cdp::connect(*port) {
                        Ok(c) if c.wa => {
                            conns.insert(id.clone(), (*port, c));
                        }
                        _ => continue, // trang chưa tải xong: thử lại sau
                    }
                }
                let big = shown.as_deref() != Some(id.as_str());
                let (_, c) = conns.get_mut(id).unwrap();
                if c.set_big_viewport(big).is_err() {
                    conns.remove(id); // mất kết nối: kết nối lại ở vòng sau
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    /// Đọc thử (chỉ đọc) trang WhatsApp Web: danh sách + hội thoại đang mở + 12 tin gần nhất.
    /// `$env:MLC_PORT="…"; cargo test --release live_wa_read -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_wa_read() {
        let port: u16 = std::env::var("MLC_PORT").unwrap().parse().unwrap();
        let mut c = crate::cdp::Cdp::connect(port).unwrap();
        assert!(c.wa, "không phải trang WhatsApp");
        c.set_big_viewport(true).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let scan = c.eval_json(super::SCAN_JS).unwrap();
        println!("{}", serde_json::to_string_pretty(&scan).unwrap());
        println!("CHECK {}", c.eval_json(super::CHECK_JS).unwrap());
        println!("INFO {}", c.eval_json(super::OPEN_INFO_JS).unwrap());
        let msgs = c.eval_json(&super::read_js(12)).unwrap();
        println!("{}", serde_json::to_string_pretty(&msgs).unwrap());
    }
}

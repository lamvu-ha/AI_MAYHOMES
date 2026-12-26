//! Chạy "Chiến dịch kết bạn & nhắn tin" trên Zalo Web của từng tài khoản.
//!
//! Mỗi lượt lấy một số trong Danh sách SĐT chưa liên hệ (trạng thái "Mới"):
//!   1. AI viết lời mời kết bạn + tin chào mời (chạy nền, không chặn trợ lý AI trả lời khách);
//!   2. tìm số trên Zalo Web → mở hội thoại (người lạ vẫn nhắn được);
//!   3. gửi lời mời kết bạn kèm lời nhắn (nếu chưa là bạn);
//!   4. gửi tin chào mời (giữ xuống dòng bằng Shift+Enter) rồi gửi ảnh;
//!   5. ghi trạng thái vào Danh sách SĐT, nghỉ ngẫu nhiên rồi sang người kế tiếp.
//! Tuân theo giới hạn mỗi ngày, khung giờ, khoảng nghỉ của chiến dịch; không thao tác khi bạn đang dùng tài khoản đó.
//! Là mô-đun con của `bot` để dùng chung kết nối trang, hàm gõ chữ / gửi ảnh và vòng lặp từng tài khoản.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::*;
use crate::campaign::{self, Draft};
use crate::contacts::Stage;

/// Bản AI viết sẵn cho người kế tiếp: id tài khoản -> (số điện thoại, kết quả; None = đang viết)
static DRAFTS: Mutex<Option<HashMap<String, (String, Option<Result<Draft, String>>)>>> = Mutex::new(None);

/// Số lần AI viết lỗi liên tiếp cho (tài khoản, số) và lúc được thử viết lại.
static AI_FAILS: Mutex<Option<HashMap<(String, String), u32>>> = Mutex::new(None);
static DRAFT_WAIT: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
const AI_TRIES: u32 = 3;

fn ai_fail(acc: &str, phone: &str) -> u32 {
    let mut g = AI_FAILS.lock().unwrap();
    let n = g.get_or_insert_with(HashMap::new).entry((acc.to_string(), phone.to_string())).or_insert(0);
    *n += 1;
    *n
}

fn ai_fail_clear(acc: &str, phone: &str) {
    if let Some(m) = AI_FAILS.lock().unwrap().as_mut() {
        m.remove(&(acc.to_string(), phone.to_string()));
    }
}

fn draft_wait(acc: &str) -> bool {
    DRAFT_WAIT.lock().unwrap().as_ref().and_then(|m| m.get(acc)).map_or(false, |t| Instant::now() < *t)
}

fn draft_wait_set(acc: &str, d: Duration) {
    DRAFT_WAIT.lock().unwrap().get_or_insert_with(HashMap::new).insert(acc.to_string(), Instant::now() + d);
}

fn draft_get(acc: &str) -> Option<(String, Option<Result<Draft, String>>)> {
    DRAFTS.lock().ok().and_then(|d| d.as_ref().and_then(|m| m.get(acc).cloned()))
}

fn draft_set(acc: &str, v: Option<(String, Option<Result<Draft, String>>)>) {
    if let Ok(mut d) = DRAFTS.lock() {
        let m = d.get_or_insert_with(HashMap::new);
        match v {
            Some(x) => {
                m.insert(acc.to_string(), x);
            }
            None => {
                m.remove(acc);
            }
        }
    }
}

/// Kết quả tra số trên Zalo (API, không mở hội thoại) trước khi nhờ AI viết: (tài khoản, SĐT) -> (tên Zalo, giới tính).
static LOOKUP: Mutex<Option<HashMap<(String, String), (String, String)>>> = Mutex::new(None);

fn lookup_get(acc: &str, phone: &str) -> Option<(String, String)> {
    LOOKUP.lock().ok().and_then(|m| m.as_ref().and_then(|m| m.get(&(acc.to_string(), phone.to_string())).cloned()))
}

fn lookup_set(acc: &str, phone: &str, v: (String, String)) {
    if let Ok(mut m) = LOOKUP.lock() {
        let m = m.get_or_insert_with(HashMap::new);
        if m.len() > 5000 {
            m.clear();
        }
        m.insert((acc.to_string(), phone.to_string()), v);
    }
}

/// Tra một số trên Zalo bằng chính hàm Zalo Web dùng khi tìm số (getUserByPhone) — không mở hội thoại, không đổi gì.
/// Trả về { ok, found, name, gender: "nam" | "nữ" | "" } hoặc { ok: false, limited, why }.
fn lookup_js(phone: &str) -> String {
    let intl = format!("84{}", phone.trim_start_matches('0'));
    let intl = serde_json::to_string(&intl).unwrap_or_default();
    format!(
        r#"(async (phone) => {{
  const wj = window.webpackJsonp;
  if (!wj || !wj.push) return JSON.stringify({{ ok: false, why: 'Zalo Web chưa tải xong' }});
  let req = null;
  const key = 'mlc_lookup_' + Date.now();
  wj.push([[key], {{ [key]: (m, e, r) => {{ req = r; }} }}, [[key]]]);
  let api = null;
  for (const k of Object.keys(req.c)) {{
    const e = req.c[k] && req.c[k].exports;
    if (!e) continue;
    for (const c of [e, e.default]) {{
      try {{
        if (c && typeof c.getUserByPhone === 'function' && typeof c.getMultiUsersByPhones === 'function'
            && /Promise/.test(String(c.getUserByPhone))) {{ api = c; break; }}
      }} catch (x) {{}}
    }}
    if (api) break;
  }}
  if (!api) return JSON.stringify({{ ok: false, why: 'không tìm thấy hàm tra số của Zalo Web' }});
  try {{
    const r = await api.getUserByPhone(phone);
    if (!r || !(r.uid || r.userId)) return JSON.stringify({{ ok: true, found: false }});
    return JSON.stringify({{ ok: true, found: true, name: String(r.zalo_name || r.display_name || r.zaloName || ''),
      gender: r.gender === 0 ? 'nam' : r.gender === 1 ? 'nữ' : '' }});
  }} catch (e) {{
    const code = e && e.error_code;
    const msg = String((e && (e.error_message || e.message)) || e || '');
    if (code === 212 || code === 216 || /không tìm thấy/i.test(msg)) return JSON.stringify({{ ok: true, found: false }});
    if (code === 221 || code === 312 || code === 313 || /giới hạn|quá nhiều|vượt quá/i.test(msg))
      return JSON.stringify({{ ok: false, limited: true, why: msg }});
    return JSON.stringify({{ ok: false, why: 'tra số lỗi ' + (code || '') + ': ' + msg }});
  }}
}})({intl})"#
    )
}

/// Lượt thao tác chiến dịch giữa các tài khoản: tài khoản sẵn sàng (đã tới giờ, có tin AI viết xong) chờ lâu nhất được
/// làm trước — các tài khoản nhắn LẦN LƯỢT (1 → 2 → 3 …) thay vì tài khoản nào đứng trước trong danh sách cũng được ưu tiên.
static TURN: Mutex<Option<HashMap<String, (Instant, Instant)>>> = Mutex::new(None);

/// Đăng ký "sẵn sàng" và trả về true nếu tới lượt tài khoản này (chờ lâu nhất trong số các tài khoản còn sẵn sàng).
fn my_turn(acc: &str) -> bool {
    let Ok(mut g) = TURN.lock() else { return true };
    let m = g.get_or_insert_with(HashMap::new);
    let now = Instant::now();
    let since = m.get(acc).map(|x| x.0).unwrap_or(now);
    m.insert(acc.to_string(), (since, now));
    // tài khoản lâu không báo sẵn sàng nữa (bị tạm nghỉ, bạn đang dùng…) thì không giữ lượt
    m.retain(|_, (_, seen)| now.duration_since(*seen) < Duration::from_secs(20));
    let first = m.iter().min_by_key(|(_, (s, _))| *s).map(|(k, _)| k.clone());
    if first.as_deref() == Some(acc) {
        m.remove(acc);
        true
    } else {
        false
    }
}

/// Còn trong thời gian nghỉ giữa 2 người. Lần đầu sau khi mở app thì lấy mốc đã lưu (`RunState::next_at`): app khởi
/// động lại (tự cập nhật, tắt mở) vẫn nghỉ đủ, không nhắn dồn người kế tiếp.
fn camp_wait(st: &mut AccState, acc: &str) -> bool {
    if st.next_camp_at.is_none() {
        let (at, now) = (campaign::run(acc).next_at, campaign::unix_now());
        st.next_camp_at = Some(Instant::now() + Duration::from_secs(at.saturating_sub(now)));
    }
    st.next_camp_at.map(|x| Instant::now() < x).unwrap_or(false)
}

/// Nghỉ `secs` giây trước người kế tiếp; lưu mốc vào outreach-run.json (xem `camp_wait`).
fn pace(st: &mut AccState, acc: &str, secs: u64) {
    st.next_camp_at = Some(Instant::now() + Duration::from_secs(secs));
    campaign::update_run(acc, |r| r.next_at = campaign::unix_now() + secs);
}

/// Bỏ bản viết sẵn (khi bạn sửa cấu hình / bấm chạy lại).
pub fn reset_draft(acc: &str) {
    draft_set(acc, None);
}

/// Nhờ AI viết (chạy nền) tin cho người `c`; kết quả nằm trong DRAFTS khi xong.
fn spawn_draft(t: &Target, conn: &Connection, cfg: &campaign::Campaign, run: &campaign::RunState, c: &crate::contacts::Contact, name: String, note: String) {
    draft_set(&t.id, Some((c.phone.clone(), None)));
    campaign::update_run(&t.id, |r| r.last = format!("AI đang viết tin cho {} ({})…", c.name, c.phone));
    let (acc, conn, cfg, note, phone) = (t.id.clone(), conn.clone(), cfg.clone(), note.trim().to_string(), c.phone.clone());
    let (variant, recent) = (run.total, run.recent.clone());
    std::thread::spawn(move || {
        let r = campaign::write_varied(&conn, &cfg, &name, &note, variant, &recent);
        if r.is_err() && crate::power::all_off() {
            // tắt hẳn AI giữa chừng: không phải lỗi của số này, bật lại thì viết lại từ đầu
            draft_set(&acc, None);
            return;
        }
        // chỉ nhận kết quả nếu vẫn đang chờ đúng người này
        if draft_get(&acc).map(|(p, x)| p == phone && x.is_none()).unwrap_or(false) {
            draft_set(&acc, Some((phone, Some(r))));
        }
    });
}

/// AI viết lỗi cho người `c`: lỗi phía AI (Ollama bận / quá thời gian…) không phải lỗi của số này — giữ "Mới" và thử
/// lại sau, chỉ bỏ qua số sau AI_TRIES lần lỗi liên tiếp.
fn draft_failed(t: &Target, c: &crate::contacts::Contact, e: &str, st: &mut AccState) {
    draft_set(&t.id, None);
    let n = ai_fail(&t.id, &c.phone);
    if n < AI_TRIES {
        campaign::set_stage(&t.id, &c.phone, Stage::New, &format!("AI chưa viết được tin (lần {n}/{AI_TRIES}), sẽ thử lại: {e}"));
        log(&format!("Chiến dịch [{}]: AI chưa viết được tin cho {} ({}), lần {n}/{AI_TRIES} — thử lại sau 5 phút: {e}", t.name, c.name, c.phone));
        draft_wait_set(&t.id, Duration::from_secs(300));
    } else {
        ai_fail_clear(&t.id, &c.phone);
        campaign::set_stage(&t.id, &c.phone, Stage::Failed, &format!("AI không viết được tin ({AI_TRIES} lần): {e}"));
        log(&format!("Chiến dịch [{}]: AI không viết được tin cho {} ({}) sau {AI_TRIES} lần: {e}", t.name, c.name, c.phone));
        draft_wait_set(&t.id, Duration::from_secs(60));
    }
    st.next_camp_at = Some(Instant::now() + Duration::from_secs(30));
}

/// Hết số mới: dừng chiến dịch và báo.
fn campaign_done(t: &Target, hwnd: isize) {
    campaign::update_run(&t.id, |r| {
        r.running = false;
        r.last = "Đã liên hệ hết danh sách — chiến dịch dừng.".into();
    });
    log(&format!("Chiến dịch [{}]: đã liên hệ hết danh sách, dừng", t.name));
    push_event(hwnd, format!("{} · chiến dịch xong", t.name), "Đã liên hệ hết các số trong danh sách.".into());
}

/// Chiến dịch (lô) chạy lần lượt: hết lô cũ mới sang lô mới — báo khi chuyển.
fn note_batch(t: &Target, run: &campaign::RunState, pend: &[crate::contacts::Contact], c: &crate::contacts::Contact, hwnd: isize) {
    if run.batch == c.batch {
        return;
    }
    let left = pend.iter().filter(|x| x.batch == c.batch).count();
    if !run.batch.is_empty() {
        log(&format!("Chiến dịch [{}]: xong «{}» — chuyển sang «{}» ({left} số)", t.name, run.batch, c.batch));
        push_event(hwnd, format!("{} · xong chiến dịch «{}»", t.name, run.batch), format!("Bắt đầu chiến dịch «{}» ({left} số).", c.batch));
    } else {
        log(&format!("Chiến dịch [{}]: chạy «{}» ({left} số)", t.name, c.batch));
    }
    let b = c.batch.clone();
    campaign::update_run(&t.id, |r| r.batch = b);
}

/// Số lần liên tiếp không mở được WhatsApp cho (tài khoản, số) — quá WA_OPEN_TRIES thì ghi "Lỗi", sang số khác.
static WA_OPEN_FAILS: Mutex<Option<HashMap<(String, String), u32>>> = Mutex::new(None);
/// (tài khoản, số) đã lưu vào danh bạ WhatsApp trong lần chạy này — thử lại (mở hội thoại lỗi) thì không lưu trùng.
static WA_SAVED: Mutex<Option<std::collections::HashSet<(String, String)>>> = Mutex::new(None);
const WA_OPEN_TRIES: u32 = 3;

/// Một lượt chiến dịch "nhắn tin cho Danh sách SĐT" trên WhatsApp Web của tài khoản `t`:
///   1. lấy số kế tiếp chưa liên hệ; tin gửi = bài mẫu cố định (thay tên) hoặc AI viết (chạy nền);
///   2. lưu số vào danh bạ WhatsApp tên "tên + số" (WhatsApp báo số chưa dùng WhatsApp -> "Không có", sang số kế tiếp),
///      rồi mở hội thoại bằng web.whatsapp.com/send?phone=…;
///   3. hội thoại đã có tin của mình trong 3 ngày -> không gửi lại; không thì gửi tin rồi ảnh;
///   4. ghi trạng thái, nghỉ ngẫu nhiên delay_min–delay_max phút (WhatsApp tối thiểu WA_DELAY_MIN) rồi sang người kế tiếp.
/// WhatsApp không có kết bạn: không gửi lời mời, không kiểm tra lại / gửi bù như Zalo.
pub(super) fn step_wa(cdp: &mut Cdp, t: &Target, conn: &Connection, st: &mut AccState, now: &Now, hwnd: isize) -> Result<bool, String> {
    let run = campaign::run(&t.id);
    if !run.running {
        return Ok(false);
    }
    let cfg = campaign::Outreach::load().campaign(&t.id).for_send();
    let day = format!("{:04}-{:02}-{:02}", now.ymd.0, now.ymd.1, now.ymd.2);
    let (f, to) = (hhmm(&cfg.hours_from), hhmm(&cfg.hours_to));
    let in_hours = if f <= to { now.minutes >= f && now.minutes < to } else { now.minutes >= f || now.minutes < to };
    if !in_hours || run.today_count(&day) >= cfg.daily_limit.max(1) {
        return Ok(false);
    }
    let pend = campaign::pending(&t.id);
    let Some(c) = pend.first().cloned() else {
        campaign_done(t, hwnd);
        return Ok(false);
    };
    note_batch(t, &run, &pend, &c, hwnd);

    // 1) Nội dung: bài mẫu cố định (không cần AI) hoặc AI viết sẵn trong lúc chờ tới lượt
    let template = cfg.message_style == campaign::STYLE_TEMPLATE;
    let msgs: Vec<String> = if template {
        // bài mẫu giữ nguyên + câu chốt đổi theo từng người
        let m = campaign::wa_template_messages(&cfg.goal, &c.name);
        let m = if m.is_empty() { m } else { campaign::wa_with_closing(m, campaign::wa_closing(&t.id, run.total, &cfg.language)) };
        if m.is_empty() {
            campaign::update_run(&t.id, |r| {
                r.running = false;
                r.last = "Chưa có bài mẫu: dán nội dung vào ô \"Mục tiêu & lời giới thiệu\" rồi bấm chạy lại.".into();
            });
            log(&format!("Chiến dịch [{}]: kiểu \"gửi nguyên bài mẫu\" nhưng chưa có bài mẫu — dừng", t.name));
            return Ok(false);
        }
        m
    } else {
        match draft_get(&t.id) {
            Some((p, Some(Ok(d)))) if p == c.phone => {
                ai_fail_clear(&t.id, &c.phone);
                // tiếng Anh không có anh / chị để thống nhất
                let text = if cfg.english() { d.first_message.clone() } else { campaign::unify_address_guess(&d.first_message) };
                if cfg.message_style == campaign::STYLE_CHAT { campaign::chat_parts(&text) } else { vec![text] }
            }
            Some((p, None)) if p == c.phone => return Ok(false),
            Some((p, Some(Err(e)))) if p == c.phone => {
                draft_failed(t, &c, &e, st);
                return Ok(false);
            }
            _ if draft_wait(&t.id) => return Ok(false),
            _ => {
                spawn_draft(t, conn, &cfg, &run, &c, c.name.clone(), c.ai_note());
                return Ok(false);
            }
        }
    };
    let msgs: Vec<String> = msgs.into_iter().filter(|m| !m.trim().is_empty()).collect();
    if msgs.is_empty() {
        draft_set(&t.id, None);
        campaign::set_stage(&t.id, &c.phone, Stage::Failed, "tin chào mời trống");
        return Ok(false);
    }

    // 2) Chỉ thao tác khi đến lượt và bạn không đang dùng tài khoản này (mở hội thoại theo số làm trang WhatsApp tải lại)
    if camp_wait(st, &t.id) || (t.active && idle_secs() < 120) || !my_turn(&t.id) {
        return Ok(false);
    }
    let (lo, hi) = (cfg.delay_min.max(1) as u64 * 60, cfg.delay_max.max(cfg.delay_min).max(1) as u64 * 60);
    let finish = |stage: Stage, detail: String, counted: bool| {
        draft_set(&t.id, None);
        campaign::set_stage(&t.id, &c.phone, stage, &detail);
        let r = campaign::update_run(&t.id, |r| {
            if r.day != day {
                r.day = day.clone();
                r.done_today = 0;
            }
            if counted {
                r.done_today += 1;
                r.total += 1;
            }
            r.last = format!("{} ({}): {} — {}", c.name, c.phone, stage.label(), detail);
        });
        log(&format!(
            "Chiến dịch WhatsApp [{}]: {} ({}) — {}: {} · hôm nay {}/{}",
            t.name,
            c.name,
            c.phone,
            stage.label(),
            detail,
            r.done_today,
            cfg.daily_limit
        ));
    };

    let intl = crate::wa::intl_phone(&c.phone);
    // 2b) Lưu vào danh bạ WhatsApp với tên "tên + số" (như tên gợi nhớ bên Zalo). Lúc nhập số WhatsApp tự báo số có
    //     dùng WhatsApp không: không có thì bỏ qua luôn, không phải tải lại trang. Lưu lỗi thì vẫn nhắn tin.
    let contact_name = alias_for(&c.name, "", &c.phone);
    let saved_key = (t.id.clone(), c.phone.clone());
    let mut contact_note = format!("đã lưu danh bạ: {contact_name}");
    if !WA_SAVED.lock().unwrap().get_or_insert_with(std::collections::HashSet::new).contains(&saved_key) {
        campaign::update_run(&t.id, |r| r.last = format!("Đang lưu {contact_name} vào danh bạ WhatsApp…"));
        match crate::wa::save_contact(cdp, &contact_name, &intl)? {
            crate::wa::ContactSave::Saved => {
                log(&format!("Chiến dịch WhatsApp [{}]: đã lưu danh bạ \"{contact_name}\"", t.name));
                WA_SAVED.lock().unwrap().get_or_insert_with(std::collections::HashSet::new).insert(saved_key);
            }
            crate::wa::ContactSave::Exists => {
                contact_note = "số đã có trong danh bạ WhatsApp".into();
                WA_SAVED.lock().unwrap().get_or_insert_with(std::collections::HashSet::new).insert(saved_key);
            }
            crate::wa::ContactSave::NotOnWhatsApp => {
                finish(Stage::NotFound, "số này chưa dùng WhatsApp".into(), false);
                st.next_camp_at = Some(Instant::now() + Duration::from_secs(rnd(30, 60)));
                return Ok(true);
            }
            crate::wa::ContactSave::Failed(e) => {
                log(&format!("Chiến dịch WhatsApp [{}]: chưa lưu được danh bạ cho {} ({e}) — vẫn nhắn tin", t.name, c.phone));
                contact_note = format!("chưa lưu được danh bạ ({e})");
            }
        }
        std::thread::sleep(Duration::from_millis(rnd(800, 1600)));
    }
    log(&format!("Chiến dịch WhatsApp [{}]: mở hội thoại với +{intl} ({})", t.name, c.name));
    campaign::update_run(&t.id, |r| r.last = format!("Đang mở WhatsApp cho {} ({})…", c.name, c.phone));
    let name = match crate::wa::open_phone(cdp, &intl)? {
        crate::wa::PhoneOpen::Open(n) => {
            if let Some(m) = WA_OPEN_FAILS.lock().unwrap().as_mut() {
                m.remove(&(t.id.clone(), c.phone.clone()));
            }
            n
        }
        crate::wa::PhoneOpen::Invalid(why) => {
            // không gửi gì: không tính vào giới hạn mỗi ngày, nghỉ ngắn rồi sang số kế tiếp
            let why = if why.is_empty() { String::new() } else { format!(" ({why})") };
            finish(Stage::NotFound, format!("số này không dùng WhatsApp{why}"), false);
            st.next_camp_at = Some(Instant::now() + Duration::from_secs(rnd(60, 120)));
            return Ok(true);
        }
        crate::wa::PhoneOpen::Timeout(why) => {
            let n = {
                let mut g = WA_OPEN_FAILS.lock().unwrap();
                let n = g.get_or_insert_with(HashMap::new).entry((t.id.clone(), c.phone.clone())).or_insert(0);
                *n += 1;
                *n
            };
            if n >= WA_OPEN_TRIES {
                if let Some(m) = WA_OPEN_FAILS.lock().unwrap().as_mut() {
                    m.remove(&(t.id.clone(), c.phone.clone()));
                }
                finish(Stage::Failed, format!("không mở được hội thoại WhatsApp sau {n} lần ({why})"), false);
            } else {
                campaign::update_run(&t.id, |r| r.last = format!("{} ({}): chưa mở được WhatsApp ({why}) — thử lại sau 5 phút", c.name, c.phone));
                log(&format!("Chiến dịch WhatsApp [{}]: chưa mở được hội thoại với {} ({why}), lần {n}/{WA_OPEN_TRIES} — thử lại sau 5 phút", t.name, c.phone));
            }
            st.next_camp_at = Some(Instant::now() + Duration::from_secs(300));
            return Ok(true);
        }
    };

    // 3) Chống gửi trùng: trong 3 ngày qua hội thoại đã có tin của mình -> không gửi lại
    let shown: Vec<Msg> = serde_json::from_value(cdp.eval_json(&read_for(true, 15))?).unwrap_or_default();
    let recent_from = campaign::unix_now().saturating_sub(3 * 86400) * 1000;
    if shown.iter().any(|m| m.me && !m.text.trim().is_empty() && nurture::frame_ms(&m.frame).map_or(true, |ms| ms >= recent_from)) {
        finish(Stage::Messaged, "hội thoại đã có tin nhắn của mình trong 3 ngày qua — không gửi lại".into(), false);
        st.next_camp_at = Some(Instant::now() + Duration::from_secs(rnd(60, 120)));
        return Ok(true);
    }
    // ô nhập còn chữ (bản nháp WhatsApp giữ lại cho hội thoại này): xóa trước khi gõ
    std::thread::sleep(Duration::from_millis(rnd(1500, 3000)));
    if cdp.eval_json(crate::wa::FOCUS_JS)?["ok"] != json!(true) {
        finish(Stage::Failed, "không đặt được con trỏ vào ô nhập WhatsApp".into(), false);
        st.next_camp_at = Some(Instant::now() + Duration::from_secs(300));
        return Ok(true);
    }
    if cdp.eval_json(crate::wa::CHECK_JS)?["typing"] == json!(true) {
        cdp.clear_focused()?;
        std::thread::sleep(Duration::from_millis(400));
        if cdp.eval_json(crate::wa::CHECK_JS)?["typing"] == json!(true) {
            finish(Stage::Failed, "không nhắn: ô nhập đang có chữ".into(), false);
            st.next_camp_at = Some(Instant::now() + Duration::from_secs(300));
            return Ok(true);
        }
    }

    // 4) Gửi tin + ảnh. Ghi trạng thái TRƯỚC khi gửi: app tắt / lỗi giữa chừng thì lần sau không gửi lại cho khách này
    campaign::set_stage(&t.id, &c.phone, Stage::Messaged, "đang gửi tin chào mời (app dừng giữa chừng thì không gửi lại)");
    let files: Vec<String> = cfg.images.iter().filter(|p| std::path::Path::new(p).is_file()).cloned().collect();
    let conv_id = format!("wa{intl}");
    let mut parts: Vec<String> = vec![format!("WhatsApp: {name}"), contact_note];
    let mut sent_ok = false;
    match send_messages(cdp, t, &name, &msgs, hwnd) {
        Ok((n, None)) if n == msgs.len() => {
            sent_ok = true;
            let chars: usize = msgs.iter().map(|m| m.chars().count()).sum();
            parts.push(if n > 1 { format!("đã nhắn {n} tin ({chars} ký tự)") } else { format!("đã nhắn {chars} ký tự") });
        }
        Ok((_, Some(i))) => {
            queue_pending(st, t, hwnd, &conv_id, &name, i.rest, files.clone(), i.partial, String::new(), true, Some(c.phone.clone()), "Chiến dịch", i.fill_failed);
            parts.push("tin đang chờ gửi nốt (bạn chuyển hội thoại giữa chừng hoặc ô nhập chưa nhận đủ chữ)".into());
            finish(Stage::Messaged, parts.join("; "), true);
            pace(st, &t.id, rnd(lo, hi));
            return Ok(true);
        }
        Ok(_) => parts.push("tin chưa gửi được (còn nằm trong ô nhập)".into()),
        Err(e) => parts.push(format!("nhắn lỗi: {e}")),
    }
    if sent_ok && !files.is_empty() {
        std::thread::sleep(Duration::from_millis(rnd(1500, 3500)));
        match send_files(cdp, t, &name, &files) {
            Ok(n) => parts.push(format!("{n} ảnh")),
            Err(e) => parts.push(format!("ảnh lỗi: {e}")),
        }
    }
    if sent_ok {
        campaign::update_run(&t.id, |r| {
            r.recent.push(msgs.join("\n"));
            let n = r.recent.len();
            if n > 4 {
                r.recent.drain(..n - 4);
            }
        });
        finish(Stage::Messaged, parts.join("; "), true);
        push_event(hwnd, format!("{} · chiến dịch WhatsApp", t.name), format!("Đã nhắn {} ({}): {}", c.name, c.phone, parts.join("; ")));
    } else {
        // có thể đã gửi một phần: ghi "Lỗi" để bạn xem lại, không tự gửi lại cho khách này
        finish(Stage::Failed, parts.join("; "), true);
    }
    pace(st, &t.id, rnd(lo, hi));
    Ok(true)
}

/// Tìm số trên Zalo Web và mở hội thoại với người đó.
const FRIEND_ACTION_LABEL: &str = r"^(?:Gửi (?:yêu cầu |lời mời )?)?Kết bạn$";
const FRIEND_PENDING_LABEL: &str = r"đã gửi (?:yêu cầu |lời mời )?kết bạn|đang chờ người này đồng ý";

pub(super) fn search_phone_js(phone: &str) -> String {
    let phone = serde_json::to_string(phone).unwrap_or_default();
    format!(
        r#"(async (phone) => {{
  const t = (e) => e ? (e.textContent || '').replace(/\s+/g, ' ').trim() : '';
  const sleep = (ms) => new Promise(r => setTimeout(r, ms));
  const closeSearch = () => {{
    const b = [...document.querySelectorAll('.z--btn--v2')].find(e => t(e) === 'Đóng' && e.offsetParent);
    if (b) b.click();
  }};
  const res = (o) => {{ closeSearch(); return JSON.stringify(o); }};
  if (document.querySelector('.zl-modal__dialog')) return JSON.stringify({{ ok: false, why: 'đang có hộp thoại mở trên Zalo' }});
  const inp = document.querySelector('#contact-search-input');
  if (!inp) return JSON.stringify({{ ok: false, why: 'không thấy ô tìm kiếm' }});
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
  inp.focus();
  await sleep(300);
  setter.call(inp, phone);
  inp.dispatchEvent(new Event('input', {{ bubbles: true }}));
  let item = null, txt = '';
  for (let k = 0; k < 40 && !item; k++) {{
    await sleep(200);
    const root = document.querySelector('#searchResultList');
    txt = t(root);
    if (/quá nhiều|vượt quá|giới hạn|thử lại sau/i.test(txt)) return res({{ ok: false, limited: true, why: txt.slice(0, 160) }});
    item = [...document.querySelectorAll('#searchResultList [id^="friend-item-"]')]
      .find(x => t(x).replace(/\D/g, '').includes(phone.replace(/\D/g, '')));
    if (!item && k >= 25 && /Tìm bạn qua số điện thoại/.test(txt)) {{
      item = document.querySelector('#searchResultList [id^="friend-item-"]');
    }}
  }}
  if (!item) return res({{ ok: false, found: false, why: 'không tìm thấy tài khoản Zalo theo số này' }});
  const uid = item.id.replace('friend-item-', '');
  const name = t(item.querySelector('.conv-item-title__name'));
  item.click();
  let open = false;
  for (let k = 0; k < 40 && !open; k++) {{
    await sleep(200);
    open = t(document.querySelector('#header .header-title')) === name && !!document.querySelector('#header');
  }}
  if (!open) return res({{ ok: false, found: true, name, why: 'mở hội thoại quá lâu' }});
  await sleep(1200);
  const stranger = /NGƯỜI LẠ/i.test(t(document.querySelector('.threadChat__btn-is-friend')));
  const banner = document.querySelector('.list-chat-box-banner');
  const add = banner?.querySelector('[data-id="btn_Chat_AddFrd"]');
  const canAdd = !!add && /{FRIEND_ACTION_LABEL}/i.test(t(add.querySelector('.z-banner__action') || add));
  const pending = /{FRIEND_PENDING_LABEL}/i.test(t(banner));
  const canChat = !!document.querySelector('#richInput');
  return res({{ ok: true, found: true, uid, name, stranger, canAdd, canChat, pending, banner: t(banner).slice(0, 120) }});
}})({phone})"#
    )
}

/// Phần JS dùng chung cho các bước gửi lời mời kết bạn.
const FR_COMMON_JS: &str = r#"
  const t = (e) => e ? (e.textContent || '').replace(/\s+/g, ' ').trim() : '';
  const sleep = (ms) => new Promise(r => setTimeout(r, ms));
  const fire = (el) => {
    const r = el.getBoundingClientRect();
    const o = { bubbles: true, cancelable: true, view: window, clientX: r.x + r.width / 2, clientY: r.y + r.height / 2, button: 0 };
    el.dispatchEvent(new PointerEvent('pointerdown', o)); el.dispatchEvent(new MouseEvent('mousedown', o));
    el.dispatchEvent(new PointerEvent('pointerup', o)); el.dispatchEvent(new MouseEvent('mouseup', o));
    el.dispatchEvent(new MouseEvent('click', o));
  };
  const closeModal = async () => {
    const x = document.querySelector('.zl-modal__dialog .modal-header-icon');
    if (x) { fire(x); await sleep(600); }
  };
  const center = (el) => { el.scrollIntoView({ block: 'center' }); const r = el.getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 }; };
  const notifications = () => [...document.querySelectorAll('.zl-mini-notification, [class*="toast"], [class*="snackbar"]')]
    .filter(e => e.getClientRects().length > 0);
"#;

/// Bước 1: tìm nút "Gửi kết bạn" trên dải đầu hội thoại, trả về tâm nút (Rust bấm chuột thật vào đó).
fn fr_open_js() -> String {
    format!(
        r#"(() => {{ {FR_COMMON_JS}
  const banner = document.querySelector('.list-chat-box-banner [data-id="btn_Chat_AddFrd"]');
  const btn = banner && (banner.querySelector('.z-banner__action') || banner);
  if (!btn || !/{FRIEND_ACTION_LABEL}/i.test(t(btn))) return JSON.stringify({{ ok: false, why: 'không thấy nút Gửi kết bạn' }});
  return JSON.stringify({{ ok: true, ...center(btn) }});
}})()"#
    )
}

/// Bước 2a: chờ hộp kết bạn mở, trả về tâm ô lời nhắn.
fn fr_textarea_js() -> String {
    format!(
        r#"(async () => {{ {FR_COMMON_JS}
  let ta = null;
  for (let k = 0; k < 30 && !ta; k++) {{ await sleep(200); ta = document.querySelector('.zl-modal__dialog textarea[data-id="txt_AddFrd_Msg"]'); }}
  if (!ta) {{ await closeModal(); return JSON.stringify({{ ok: false, why: 'không mở được hộp kết bạn' }}); }}
  return JSON.stringify({{ ok: true, ...center(ta) }});
}})()"#
    )
}

/// Bước 2b: kiểm tra lời nhắn đã gõ (gõ bằng bàn phím thật không được thì điền trực tiếp), ghi lại các thông báo đang
/// hiện, trả về tâm nút "Kết bạn" trong hộp thoại.
fn fr_ready_js(msg: &str) -> String {
    let msg = serde_json::to_string(msg).unwrap_or_default();
    format!(
        r#"(async (msg) => {{ {FR_COMMON_JS}
  const ta = document.querySelector('.zl-modal__dialog textarea[data-id="txt_AddFrd_Msg"]');
  if (!ta) return JSON.stringify({{ ok: false, why: 'hộp kết bạn đã đóng' }});
  if (ta.value !== msg) {{
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    ta.focus();
    setter.call(ta, msg);
    ta.dispatchEvent(new Event('input', {{ bubbles: true }}));
    await sleep(400);
  }}
  if (ta.value !== msg) {{ await closeModal(); return JSON.stringify({{ ok: false, why: 'không điền được lời nhắn kết bạn' }}); }}
  const add = document.querySelector('.zl-modal__dialog [data-id="btn_AddFrd_Add"]');
  if (!add) {{ await closeModal(); return JSON.stringify({{ ok: false, why: 'không thấy nút Kết bạn trong hộp thoại' }}); }}
  window.__mlcFrPrev = new Map(notifications().map(e => [e, t(e)]));
  return JSON.stringify({{ ok: true, ...center(add) }});
}})({msg})"#
    )
}

/// Bước 3: sau khi bấm "Kết bạn", chờ Zalo xác nhận.
/// Chỉ coi là ĐÃ GỬI khi Zalo xác nhận: thông báo "Gửi yêu cầu kết bạn thành công" hoặc dải trên hội thoại đổi thành
/// "Bạn đã gửi yêu cầu kết bạn và đang chờ…". Hộp thoại đóng lại KHÔNG có nghĩa là đã gửi (Zalo từ chối cũng đóng hộp).
fn fr_result_js() -> String {
    format!(
        r#"(async () => {{ {FR_COMMON_JS}
  const previous = window.__mlcFrPrev || new Map();
  const okRe = /(?:gửi (?:yêu cầu |lời mời )?kết bạn|kết bạn) thành công/i;
  const failRe = /không thành công|vượt quá|đã đầy|không thể|không hợp lệ|chặn nhau|quyền riêng tư|thất bại|lỗi|thử lại/i;
  const requestRe = /kết bạn|thêm bạn|bạn bè|chặn nhau|quyền riêng tư/i;
  const pendingRe = /{FRIEND_PENDING_LABEL}/i;
  let state = '', note = '';
  for (let k = 0; k < 50 && !state; k++) {{
    await sleep(200);
    const ban = t(document.querySelector('.list-chat-box-banner'));
    if (pendingRe.test(ban)) {{ state = 'sent'; break; }}
    const fresh = notifications().map(e => [e, t(e)])
      .filter(([e, s]) => s && previous.get(e) !== s).map(([, s]) => s);
    const friend = fresh.find(s => /đang là bạn bè/i.test(s));
    const fail = fresh.find(s => requestRe.test(s) && failRe.test(s));
    const sent = fresh.find(s => okRe.test(s) && !failRe.test(s));
    if (friend) {{ note = friend; state = 'friend'; }}
    else if (fail) {{ note = fail; state = 'fail'; }}
    else if (sent) {{ note = sent; state = 'sent'; }}
  }}
  if (document.querySelector('.zl-modal__dialog')) await closeModal();
  const after = t(document.querySelector('.list-chat-box-banner'));
  if (pendingRe.test(after)) state = 'sent';
  if (!state) state = 'unknown';
  const why = state === 'sent' ? '' : state === 'unknown'
    ? 'Zalo không xác nhận đã gửi lời mời' + (note ? ' (' + note + ')' : '') : note;
  return JSON.stringify({{ ok: state === 'sent' || state === 'friend', state, why, note, after: after.slice(0, 120) }});
}})()"#
    )
}

/// Gửi lời mời kết bạn kèm lời nhắn từ dải "Gửi yêu cầu kết bạn tới người này" của hội thoại đang mở — bấm và gõ
/// bằng chuột / bàn phím THẬT (Zalo bỏ qua cú bấm giả lập ở nút "Kết bạn": hộp thoại đóng mà không gửi gì).
fn add_friend(cdp: &mut Cdp, msg: &str) -> Result<Value, String> {
    let msg: String = msg.trim().chars().take(campaign::FRIEND_REQUEST_MAX).collect();
    let at = |v: &Value| (v["x"].as_f64().unwrap_or(0.0), v["y"].as_f64().unwrap_or(0.0));
    let v = cdp.eval_json(&fr_open_js())?;
    if v["ok"] != json!(true) {
        return Ok(v);
    }
    let (x, y) = at(&v);
    cdp.click(x, y)?;
    let v = cdp.eval_json(&fr_textarea_js())?;
    if v["ok"] != json!(true) {
        return Ok(v);
    }
    let (x, y) = at(&v);
    cdp.click(x, y)?;
    std::thread::sleep(Duration::from_millis(250));
    cdp.clear_focused()?;
    cdp.insert_text(&msg)?;
    std::thread::sleep(Duration::from_millis(500));
    let v = cdp.eval_json(&fr_ready_js(&msg))?;
    if v["ok"] != json!(true) {
        return Ok(v);
    }
    let (x, y) = at(&v);
    std::thread::sleep(Duration::from_millis(rnd(400, 900)));
    cdp.click(x, y)?;
    cdp.eval_json(&fr_result_js())
}

/// Kết quả gửi lời mời kết bạn.
enum Fr {
    /// Zalo xác nhận đã gửi (hoặc hai bên đã thành bạn)
    Sent,
    /// không gửi được vì lý do của riêng người nhận (quyền riêng tư, chặn nhau…): bỏ qua lời mời, vẫn nhắn tin
    Skip(String),
    /// Zalo không xác nhận sau khi bấm gửi, nên chưa biết lời mời đã tới hay chưa.
    Unconfirmed(String),
    /// chưa bấm được trên giao diện (không thấy nút, hộp thoại không mở…): nhắn tin, đánh dấu để gửi bù sau
    Retry(String),
    /// Tạm hoãn lời mời ở cấp tài khoản sau lỗi rõ ràng hoặc nhiều lượt không xác nhận.
    Blocked(String),
}

fn send_request(cdp: &mut Cdp, acc: &str, msg: &str) -> Result<Fr, String> {
    let r = add_friend(cdp, msg)?;
    if r["ok"] == json!(true) {
        campaign::update_run(acc, |x| x.fr_unknown = 0);
        return Ok(Fr::Sent);
    }
    let why = r["why"].as_str().unwrap_or("?").trim().to_string();
    let why = if why.is_empty() { "Zalo không xác nhận đã gửi".to_string() } else { why };
    Ok(match r["state"].as_str().unwrap_or("") {
        // chưa tới bước bấm "Kết bạn"
        "" => Fr::Retry(why),
        // Zalo im lặng (đóng hộp thoại, không báo gì): thường do riêng khách này -> bỏ qua lời mời, đi tiếp;
        // im lặng với FR_UNKNOWN_MAX khách liên tiếp -> tài khoản đang bị hạn chế -> tạm nghỉ
        "unknown" => {
            let n = campaign::update_run(acc, |x| x.fr_unknown += 1).fr_unknown;
            if n >= campaign::FR_UNKNOWN_MAX {
                campaign::update_run(acc, |x| x.fr_unknown = 0);
                Fr::Blocked(format!("{why} — {n} khách liên tiếp"))
            } else {
                Fr::Unconfirmed(why)
            }
        }
        _ if campaign::friend_fail_is_customer(&why) => Fr::Skip(why),
        _ => Fr::Blocked(why),
    })
}

/// Hoãn riêng bước kết bạn trong FR_PAUSE_HOURS giờ, rồi thử lại với một người.
fn pause_fr(t: &Target, hwnd: isize, why: &str) {
    let h = campaign::FR_PAUSE_HOURS;
    campaign::update_run(&t.id, |r| {
        r.fr_pause_until = campaign::unix_now() + h * 3600;
        r.last = format!("Zalo không nhận lời mời kết bạn ({why}) — tạm dừng KẾT BẠN {h} giờ, vẫn nhắn tin; lời mời gửi bù sau.");
    });
    log(&format!("Chiến dịch [{}]: Zalo không nhận lời mời kết bạn ({why}) — tạm dừng kết bạn {h} giờ, vẫn nhắn tin cho khách mới, lời mời gửi bù sau", t.name));
    push_event(
        hwnd,
        format!("{} · tạm dừng kết bạn", t.name),
        format!("Zalo không nhận lời mời kết bạn: {why}. Tạm dừng gửi lời mời {h} giờ — vẫn nhắn tin cho khách mới, lời mời sẽ gửi bù sau."),
    );
}

/// Cách gọi người đang mở ("anh" / "chị" / "anh/chị") và tên gọi (nếu biết) cho lời mời kết bạn gửi bù.
fn address_for(cdp: &mut Cdp, v: &Value, list_name: &str) -> (String, String) {
    let zname = v["name"].as_str().unwrap_or("");
    let uid = v["uid"].as_str().unwrap_or("");
    let who = match crate::bot::zalo_gender(cdp, uid) {
        Some("nam") => Some("anh"),
        Some("nữ") => Some("chị"),
        _ => address_hint(&campaign::zalo_clean_name(zname)).0
            .or(if campaign::name_conflict(list_name, zname) { None } else { address_hint(list_name).0 }),
    };
    let given = campaign::call_name(list_name, zname);
    (who.unwrap_or("anh/chị").to_string(), given)
}

/// Đọc giới tính trên hồ sơ Zalo của người đang mở (bấm ảnh đại diện; người lạ chưa kết bạn thì bấm thêm "Thông tin"),
/// rồi đóng hồ sơ. Trả về "nam" / "nữ" / "" (ẩn).
const PROFILE_GENDER_JS: &str = r#"(async () => {
  const t = (e) => e ? (e.textContent || '').replace(/\s+/g, ' ').trim() : '';
  const sleep = (ms) => new Promise(r => setTimeout(r, ms));
  const fire = (el) => {
    const r = el.getBoundingClientRect();
    const o = { bubbles: true, cancelable: true, view: window, clientX: r.x + r.width / 2, clientY: r.y + r.height / 2, button: 0 };
    el.dispatchEvent(new PointerEvent('pointerdown', o)); el.dispatchEvent(new MouseEvent('mousedown', o));
    el.dispatchEvent(new PointerEvent('pointerup', o)); el.dispatchEvent(new MouseEvent('mouseup', o));
    el.dispatchEvent(new MouseEvent('click', o));
  };
  const closeAll = async () => {
    for (let k = 0; k < 3; k++) {
      const x = document.querySelector('.zl-modal__dialog .modal-header-icon');
      if (!x) break;
      fire(x); await sleep(500);
    }
  };
  const read = () => {
    const l = document.querySelector('.zl-modal__dialog [data-translate-inner="STR_PROFILE_LABEL_GENDER"]');
    const d = l ? l.parentElement.querySelector('.pi-info-item__desc') : null;
    const v = t(d).toLowerCase();
    return (!v || v.includes('•')) ? '' : v;
  };
  if (document.querySelector('.zl-modal__dialog')) return JSON.stringify({ ok: false, gender: '' });
  const av = document.querySelector('#ava_chat_box_view');
  if (!av) return JSON.stringify({ ok: false, gender: '' });
  fire(av);
  let m = null;
  for (let i = 0; i < 20 && !m; i++) { await sleep(200); m = document.querySelector('#FRIEND_PROFILE'); }
  if (!m) { await closeAll(); return JSON.stringify({ ok: false, gender: '' }); }
  await sleep(700);
  let g = read();
  if (!g) {
    const info = document.querySelector('.zl-modal__dialog [data-id="btn_AddFrd_Info"]');
    if (info) { fire(info); await sleep(1200); g = read(); }
  }
  await closeAll();
  return JSON.stringify({ ok: true, gender: g, closed: !document.querySelector('.zl-modal__dialog') });
})()"#;

/// Đặt "tên gợi nhớ" (chỉ mình thấy) cho người đang mở: nút sửa cạnh tên trên đầu hội thoại → ô nhập → Xác nhận.
pub(crate) fn alias_js(alias: &str) -> String {
    let alias = serde_json::to_string(alias).unwrap_or_default();
    format!(
        r#"(async (alias) => {{
  const t = (e) => e ? (e.textContent || '').replace(/\s+/g, ' ').trim() : '';
  const sleep = (ms) => new Promise(r => setTimeout(r, ms));
  const fire = (el) => {{
    const r = el.getBoundingClientRect();
    const o = {{ bubbles: true, cancelable: true, view: window, clientX: r.x + r.width / 2, clientY: r.y + r.height / 2, button: 0 }};
    el.dispatchEvent(new PointerEvent('pointerdown', o)); el.dispatchEvent(new MouseEvent('mousedown', o));
    el.dispatchEvent(new PointerEvent('pointerup', o)); el.dispatchEvent(new MouseEvent('mouseup', o));
    el.dispatchEvent(new MouseEvent('click', o));
  }};
  const cancel = async () => {{
    const c = document.querySelector('.zl-modal__dialog [data-id="btn_AliasPopup_CXL"]');
    if (c) {{ fire(c); await sleep(500); }}
  }};
  if (t(document.querySelector('#header .header-title')) === alias) return JSON.stringify({{ ok: true, same: true }});
  if (document.querySelector('.zl-modal__dialog')) return JSON.stringify({{ ok: false, why: 'đang có hộp thoại mở' }});
  const ed = document.querySelector('#header .edit-icon');
  if (!ed) return JSON.stringify({{ ok: false, why: 'không thấy nút sửa tên' }});
  fire(ed);
  let inp = null;
  for (let k = 0; k < 20 && !inp; k++) {{ await sleep(200); inp = document.querySelector('.zl-modal__dialog input[data-id="txt_AliasPopup_Alias"]'); }}
  if (!inp) return JSON.stringify({{ ok: false, why: 'không mở được hộp đặt tên gợi nhớ' }});
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
  inp.focus();
  setter.call(inp, alias);
  inp.dispatchEvent(new Event('input', {{ bubbles: true }}));
  await sleep(400);
  if (inp.value !== alias) {{ await cancel(); return JSON.stringify({{ ok: false, why: 'không điền được tên gợi nhớ' }}); }}
  const save = document.querySelector('.zl-modal__dialog [data-id="btn_AliasPopup_Save"]');
  if (!save) {{ await cancel(); return JSON.stringify({{ ok: false, why: 'không thấy nút Xác nhận' }}); }}
  fire(save);
  let ok = false;
  for (let k = 0; k < 30 && !ok; k++) {{ await sleep(200); ok = t(document.querySelector('#header .header-title')) === alias; }}
  if (document.querySelector('.zl-modal__dialog [data-id="btn_AliasPopup_CXL"]')) await cancel();
  return JSON.stringify({{ ok, why: ok ? '' : 'đã bấm Xác nhận nhưng tên chưa đổi' }});
}})({alias})"#
    )
}

/// Tên gợi nhớ cho khách chiến dịch: "tên trong danh sách + số điện thoại" (Zalo cho tối đa 50 ký tự).
pub(crate) fn alias_for(list_name: &str, zalo_name: &str, phone: &str) -> String {
    // tên trong danh sách là tên chung ("Khách hàng") -> dùng tên Zalo thật
    // tên Zalo là họ tên người (đủ dấu, đúng như khi dò số) -> đặt theo tên Zalo; biệt danh / tên cửa hàng -> tên trong danh sách
    let z = campaign::zalo_clean_name(zalo_name);
    let base = if !z.is_empty() && (campaign::generic_name(list_name) || campaign::person_name(&z).is_some()) { z.as_str() } else { list_name.trim() };
    let room = 50usize.saturating_sub(phone.chars().count() + 1);
    let base: String = base.chars().take(room).collect();
    format!("{} {phone}", base.trim()).trim().to_string()
}

/// Tin cuối của hội thoại đang mở nếu không phải của mình (để nhận ra thông báo "chặn tin nhắn từ người lạ").
const LAST_OTHER_JS: &str = r#"(() => {
  const it = [...document.querySelectorAll('#messageView .chat-item')].pop();
  if (!it || it.classList.contains('me')) return JSON.stringify({ text: '' });
  return JSON.stringify({ text: (it.innerText || it.textContent || '').replace(/\s+/g, ' ').trim() });
})()"#;

/// Một lượt chiến dịch của tài khoản `t`. Trả về true nếu lượt này đã thao tác trên trang.
pub(super) fn step(cdp: &mut Cdp, t: &Target, conn: &Connection, st: &mut AccState, now: &Now, hwnd: isize) -> Result<bool, String> {
    let run = campaign::run(&t.id);
    if !run.running {
        return Ok(false);
    }
    let cfg = campaign::Outreach::load().campaign(&t.id);
    let day = format!("{:04}-{:02}-{:02}", now.ymd.0, now.ymd.1, now.ymd.2);
    // Zalo tạm chặn kết bạn của tài khoản: VẪN nhắn tin cho khách mới (bỏ bước kết bạn, gửi bù sau); chỉ hoãn các việc
    // cần gửi lời mời (kiểm tra lại khách chặn tin người lạ, gửi bù lời mời)
    let fr_paused = run.fr_paused();
    if run.limited_day == day {
        return Ok(false);
    }
    let (f, to) = (hhmm(&cfg.hours_from), hhmm(&cfg.hours_to));
    let in_hours = if f <= to { now.minutes >= f && now.minutes < to } else { now.minutes >= f || now.minutes < to };
    if !in_hours || run.today_count(&day) >= cfg.daily_limit.max(1) {
        return Ok(false);
    }
    // 0) Khách chặn tin người lạ: mỗi ngày kiểm tra lại (tối đa RECHECK_MAX lần) xem đã đồng ý kết bạn chưa —
    //    đồng ý rồi thì đánh dấu "Đã là bạn" và BÁO bạn tự nhắn; chiến dịch KHÔNG gửi thêm tin chào mời
    //    (hội thoại đã có tin chào mời cũ, gửi tiếp thành nhắn lặp cho khách)
    //    xen kẽ: một việc phụ (kiểm tra lại / gửi bù) rồi tới lượt nhắn một khách mới (hết khách mới thì làm liên tục);
    //    kiểm tra lại KHÔNG tính vào giới hạn mỗi ngày
    let side_turn = (!st.last_recheck && !st.last_resend) || campaign::pending(&t.id).is_empty();
    if let Some(c) = campaign::rechecks(&t.id, &day).first().cloned().filter(|_| !fr_paused && side_turn) {
        if camp_wait(st, &t.id) || (t.active && idle_secs() < 120) || !my_turn(&t.id) {
            return Ok(false);
        }
        let n = c.progress.get(&t.id).map(|p| campaign::recheck_count(&p.detail)).unwrap_or(0) + 1;
        log(&format!("Chiến dịch [{}]: kiểm tra lại {} ({}) đã đồng ý kết bạn chưa", t.name, c.name, c.phone));
        let v = cdp.eval_json(&search_phone_js(&c.phone))?;
        if v["limited"] == json!(true) {
            campaign::update_run(&t.id, |r| r.limited_day = day.clone());
            return Ok(true);
        }
        let accepted = v["ok"] == json!(true) && v["stranger"] != json!(true);
        // vẫn còn nút "Gửi kết bạn" = lời mời lần trước chưa tới khách (Zalo đã từ chối): gửi lại
        let mut sent = "đã gửi kết bạn".to_string();
        if v["ok"] == json!(true) && v["canAdd"] == json!(true) {
            let (you, given) = address_for(cdp, &v, &c.name);
            std::thread::sleep(Duration::from_millis(rnd(1500, 3500)));
            sent = match send_request(cdp, &t.id, &campaign::plain_request(&cfg, &you, &given))? {
                Fr::Sent => "đã gửi lại lời mời kết bạn (lần trước chưa tới)".into(),
                Fr::Blocked(why) => {
                    pause_fr(t, hwnd, &why);
                    st.next_camp_at = Some(Instant::now() + Duration::from_secs(60));
                    return Ok(true);
                }
                Fr::Skip(why) | Fr::Retry(why) => format!("chưa gửi được lời mời kết bạn: {why}"),
                Fr::Unconfirmed(why) => format!("lời mời kết bạn chưa được xác nhận: {why}"),
            };
        }
        if accepted && crate::followup::schedule(&t.id, &c.phone, &c.name, campaign::unix_now()) {
            log(&format!("Nhắn sau kết bạn [{}]: {} ({}) đã đồng ý kết bạn — hẹn nhắn lại sau {} phút", t.name, c.name, c.phone, crate::followup::DELAY_SECS / 60));
        }
        let (stage, detail) = if accepted {
            (Stage::Friend, campaign::ACCEPTED_NOTE.to_string())
        } else {
            (
                Stage::Requested,
                format!("khách {} — {sent}, chờ đồng ý (kiểm tra {n}/{})", campaign::BLOCK_TAG, campaign::RECHECK_MAX),
            )
        };
        campaign::set_stage(&t.id, &c.phone, stage, &detail);
        // không tính vào giới hạn mỗi ngày (chỉ tra lại người cũ, không phải khách mới)
        campaign::update_run(&t.id, |r| r.last = format!("{} ({}): {detail}", c.name, c.phone));
        log(&format!("Chiến dịch [{}]: {} ({}) — {detail}", t.name, c.name, c.phone));
        if accepted {
            push_event(
                hwnd,
                format!("{} · {} đã đồng ý kết bạn", t.name, c.name),
                format!("{} ({}) — tin chào mời trước bị chặn. AI sẽ nhắn một tin làm quen sau khoảng 1 tiếng.", c.name, c.phone),
            );
        }
        st.next_camp_at = Some(Instant::now() + Duration::from_secs(rnd(60, 180)));
        st.last_recheck = true;
        return Ok(true);
    }
    // 0b) Gửi bù lời mời kết bạn cho khách đã nhận tin chào mời nhưng lời mời lần trước chưa tới (Zalo từ chối mà
    //     không báo rõ) — chỉ gửi lời mời, KHÔNG nhắn lại; tính vào giới hạn mỗi ngày như một người
    // xen kẽ: gửi bù một lời mời rồi tới lượt nhắn một khách mới (hết khách mới thì gửi bù liên tục)
    let resend_turn = !fr_paused && side_turn;
    if let Some(c) = campaign::resends(&t.id).first().cloned().filter(|_| resend_turn) {
        if camp_wait(st, &t.id) || (t.active && idle_secs() < 120) || !my_turn(&t.id) {
            return Ok(false);
        }
        let Some(p) = c.progress.get(&t.id).cloned() else { return Ok(false) };
        log(&format!("Chiến dịch [{}]: gửi bù lời mời kết bạn cho {} ({})", t.name, c.name, c.phone));
        let v = cdp.eval_json(&search_phone_js(&c.phone))?;
        if v["limited"] == json!(true) {
            campaign::update_run(&t.id, |r| r.limited_day = day.clone());
            return Ok(true);
        }
        let mut stage = p.stage;
        let mut wait = rnd(60, 180);
        let note = if v["ok"] != json!(true) {
            if v["why"].as_str().unwrap_or("").contains("hộp thoại") {
                st.next_camp_at = Some(Instant::now() + Duration::from_secs(60));
                return Ok(false);
            }
            format!("chưa gửi bù được kết bạn ({})", v["why"].as_str().unwrap_or("?"))
        } else if v["canAdd"] == json!(true) {
            let (you, given) = address_for(cdp, &v, &c.name);
            std::thread::sleep(Duration::from_millis(rnd(1500, 3500)));
            match send_request(cdp, &t.id, &campaign::plain_request(&cfg, &you, &given))? {
                Fr::Sent => {
                    // chỉ là một lời mời (không nhắn tin): nghỉ ngắn rồi tới lượt nhắn khách mới
                    wait = rnd(180, 300);
                    "đã gửi bù lời mời kết bạn".to_string()
                }
                Fr::Blocked(why) => {
                    pause_fr(t, hwnd, &why);
                    st.next_camp_at = Some(Instant::now() + Duration::from_secs(60));
                    return Ok(true);
                }
                Fr::Skip(why) | Fr::Retry(why) => format!("không gửi bù được kết bạn: {why}"),
                Fr::Unconfirmed(why) => format!("lời mời gửi bù chưa được xác nhận: {why}"),
            }
        } else if v["pending"] == json!(true) {
            "lời mời kết bạn đang chờ khách đồng ý".to_string()
        } else if v["stranger"] == json!(true) {
            "Zalo không hiện nút gửi bù hoặc trạng thái lời mời".to_string()
        } else {
            stage = Stage::Friend;
            "khách đã là bạn".to_string()
        };
        let detail = p.detail.replace(campaign::RESEND_TAG, &note);
        campaign::set_stage(&t.id, &c.phone, stage, &detail);
        let r = campaign::update_run(&t.id, |r| {
            if r.day != day {
                r.day = day.clone();
                r.done_today = 0;
            }
            r.done_today += 1;
            r.last = format!("{} ({}): {note}", c.name, c.phone);
        });
        log(&format!("Chiến dịch [{}]: {} ({}) — {note} · hôm nay {}/{}", t.name, c.name, c.phone, r.done_today, cfg.daily_limit));
        pace(st, &t.id, wait);
        st.last_resend = true;
        return Ok(true);
    }
    let pend = campaign::pending(&t.id);
    let Some(c) = pend.first().cloned() else {
        // hết số mới nhưng còn khách chờ gửi bù lời mời (đang bị Zalo tạm chặn kết bạn): chưa xong, đợi hết tạm chặn rồi gửi nốt
        let left = campaign::resends(&t.id).len();
        if left > 0 {
            let msg = format!("Hết số mới — còn {left} khách chờ gửi bù lời mời kết bạn, tự gửi khi Zalo hết tạm chặn.");
            if run.last != msg {
                log(&format!("Chiến dịch [{}]: {msg}", t.name));
                campaign::update_run(&t.id, |r| r.last = msg);
            }
            return Ok(false);
        }
        campaign_done(t, hwnd);
        return Ok(false);
    };
    note_batch(t, &run, &pend, &c, hwnd);

    // 1) AI viết sẵn cho người kế tiếp (chạy nền — trong lúc chờ, trợ lý AI vẫn trả lời khách bình thường)
    let draft = match draft_get(&t.id) {
        Some((p, Some(Ok(d)))) if p == c.phone => {
            ai_fail_clear(&t.id, &c.phone);
            d
        }
        Some((p, None)) if p == c.phone => return Ok(false),
        Some((p, Some(Err(e)))) if p == c.phone => {
            draft_failed(t, &c, &e, st);
            return Ok(false);
        }
        _ if draft_wait(&t.id) => return Ok(false),
        _ => {
            // 0) Tra số trên Zalo trước (API, không mở hội thoại, vài trăm mili giây): số không có Zalo -> bỏ qua NGAY,
            //    sang số kế tiếp ở vòng sau (~4 giây), không tốn lượt AI, không tính vào giới hạn mỗi ngày.
            //    Có Zalo -> AI viết với tên Zalo thật (đúng tên, đúng dấu) thay vì chỉ có tên trong danh sách.
            let (zname, zg) = match lookup_get(&t.id, &c.phone) {
                Some(x) => x,
                None => {
                    let v = cdp.eval_json(&lookup_js(&c.phone))?;
                    if v["limited"] == json!(true) {
                        let why = v["why"].as_str().unwrap_or("").to_string();
                        campaign::update_run(&t.id, |r| {
                            r.limited_day = day.clone();
                            r.last = format!("Zalo giới hạn tra số hôm nay ({why}) — tự chạy tiếp ngày mai.");
                        });
                        log(&format!("Chiến dịch [{}]: Zalo báo giới hạn tra số: {why} — nghỉ tới ngày mai", t.name));
                        push_event(hwnd, format!("{} · chiến dịch tạm nghỉ", t.name), "Zalo giới hạn tra số điện thoại hôm nay; ngày mai tự chạy tiếp.".into());
                        return Ok(true);
                    }
                    if v["ok"] == json!(true) && v["found"] == json!(false) {
                        campaign::set_stage(&t.id, &c.phone, Stage::NotFound, "không tìm thấy Zalo theo số này");
                        campaign::update_run(&t.id, |r| r.last = format!("{} ({}): Không có Zalo — sang số kế tiếp", c.name, c.phone));
                        log(&format!("Chiến dịch [{}]: {} ({}) — Không có Zalo, sang số kế tiếp ngay", t.name, c.name, c.phone));
                        return Ok(false);
                    }
                    let x = if v["ok"] == json!(true) {
                        (v["name"].as_str().unwrap_or("").to_string(), v["gender"].as_str().unwrap_or("").to_string())
                    } else {
                        // tra lỗi (mạng…): viết như cũ, lúc gửi vẫn tìm số trên giao diện
                        (String::new(), String::new())
                    };
                    lookup_set(&t.id, &c.phone, x.clone());
                    x
                }
            };
            // tên đưa cho AI: lệch hẳn tên Zalo -> không tên; tên danh sách chung chung -> họ tên Zalo (nếu là tên người);
            // cùng người mà tên Zalo đủ dấu còn tên danh sách không dấu / viết hoa -> tên Zalo; còn lại -> tên danh sách
            let ai_name = if zname.is_empty() {
                c.name.clone()
            } else if campaign::name_conflict(&c.name, &zname) {
                String::new()
            } else if campaign::generic_name(&c.name) {
                campaign::person_name(&zname).unwrap_or_default()
            } else {
                match campaign::person_name(&zname) {
                    Some(z) if z.chars().any(|ch| !ch.is_ascii()) && (c.name.is_ascii() || !c.name.chars().any(|ch| ch.is_lowercase())) => z,
                    _ => c.name.clone(),
                }
            };
            let mut note = c.ai_note();
            match zg.as_str() {
                "nam" => note.push_str("\nGiới tính theo hồ sơ Zalo: nam — gọi \"anh\"."),
                "nữ" => note.push_str("\nGiới tính theo hồ sơ Zalo: nữ — gọi \"chị\"."),
                _ => {}
            }
            spawn_draft(t, conn, &cfg, &run, &c, ai_name, note);
            return Ok(false);
        }
    };

    // 2) Chỉ thao tác trang khi đến lượt và bạn không đang dùng tài khoản này; nhiều tài khoản cùng sẵn sàng thì
    //    tài khoản chờ lâu nhất làm trước (nhắn lần lượt giữa các tài khoản)
    if camp_wait(st, &t.id) || (t.active && idle_secs() < 120) || !my_turn(&t.id) {
        return Ok(false);
    }
    let finish = |st: &mut AccState, stage: Stage, detail: String| {
        st.last_resend = false;
        st.last_recheck = false;
        draft_set(&t.id, None);
        campaign::set_stage(&t.id, &c.phone, stage, &detail);
        let r = campaign::update_run(&t.id, |r| {
            if r.day != day {
                r.day = day.clone();
                r.done_today = 0;
            }
            r.done_today += 1;
            r.total += 1;
            r.last = format!("{} ({}): {} — {}", c.name, c.phone, stage.label(), detail);
        });
        let (lo, hi) = (cfg.delay_min.max(1) as u64 * 60, cfg.delay_max.max(cfg.delay_min).max(1) as u64 * 60);
        pace(st, &t.id, rnd(lo, hi));
        log(&format!(
            "Chiến dịch [{}]: {} ({}) — {}: {} · hôm nay {}/{}",
            t.name,
            c.name,
            c.phone,
            stage.label(),
            detail,
            r.done_today,
            cfg.daily_limit
        ));
    };

    log(&format!("Chiến dịch [{}]: tìm số {} ({})", t.name, c.phone, c.name));
    let v = cdp.eval_json(&search_phone_js(&c.phone))?;
    if v["limited"] == json!(true) {
        let why = v["why"].as_str().unwrap_or("").to_string();
        campaign::update_run(&t.id, |r| {
            r.limited_day = day.clone();
            r.last = format!("Zalo giới hạn tìm số hôm nay ({why}) — tự chạy tiếp ngày mai.");
        });
        log(&format!("Chiến dịch [{}]: Zalo báo giới hạn tìm số: {why} — nghỉ tới ngày mai", t.name));
        push_event(hwnd, format!("{} · chiến dịch tạm nghỉ", t.name), "Zalo giới hạn tìm số điện thoại hôm nay; ngày mai tự chạy tiếp.".into());
        return Ok(true);
    }
    if v["found"] == json!(false) {
        finish(st, Stage::NotFound, "không tìm thấy Zalo theo số này".into());
        st.next_camp_at = Some(Instant::now() + Duration::from_secs(rnd(3, 8)));
        return Ok(true);
    }
    if v["ok"] != json!(true) {
        let why = v["why"].as_str().unwrap_or("?").to_string();
        if why.contains("hộp thoại") {
            st.next_camp_at = Some(Instant::now() + Duration::from_secs(60));
            return Ok(false);
        }
        finish(st, Stage::Failed, format!("không mở được hội thoại ({why})"));
        return Ok(true);
    }
    let zname = v["name"].as_str().unwrap_or("").to_string();
    let mut parts: Vec<String> = vec![format!("Zalo: {zname}")];
    // xưng hô theo giới tính trên hồ sơ Zalo; hồ sơ ẩn thì đoán theo tên đệm (Văn / Thị) của tên Zalo rồi tên trong danh sách;
    // vẫn chưa rõ thì giữ "anh/chị"
    std::thread::sleep(Duration::from_millis(rnd(800, 1600)));
    // giới tính: dữ liệu Zalo trong bộ nhớ trước (đúng cả khi giao diện hồ sơ ẩn giới tính), không được mới mở cửa sổ hồ sơ
    let uid0 = v["uid"].as_str().unwrap_or("").to_string();
    let zg = match crate::bot::zalo_gender(cdp, &uid0) {
        Some(g) => g.to_string(),
        None => cdp.eval_json(PROFILE_GENDER_JS).ok().and_then(|g| g["gender"].as_str().map(|x| x.trim().to_string())).unwrap_or_default(),
    };
    // tên trong danh sách lệch hẳn tên Zalo (số đổi chủ / nhập nhầm): không dùng tên trong danh sách để chào / đoán giới tính
    let conflict = campaign::name_conflict(&c.name, &zname);
    let who: Option<&str> = match zg.as_str() {
        "nam" => Some("anh"),
        "nữ" => Some("chị"),
        _ => address_hint(&zname).0.or(if conflict { None } else { address_hint(&c.name).0 }),
    };
    let fix = |s: &str| match who {
        Some(w) => fix_address(s, Some(w)),
        None => campaign::unify_address_guess(s),
    };
    // tên trong danh sách chỉ là "Khách hàng": lấy tên Zalo thật — đổi tên trong danh sách, và nếu tên Zalo là họ tên
    // người thật thì thêm tên gọi vào lời chào (AI viết lúc chưa biết tên)
    let generic = campaign::generic_name(&c.name);
    let zclean = campaign::zalo_clean_name(&zname);
    let greet = if generic { campaign::person_name(&zname).map(|n| campaign::given_name(&n)).unwrap_or_default() } else { String::new() };
    if generic && !zclean.is_empty() {
        campaign::set_name(&t.id, &c.phone, &zclean);
        parts.push(format!("đổi tên trong danh sách \"{}\" → \"{zclean}\"", c.name));
    }
    let you = who.unwrap_or("anh/chị");
    let unname = |s: &str| if conflict { campaign::drop_name(s, &c.name, you) } else { s.to_string() };
    if conflict && !zclean.is_empty() {
        campaign::set_name(&t.id, &c.phone, &zclean);
        parts.push(format!(
            "tên trong danh sách \"{}\" không khớp tên Zalo \"{zclean}\" — đổi tên theo Zalo, chào không kèm tên",
            c.name
        ));
    }
    // tên gọi đúng (AI hay gọi nhầm bằng họ: "TRINH NGUYEN" -> "chị Nguyễn"): sửa mọi chỗ gọi tên trong lời AI viết
    let call = campaign::call_name(&c.name, &zname);
    let callfix = |s: &str| campaign::fix_call_name(s, &[c.name.as_str(), zclean.as_str()], &call);
    let draft = Draft {
        friend_request: fix(&campaign::add_greeting_name(&callfix(&unname(&draft.friend_request)), &greet)),
        first_message: fix(&campaign::add_greeting_name(&callfix(&unname(&draft.first_message)), &greet)),
    };
    parts.push(format!(
        "gọi \"{}\"{}",
        who.unwrap_or("anh/chị"),
        if zg.is_empty() { " (hồ sơ ẩn giới tính)".to_string() } else { format!(" (hồ sơ: {zg})") }
    ));
    let mut requested = false;

    // 3) Lời mời kết bạn
    if v["canAdd"] == json!(true) && campaign::run(&t.id).fr_paused() {
        // Zalo đang tạm chặn kết bạn của tài khoản: nhắn tin luôn, lời mời gửi bù khi hết tạm chặn
        parts.push(format!("{} (Zalo đang tạm chặn kết bạn của tài khoản)", campaign::RESEND_TAG));
    } else if v["canAdd"] == json!(true) {
        let greeting = if draft.friend_request.trim().is_empty() {
            let given = if conflict { "" } else { &call };
            campaign::plain_request(&cfg, you, given)
        } else {
            draft.friend_request.clone()
        };
        std::thread::sleep(Duration::from_millis(rnd(1500, 3500)));
        match send_request(cdp, &t.id, &greeting)? {
            Fr::Sent => {
                requested = true;
                parts.push("đã gửi kết bạn".into());
            }
            Fr::Skip(why) => parts.push(format!("không gửi được kết bạn: {why}")),
            Fr::Unconfirmed(why) => parts.push(format!("lời mời kết bạn chưa được xác nhận: {why}")),
            // nhắn tin như thường, chiến dịch gửi bù lời mời sau
            Fr::Retry(why) => parts.push(format!("{} ({why})", campaign::RESEND_TAG)),
            Fr::Blocked(why) => {
                // Zalo không nhận lời mời của tài khoản: tạm dừng KẾT BẠN (không dừng nhắn tin), khách này vẫn được
                // nhắn tin và được gửi bù lời mời khi hết tạm chặn
                pause_fr(t, hwnd, &why);
                parts.push(format!("{} (Zalo không nhận lời mời: {why})", campaign::RESEND_TAG));
            }
        }
    } else if v["pending"] == json!(true) {
        requested = true;
        parts.push("lời mời kết bạn đang chờ khách đồng ý".into());
    } else if v["stranger"] == json!(true) {
        parts.push("Zalo không hiện nút gửi lời mời kết bạn".into());
    } else {
        parts.push("đã là bạn".into());
    }

    // 4) Tin chào mời + ảnh
    let mut messaged = false;
    let mut queued = false;
    let mut blocked = false;
    let files: Vec<String> = cfg.images.iter().filter(|p| std::path::Path::new(p).is_file()).cloned().collect();
    let uid = v["uid"].as_str().unwrap_or("").to_string();
    // chống gửi trùng: trong 3 ngày qua hội thoại đã có tin của mình (lần trước gửi xong nhưng app tắt / lỗi trước khi kịp
    // ghi trạng thái, hoặc bạn đã tự nhắn) -> không gửi lại tin chào mời
    let shown: Vec<Msg> =
        if v["canChat"] == json!(true) { serde_json::from_value(cdp.eval_json(&read_js(15))?).unwrap_or_default() } else { vec![] };
    let recent_from = campaign::unix_now().saturating_sub(3 * 86400) * 1000;
    let already = shown
        .iter()
        .any(|m| m.me && !m.text.trim().is_empty() && nurture::frame_ms(&m.frame).map_or(true, |ms| ms >= recent_from));
    if already {
        parts.push("hội thoại đã có tin nhắn của mình trong 3 ngày qua — không gửi lại tin chào mời".into());
    } else if v["canChat"] == json!(true) && !draft.first_message.trim().is_empty() {
        std::thread::sleep(Duration::from_millis(rnd(2000, 5000)));
        let chk = cdp.eval_json(CHECK_JS)?;
        // "nhắn tự nhiên": mỗi đoạn một tin; có ảnh thì gửi các tin đầu -> ảnh -> câu hỏi cuối (như người thật)
        let chat = cfg.message_style == campaign::STYLE_CHAT;
        let pieces = if chat { campaign::chat_parts(&draft.first_message) } else { vec![draft.first_message.clone()] };
        let (msgs, tail): (Vec<String>, Option<String>) = if chat && !files.is_empty() && pieces.len() >= 2 {
            (pieces[..pieces.len() - 1].to_vec(), pieces.last().cloned())
        } else {
            (pieces, None)
        };
        let with_tail = |mut v: Vec<String>| {
            v.extend(tail.clone());
            v
        };
        if chk["open"].as_str().unwrap_or("") != zname {
            // bạn vừa mở hội thoại khác: giữ tin, gửi nốt khi bạn rảnh tay
            queue_pending(st, t, hwnd, &uid, &zname, with_tail(msgs.clone()), files.clone(), false, String::new(), true, Some(c.phone.clone()), "Chiến dịch", false);
            queued = true;
        } else if chk["typing"] == json!(true) && {
            // hội thoại vừa mở bằng tìm số cho khách mới: chữ còn trong ô nhập là phần AI gõ dở lần trước — xóa
            cdp.eval_json(FOCUS_JS)?;
            cdp.clear_focused()?;
            std::thread::sleep(Duration::from_millis(400));
            cdp.eval_json(CHECK_JS)?["typing"] == json!(true)
        } {
            parts.push("không nhắn: ô nhập đang có chữ".into());
        } else if cdp.eval_json(FOCUS_JS)?["ok"] != json!(true) {
            parts.push("không đặt được con trỏ vào ô nhập".into());
        } else {
            // gửi tin ĐẦU trước rồi xem Zalo có báo "… chặn không nhận tin nhắn từ người lạ" không:
            // khách chặn thì dừng ngay, không gửi tiếp các tin sau / ảnh (mỗi tin sẽ chỉ nhận thêm một dòng báo chặn)
            // ghi trạng thái TRƯỚC khi gửi: app tắt / lỗi giữa chừng thì lần sau không gửi lại tin chào mời cho khách này
            campaign::set_stage(&t.id, &c.phone, Stage::Messaged, "đang gửi tin chào mời (app dừng giữa chừng thì không gửi lại)");
            let first = send_messages(cdp, t, &zname, &msgs[..1], hwnd);
            let mut first_blocked = false;
            if matches!(first, Ok((1, None))) {
                for _ in 0..6 {
                    std::thread::sleep(Duration::from_millis(1000));
                    if is_zalo_notice(cdp.eval_json(LAST_OTHER_JS)?["text"].as_str().unwrap_or("")) {
                        first_blocked = true;
                        break;
                    }
                }
            }
            let sent = match first {
                Ok((1, None)) if first_blocked => Ok((usize::MAX, None)),
                Ok((1, None)) if msgs.len() > 1 => send_messages(cdp, t, &zname, &msgs[1..], hwnd).map(|(n, i)| (n + 1, i)),
                other => other,
            };
            match sent {
                Ok((usize::MAX, _)) => {
                    blocked = true;
                    parts.push(format!("khách {} — dừng sau tin đầu, tin chưa tới", campaign::BLOCK_TAG));
                }
                Ok((n, None)) if n == msgs.len() && n > 0 => {
                    // kiểm tra lại sau tin cuối (Zalo có thể báo chậm)
                    std::thread::sleep(Duration::from_millis(2500));
                    let last = cdp.eval_json(LAST_OTHER_JS)?;
                    if is_zalo_notice(last["text"].as_str().unwrap_or("")) {
                        blocked = true;
                        parts.push(format!("khách {} — tin chưa tới", campaign::BLOCK_TAG));
                    } else {
                        messaged = true;
                        parts.push(format!("đã nhắn {} ký tự", draft.first_message.chars().count()));
                    }
                }
                Ok((_, Some(i))) => {
                    queue_pending(st, t, hwnd, &uid, &zname, with_tail(i.rest), files.clone(), i.partial, String::new(), true, Some(c.phone.clone()), "Chiến dịch", i.fill_failed);
                    queued = true;
                }
                Ok(_) => parts.push("tin chưa gửi được (còn nằm trong ô nhập)".into()),
                Err(e) => parts.push(format!("nhắn lỗi: {e}")),
            }
        }
        if queued {
            parts.push("tin đang chờ gửi nốt (bạn chuyển hội thoại giữa chừng hoặc ô nhập chưa nhận đủ chữ)".into());
        }
        if messaged && !files.is_empty() {
            std::thread::sleep(Duration::from_millis(rnd(1500, 3500)));
            match send_files(cdp, t, &zname, &files) {
                Ok(n) => parts.push(format!("{n} ảnh")),
                Err(e) => parts.push(format!("ảnh lỗi: {e}")),
            }
        }
        // câu hỏi cuối gửi sau ảnh
        if messaged {
            if let Some(q) = tail.clone() {
                std::thread::sleep(Duration::from_millis(rnd(2500, 5000)));
                match send_messages(cdp, t, &zname, &[q], hwnd) {
                    Ok((_, Some(i))) => {
                        queue_pending(st, t, hwnd, &uid, &zname, i.rest, vec![], i.partial, String::new(), true, Some(c.phone.clone()), "Chiến dịch", i.fill_failed);
                        queued = true;
                    }
                    Ok(_) => {}
                    Err(e) => parts.push(format!("câu hỏi cuối lỗi: {e}")),
                }
            }
        }
    } else if v["canChat"] != json!(true) {
        parts.push("người này không nhận tin từ người lạ".into());
    }

    // 5) Tên gợi nhớ "tên + số điện thoại" — làm sau cùng vì đổi tên hội thoại (tin đang chờ gửi nốt thì để sau)
    if !queued && (messaged || requested || blocked || v["stranger"] != json!(true)) {
        // tên trong danh sách lệch tên Zalo: tên gợi nhớ theo tên Zalo thật (alias_for dùng tên Zalo khi tên danh sách trống)
        let alias = alias_for(if conflict { "" } else { &c.name }, &zname, &c.phone);
        std::thread::sleep(Duration::from_millis(rnd(800, 1800)));
        match cdp.eval_json(&alias_js(&alias)) {
            Ok(r) if r["ok"] == json!(true) => parts.push(format!("tên gợi nhớ: {alias}")),
            Ok(r) => parts.push(format!("chưa đặt được tên gợi nhớ ({})", r["why"].as_str().unwrap_or("?"))),
            Err(e) => parts.push(format!("chưa đặt được tên gợi nhớ ({e})")),
        }
    }
    if messaged || queued {
        campaign::update_run(&t.id, |r| {
            r.recent.push(draft.first_message.clone());
            let n = r.recent.len();
            if n > 4 {
                r.recent.drain(..n - 4);
            }
        });
    }
    let stage = if messaged || already {
        Stage::Messaged
    } else if requested || queued || (blocked && v["stranger"] == json!(true)) {
        Stage::Requested
    } else {
        Stage::Failed
    };
    if blocked && stage == Stage::Requested {
        parts.push(format!("chờ đồng ý kết bạn (kiểm tra 0/{})", campaign::RECHECK_MAX));
    }
    finish(st, stage, parts.join("; "));
    if messaged || requested {
        push_event(hwnd, format!("{} · chiến dịch", t.name), format!("Đã liên hệ {} ({}): {}", c.name, c.phone, parts.join("; ")));
    }
    Ok(true)
}

#[cfg(test)]
mod alias_tests {
    use super::*;

    /// Gửi THẬT một lời mời kết bạn bằng đúng đường của chiến dịch (tìm số -> add_friend):
    /// `MLC_PORT=… MLC_PHONE=… MLC_MSG=… cargo test live_add_friend -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_add_friend() {
        let port: u16 = std::env::var("MLC_PORT").unwrap().parse().unwrap();
        let phone = std::env::var("MLC_PHONE").unwrap();
        let msg = std::env::var("MLC_MSG").unwrap();
        let mut cdp = Cdp::connect(port).unwrap();
        let v = cdp.eval_json(&search_phone_js(&phone)).unwrap();
        println!("TÌM SỐ: {v}");
        assert_eq!(v["canAdd"], json!(true), "không có nút Gửi kết bạn");
        let t0 = std::time::Instant::now();
        let r = add_friend(&mut cdp, &msg).unwrap();
        println!("KẾT QUẢ ({} ms): {r}", t0.elapsed().as_millis());
    }

    /// GỬI THẬT trên WhatsApp đúng chuỗi của chiến dịch: lưu danh bạ -> mở hội thoại theo số -> bài mẫu (thay tên,
    /// tách bằng ---) -> ảnh. Dùng số của CHÍNH tài khoản (chat "nhắn cho chính mình"):
    /// `$env:MLC_PORT="…"; $env:MLC_PHONE="…"; $env:MLC_IMG="…png"; cargo test live_wa_campaign_flow -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_wa_campaign_flow() {
        crate::gfx::gdiplus_init();
        let port: u16 = std::env::var("MLC_PORT").unwrap().parse().unwrap();
        let phone = std::env::var("MLC_PHONE").unwrap();
        let img = std::env::var("MLC_IMG").unwrap();
        let mut cdp = Cdp::connect(port).unwrap();
        let intl = crate::wa::intl_phone(&phone);
        let cname = alias_for("Nguyễn Văn An", "", &phone);
        match crate::wa::save_contact(&mut cdp, &cname, &intl).unwrap() {
            crate::wa::ContactSave::Saved => println!("LƯU DANH BẠ: đã lưu {cname}"),
            crate::wa::ContactSave::Exists => println!("LƯU DANH BẠ: số đã có trong danh bạ"),
            crate::wa::ContactSave::NotOnWhatsApp => panic!("số chưa dùng WhatsApp"),
            crate::wa::ContactSave::Failed(e) => println!("LƯU DANH BẠ: lỗi ({e}) — vẫn gửi"),
        }
        let name = match crate::wa::open_phone(&mut cdp, &intl).unwrap() {
            crate::wa::PhoneOpen::Open(n) => n,
            crate::wa::PhoneOpen::Invalid(w) => panic!("không dùng WhatsApp: {w}"),
            crate::wa::PhoneOpen::Timeout(w) => panic!("hết giờ: {w}"),
        };
        println!("MỞ HỘI THOẠI: {name}");
        let tpl = "[THỬ MINHLAND] 🏙️ 𝐌𝐄𝐓𝐑𝐎𝐍𝐀𝐒 𝐓𝐇𝐔 𝐓𝐇𝐈𝐄𝐌\n❗️1PN (46–63m²)\n❗️2PN (74–110m²)\n---\nHi [name],\nSonKim Land has officially introduced METRONAS THU THIEM today.";
        // MLC_TPL_FILE: bài mẫu thật để thử (không có thì dùng bài mẫu ngắn ở trên)
        let tpl = std::env::var("MLC_TPL_FILE").ok().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_else(|| tpl.to_string());
        let msgs = campaign::wa_with_closing(campaign::wa_template_messages(&tpl, "Nguyễn Văn An"), campaign::wa_closing("test", 0, campaign::LANG_VI));
        assert_eq!(cdp.eval_json(crate::wa::FOCUS_JS).unwrap()["ok"], json!(true));
        let t0 = Target { id: "test".into(), name: "test".into(), port, active: false };
        let (n, intr) = send_messages(&mut cdp, &t0, &name, &msgs, 0).unwrap();
        println!("GỬI TIN: {n}/{} tin, bị ngắt: {}", msgs.len(), intr.is_some());
        std::thread::sleep(Duration::from_millis(2000));
        println!("GỬI ẢNH: {:?}", send_files(&mut cdp, &t0, &name, &[img]));
        let last: Vec<Msg> = serde_json::from_value(cdp.eval_json(&read_for(true, 4)).unwrap()).unwrap();
        for m in last {
            println!("  [{}] {}", if m.me { "mình" } else { "khách" }, m.text.replace('\n', " / "));
        }
    }

    /// Xuất JS gửi lời mời kết bạn ra thư mục MLC_OUT để kiểm tra cú pháp:
    /// `MLC_OUT=… cargo test dump_fr_js -- --ignored`
    #[test]
    #[ignore]
    fn dump_fr_js() {
        let dir = std::env::var("MLC_OUT").expect("MLC_OUT");
        for (n, js) in [("open", fr_open_js()), ("textarea", fr_textarea_js()), ("ready", fr_ready_js("Dạ em chào anh Tài ạ")), ("result", fr_result_js())] {
            std::fs::write(format!("{dir}/fr_{n}.js"), js).unwrap();
        }
    }

    /// Chạy một đoạn JS (chỉ đọc) trên Zalo Web của một tài khoản để dò dữ liệu:
    /// `MLC_PORT=57495 MLC_JS_FILE=probe.js cargo test live_eval -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_eval() {
        let port: u16 = std::env::var("MLC_PORT").expect("MLC_PORT").parse().unwrap();
        let js = std::fs::read_to_string(std::env::var("MLC_JS_FILE").expect("MLC_JS_FILE")).unwrap();
        let v = crate::cdp::Cdp::connect(port).unwrap().eval_json(&js).unwrap();
        println!("{}", serde_json::to_string_pretty(&v).unwrap());
    }

    /// Giới tính theo dữ liệu Zalo của một id: `MLC_PORT=57495 MLC_UID=... cargo test live_gender -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_gender() {
        let port: u16 = std::env::var("MLC_PORT").expect("MLC_PORT").parse().unwrap();
        let mut cdp = crate::cdp::Cdp::connect(port).unwrap();
        for uid in std::env::var("MLC_UID").expect("MLC_UID").split(',') {
            println!("{uid}: {:?}", crate::bot::zalo_gender(&mut cdp, uid));
        }
    }

    #[test]
    fn alias_names() {
        assert_eq!(alias_for("Ngô Văn Định", "Ngô Văn Định", "0901110005"), "Ngô Văn Định 0901110005");
        assert_eq!(alias_for("TRINH NGUYEN", "Trinh Nguyễn", "0971110006"), "Trinh Nguyễn 0971110006");
        assert_eq!(alias_for("HÀNG QUANG ANH TUẤN", "kẽm in offset", "0931110007"), "HÀNG QUANG ANH TUẤN 0931110007");
        assert_eq!(alias_for("", "Sử Gala", "0931110008"), "Sử Gala 0931110008");
        // file dán vào chỉ ghi "Khách hàng": lấy tên Zalo thật
        assert_eq!(alias_for("Khách hàng", "Nguyễn Minh Thao", "0931110004"), "Nguyễn Minh Thao 0931110004");
        assert_eq!(alias_for("Khách hàng", "Nguyễn Minh Thao 0931110004", "0931110004"), "Nguyễn Minh Thao 0931110004");
        let long = "Nguyễn Thị Phương Thảo Kinh Doanh Bất Động Sản Khu Đông";
        let a = alias_for(long, "", "0901110009");
        assert!(a.chars().count() <= 50 && a.ends_with(" 0901110009"), "{a}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gửi thử tin nhiều dòng + 1 ảnh vào "Cloud của tôi" (hội thoại với chính mình — không ai nhận):
    /// `$env:MLC_PORT="…"; $env:MLC_IMG="…jpg"; cargo test live_cloud_send -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_cloud_send() {
        crate::gfx::gdiplus_init();
        let port: u16 = std::env::var("MLC_PORT").unwrap().parse().unwrap();
        let mut cdp = Cdp::connect(port).unwrap();
        let open = cdp
            .eval_json(
                r#"(async () => {
  const t = (e) => e ? (e.textContent || '').replace(/\s+/g, ' ').trim() : '';
  const it = document.querySelector('[data-translate-title="KEY_NAME_SEND2ME"]');
  if (!it) return JSON.stringify({ ok: false, why: 'không thấy mục My Documents' });
  it.click();
  for (let i = 0; i < 30; i++) {
    await new Promise(r => setTimeout(r, 200));
    const n = t(document.querySelector('#header .header-title'));
    if (/^(Cloud của tôi|My Documents)$/.test(n) && document.querySelector('#richInput')) return JSON.stringify({ ok: true, name: n });
  }
  return JSON.stringify({ ok: false, why: 'mở quá lâu' });
})()"#,
            )
            .unwrap();
        println!("open: {open}");
        assert_eq!(open["ok"], json!(true));
        let name = open["name"].as_str().unwrap().to_string();
        let text = "THỬ TIN NHIỀU DÒNG (Minhland Chat)\n1. Dòng một:\n• gạch đầu dòng 13-15 phút\n\n2. Dòng hai sau dòng trống\nKết thúc.";
        let t0 = Target { id: "test".into(), name: "test".into(), port, active: false };
        assert_eq!(cdp.eval_json(FOCUS_JS).unwrap()["ok"], json!(true));
        let (n, intr) = send_messages(&mut cdp, &t0, &name, &[text.to_string()], 0).unwrap();
        println!("sent text: {n} interrupted: {}", intr.is_some());
        std::thread::sleep(Duration::from_secs(2));
        let last = cdp
            .eval_json(
                r#"(() => { const it = [...document.querySelectorAll('#messageView .chat-item')].pop();
  return JSON.stringify({ text: it ? (it.innerText || '') : '' }); })()"#,
            )
            .unwrap();
        println!("last message: {}", last["text"]);
        if let Ok(img) = std::env::var("MLC_IMG") {
            let t = Target { id: "test".into(), name: "test".into(), port, active: false };
            println!("images: {:?}", send_files(&mut cdp, &t, &name, &[img]));
        }
    }
}

#[cfg(test)]
mod interrupt_tests {
    use super::*;

    pub(super) const OPEN_MYDOC_JS: &str = r#"(async () => {
  const t = (e) => e ? (e.textContent || '').replace(/\s+/g, ' ').trim() : '';
  const it = document.querySelector('[data-translate-title="KEY_NAME_SEND2ME"]');
  if (!it) return JSON.stringify({ ok: false });
  it.click();
  for (let i = 0; i < 30; i++) {
    await new Promise(r => setTimeout(r, 200));
    const n = t(document.querySelector('#header .header-title'));
    if (n === 'My Documents' && document.querySelector('#richInput')) return JSON.stringify({ ok: true, name: n });
  }
  return JSON.stringify({ ok: false });
})()"#;

    /// Đang gõ tin dài vào "My Documents" thì một kết nối khác bấm sang hội thoại khác (không có tin chưa đọc):
    /// phải dừng gõ (không lọt chữ sang hội thoại kia), rồi mở lại, xóa phần dở và gửi đủ.
    /// `$env:MLC_PORT="…"; cargo test live_interrupt -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_interrupt() {
        let port: u16 = std::env::var("MLC_PORT").unwrap().parse().unwrap();
        let mut cdp = Cdp::connect(port).unwrap();
        let o = cdp.eval_json(OPEN_MYDOC_JS).unwrap();
        assert_eq!(o["ok"], json!(true));
        let name = "My Documents";
        let text: String = (1..=12).map(|i| format!("Dòng thử ngắt số {i}: AI đang gõ tin dài để kiểm tra chuyển hội thoại giữa chừng.")).collect::<Vec<_>>().join("\n");
        // sau 3 giây: kết nối thứ hai bấm sang hội thoại đầu tiên không có tin chưa đọc
        let other = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            let mut c2 = Cdp::connect(port).unwrap();
            c2.eval_json(r#"(async () => {
  const tab = [...document.querySelectorAll('.leftbar-tab')].find(e => /Danh bạ|Contacts/i.test(e.getAttribute('title') || ''));
  if (!tab) return JSON.stringify({ ok: false });
  tab.click();
  await new Promise(r => setTimeout(r, 1500));
  return JSON.stringify({ ok: true, name: 'Danh bạ' });})()"#).unwrap()
        });
        let t0 = Target { id: "test".into(), name: "test".into(), port, active: false };
        assert_eq!(cdp.eval_json(FOCUS_JS).unwrap()["ok"], json!(true));
        let (n, intr) = send_messages(&mut cdp, &t0, name, &[text.clone()], 0).unwrap();
        let switched = other.join().unwrap();
        println!("switched to: {switched}");
        println!("sent={n} interrupted={} partial={:?}", intr.is_some(), intr.as_ref().map(|i| i.partial));
        std::thread::sleep(Duration::from_millis(800));
        let st_other = cdp.eval_json(INPUT_STATE_JS).unwrap();
        println!("other chat '{}' input: {:?}", st_other["open"], st_other["text"]);
        assert!(intr.is_some(), "phải dừng khi hội thoại đổi");
        assert!(st_other["text"].as_str().unwrap_or("").trim().is_empty(), "không được gõ lọt sang hội thoại khác");
        // gửi nốt: mở lại My Documents, xóa phần dở, gửi đủ
        assert_eq!(cdp.eval_json(OPEN_MYDOC_JS).unwrap()["ok"], json!(true));
        std::thread::sleep(Duration::from_millis(800));
        let before = cdp.eval_json(INPUT_STATE_JS).unwrap();
        println!("My Documents draft after reopen: {} chars", before["text"].as_str().unwrap_or("").chars().count());
        if cdp.eval_json(CHECK_JS).unwrap()["typing"] == json!(true) {
            cdp.clear_focused().unwrap();
            std::thread::sleep(Duration::from_millis(400));
        }
        let after_clear = cdp.eval_json(CHECK_JS).unwrap();
        println!("typing after clear: {}", after_clear["typing"]);
        assert_eq!(cdp.eval_json(FOCUS_JS).unwrap()["ok"], json!(true));
        let (n2, intr2) = send_messages(&mut cdp, &t0, name, &intr.unwrap().rest, 0).unwrap();
        println!("resent={n2} interrupted again={}", intr2.is_some());
        std::thread::sleep(Duration::from_secs(2));
        let last = cdp
            .eval_json(r#"(() => { const it = [...document.querySelectorAll('#messageView .chat-item')].pop(); return JSON.stringify({ text: it ? (it.innerText || '') : '' }); })()"#)
            .unwrap();
        let lt = last["text"].as_str().unwrap_or("");
        println!("last message lines: {} (đầu: {:?})", lt.lines().count(), lt.lines().next());
        assert!(lt.contains("Dòng thử ngắt số 1:") && lt.contains("Dòng thử ngắt số 12:"));
    }
}

#[cfg(test)]
mod typing_debug {
    use super::*;

    /// Gõ (không gửi) vào My Documents rồi in chữ trong ô nhập, sau đó xóa.
    #[test]
    #[ignore]
    fn live_type_debug() {
        let port: u16 = std::env::var("MLC_PORT").unwrap().parse().unwrap();
        let mut cdp = Cdp::connect(port).unwrap();
        println!("open: {}", cdp.eval_json(super::interrupt_tests::OPEN_MYDOC_JS).unwrap());
        println!("focus: {}", cdp.eval_json(FOCUS_JS).unwrap());
        let s0 = cdp.eval_json(INPUT_STATE_JS).unwrap();
        println!("start: {:?}", s0["text"]);
        let text = "Dòng một thử gõ.\nDòng hai thử gõ.\n\nDòng bốn sau dòng trống.";
        let ok = type_human(&mut cdp, "My Documents", text).unwrap();
        let s1 = cdp.eval_json(INPUT_STATE_JS).unwrap();
        println!("typed ok={ok} text={:?} focused={}", s1["text"], s1["focused"]);
        cdp.clear_focused().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        let s2 = cdp.eval_json(INPUT_STATE_JS).unwrap();
        println!("after clear: {:?}", s2["text"]);
        insert_lines(&mut cdp, "Chèn lại sau khi xóa.\nDòng 2").unwrap();
        std::thread::sleep(Duration::from_millis(400));
        let s3 = cdp.eval_json(INPUT_STATE_JS).unwrap();
        println!("after reinsert: {:?} focused={}", s3["text"], s3["focused"]);
        cdp.clear_focused().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        println!("final: {:?}", cdp.eval_json(INPUT_STATE_JS).unwrap()["text"]);
    }
}

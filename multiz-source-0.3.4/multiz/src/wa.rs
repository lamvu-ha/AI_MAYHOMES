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
const STATE_JS: &str = wa_js!(r#"
  // màn hình mã QR / đăng nhập bằng số; không có mã và chưa có danh sách chat = trang đang tải
  // (mã QR hết hạn thì không còn canvas: nhận theo chữ hướng dẫn đăng nhập)
  const qr = !pane && (!!document.querySelector('canvas[aria-label], [data-ref] canvas, [data-testid="qrcode"]')
    || /scan to log in|link with phone number|log in with phone number|quét để đăng nhập|liên kết bằng số điện thoại|log into whatsapp web|steps to log in|đăng nhập bằng số điện thoại|đăng nhập vào whatsapp web|các bước đăng nhập/i.test(document.body.innerText));
  // mã phiên đăng nhập: đổi mỗi lần liên kết lại thiết bị
  let wid = '', reg = '';
  try { wid = localStorage.getItem('last-wid-md') || ''; reg = localStorage.getItem('CanonicalRegistrationTraceId') || ''; } catch (e) {}
  return JSON.stringify({ logged: !!pane, qr, wid, reg, text: qr ? clean(document.body.innerText).slice(0, 200) : '' });"#);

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
  // nhãn nút đổi theo bản WhatsApp: "Gửi" / "Send", bản 12/2026: "Gửi 1 mục đã chọn" / "Send 1 selected item";
  // biểu tượng: data-icon="send…" (cũ) hoặc <svg><title>ic-send-filled</title> (mới)
  const footer = document.querySelector('#main footer');
  const SEND_ICON = /^(send|send-light|wds-ic-send-filled|ic-send|ic-send-filled)$/;
  const cands = [...document.querySelectorAll('[role="button"], button, div[aria-label], span[data-icon]')]
    .filter(e => vis(e) && !(footer && footer.contains(e)) && e.getAttribute('aria-disabled') !== 'true')
    .filter(e => /^(Send|Gửi)( |$)/i.test(e.getAttribute('aria-label') || '')
      || SEND_ICON.test(e.getAttribute('data-icon') || '')
      || (e.matches('[role="button"], button') && SEND_ICON.test(t(e.querySelector(':scope svg title')))));
  if (!cands.length) return JSON.stringify({ ok: false });
  // ưu tiên nút "Gửi N mục đã chọn" / "Send N selected …" của khung xem trước
  const best = cands.filter(e => /mục|selected|item/i.test(e.getAttribute('aria-label') || ''));
  const b = best.length ? best[best.length - 1] : cands[cands.length - 1];
  const p = center(b);
  return JSON.stringify({ ok: true, x: p.x, y: p.y });
"#
);

/// Hộp "Bỏ lựa chọn?" / "Discard …?" hiện ra khi đóng khung xem trước ảnh: toạ độ nút "Bỏ" / "Discard".
const DISCARD_BTN_JS: &str = wa_js!(
    r#"
  const b = [...document.querySelectorAll('[role="dialog"] button, [role="dialog"] [role="button"], [data-wds-dialog-overlay] ~ * button, button')]
    .filter(vis).find(e => /^(Bỏ|Discard)$/i.test(t(e)));
  if (!b) return JSON.stringify({ ok: false });
  const p = center(b);
  return JSON.stringify({ ok: true, x: p.x, y: p.y });
"#
);

/// Đóng khung xem trước ảnh chưa gửi được (Esc, rồi xác nhận "Bỏ" nếu WhatsApp hỏi) để giao diện không bị kẹt.
fn discard_media(cdp: &mut Cdp) {
    let _ = press_escape(cdp);
    for _ in 0..6 {
        std::thread::sleep(Duration::from_millis(300));
        if let Ok(v) = cdp.eval_json(DISCARD_BTN_JS) {
            if v["ok"] == json!(true) {
                let _ = cdp.click(v["x"].as_f64().unwrap_or(0.0), v["y"].as_f64().unwrap_or(0.0));
                return;
            }
        }
    }
}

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
    // menu Đính kèm trượt ra: chờ mục "Ảnh & video" đứng yên rồi mới bấm (bấm lúc đang trượt thì trượt khỏi chỗ —
    // hay gặp khi cửa sổ Minhland Chat đang thu nhỏ); ô chọn ảnh chưa mở thì thử lại
    let mut chose = Err(String::from("không mở được menu Đính kèm"));
    for attempt in 0..3 {
        let Some((x, y)) = stable_pos(cdp, PHOTOS_ITEM_JS, 12)? else {
            if attempt == 0 {
                let _ = press_escape(cdp);
                return Err("không thấy mục \"Ảnh & video\" trong menu Đính kèm".into());
            }
            break;
        };
        chose = cdp.choose_files(x, y, files);
        if chose.is_ok() {
            break;
        }
        log(&format!("WhatsApp: chưa mở được ô chọn ảnh (lần {}), thử lại", attempt + 1));
        std::thread::sleep(Duration::from_millis(600));
    }
    if let Err(e) = chose {
        let _ = press_escape(cdp);
        return Err(e);
    }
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
        discard_media(cdp);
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

/// Sau khi mở web.whatsapp.com/send?phone=…: trang mới đã tải chưa, hội thoại với số đó đã mở chưa, hay WhatsApp báo
/// số không hợp lệ (số không dùng WhatsApp). `window.__mlcNav` do Rust đặt trên trang CŨ trước khi chuyển trang:
/// còn thấy thì trang cũ chưa được thay, chưa được đọc gì.
const PHONE_OPEN_JS: &str = wa_js!(
    r#"
  if (window.__mlcNav) return JSON.stringify({ state: 'old' });
  const dlg = [...document.querySelectorAll('[role="dialog"], [data-animate-modal-popup="true"]')].find(vis);
  const dt = dlg ? t(dlg) : '';
  if (/invalid|không hợp lệ|isn.t on WhatsApp|not on WhatsApp|không có trên WhatsApp|không dùng WhatsApp/i.test(dt)) {
    const btns = [...dlg.querySelectorAll('button, [role="button"]')].filter(vis);
    const p = btns.length ? center(btns[btns.length - 1]) : null;
    return JSON.stringify({ state: 'invalid', text: dt.slice(0, 160), x: p ? p.x : 0, y: p ? p.y : 0 });
  }
  const name = headerName();
  if (pane && compose() && name) return JSON.stringify({ state: 'open', name });
  return JSON.stringify({ state: pane ? 'wait' : 'loading', text: dt.slice(0, 160) });
"#
);

/// Kết quả mở hội thoại theo số điện thoại.
pub enum PhoneOpen {
    /// đã mở hội thoại; tên WhatsApp hiển thị trên đầu hội thoại (số dạng "+84 90 123 45 67" hoặc tên trong danh bạ)
    Open(String),
    /// WhatsApp báo số không hợp lệ: số không dùng WhatsApp
    Invalid(String),
    /// trang không tải xong / không mở được hội thoại trong thời gian chờ (không phải lỗi của số này)
    Timeout(String),
}

/// Ô tìm kiếm của bảng "Đoạn chat mới" đang được đặt con trỏ chưa.
const NEW_CHAT_SEARCH_JS: &str = wa_js!(
    r#"
  const a = document.activeElement;
  return JSON.stringify({ ok: !!a && a.matches('input, [contenteditable="true"]') && !a.closest('#side') && !a.closest('#main') });
"#
);

/// Các người liên hệ đang hiện trong bảng "Đoạn chat mới" (tên + toạ độ).
const NEW_CHAT_ROWS_JS: &str = wa_js!(
    r#"
  const found = [...document.querySelectorAll('[role="listitem"]')].filter(e => vis(e) && !e.closest('#side') && !e.closest('#main') && e.querySelector('span[title]'));
  return JSON.stringify(found.map(e => ({ name: rowName(e), ...center(e) })));
"#
);

/// Tên trong danh bạ có đúng số điện thoại này không (app lưu dạng "tên + số"; tên chưa lưu là "+84 90 123 45 67").
fn name_has_phone(name: &str, intl: &str) -> bool {
    let d: String = name.chars().filter(|c| c.is_ascii_digit()).collect();
    intl.len() >= 9 && d.ends_with(&intl[intl.len() - intl.len().min(9)..])
}

/// Mở hội thoại theo số ngay trong trang (Đoạn chat mới → gõ số → bấm người liên hệ), không tải lại trang.
/// `None`: không thấy đúng MỘT người có số này trong tên — không mở gì.
fn open_phone_in_page(cdp: &mut Cdp, intl: &str) -> Result<Option<String>, String> {
    if cdp.eval_json(STATE_JS)?["logged"] != json!(true) {
        return Ok(None);
    }
    close_side_panel(cdp); // bảng còn mở từ trước che nút "Đoạn chat mới"
    let r = open_phone_in_page_inner(cdp, intl);
    if !matches!(r, Ok(Some(_))) {
        close_side_panel(cdp);
    }
    r
}

/// Đóng bảng đang mở ở cột trái (Đoạn chat mới…), quay lại danh sách chat.
fn close_side_panel(cdp: &mut Cdp) {
    for _ in 0..2 {
        let Ok(b) = cdp.eval_json(SIDE_BACK_JS) else { return };
        if b["ok"] != json!(true) {
            return;
        }
        let _ = cdp.click(b["x"].as_f64().unwrap_or(0.0), b["y"].as_f64().unwrap_or(0.0));
        std::thread::sleep(Duration::from_millis(600));
    }
}

fn open_phone_in_page_inner(cdp: &mut Cdp, intl: &str) -> Result<Option<String>, String> {
    let b = cdp.eval_json(NEW_CHAT_BTN_JS)?;
    if b["ok"] != json!(true) {
        return Ok(None);
    }
    cdp.click(b["x"].as_f64().unwrap_or(0.0), b["y"].as_f64().unwrap_or(0.0))?;
    let mut focused = false;
    for _ in 0..12 {
        std::thread::sleep(Duration::from_millis(250));
        if cdp.eval_json(NEW_CHAT_SEARCH_JS)?["ok"] == json!(true) {
            focused = true;
            break;
        }
    }
    let mut opened = None;
    if focused {
        std::thread::sleep(Duration::from_millis(400));
        cdp.insert_text(&format!("+{intl}"))?;
        for _ in 0..12 {
            std::thread::sleep(Duration::from_millis(500));
            let rows = cdp.eval_json(NEW_CHAT_ROWS_JS)?;
            let hit: Vec<&Value> =
                rows.as_array().map(|a| a.iter().filter(|r| name_has_phone(r["name"].as_str().unwrap_or(""), intl)).collect()).unwrap_or_default();
            if let [r] = hit[..] {
                let name = r["name"].as_str().unwrap_or("").to_string();
                cdp.click(r["x"].as_f64().unwrap_or(0.0), r["y"].as_f64().unwrap_or(0.0))?;
                if wait_open(cdp, &name, 8)? {
                    opened = Some(name);
                }
                break;
            }
        }
    }
    Ok(opened)
}

/// Mở hội thoại với một số: người đã có trong danh bạ thì mở ngay trong trang; không được mới dùng đường dẫn tải lại
/// trang. Tải lại trang cho từng khách làm WhatsApp phải kết nối lại liên tục.
pub fn open_phone(cdp: &mut Cdp, intl: &str) -> Result<PhoneOpen, String> {
    let why = match open_phone_in_page(cdp, intl) {
        Ok(Some(name)) => return Ok(PhoneOpen::Open(name)),
        Ok(None) => "không thấy trong danh bạ".to_string(),
        Err(e) => e,
    };
    log(&format!("WhatsApp: không mở được +{intl} trong trang ({why}), dùng đường dẫn (tải lại trang)"));
    open_phone_link(cdp, intl)
}

/// Mở hội thoại với một số bất kỳ (kể cả chưa từng nhắn) bằng đường dẫn chính thức "Click to chat" của WhatsApp:
/// web.whatsapp.com/send?phone=<số quốc tế>. Trang WhatsApp Web tải lại rồi tự mở hội thoại với số đó.
/// `intl`: chỉ gồm chữ số, có mã nước (vd 84901234567).
fn open_phone_link(cdp: &mut Cdp, intl: &str) -> Result<PhoneOpen, String> {
    let _ = cdp.eval_json("(() => { window.__mlcNav = 1; return '{}'; })()");
    cdp.navigate(&format!("https://web.whatsapp.com/send?phone={intl}"))?;
    std::thread::sleep(Duration::from_secs(3));
    let start = Instant::now();
    let mut last = String::from("trang chưa tải");
    while start.elapsed() < Duration::from_secs(60) {
        // trang đang tải lại: lệnh đọc có thể lỗi vì trang cũ vừa bị thay -> thử lại
        let v = match cdp.eval_json(PHONE_OPEN_JS) {
            Ok(v) => v,
            Err(e) => {
                last = e;
                std::thread::sleep(Duration::from_millis(1000));
                continue;
            }
        };
        match v["state"].as_str().unwrap_or("") {
            "open" => {
                let name = v["name"].as_str().unwrap_or("").to_string();
                // tên là số điện thoại thì phải đúng số cần mở (tên trong danh bạ thì không so được)
                let digits: String = name.chars().filter(|c| c.is_ascii_digit()).collect();
                let looks_phone = name.chars().all(|c| c.is_ascii_digit() || " +-().".contains(c));
                if looks_phone && digits.len() >= 8 && digits != intl {
                    return Ok(PhoneOpen::Timeout(format!("WhatsApp mở hội thoại khác (\"{name}\")")));
                }
                std::thread::sleep(Duration::from_millis(1500));
                return Ok(PhoneOpen::Open(name));
            }
            "invalid" => {
                let text = v["text"].as_str().unwrap_or("").to_string();
                let (x, y) = (v["x"].as_f64().unwrap_or(0.0), v["y"].as_f64().unwrap_or(0.0));
                if x > 0.0 && y > 0.0 {
                    let _ = cdp.click(x, y);
                } else {
                    let _ = press_escape(cdp);
                }
                return Ok(PhoneOpen::Invalid(text));
            }
            "loading" => last = "WhatsApp chưa tải xong (hoặc chưa đăng nhập)".into(),
            "old" => last = "trang chưa tải lại".into(),
            _ => last = "chưa mở được hội thoại".into(),
        }
        std::thread::sleep(Duration::from_millis(1000));
    }
    Ok(PhoneOpen::Timeout(last))
}

/// Nút "Đoạn chat mới" / "New chat" (cột trái).
const NEW_CHAT_BTN_JS: &str = wa_js!(
    r#"
  const b = [...document.querySelectorAll('button[aria-label], [role="button"][aria-label]')]
    .find(e => vis(e) && /^(Đoạn chat mới|New chat)$/i.test(e.getAttribute('aria-label')) && !e.disabled && e.getAttribute('aria-disabled') !== 'true');
  if (!b) return JSON.stringify({ ok: false, why: 'không thấy nút Đoạn chat mới' });
  const p = center(b);
  return JSON.stringify({ ok: true, x: p.x, y: p.y });
"#
);

/// Mục "Người liên hệ mới" / "New contact" trong bảng Đoạn chat mới.
const NEW_CONTACT_ITEM_JS: &str = wa_js!(
    r#"
  const b = [...document.querySelectorAll('[role="button"][aria-label], button[aria-label]')]
    .find(e => vis(e) && /^(Người liên hệ mới|New contact)$/i.test(e.getAttribute('aria-label')));
  if (!b) return JSON.stringify({ ok: false });
  const p = center(b);
  return JSON.stringify({ ok: true, x: p.x, y: p.y });
"#
);

/// Biểu mẫu "Người liên hệ mới": toạ độ các ô, quốc gia đang chọn, câu WhatsApp báo về số vừa nhập, nút Lưu.
const CONTACT_FORM_JS: &str = wa_js!(
    r#"
  const pos = (e) => e && vis(e) ? center(e) : null;
  const first = [...document.querySelectorAll('[contenteditable="true"][aria-label]')].find(e => vis(e) && /^(Tên|First name)$/i.test(e.getAttribute('aria-label')));
  if (!first) return JSON.stringify({ open: false });
  const phone = [...document.querySelectorAll('input[aria-label]')].find(e => vis(e) && /^(Số điện thoại|Phone number|Phone)$/i.test(e.getAttribute('aria-label')));
  const addPhone = [...document.querySelectorAll('button, [role="button"]')].find(e => vis(e) && /(Thêm số điện thoại|Add phone number)$/i.test(t(e)));
  const country = ([...document.querySelectorAll('[aria-label]')].map(e => e.getAttribute('aria-label')).find(a => /^(Quốc gia|Country):/i.test(a)) || '');
  const save = [...document.querySelectorAll('[aria-label]')].find(e => vis(e) && /^(Lưu người liên hệ|Save contact)$/i.test(e.getAttribute('aria-label')));
  const back = [...document.querySelectorAll('button[aria-label], [role="button"][aria-label]')].find(e => vis(e) && /^(Quay lại|Back)$/i.test(e.getAttribute('aria-label')));
  let box = first;
  for (let k = 0; k < 8 && box && !/(Số điện thoại|Phone)/i.test(box.innerText || ''); k++) box = box.parentElement;
  const text = clean((box ? box.innerText : '') || '');
  return JSON.stringify({ open: true, first: pos(first), firstVal: clean(first.innerText || ''), phone: pos(phone), phoneVal: phone ? phone.value : '', addPhone: pos(addPhone),
                          country, save: pos(save), back: pos(back), text: text.slice(0, 400) });
"#
);

/// Đưa con trỏ vào ô "Tên" (ARG = "first") hoặc ô "Số điện thoại" (ARG = "phone") của biểu mẫu bằng focus() — không
/// bấm chuột: lúc cửa sổ Minhland Chat thu nhỏ, Chrome vẽ chậm, cú bấm theo toạ độ có thể rơi nhầm sang ô khác.
const FOCUS_FIELD_FN: &str = wa_fn!(
    r#"
  const el = ARG === 'first'
    ? [...document.querySelectorAll('[contenteditable="true"][aria-label]')].find(e => vis(e) && /^(Tên|First name)$/i.test(e.getAttribute('aria-label')))
    : [...document.querySelectorAll('input[aria-label]')].find(e => vis(e) && /^(Số điện thoại|Phone number|Phone)$/i.test(e.getAttribute('aria-label')));
  if (!el) return JSON.stringify({ ok: false });
  el.focus();
  await sleep(150);
  return JSON.stringify({ ok: document.activeElement === el || el.contains(document.activeElement) });
"#
);

/// Gõ `text` vào ô `field` của biểu mẫu người liên hệ (focus bằng JS, xóa chữ cũ, gõ bằng bàn phím thật).
fn fill_field(cdp: &mut Cdp, field: &str, text: &str) -> Result<bool, String> {
    if cdp.eval_json(&call(FOCUS_FIELD_FN, &field))?["ok"] != json!(true) {
        return Ok(false);
    }
    cdp.clear_focused()?;
    std::thread::sleep(Duration::from_millis(150));
    cdp.insert_text(text)?;
    std::thread::sleep(Duration::from_millis(300));
    Ok(true)
}

/// Nút "Thêm số điện thoại" / "Add phone number" trong biểu mẫu người liên hệ mới.
const ADD_PHONE_BTN_JS: &str = wa_js!(
    r#"
  const b = [...document.querySelectorAll('button, [role="button"]')].find(e => vis(e) && /(Thêm số điện thoại|Add phone number)$/i.test(t(e)));
  if (!b) return JSON.stringify({ ok: false });
  const p = center(b);
  return JSON.stringify({ ok: true, x: p.x, y: p.y });
"#
);

/// Nút "Lưu người liên hệ" / "Save contact".
const SAVE_BTN_JS: &str = wa_js!(
    r#"
  const b = [...document.querySelectorAll('[aria-label]')].find(e => vis(e) && /^(Lưu người liên hệ|Save contact)$/i.test(e.getAttribute('aria-label')));
  if (!b) return JSON.stringify({ ok: false });
  const p = center(b);
  return JSON.stringify({ ok: true, x: p.x, y: p.y });
"#
);

/// Kết quả lưu người nhận vào danh bạ WhatsApp.
pub enum ContactSave {
    /// đã lưu (WhatsApp xác nhận số đang dùng WhatsApp)
    Saved,
    /// số đã có trong danh bạ WhatsApp (không lưu trùng)
    Exists,
    /// WhatsApp báo số này chưa dùng WhatsApp (không lưu)
    NotOnWhatsApp,
    /// không lưu được (giao diện khác, quốc gia mặc định không phải +84…): bỏ qua bước lưu, vẫn nhắn tin
    Failed(String),
}

fn at(v: &Value, k: &str) -> Option<(f64, f64)> {
    let p = &v[k];
    (p.is_object()).then(|| (p["x"].as_f64().unwrap_or(0.0), p["y"].as_f64().unwrap_or(0.0)))
}

/// Đóng biểu mẫu người liên hệ (nút Quay lại; WhatsApp hỏi bỏ thay đổi thì chọn "Bỏ").
fn close_contact_form(cdp: &mut Cdp) {
    for _ in 0..3 {
        let Ok(f) = cdp.eval_json(CONTACT_FORM_JS) else { return };
        if f["open"] != json!(true) {
            break;
        }
        match at(&f, "back") {
            Some((x, y)) => {
                let _ = cdp.click(x, y);
            }
            None => {
                let _ = press_escape(cdp);
            }
        }
        std::thread::sleep(Duration::from_millis(600));
        if let Ok(v) = cdp.eval_json(DISCARD_BTN_JS) {
            if v["ok"] == json!(true) {
                let _ = cdp.click(v["x"].as_f64().unwrap_or(0.0), v["y"].as_f64().unwrap_or(0.0));
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
    // bảng "Đoạn chat mới" còn mở thì bấm Quay lại để về danh sách chat
    for _ in 0..2 {
        match cdp.eval_json(NEW_CONTACT_ITEM_JS) {
            Ok(v) if v["ok"] == json!(true) => {}
            _ => return,
        }
        match cdp.eval_json(SIDE_BACK_JS) {
            Ok(b) if b["ok"] == json!(true) => {
                let _ = cdp.click(b["x"].as_f64().unwrap_or(0.0), b["y"].as_f64().unwrap_or(0.0));
            }
            _ => {
                let _ = press_escape(cdp);
            }
        }
        std::thread::sleep(Duration::from_millis(600));
    }
}

/// Nút "Quay lại" / "Back" của bảng đang mở ở cột trái.
const SIDE_BACK_JS: &str = wa_js!(
    r#"
  const b = [...document.querySelectorAll('button[aria-label], [role="button"][aria-label]')]
    .find(e => vis(e) && /^(Quay lại|Back)$/i.test(e.getAttribute('aria-label')) && e.getBoundingClientRect().x < (main ? main.getBoundingClientRect().x : 600));
  if (!b) return JSON.stringify({ ok: false });
  const p = center(b);
  return JSON.stringify({ ok: true, x: p.x, y: p.y });
"#
);

/// Ô "Quốc gia" của biểu mẫu người liên hệ (nhãn "Quốc gia: United Kingdom +44"); danh sách quốc gia đang mở không.
const COUNTRY_FIELD_JS: &str = wa_js!(
    r#"
  const el = [...document.querySelectorAll('[aria-label]')].find(e => vis(e) && /^(Quốc gia|Country):/i.test(e.getAttribute('aria-label')));
  const list = !![...document.querySelectorAll('[role="listbox"]')].find(vis);
  if (!el) return JSON.stringify({ ok: false, list });
  return JSON.stringify({ ok: true, ...center(el), label: el.getAttribute('aria-label'), list });
"#
);

/// Đưa con trỏ vào ô tìm kiếm của danh sách quốc gia.
const COUNTRY_SEARCH_JS: &str = wa_js!(
    r#"
  const s = [...document.querySelectorAll('[data-testid="search-input"][contenteditable="true"]')].find(vis);
  if (!s) return JSON.stringify({ ok: false });
  s.focus();
  await sleep(100);
  return JSON.stringify({ ok: document.activeElement === s || s.contains(document.activeElement) });
"#
);

/// Các quốc gia đang hiện trong danh sách có mã đúng bằng ARG ("44" -> dòng kết thúc bằng " +44").
const COUNTRY_OPTIONS_FN: &str = wa_fn!(
    r#"
  const lb = [...document.querySelectorAll('[role="listbox"]')].find(vis);
  if (!lb) return JSON.stringify({ list: false, opts: [] });
  const opts = [...lb.querySelectorAll('[role="option"]')].filter(vis).map(e => ({ text: clean(e.innerText), ...center(e) }))
    .filter(o => o.text.endsWith(' +' + ARG));
  return JSON.stringify({ list: true, opts });
"#
);

/// Mã nước có thể của số quốc tế `intl` (chỉ chữ số): mã quốc gia dài 1–3 chữ số và không mã nào là đầu của mã khác,
/// nên chỉ cần thử lần lượt; mã nào có trong danh sách quốc gia của WhatsApp là đúng.
fn code_candidates(intl: &str) -> Vec<String> {
    match intl.chars().next() {
        Some('1') => vec!["1".into()],
        Some('7') => vec!["7".into()],
        _ => (2..=3).filter(|n| intl.len() > n + 4).map(|n| intl[..n].to_string()).collect(),
    }
}

/// Từ khóa gõ vào ô tìm quốc gia cho mã `code`. Gõ "1" / "7" ra quá nhiều nước (danh sách chỉ hiện ~17 dòng) nên tìm
/// theo tên bản địa (dòng nào cũng có tên bản địa, giao diện tiếng Việt hay tiếng Anh đều tìm được).
fn country_queries(code: &str) -> Vec<String> {
    match code {
        "1" => vec!["United States".into(), "Canada".into()],
        "7" => vec!["Россия".into(), "Қазақстан".into()],
        c => vec![c.to_string()],
    }
}

/// Nước chính của các mã dùng chung (thử trước): +44 Anh trước Jersey / Guernsey, +61 Úc trước đảo Christmas…
const COUNTRY_PREFER: [&str; 8] = ["United States", "United Kingdom", "Россия", "Australia", "Italia", "Norge", "Suomi", "Maroc"];

/// Mở danh sách quốc gia của biểu mẫu và chọn nước thứ `nth` khớp mã của `intl` (nước chính trước). Ok(Some(mã)) = đã
/// chọn; Ok(None) = không còn nước nào (đã đóng danh sách).
fn select_country(cdp: &mut Cdp, intl: &str, nth: usize) -> Result<Option<String>, String> {
    let Some((x, y)) = stable_pos(cdp, COUNTRY_FIELD_JS, 10)? else { return Ok(None) };
    cdp.click(x, y)?;
    let mut open = false;
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(250));
        if cdp.eval_json(COUNTRY_FIELD_JS)?["list"] == json!(true) {
            open = true;
            break;
        }
    }
    if !open {
        return Ok(None);
    }
    let search = |cdp: &mut Cdp, q: &str, code: &str| -> Result<Vec<(String, f64, f64)>, String> {
        if cdp.eval_json(COUNTRY_SEARCH_JS)?["ok"] != json!(true) {
            return Ok(vec![]);
        }
        cdp.clear_focused()?;
        cdp.insert_text(q)?;
        std::thread::sleep(Duration::from_millis(700));
        let v = cdp.eval_json(&call(COUNTRY_OPTIONS_FN, &code))?;
        Ok(v["opts"]
            .as_array()
            .map(|a| a.iter().map(|o| (o["text"].as_str().unwrap_or("").to_string(), o["x"].as_f64().unwrap_or(0.0), o["y"].as_f64().unwrap_or(0.0))).collect())
            .unwrap_or_default())
    };
    // (từ khóa, dòng quốc gia) của mã đầu tiên tìm thấy
    let mut found: Vec<(String, String)> = vec![];
    let mut code = String::new();
    for c in code_candidates(intl) {
        for q in country_queries(&c) {
            for (text, _, _) in search(cdp, &q, &c)? {
                if !found.iter().any(|(_, t)| *t == text) {
                    found.push((q.clone(), text));
                }
            }
        }
        if !found.is_empty() {
            code = c;
            break;
        }
    }
    found.sort_by_key(|(_, t)| !COUNTRY_PREFER.iter().any(|p| t.contains(p)));
    let Some((q, text)) = found.get(nth).cloned() else {
        let _ = press_escape(cdp);
        std::thread::sleep(Duration::from_millis(300));
        return Ok(None);
    };
    // tìm lại đúng từ khóa của nước cần chọn rồi bấm vào dòng đó
    let Some((_, x, y)) = search(cdp, &q, &code)?.into_iter().find(|(t, _, _)| *t == text) else {
        let _ = press_escape(cdp);
        return Ok(None);
    };
    cdp.click(x, y)?;
    for _ in 0..8 {
        std::thread::sleep(Duration::from_millis(250));
        let v = cdp.eval_json(COUNTRY_FIELD_JS)?;
        if v["list"] != json!(true) && v["label"].as_str().unwrap_or("").ends_with(&format!("+{code}")) {
            return Ok(Some(code));
        }
    }
    Ok(None)
}

/// Câu WhatsApp báo số không đúng với quốc gia đang chọn.
fn says_invalid_for_country(text: &str) -> bool {
    let l = text.to_lowercase();
    l.contains("hợp lệ cho quốc gia") || l.contains("valid phone number")
}

/// Lưu số `intl` (84…, 44…, 1…) vào danh bạ WhatsApp với tên `name` qua "Đoạn chat mới" → "Người liên hệ mới" (bấm / gõ
/// bằng chuột, bàn phím thật). Khi nhập số, WhatsApp tự báo số có dùng WhatsApp không — dùng luôn để bỏ qua số
/// không có WhatsApp mà không phải tải lại trang. Không bật "Đồng bộ với điện thoại".
pub fn save_contact(cdp: &mut Cdp, name: &str, intl: &str) -> Result<ContactSave, String> {
    let r = save_contact_inner(cdp, name, intl);
    close_contact_form(cdp);
    r
}

fn save_contact_inner(cdp: &mut Cdp, name: &str, intl: &str) -> Result<ContactSave, String> {
    if intl.len() < 8 {
        return Ok(ContactSave::Failed(format!("số quá ngắn: +{intl}")));
    }
    // bảng "Đoạn chat mới" đang mở sẵn thì dùng luôn
    if cdp.eval_json(NEW_CONTACT_ITEM_JS)?["ok"] != json!(true) {
        let b = cdp.eval_json(NEW_CHAT_BTN_JS)?;
        if b["ok"] != json!(true) {
            return Ok(ContactSave::Failed(b["why"].as_str().unwrap_or("không thấy nút Đoạn chat mới").into()));
        }
        cdp.click(b["x"].as_f64().unwrap_or(0.0), b["y"].as_f64().unwrap_or(0.0))?;
    }
    // bảng "Đoạn chat mới" trượt ra: chờ mục đứng yên rồi mới bấm, biểu mẫu chưa mở thì bấm lại
    let mut f = json!({ "open": false });
    for _ in 0..3 {
        let Some((x, y)) = stable_pos(cdp, NEW_CONTACT_ITEM_JS, 12)? else { break };
        cdp.click(x, y)?;
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(250));
            f = cdp.eval_json(CONTACT_FORM_JS)?;
            if f["open"] == json!(true) {
                break;
            }
        }
        if f["open"] == json!(true) {
            break;
        }
    }
    if f["open"] != json!(true) {
        return Ok(ContactSave::Failed("không mở được biểu mẫu người liên hệ mới".into()));
    }
    // ô số điện thoại chưa có: bấm "Thêm số điện thoại" (chờ nút đứng yên, chưa ra ô thì bấm lại)
    for _ in 0..3 {
        if !f["phone"].is_null() {
            break;
        }
        let Some((x, y)) = stable_pos(cdp, ADD_PHONE_BTN_JS, 10)? else { break };
        cdp.click(x, y)?;
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(250));
            f = cdp.eval_json(CONTACT_FORM_JS)?;
            if !f["phone"].is_null() {
                break;
            }
        }
    }
    if f["first"].is_null() || f["phone"].is_null() {
        return Ok(ContactSave::Failed("biểu mẫu người liên hệ thiếu ô tên / số điện thoại".into()));
    }
    if !fill_field(cdp, "first", name)? {
        return Ok(ContactSave::Failed("không đặt được con trỏ vào ô Tên".into()));
    }
    // quốc gia: số Việt Nam mà biểu mẫu đang để +84 thì giữ; số khác thì chọn nước theo mã (số không đúng với nước đó
    // thì thử nước kế tiếp cùng mã, ví dụ +1 Hoa Kỳ rồi Canada)
    let vn_ready = intl.starts_with("84") && f["country"].as_str().unwrap_or("").ends_with("+84");
    let mut national = String::new();
    for nth in 0..4 {
        let code = if vn_ready && nth == 0 {
            "84".to_string()
        } else {
            match select_country(cdp, intl, nth)? {
                Some(c) => c,
                None if nth == 0 => return Ok(ContactSave::Failed(format!("không chọn được quốc gia cho số +{intl}"))),
                None => return Ok(ContactSave::Failed(format!("WhatsApp báo số +{intl} không hợp lệ với các quốc gia cùng mã"))),
            }
        };
        national = intl[code.len()..].to_string();
        if !fill_field(cdp, "phone", &national)? {
            return Ok(ContactSave::Failed("không đặt được con trỏ vào ô Số điện thoại".into()));
        }
        std::thread::sleep(Duration::from_millis(800));
        if !says_invalid_for_country(cdp.eval_json(CONTACT_FORM_JS)?["text"].as_str().unwrap_or("")) {
            break;
        }
        log(&format!("WhatsApp: số +{intl} không hợp lệ với quốc gia đang chọn — thử quốc gia khác cùng mã"));
    }
    let national = national.as_str();
    let f = cdp.eval_json(CONTACT_FORM_JS)?;
    if f["firstVal"].as_str().unwrap_or("").trim() != name.trim() {
        return Ok(ContactSave::Failed(format!("ô Tên nhận sai chữ (\"{}\")", f["firstVal"].as_str().unwrap_or(""))));
    }
    // WhatsApp tra số (vài giây): "đang sử dụng WhatsApp" -> lưu; "chưa sử dụng WhatsApp" -> không có WhatsApp
    let mut last = String::new();
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(400));
        let f = cdp.eval_json(CONTACT_FORM_JS)?;
        let text = f["text"].as_str().unwrap_or("").to_string();
        let digits: String = f["phoneVal"].as_str().unwrap_or("").chars().filter(|c| c.is_ascii_digit()).collect();
        if digits != national {
            return Ok(ContactSave::Failed(format!("ô số điện thoại nhận sai số ({digits})")));
        }
        if says_not_on_whatsapp(&text) {
            return Ok(ContactSave::NotOnWhatsApp);
        }
        if says_in_contacts(&text) {
            return Ok(ContactSave::Exists);
        }
        if says_on_whatsapp(&text) {
            if at(&f, "save").is_none() {
                return Ok(ContactSave::Failed("không thấy nút Lưu người liên hệ".into()));
            }
            // bấm Lưu (chờ nút đứng yên); biểu mẫu chưa đóng thì bấm lại
            for _ in 0..3 {
                let Some((x, y)) = stable_pos(cdp, SAVE_BTN_JS, 10)? else { break };
                cdp.click(x, y)?;
                for _ in 0..12 {
                    std::thread::sleep(Duration::from_millis(300));
                    if cdp.eval_json(CONTACT_FORM_JS)?["open"] != json!(true) {
                        return Ok(ContactSave::Saved);
                    }
                }
            }
            return Ok(ContactSave::Failed("đã bấm Lưu nhưng biểu mẫu chưa đóng".into()));
        }
        last = text;
    }
    Ok(ContactSave::Failed(format!("WhatsApp chưa báo số có dùng WhatsApp không ({})", last.chars().take(120).collect::<String>())))
}

/// Câu WhatsApp báo số chưa dùng WhatsApp.
fn says_not_on_whatsapp(text: &str) -> bool {
    let l = text.to_lowercase();
    l.contains("chưa sử dụng whatsapp") || l.contains("không sử dụng whatsapp") || l.contains("not on whatsapp") || l.contains("isn't on whatsapp") || l.contains("is not on whatsapp")
}

/// Câu WhatsApp báo số đã có trong danh bạ.
fn says_in_contacts(text: &str) -> bool {
    let l = text.to_lowercase();
    l.contains("đã có trong danh bạ") || l.contains("already in your contacts") || l.contains("already a contact")
}

/// Câu WhatsApp báo số đang dùng WhatsApp.
fn says_on_whatsapp(text: &str) -> bool {
    let l = text.to_lowercase();
    l.contains("đang sử dụng whatsapp") || l.contains("is on whatsapp") || l.contains("uses whatsapp")
}

/// Chờ phần tử do `js` tìm (trả về { ok, x, y }) hiện ra và ĐỨNG YÊN (hai lần đọc cách 200 ms cùng toạ độ) —
/// bảng / menu của WhatsApp trượt vào, bấm lúc đang trượt thì trượt khỏi chỗ. None = không thấy sau `tries` lần.
fn stable_pos(cdp: &mut Cdp, js: &str, tries: u32) -> Result<Option<(f64, f64)>, String> {
    let mut prev: Option<(f64, f64)> = None;
    for _ in 0..tries {
        std::thread::sleep(Duration::from_millis(200));
        let v = cdp.eval_json(js)?;
        if v["ok"] != json!(true) {
            prev = None;
            continue;
        }
        let p = (v["x"].as_f64().unwrap_or(0.0), v["y"].as_f64().unwrap_or(0.0));
        if prev.map_or(false, |q: (f64, f64)| (q.0 - p.0).abs() < 1.0 && (q.1 - p.1).abs() < 1.0) {
            std::thread::sleep(Duration::from_millis(150));
            return Ok(Some(p));
        }
        prev = Some(p);
    }
    Ok(None)
}

/// Số trong Danh sách SĐT (dạng 0901234567) -> dạng quốc tế cho WhatsApp (84901234567).
pub fn intl_phone(phone: &str) -> String {
    let d: String = phone.chars().filter(|c| c.is_ascii_digit()).collect();
    match d.strip_prefix('0') {
        Some(rest) => format!("84{rest}"),
        None => d,
    }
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

/// Trạng thái đăng nhập của trang WhatsApp.
pub enum Login {
    /// trang đang tải, chưa biết
    Loading,
    /// màn hình mã QR
    Out,
    /// đã đăng nhập; kèm dấu của phiên (SHA-256, rỗng nếu không đọc được)
    In(String),
}

/// Lần đọc gần nhất tài khoản đang ở màn hình mã QR?
pub fn at_login(acc: &str) -> bool {
    LAST.lock().ok().and_then(|g| g.as_ref().and_then(|m| m.get(acc).map(|s| s == "qr"))).unwrap_or(false)
}

/// Trang đang ở màn hình mã QR / đăng nhập?
pub fn shows_qr(cdp: &mut Cdp) -> Result<bool, String> {
    Ok(cdp.eval_json(STATE_JS)?["qr"] == json!(true))
}

/// Trang WhatsApp đã đăng nhập và sẵn sàng cho trợ lý AI chưa (ghi nhật ký khi đổi trạng thái).
pub fn login(cdp: &mut Cdp, t: &Target) -> Result<Login, String> {
    let v = cdp.eval_json(STATE_JS)?;
    if v["logged"] != json!(true) {
        if v["qr"] != json!(true) {
            return Ok(Login::Loading);
        }
        let was_ok = LAST.lock().unwrap().as_ref().and_then(|m| m.get(&t.id)).map_or(false, |s| s == "ok");
        if was_ok {
            let text = v["text"].as_str().unwrap_or("");
            note(t, "qr", &format!("BỊ ĐĂNG XUẤT khi đang chạy — quét lại mã QR. Trang ghi: {text}"));
        } else {
            note(t, "qr", "chưa đăng nhập — quét mã QR bằng WhatsApp trên điện thoại (Thiết bị đã liên kết)");
        }
        return Ok(Login::Out);
    }
    note(t, "ok", "đã đăng nhập");
    let (wid, reg) = (v["wid"].as_str().unwrap_or(""), v["reg"].as_str().unwrap_or(""));
    Ok(Login::In(session_mark(wid, reg)))
}

/// Dấu của phiên đăng nhập (không lưu số điện thoại ra đĩa). Thiếu một trong hai mã thì không kết luận gì.
fn session_mark(wid: &str, reg: &str) -> String {
    if wid.is_empty() || reg.is_empty() {
        return String::new();
    }
    crate::https::sha256(format!("{wid}|{reg}").as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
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
    /// Dò giao diện biểu mẫu "Người liên hệ mới" (KHÔNG lưu, KHÔNG gửi): MLC_STEP = open | eval | close.
    /// `$env:MLC_PORT="…"; $env:MLC_STEP="eval"; $env:MLC_JS="file.js"; cargo test live_wa_probe -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_wa_probe() {
        use super::*;
        let port: u16 = std::env::var("MLC_PORT").unwrap().parse().unwrap();
        let mut cdp = Cdp::connect(port).unwrap();
        match std::env::var("MLC_STEP").unwrap_or_default().as_str() {
            "open" => {
                if cdp.eval_json(NEW_CONTACT_ITEM_JS).unwrap()["ok"] != json!(true) {
                    let b = cdp.eval_json(NEW_CHAT_BTN_JS).unwrap();
                    cdp.click(b["x"].as_f64().unwrap(), b["y"].as_f64().unwrap()).unwrap();
                }
                let (x, y) = stable_pos(&mut cdp, NEW_CONTACT_ITEM_JS, 15).unwrap().expect("không thấy mục Người liên hệ mới");
                cdp.click(x, y).unwrap();
                std::thread::sleep(Duration::from_millis(1500));
                let f = cdp.eval_json(CONTACT_FORM_JS).unwrap();
                if f["phone"].is_null() {
                    if let Some((x, y)) = stable_pos(&mut cdp, ADD_PHONE_BTN_JS, 10).unwrap() {
                        cdp.click(x, y).unwrap();
                        std::thread::sleep(Duration::from_millis(1000));
                    }
                }
                println!("{}", cdp.eval_json(CONTACT_FORM_JS).unwrap());
            }
            "eval" => {
                let body = std::fs::read_to_string(std::env::var("MLC_JS").unwrap()).unwrap();
                let js = format!("(async () => {{\n{}\n{body}\n}})()", include_str!("wa_pre.js"));
                println!("{}", cdp.eval_json(&js).unwrap());
            }
            "click" => {
                let x: f64 = std::env::var("MLC_X").unwrap().parse().unwrap();
                let y: f64 = std::env::var("MLC_Y").unwrap().parse().unwrap();
                cdp.click(x, y).unwrap();
            }
            "type" => cdp.insert_text(&std::env::var("MLC_TEXT").unwrap()).unwrap(),
            "clear" => cdp.clear_focused().unwrap(),
            // chọn quốc gia theo số MLC_INTL rồi nhập số (biểu mẫu phải đang mở), in phản hồi của WhatsApp — KHÔNG lưu
            "country" => {
                let intl = std::env::var("MLC_INTL").unwrap();
                for nth in 0..3 {
                    let code = select_country(&mut cdp, &intl, nth).unwrap();
                    println!("CHỌN (lần {nth}): {code:?} — {}", cdp.eval_json(COUNTRY_FIELD_JS).unwrap()["label"]);
                    let Some(code) = code else { break };
                    assert!(fill_field(&mut cdp, "phone", &intl[code.len()..]).unwrap());
                    std::thread::sleep(Duration::from_millis(2500));
                    let text = cdp.eval_json(CONTACT_FORM_JS).unwrap()["text"].as_str().unwrap_or("").to_string();
                    println!("PHẢN HỒI: {text}");
                    if !says_invalid_for_country(&text) {
                        break;
                    }
                }
            }
            _ => close_contact_form(&mut cdp),
        }
    }

    #[test]
    fn contact_name_matches_phone() {
        let f = super::name_has_phone;
        assert!(f("Minhland thử 0385461891", "84385461891"));
        assert!(f("+84 385 461 891", "84385461891"));
        assert!(f("John 13106223663", "13106223663") && f("+46 70 428 37 11", "46704283711"));
        assert!(!f("Anh Hùng", "84385461891") && !f("Lan 0385461892", "84385461891") && !f("", "84385461891"));
    }

    #[test]
    fn intl() {
        assert_eq!(super::intl_phone("0901234567"), "84901234567");
        assert_eq!(super::intl_phone("0391110003"), "84391110003");
    }

    /// GỬI THẬT ảnh theo đúng đường của chiến dịch (mở theo số -> gửi ảnh). Nên dùng số của CHÍNH tài khoản (chat
    /// "nhắn cho chính mình"): `$env:MLC_PORT="…"; $env:MLC_PHONE="…"; $env:MLC_IMG="…png"; cargo test live_wa_send_image -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_wa_send_image() {
        let port: u16 = std::env::var("MLC_PORT").unwrap().parse().unwrap();
        let phone = std::env::var("MLC_PHONE").unwrap();
        let img = std::env::var("MLC_IMG").unwrap();
        let mut c = crate::cdp::Cdp::connect(port).unwrap();
        let name = match super::open_phone(&mut c, &super::intl_phone(&phone)).unwrap() {
            super::PhoneOpen::Open(n) => n,
            super::PhoneOpen::Invalid(w) => panic!("không dùng WhatsApp: {w}"),
            super::PhoneOpen::Timeout(w) => panic!("hết giờ: {w}"),
        };
        println!("ĐÃ MỞ: {name}");
        println!("GỬI ẢNH: {:?}", super::send_files(&mut c, "test", &name, &[img]));
    }

    /// Lưu THẬT một số vào danh bạ WhatsApp (số chưa dùng WhatsApp thì không lưu):
    /// `$env:MLC_PORT="…"; $env:MLC_PHONE="09…"; $env:MLC_NAME="Tên 09…"; cargo test live_wa_save_contact -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_wa_save_contact() {
        let port: u16 = std::env::var("MLC_PORT").unwrap().parse().unwrap();
        let phone = std::env::var("MLC_PHONE").unwrap();
        let name = std::env::var("MLC_NAME").unwrap();
        let mut c = crate::cdp::Cdp::connect(port).unwrap();
        let t0 = std::time::Instant::now();
        let r = super::save_contact(&mut c, &name, &super::intl_phone(&phone)).unwrap();
        let form_left = c.eval_json(super::CONTACT_FORM_JS).unwrap()["open"] == serde_json::json!(true);
        match r {
            super::ContactSave::Saved => println!("ĐÃ LƯU ({} ms)", t0.elapsed().as_millis()),
            super::ContactSave::Exists => println!("ĐÃ CÓ TRONG DANH BẠ ({} ms)", t0.elapsed().as_millis()),
            super::ContactSave::NotOnWhatsApp => println!("CHƯA DÙNG WHATSAPP ({} ms)", t0.elapsed().as_millis()),
            super::ContactSave::Failed(e) => println!("LỖI: {e}"),
        }
        assert!(!form_left, "biểu mẫu người liên hệ còn mở");
    }

    /// Mở hội thoại theo số (CHỈ mở, không gửi gì): `$env:MLC_PORT="…"; $env:MLC_PHONE="0901234567"; cargo test live_wa_open_phone -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_wa_open_phone() {
        let port: u16 = std::env::var("MLC_PORT").unwrap().parse().unwrap();
        let phone = std::env::var("MLC_PHONE").unwrap();
        let mut c = crate::cdp::Cdp::connect(port).unwrap();
        // MLC_INPAGE=1: chỉ thử cách mở trong trang, không tải lại trang
        if std::env::var("MLC_INPAGE").is_ok() {
            println!("TRONG TRANG: {:?}", super::open_phone_in_page(&mut c, &super::intl_phone(&phone)));
            println!("CÒN BẢNG MỞ: {}", c.eval_json(super::SIDE_BACK_JS).unwrap());
            return;
        }
        match super::open_phone(&mut c, &super::intl_phone(&phone)).unwrap() {
            super::PhoneOpen::Open(n) => println!("ĐÃ MỞ: {n}"),
            super::PhoneOpen::Invalid(w) => println!("KHÔNG DÙNG WHATSAPP: {w}"),
            super::PhoneOpen::Timeout(w) => println!("HẾT GIỜ: {w}"),
        }
    }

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

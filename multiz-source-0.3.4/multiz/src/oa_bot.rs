//! Trợ lý AI cho tài khoản Zalo OA — qua API chính thức (không điều khiển trang web).
//!
//! Mỗi vài giây đọc 10 tin gần nhất của OA (listrecentchat). Người dùng nào có tin mới nhất là của họ
//! (chưa ai trả lời), đã ngừng nhắn đủ lâu → đọc lịch sử hội thoại, soạn trả lời bằng cùng bộ máy với
//! tài khoản cá nhân (prompt, Database dự án, hồ sơ khách, Kho ảnh) rồi:
//!   - "Chỉ gợi ý": lưu bản nháp, báo cho bạn; gửi từ hộp thoại "Zalo OA API";
//!   - "Tự động": gửi tin tư vấn qua API.
//! Không gọi API nào khi AI của tài khoản đang Tắt.
//! Là mô-đun con của `bot` để dùng chung các hàm soạn tin.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::*;
use crate::oa::{self, Draft, OaMsg};

static TARGETS: Mutex<Vec<Target>> = Mutex::new(Vec::new());

/// Chỉ trả lời tin đến trong khoảng này (không trả lời tin cũ khi vừa mở ứng dụng).
const FRESH_MS: i64 = 30 * 60 * 1000;
const POLL_BUSY: Duration = Duration::from_secs(5);
const POLL_IDLE: Duration = Duration::from_secs(15);
const BACKOFF: Duration = Duration::from_secs(60);

pub fn set_targets(t: Vec<Target>) {
    if let Ok(mut s) = TARGETS.lock() {
        *s = t;
    }
}

#[derive(Default)]
struct Poll {
    next: Option<Instant>,
    last_activity: Option<Instant>,
    /// user_id -> (message_id tin cuối, lúc thấy) — debounce
    waiting: HashMap<String, (String, Instant)>,
    /// user_id -> lúc đã báo "AI đã đủ lượt"
    limited: HashMap<String, Instant>,
}

fn now_ms() -> i64 {
    oa::now_secs() * 1000
}

pub fn start(notify_hwnd: isize) {
    std::thread::spawn(move || {
        let mut states: HashMap<String, (AccState, Poll)> = HashMap::new();
        loop {
            std::thread::sleep(Duration::from_secs(1));
            // chờ thay bản mới: không bắt đầu lượt nào
            let Some(_step) = crate::bot::step_begin() else { continue };
            let targets = TARGETS.lock().map(|s| s.clone()).unwrap_or_default();
            states.retain(|id, _| targets.iter().any(|t| &t.id == id));
            crate::bot::OA_WAITING.store(states.values().map(|(_, p)| p.waiting.len()).sum(), std::sync::atomic::Ordering::SeqCst);
            if targets.is_empty() {
                continue;
            }
            let cfg = AiConfig::load();
            for t in &targets {
                let a = cfg.account(&t.id);
                if a.mode == Mode::Off || crate::power::is_off(&t.id) {
                    continue;
                }
                let (st, poll) = states.entry(t.id.clone()).or_default();
                if poll.next.map(|n| Instant::now() < n).unwrap_or(false) {
                    continue;
                }
                if !oa::is_connected(&t.id) {
                    poll.next = Some(Instant::now() + Duration::from_secs(10));
                    continue;
                }
                match step(t, &a, &cfg.connection, st, poll, notify_hwnd) {
                    Ok(()) => {
                        st.last_err.clear();
                        let busy = poll.last_activity.map(|x| x.elapsed() < Duration::from_secs(600)).unwrap_or(false)
                            || !poll.waiting.is_empty();
                        poll.next = Some(Instant::now() + if busy { POLL_BUSY } else { POLL_IDLE });
                    }
                    Err(e) => {
                        if e != st.last_err {
                            log(&format!("Zalo OA [{}]: {e}", t.name));
                            if e.contains("Kết nối") {
                                push_event(notify_hwnd, format!("{} · Zalo OA API", t.name), e.clone());
                            }
                            st.last_err = e;
                        }
                        poll.next = Some(Instant::now() + BACKOFF);
                    }
                }
            }
            crate::bot::OA_WAITING.store(states.values().map(|(_, p)| p.waiting.len()).sum(), std::sync::atomic::Ordering::SeqCst);
        }
    });
}

fn step(t: &Target, a: &AccountAi, conn: &Connection, st: &mut AccState, poll: &mut Poll, hwnd: isize) -> Result<(), String> {
    sync_paused(hwnd, &t.id, st);
    let now = now_local();
    if st.day != now.ymd {
        st.day = now.ymd;
        st.day_count = 0;
        st.img_count = 0;
    }
    let sched_ok = schedule_allows(a, &now);
    let away_possible = !in_work_hours(a, &now) && !a.away_message.trim().is_empty();
    if !sched_ok && !away_possible {
        poll.waiting.clear();
        return Ok(());
    }
    if !a.reply_private {
        return Ok(());
    }
    let recent = oa::recent_chats(&t.id, 0, 10).map_err(|e| e.to_string())?;
    // tin mới nhất của từng người (danh sách: mới nhất trước)
    let mut latest: Vec<&OaMsg> = vec![];
    for m in &recent {
        let uid = m.user_id();
        if !uid.is_empty() && !latest.iter().any(|x| x.user_id() == uid) {
            latest.push(m);
        }
    }
    if recent.iter().any(|m| m.from_user() && now_ms() - m.time < 10 * 60 * 1000) {
        poll.last_activity = Some(Instant::now());
    }
    let pending: Vec<&OaMsg> = latest
        .into_iter()
        .filter(|m| m.from_user() && now_ms() - m.time < FRESH_MS && st.handled.get(&m.user_id()) != Some(&m.message_id))
        .collect();
    poll.waiting.retain(|uid, _| pending.iter().any(|m| &m.user_id() == uid));

    for m in pending {
        let uid = m.user_id();
        let name = if m.user_name().trim().is_empty() { format!("Khách {}", &uid[uid.len().saturating_sub(4)..]) } else { m.user_name() };
        let c = Conv { id: format!("oa{uid}"), name: name.clone(), group: false, unread: 1, preview: m.text(), oa: false };
        if is_ai_off(a, &c.name) || is_paused(st, &c.name) {
            continue;
        }
        let preview = c.preview.to_lowercase();
        if !a.trigger_keywords.is_empty() && !a.trigger_keywords.iter().any(|k| preview.contains(&k.to_lowercase())) {
            continue;
        }
        if !limits_ok(a, st, &c.id, a.mode) {
            // báo một lần mỗi giờ / khách để bạn tự trả lời (không im lặng bỏ qua)
            if poll.limited.get(&uid).map(|x| x.elapsed() > Duration::from_secs(3600)).unwrap_or(true) {
                poll.limited.insert(uid.clone(), Instant::now());
                log(&format!("Zalo OA [{}]: \"{}\" đã chạm giới hạn số lượt AI trả lời, chờ bạn trả lời", t.name, c.name));
                push_event(
                    hwnd,
                    format!("{} · AI đã đủ lượt trả lời", t.name),
                    format!("{}: {}\nAI đã trả lời đủ số lượt cho phép (mỗi giờ / mỗi ngày). Bạn trả lời giúp nhé.", c.name, short(&c.preview, 80)),
                );
            }
            continue;
        }
        // debounce: khách nhắn thêm (tin cuối đổi) thì đếm lại
        let e = poll.waiting.entry(uid.clone()).or_insert_with(|| (m.message_id.clone(), Instant::now()));
        if e.0 != m.message_id {
            *e = (m.message_id.clone(), Instant::now());
        }
        let quiet_ms = (now_ms() - m.time).max(0) as u64;
        let need = (a.delay_secs as u64).max(MIN_QUIET_SECS);
        if e.1.elapsed().as_secs().max(quiet_ms / 1000) < need {
            continue;
        }
        poll.waiting.remove(&uid);
        st.handled.insert(uid.clone(), m.message_id.clone());
        // xử lý tối đa một hội thoại mỗi vòng
        return handle_oa(t, a, conn, st, &c, &uid, &m.message_id, &now, sched_ok, hwnd);
    }
    Ok(())
}

fn gender_of(d: &Value) -> Option<String> {
    let g = d["user_gender"].as_i64().or_else(|| d["user_gender"].as_str().and_then(|s| s.parse().ok()))?;
    match g {
        1 => Some("nam".into()),
        2 => Some("nữ".into()),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_oa(
    t: &Target,
    a: &AccountAi,
    conn: &Connection,
    st: &mut AccState,
    c: &Conv,
    uid: &str,
    last_id: &str,
    now: &Now,
    sched_ok: bool,
    hwnd: isize,
) -> Result<(), String> {
    let n = a.context_messages.clamp(1, 30) + 2;
    let hist = oa::history(&t.id, uid, n).map_err(|e| e.to_string())?;
    let msgs: Vec<Msg> = hist
        .iter()
        .map(|m| Msg { me: !m.from_user(), sender: String::new(), text: m.text(), frame: format!("message-frame_{}", m.time) })
        .collect();
    let Some(last) = msgs.last() else { return Ok(()) };
    if last.me {
        return Ok(()); // đã có người trả lời
    }
    if reasoning::asks_to_stop(&last.text) {
        record_outreach_opt_out(t, c, st, hwnd);
        oa::remove_draft(&t.id, uid);
        return Ok(());
    }

    let incoming: String = msgs.iter().rev().take_while(|m| !m.me).map(|m| m.text.to_lowercase()).collect::<Vec<_>>().join("\n");
    if let Some(k) = a.handoff_keywords.iter().find(|k| !k.trim().is_empty() && incoming.contains(&k.to_lowercase())) {
        pause(st, &t.id, &c.name, format!("Khách nhắn từ khóa \"{k}\""));
        log(&format!("Zalo OA [{}]: \"{}\" có từ khóa chuyển người thật — tạm dừng 12 giờ", t.name, c.name));
        push_event(hwnd, format!("{} · cần người thật trả lời", t.name), format!("{}: có từ khóa \"{k}\". AI tạm dừng ở hội thoại này 12 giờ.", c.name));
        return Ok(());
    }

    let mode = a.mode;
    let use_away = !in_work_hours(a, now)
        && !a.away_message.trim().is_empty()
        && st.away_sent.get(&c.id).map(|x| x.elapsed() > AWAY_EVERY).unwrap_or(true);
    if !use_away && !sched_ok {
        return Ok(());
    }
    let mut profile = memory::load(&t.id, &c.id);
    if profile.conversation.is_empty() {
        profile.conversation = c.name.clone();
    }
    if !profile.zalo_checked && !use_away {
        match oa::user_detail(&t.id, uid) {
            Ok(d) => {
                profile.gender = gender_of(&d);
                profile.zalo_checked = true;
                memory::save(&t.id, &c.id, &profile);
            }
            Err(e) => log(&format!("Zalo OA [{}]: không đọc được thông tin \"{}\": {e}", t.name, c.name)),
        }
    }
    let offer = if use_away { vec![] } else { image_offer(a, c, &msgs, &profile, st, mode) };
    let out = if use_away {
        BotOutput { reply_messages: vec![a.away_message.trim().to_string()], ..Default::default() }
    } else {
        log(&format!("Zalo OA [{}]: đang soạn trả lời cho \"{}\" ({})", t.name, c.name, conn.model));
        let started = Instant::now();
        let r = generate(conn, a, t, c, &msgs, &profile, &Task::Reply { nurturing: false }, &offer);
        if crate::power::is_off(&t.id) {
            return switched_off(t, c, st, hwnd);
        }
        let o = r?;
        log(&format!(
            "Zalo OA [{}]: soạn xong sau {} giây — {} tin{}, ý định: {}{}",
            t.name,
            started.elapsed().as_secs(),
            o.reply_messages.len(),
            if o.images.is_empty() { String::new() } else { format!(" + {} ảnh", o.images.len()) },
            if o.lead_intent.is_empty() { "?" } else { &o.lead_intent },
            if o.handoff_to_human { ", ĐỀ NGHỊ BÀN GIAO" } else { "" }
        ));
        o
    };
    if !use_away && out.parsed {
        memory::merge(&mut profile, &out.name, &out.needs, &out.budget, &out.timeline, &out.key_notes, &out.lead_intent);
        if out.handoff_to_human {
            profile.last_handoff_reason = out.handoff_reason.clone();
        }
        memory::save(&t.id, &c.id, &profile);
    }

    let who = callee(c, &profile);
    let replies: Vec<String> =
        polish(fit_replies(&out.reply_messages, a.max_chars, 4, &a.signature).iter().map(|r| fix_address(r, who)).collect(), &msgs);
    let hot = matches!(out.lead_intent.trim(), "quan tâm sâu" | "cần hỗ trợ gấp");
    // bật "gắn thẻ phân loại": khách quan tâm -> nhãn "KH quan tâm" trên OA (Zalo tự tạo nhãn nếu chưa có)
    if hot && a.classify_tags {
        match oa::tag_user(&t.id, uid, "KH quan tâm") {
            Ok(()) => log(&format!("Zalo OA [{}]: gắn nhãn \"KH quan tâm\" cho \"{}\"", t.name, c.name)),
            Err(e) => log(&format!("Zalo OA [{}]: chưa gắn được nhãn cho \"{}\": {e}", t.name, c.name)),
        }
    }
    let left_today = if a.images_per_day == 0 { u32::MAX } else { a.images_per_day.saturating_sub(st.img_count) };
    let mut picks = pick_images(&out.images, &offer, a.images_per_turn, left_today);
    // khách xin ảnh: gửi ảnh chỉ căn đúng mã căn vừa nêu
    if a.send_images && asks_image(&msgs) {
        let max = (a.images_per_turn.max(1).min(left_today) as usize).min(5);
        for id in code_images(&a.projects(), &replies, max) {
            if picks.len() < max && !picks.contains(&id) {
                picks.push(id);
            }
        }
    }

    if out.handoff_to_human {
        let reason = if out.handoff_reason.trim().is_empty() { "AI đề nghị chuyển cho bạn".to_string() } else { out.handoff_reason.trim().to_string() };
        pause(st, &t.id, &c.name, reason.clone());
        log(&format!("Zalo OA [{}]: \"{}\" cần người thật: {reason} — tạm dừng 12 giờ", t.name, c.name));
        push_event(
            hwnd,
            format!("{} · cần người thật trả lời", t.name),
            format!("{}: {reason}{}", c.name, if mode == Mode::Suggest && !replies.is_empty() { "\nAI đã soạn sẵn một câu để bạn tham khảo." } else { "" }),
        );
        if mode != Mode::Suggest || replies.is_empty() {
            return Ok(());
        }
    }
    if replies.is_empty() && picks.is_empty() {
        log(&format!("Zalo OA [{}]: AI trả về rỗng cho \"{}\"", t.name, c.name));
        return Ok(());
    }
    // trong lúc AI soạn: bạn có thể đã tắt AI, hoặc đã trả lời / khách nhắn thêm
    let fresh = AiConfig::load().account(&t.id);
    if fresh.mode == Mode::Off || crate::power::is_off(&t.id) || is_ai_off(&fresh, &c.name) {
        log(&format!("Zalo OA [{}]: \"{}\" vừa được tắt AI, bỏ câu trả lời", t.name, c.name));
        return Ok(());
    }
    let newest = oa::conversation(&t.id, uid, 0, 1).map_err(|e| e.to_string())?;
    if newest.first().map(|m| m.message_id.as_str() != last_id || !m.from_user()).unwrap_or(true) {
        log(&format!("Zalo OA [{}]: \"{}\" đã thay đổi trong lúc soạn, bỏ qua", t.name, c.name));
        st.handled.remove(uid); // xử lý lại theo tin mới nhất
        return Ok(());
    }

    match fresh.mode {
        Mode::Suggest => {
            // mỗi tin cách nhau một dòng trống (gửi thành từng tin riêng)
            let draft = replies.join("\n\n");
            oa::put_draft(Draft {
                acc: t.id.clone(),
                user_id: uid.to_string(),
                name: c.name.clone(),
                text: draft.clone(),
                images: picks.clone(),
                created: memory::now_str(),
            });
            log(&format!("Zalo OA [{}]: đã soạn sẵn trả lời cho \"{}\"", t.name, c.name));
            if !out.handoff_to_human {
                push_event(
                    hwnd,
                    format!("{} · AI đã soạn sẵn trả lời{}", t.name, if hot { " (khách quan tâm)" } else { "" }),
                    format!("{}: {}\nChuột phải tài khoản OA → \"Zalo OA API…\" để xem, sửa và gửi.", c.name, short(&draft, 120)),
                );
            }
        }
        Mode::Auto => {
            let (sent, img_sent, err) = send_all(&t.id, uid, &replies, &a.projects(), &picks);
            st.img_count += img_sent as u32;
            if img_sent > 0 {
                let mut p = memory::load(&t.id, &c.id);
                for id in &picks {
                    if !p.sent_images.contains(id) {
                        p.sent_images.push(id.clone());
                    }
                }
                memory::save(&t.id, &c.id, &p);
            }
            if let Some(e) = err {
                log(&format!("Zalo OA [{}]: gửi cho \"{}\" lỗi: {e}", t.name, c.name));
                push_event(hwnd, format!("{} · AI chưa gửi được (OA)", t.name), format!("{}: {e}", c.name));
            }
            if sent > 0 || img_sent > 0 {
                st.day_count += 1;
                st.sent.entry(c.id.clone()).or_default().push(Instant::now());
                if use_away {
                    st.away_sent.insert(c.id.clone(), Instant::now());
                }
                log(&format!(
                    "Zalo OA [{}]: đã tự trả lời \"{}\" ({sent} tin{}; {} lượt hôm nay)",
                    t.name,
                    c.name,
                    if img_sent > 0 { format!(" + {img_sent} ảnh") } else { String::new() },
                    st.day_count
                ));
                if hot {
                    push_event(hwnd, format!("{} · khách đang quan tâm", t.name), format!("{}: {} — AI đã trả lời, bạn nên theo dõi.", c.name, out.lead_intent));
                }
            }
        }
        Mode::Off => {}
    }
    Ok(())
}

/// Gửi lần lượt các tin rồi các ảnh. Trả về (số tin, số ảnh, lỗi đầu tiên nếu có).
fn send_all(acc: &str, uid: &str, texts: &[String], projects: &[String], images: &[String]) -> (usize, usize, Option<String>) {
    let mut sent = 0;
    for (i, m) in texts.iter().filter(|m| !m.trim().is_empty()).enumerate() {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(rnd(1500, 3500)));
        }
        match oa::send_text(acc, uid, m) {
            Ok(_) => sent += 1,
            Err(e) => return (sent, 0, Some(explain(&e))),
        }
    }
    let mut img = 0;
    if sent > 0 || texts.iter().all(|m| m.trim().is_empty()) {
        for id in images {
            let Some(file) = crate::images::file_any(projects, id).filter(|p| p.is_file()) else { continue };
            std::thread::sleep(Duration::from_millis(rnd(1000, 2500)));
            match oa::upload_image(acc, &file).and_then(|att| oa::send_image(acc, uid, &att)) {
                Ok(_) => img += 1,
                Err(e) => return (sent, img, Some(format!("gửi ảnh lỗi: {}", explain(&e)))),
            }
        }
    }
    (sent, img, None)
}

/// Lời giải thích dễ hiểu cho vài mã lỗi hay gặp khi gửi tin tư vấn.
fn explain(e: &oa::ApiErr) -> String {
    let hint = match e.code {
        -213 | -230 => " — khách chưa tương tác gần đây hoặc đã quá thời hạn gửi tin tư vấn",
        -223 | -224 | -32 => " — đã hết hạn mức gửi tin / gọi API",
        -232 => " — khách đã chặn OA",
        -233 | -201 => " — khách không còn quan tâm OA hoặc tham số không hợp lệ",
        -216 | -124 => " — mã truy cập hết hạn, hãy kết nối lại",
        _ => "",
    };
    format!("{e}{hint}")
}

/// Gửi bản nháp (từ hộp thoại). Trả về mô tả kết quả.
pub fn send_draft(d: &Draft) -> Result<String, String> {
    let a = AiConfig::load().account(&d.acc);
    let text = d.text.replace("\r\n", "\n");
    let lines: Vec<String> = text.split("\n\n").map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
    let (sent, img, err) = send_all(&d.acc, &d.user_id, &lines, &a.projects(), &d.images);
    if img > 0 {
        let cid = format!("oa{}", d.user_id);
        let mut p = memory::load(&d.acc, &cid);
        for id in &d.images {
            if !p.sent_images.contains(id) {
                p.sent_images.push(id.clone());
            }
        }
        memory::save(&d.acc, &cid, &p);
    }
    match err {
        Some(e) if sent == 0 && img == 0 => Err(e),
        Some(e) => Ok(format!("Đã gửi {sent} tin, {img} ảnh; phần còn lại lỗi: {e}")),
        None => {
            oa::remove_draft(&d.acc, &d.user_id);
            log(&format!("Zalo OA: đã gửi bản nháp cho \"{}\" ({sent} tin, {img} ảnh)", d.name));
            Ok(format!("Đã gửi {sent} tin{} cho {}.", if img > 0 { format!(", {img} ảnh") } else { String::new() }, d.name))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Soạn thử (không gửi) cho một hội thoại OA thật:
    /// `MLC_ACC=<id tài khoản OA> MLC_UID=<user_id> MLC_CUT=<bỏ n tin mới nhất> cargo test live_oa_reply -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_oa_reply() {
        let acc = std::env::var("MLC_ACC").expect("MLC_ACC");
        let uid = std::env::var("MLC_UID").expect("MLC_UID");
        let cut: usize = std::env::var("MLC_CUT").ok().and_then(|x| x.parse().ok()).unwrap_or(0);
        let cfg = AiConfig::load();
        let a = cfg.account(&acc);
        let mut hist = oa::history(&acc, &uid, 30).expect("history");
        hist.truncate(hist.len().saturating_sub(cut));
        let msgs: Vec<Msg> = hist
            .iter()
            .map(|m| Msg { me: !m.from_user(), sender: String::new(), text: m.text(), frame: format!("message-frame_{}", m.time) })
            .collect();
        let name = hist.iter().find(|m| m.from_user()).map(|m| m.user_name()).unwrap_or_default();
        let c = Conv { id: format!("oa{uid}"), name: name.clone(), group: false, unread: 1, preview: msgs.last().map(|m| m.text.clone()).unwrap_or_default(), oa: false };
        let t = Target { id: acc.clone(), name: "Zalo OA".into(), port: 0, active: false };
        let profile = memory::load(&acc, &c.id);
        for m in msgs.iter().rev().take(4).collect::<Vec<_>>().into_iter().rev() {
            println!("{} {}", if m.me { "  OA:" } else { "KHÁCH:" }, m.text);
        }
        let started = Instant::now();
        let out = generate(&cfg.connection, &a, &t, &c, &msgs, &profile, &Task::Reply { nurturing: false }, &[]).expect("generate");
        let who = callee(&c, &profile);
        let replies = polish(fit_replies(&out.reply_messages, a.max_chars, 4, &a.signature).iter().map(|r| fix_address(r, who)).collect(), &msgs);
        println!("--- {} giây, phân tích: {}", started.elapsed().as_secs(), out.analysis);
        for r in replies {
            println!(">>> {r}");
        }
    }
}

//! Chế độ "Chăm khách": bật cho từng hội thoại (khách cũ). AI chủ động nhắn hỏi thăm theo lịch,
//! khách trả lời thì AI tự trò chuyện tiếp như người thật.
//!
//! Lịch nhắn (theo cấu hình tài khoản trong "Trợ lý AI" → "Chăm khách"):
//!   - Vừa bật: nhắn lượt đầu sau ~1,5 phút (trong khung giờ chăm) — kịp tắt nếu bấm nhầm.
//!   - Khách chưa trả lời: nhắn lại sau `nurture_followups` ngày (mặc định 3 rồi 7); hết lượt thì tự dừng.
//!   - Khách có trả lời / bạn tự nhắn: đếm lại; hội thoại im `nurture_gap_days` ngày thì hỏi thăm tiếp.
//!
//! Trạng thái lưu ở %LOCALAPPDATA%\MinhlandChat\nurture.json (tách khỏi ai.json để hộp thoại cấu hình
//! không ghi đè trạng thái do luồng trợ lý cập nhật).

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::ai::AccountAi;
use crate::util::{data_root, log};

/// Lượt đầu gửi sau khi bật chừng này giây.
pub const FIRST_DELAY_SECS: u64 = 90;
const DAY: u64 = 86_400;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Chat {
    /// tên hội thoại trên Zalo
    pub name: String,
    /// id hội thoại (anim-data-id) — để tìm lại khi khách đã trôi khỏi danh sách
    pub conv_id: String,
    pub enabled_at: u64,
    /// tổng số lần AI đã chủ động nhắn
    pub touches: u32,
    /// số lần chủ động nhắn liên tiếp mà khách chưa trả lời
    pub unanswered: u32,
    pub last_touch: u64,
    /// lần cuối có trao đổi (khách nhắn, AI / bạn trả lời, AI chủ động nhắn)
    pub last_activity: u64,
    /// frame id của tin cuối sau lần AI gửi gần nhất (khác đi = có người nhắn thêm)
    pub last_frame: String,
    /// lý do đã dừng ("" = đang chăm)
    pub stopped: String,
}

impl Chat {
    pub fn active(&self) -> bool {
        self.stopped.is_empty()
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Store {
    /// id tài khoản -> các hội thoại
    accounts: HashMap<String, Vec<Chat>>,
}

fn path() -> std::path::PathBuf {
    data_root().join("nurture.json")
}

fn store() -> &'static Mutex<Store> {
    static S: OnceLock<Mutex<Store>> = OnceLock::new();
    S.get_or_init(|| {
        let s = std::fs::read_to_string(path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Mutex::new(s)
    })
}

fn persist(s: &Store) {
    let tmp = data_root().join("nurture.json.tmp");
    if let Ok(t) = serde_json::to_string_pretty(s) {
        if std::fs::write(&tmp, t).is_ok() {
            let _ = std::fs::rename(&tmp, path());
        }
    }
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn key(name: &str) -> String {
    name.trim().to_lowercase()
}

pub fn get(acc: &str, name: &str) -> Option<Chat> {
    let k = key(name);
    store().lock().ok()?.accounts.get(acc)?.iter().find(|c| key(&c.name) == k).cloned()
}

/// Hội thoại đang bật chăm khách (chưa dừng)?
pub fn is_active(acc: &str, name: &str) -> bool {
    get(acc, name).map(|c| c.active()).unwrap_or(false)
}

pub fn list(acc: &str) -> Vec<Chat> {
    store().lock().ok().and_then(|s| s.accounts.get(acc).cloned()).unwrap_or_default()
}

pub fn active_count(acc: &str) -> usize {
    list(acc).iter().filter(|c| c.active()).count()
}

/// Bật (hoặc bật lại) chăm khách cho hội thoại.
pub fn enable(acc: &str, name: &str, conv_id: &str) {
    let Ok(mut s) = store().lock() else { return };
    let v = s.accounts.entry(acc.to_string()).or_default();
    let t = now();
    let k = key(name);
    match v.iter_mut().find(|c| key(&c.name) == k) {
        Some(c) => {
            c.stopped.clear();
            c.unanswered = 0;
            c.last_touch = 0;
            c.enabled_at = t;
            if !conv_id.is_empty() {
                c.conv_id = conv_id.to_string();
            }
        }
        None => v.push(Chat {
            name: name.trim().to_string(),
            conv_id: conv_id.to_string(),
            enabled_at: t,
            last_activity: t,
            ..Default::default()
        }),
    }
    persist(&s);
    log(&format!("Chăm khách: bật cho \"{}\"", name.trim()));
}

/// Tắt hẳn chăm khách cho hội thoại.
pub fn disable(acc: &str, name: &str) {
    let Ok(mut s) = store().lock() else { return };
    let k = key(name);
    if let Some(v) = s.accounts.get_mut(acc) {
        let before = v.len();
        v.retain(|c| key(&c.name) != k);
        if v.len() != before {
            persist(&s);
            log(&format!("Chăm khách: tắt cho \"{}\"", name.trim()));
        }
    }
}

/// Sửa trạng thái một hội thoại (không có thì bỏ qua).
pub fn update(acc: &str, name: &str, f: impl FnOnce(&mut Chat)) {
    let Ok(mut s) = store().lock() else { return };
    let k = key(name);
    if let Some(c) = s.accounts.get_mut(acc).and_then(|v| v.iter_mut().find(|c| key(&c.name) == k)) {
        f(c);
        persist(&s);
    }
}

pub fn remove_account(acc: &str) {
    if let Ok(mut s) = store().lock() {
        if s.accounts.remove(acc).is_some() {
            persist(&s);
        }
    }
}

/// Thời điểm nên nhắn lượt tiếp theo. None = đã hết lượt (khách không phản hồi) hoặc đã dừng.
pub fn next_due(c: &Chat, a: &AccountAi) -> Option<u64> {
    if !c.active() {
        return None;
    }
    if c.last_touch == 0 {
        return Some(c.enabled_at + FIRST_DELAY_SECS);
    }
    if c.unanswered == 0 {
        return Some(c.last_activity + a.nurture_gap_days.max(1) as u64 * DAY);
    }
    let idx = (c.unanswered - 1) as usize;
    a.nurture_followups.get(idx).map(|d| c.last_touch + (*d).max(1) as u64 * DAY)
}

/// "khoảng 3 ngày nữa", "khoảng 2 giờ nữa"…
pub fn rel(secs: i64) -> String {
    if secs <= 60 {
        "ngay khi tới khung giờ chăm".into()
    } else if secs < 3600 {
        format!("khoảng {} phút nữa", (secs + 59) / 60)
    } else if secs < DAY as i64 {
        format!("khoảng {} giờ nữa", (secs + 1800) / 3600)
    } else {
        format!("khoảng {} ngày nữa", (secs + DAY as i64 / 2) / DAY as i64)
    }
}

/// "3 giờ", "5 ngày"… (khoảng thời gian đã qua)
pub fn ago(secs: u64) -> String {
    if secs < 3600 {
        format!("{} phút", (secs / 60).max(1))
    } else if secs < DAY {
        format!("{} giờ", secs / 3600)
    } else {
        format!("{} ngày", secs / DAY)
    }
}

/// Mô tả trạng thái cho giao diện.
pub fn describe(c: &Chat, a: &AccountAi) -> String {
    if !c.active() {
        return format!("đã dừng — {}", c.stopped);
    }
    let mut s = if c.touches == 0 { "chưa nhắn lần nào".to_string() } else { format!("đã chủ động nhắn {} lần", c.touches) };
    if c.unanswered > 0 {
        s.push_str(&format!(" ({} lần gần nhất khách chưa trả lời)", c.unanswered));
    }
    match next_due(c, a) {
        Some(t) => s.push_str(&format!("; lần tới: {}", rel(t as i64 - now() as i64))),
        None => s.push_str("; đã hết lượt nhắn lại"),
    }
    s
}

/// Thời điểm gửi tin (giây) từ frame id của Zalo Web: "message-frame_<mili giây>".
pub fn frame_time(frame: &str) -> Option<u64> {
    frame_ms(frame).map(|ms| ms / 1000)
}

/// thời điểm gửi (mili giây) trong frame id của tin
pub fn frame_ms(frame: &str) -> Option<u64> {
    let digits: String = frame.chars().rev().take_while(|c| c.is_ascii_digit()).collect::<Vec<_>>().into_iter().rev().collect();
    let ms: u64 = digits.parse().ok()?;
    // hợp lệ trong khoảng 2020 – 2100
    (1_577_836_800_000..4_102_444_800_000).contains(&ms).then_some(ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_time_parses() {
        assert_eq!(frame_time("message-frame_1795601231766"), Some(1_795_601_231));
        assert_eq!(frame_time("message-frame_"), None);
        assert_eq!(frame_time("abc12"), None);
    }

    #[test]
    fn schedule() {
        let a = AccountAi::default();
        let mut c = Chat { enabled_at: 1000, last_activity: 1000, ..Default::default() };
        assert_eq!(next_due(&c, &a), Some(1000 + FIRST_DELAY_SECS));
        c.last_touch = 2000;
        c.unanswered = 1;
        assert_eq!(next_due(&c, &a), Some(2000 + a.nurture_followups[0] as u64 * DAY));
        c.unanswered = a.nurture_followups.len() as u32 + 1;
        assert_eq!(next_due(&c, &a), None);
        c.unanswered = 0;
        c.last_activity = 5000;
        assert_eq!(next_due(&c, &a), Some(5000 + a.nurture_gap_days as u64 * DAY));
    }
}

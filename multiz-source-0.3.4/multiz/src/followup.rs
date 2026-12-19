//! Nhắn lại khách chiến dịch sau khi họ ĐỒNG Ý KẾT BẠN.
//!
//! Khách đồng ý lời mời -> Zalo tự tạo thẻ "[Thiệp] Gửi lời chào …" / "Bạn và … đã trở thành bạn" (không phải khách nhắn).
//! App ghi nhận lúc đó, KHÔNG báo như một phản hồi, và hẹn `DELAY_SECS` sau tài khoản đó tự nhắn MỘT tin ngắn để khơi chuyện
//! (cảm ơn đã kết bạn + gợi lại ý chính + một câu hỏi dễ trả lời). Khi khách nhắn lại thật mới báo cho người bán.
//! Mỗi khách chỉ nhắn một lần; không nhắn trong giờ nghỉ (21:30 – 7:30); có ai nhắn trước rồi thì bỏ qua.
//!
//! Lưu ở %LOCALAPPDATA%\MinhlandChat\followup.json

use std::collections::HashMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::util::data_root;

/// Nhắn lại sau khi khách đồng ý kết bạn bấy nhiêu giây.
pub const DELAY_SECS: u64 = 3600;
/// Giờ nghỉ (phút trong ngày): không nhắn từ 21:30 tới 7:30.
pub const QUIET_FROM: u32 = 21 * 60 + 30;
pub const QUIET_TO: u32 = 7 * 60 + 30;

pub const PENDING: &str = "chờ nhắn";
pub const SENT: &str = "đã nhắn";
pub const SKIPPED: &str = "bỏ qua";

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Item {
    pub acc: String,
    pub phone: String,
    pub name: String,
    /// lúc ghi nhận khách đồng ý kết bạn (giây unix)
    pub accepted: u64,
    /// lúc tới hạn nhắn lại (giây unix)
    pub due: u64,
    pub status: String,
    pub note: String,
    /// lúc đổi trạng thái gần nhất ("yyyy-mm-dd HH:MM")
    pub at: String,
}

static LOCK: Mutex<()> = Mutex::new(());

fn path() -> std::path::PathBuf {
    data_root().join("followup.json")
}

fn load() -> HashMap<String, Item> {
    std::fs::read_to_string(path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save(m: &HashMap<String, Item>) {
    let tmp = data_root().join("followup.json.tmp");
    if let Ok(s) = serde_json::to_string_pretty(m) {
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, path());
        }
    }
}

fn key(acc: &str, phone: &str) -> String {
    format!("{acc}|{phone}")
}

/// Giờ nghỉ: không nhắn chủ động.
pub fn in_quiet(minutes: u32) -> bool {
    minutes >= QUIET_FROM || minutes < QUIET_TO
}

/// Ghi nhận khách đồng ý kết bạn và hẹn nhắn lại. false nếu khách này đã được ghi nhận trước đó (mỗi khách một lần).
pub fn schedule(acc: &str, phone: &str, name: &str, now: u64) -> bool {
    let _g = LOCK.lock();
    let mut m = load();
    let k = key(acc, phone);
    if m.contains_key(&k) {
        return false;
    }
    m.insert(
        k,
        Item {
            acc: acc.to_string(),
            phone: phone.to_string(),
            name: name.to_string(),
            accepted: now,
            due: now + DELAY_SECS,
            status: PENDING.to_string(),
            note: String::new(),
            at: crate::memory::now_str(),
        },
    );
    save(&m);
    true
}

/// "yyyy-mm-dd HH:MM" (giờ máy) -> giây unix.
fn local_to_unix(s: &str, now_local: &str, now: u64) -> Option<u64> {
    fn mins(s: &str) -> Option<i64> {
        let n = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
        let (y, m, d, h, mi) = (n(0, 4)?, n(5, 7)?, n(8, 10)?, n(11, 13)?, n(14, 16)?);
        // số ngày kể từ 1970-01-01 (lịch Gregory)
        let (y2, m2) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
        let era = y2.div_euclid(400);
        let yoe = y2 - era * 400;
        let doy = (153 * m2 + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        Some((era * 146097 + doe - 719468) * 1440 + h * 60 + mi)
    }
    let diff = mins(now_local)? - mins(s)?;
    Some((now as i64 - diff.max(0) * 60).max(0) as u64)
}

/// Lần bù gần nhất của từng tài khoản (bù tối đa 30 phút một lần).
static BACKFILL_AT: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);

/// Bù: khách chiến dịch đã đồng ý kết bạn (ghi chú "khách đã đồng ý kết bạn …") nhưng chưa từng được hẹn nhắn
/// (ví dụ đồng ý trước khi có tính năng này): hẹn nhắn ngay. Lúc đồng ý = lúc ghi chú được ghi, nên nếu sau đó
/// bạn đã tự nhắn thì lượt nhắn sẽ bỏ qua. Trả về số khách vừa hẹn.
pub fn backfill(acc: &str, now: u64) -> usize {
    {
        let mut g = BACKFILL_AT.lock().unwrap();
        let m = g.get_or_insert_with(HashMap::new);
        if m.get(acc).map_or(false, |t| now < t + 1800) {
            return 0;
        }
        m.insert(acc.to_string(), now);
    }
    let now_local = crate::memory::now_str();
    let store = crate::contacts::Store::load();
    let _g = LOCK.lock();
    let mut m = load();
    let mut n = 0;
    for c in store.contacts.iter().filter(|c| c.owner == acc) {
        let Some(p) = c.progress.get(acc) else { continue };
        if p.stage != crate::contacts::Stage::Friend || !p.detail.starts_with(crate::campaign::ACCEPTED_PREFIX) {
            continue;
        }
        let k = key(acc, &c.phone);
        if m.contains_key(&k) {
            continue;
        }
        let accepted = local_to_unix(&p.updated_at, &now_local, now).unwrap_or(now);
        m.insert(
            k,
            Item {
                acc: acc.to_string(),
                phone: c.phone.clone(),
                name: c.name.clone(),
                accepted,
                due: now,
                status: PENDING.to_string(),
                note: "bù: khách đồng ý kết bạn trước đó, chưa được nhắn".to_string(),
                at: now_local.clone(),
            },
        );
        n += 1;
    }
    if n > 0 {
        save(&m);
    }
    n
}

/// Khách tới hạn nhắn lại của tài khoản (sớm nhất trước), None trong giờ nghỉ.
pub fn due_for(acc: &str, now: u64, minutes: u32) -> Option<Item> {
    if in_quiet(minutes) {
        return None;
    }
    load().into_values().filter(|i| i.acc == acc && i.status == PENDING && i.due <= now).min_by_key(|i| i.due)
}

/// Đổi trạng thái (đã nhắn / bỏ qua) kèm ghi chú.
pub fn finish(acc: &str, phone: &str, status: &str, note: &str) {
    let _g = LOCK.lock();
    let mut m = load();
    if let Some(i) = m.get_mut(&key(acc, phone)) {
        i.status = status.to_string();
        i.note = note.to_string();
        i.at = crate::memory::now_str();
        save(&m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_time_to_unix() {
        // cùng phút -> bằng now; lùi 1 ngày 2 giờ 5 phút qua ranh tháng/năm
        assert_eq!(local_to_unix("2026-12-07 10:00", "2026-12-07 10:00", 1_000_000), Some(1_000_000));
        assert_eq!(local_to_unix("2026-12-31 22:00", "2027-01-01 00:05", 1_000_000), Some(1_000_000 - 125 * 60));
        assert_eq!(local_to_unix("2026-02-28 10:00", "2026-03-01 10:00", 1_000_000), Some(1_000_000 - 86400));
        assert_eq!(local_to_unix("", "2026-12-07 10:00", 5), None);
    }

    #[test]
    fn quiet_hours() {
        assert!(in_quiet(23 * 60));
        assert!(in_quiet(0));
        assert!(in_quiet(7 * 60 + 29));
        assert!(!in_quiet(7 * 60 + 30));
        assert!(!in_quiet(14 * 60));
        assert!(!in_quiet(21 * 60 + 29));
        assert!(in_quiet(21 * 60 + 30));
    }
}

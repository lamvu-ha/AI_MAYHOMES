//! Báo khách chiến dịch phản hồi — qua MỘT tài khoản báo tin riêng.
//!
//! Các tài khoản chạy chiến dịch KHÔNG gửi gì cho ai: app chỉ đọc danh sách hội thoại của chúng (như trợ lý AI vẫn đọc),
//! nhận ra khách chiến dịch nhờ tên gợi nhớ "Tên SĐT" mà chiến dịch đã đặt, rồi ghi vào hàng đợi trong máy.
//! Cứ `batch_minutes` phút (tính từ phản hồi đầu tiên chưa báo), tài khoản báo tin (ví dụ "Tuấn Vũ") gửi MỘT tin tổng hợp
//! cho người nhận (ví dụ "Lâm Tuấn Vũ"). Trợ lý AI không trả lời hội thoại giữa hai tài khoản này.
//!
//! Cấu hình: %LOCALAPPDATA%\MinhlandChat\report.json · hàng đợi: report-queue.json

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::util::data_root;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct ReportCfg {
    pub enabled: bool,
    /// id tài khoản gửi báo cáo (chỉ tài khoản này nhắn)
    pub from_acc: String,
    /// tên hội thoại của tài khoản báo tin, nhìn từ tài khoản nhận (để tài khoản nhận không tự trả lời)
    pub from_name: String,
    /// id tài khoản nhận nếu nó cũng chạy trong app (trống = không)
    pub to_acc: String,
    /// tên hội thoại người nhận trên tài khoản báo tin
    pub to_name: String,
    /// id Zalo của người nhận (mở hội thoại chắc chắn hơn theo tên)
    pub to_uid: String,
    /// gom phản hồi bao nhiêu phút rồi báo một lần
    pub batch_minutes: u32,
}

fn cfg_path() -> std::path::PathBuf {
    data_root().join("report.json")
}

pub fn cfg() -> ReportCfg {
    std::fs::read_to_string(cfg_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Lưu cấu hình (cửa sổ "Báo khách phản hồi").
pub fn save_cfg(c: &ReportCfg) -> Result<(), String> {
    let s = serde_json::to_string_pretty(c).map_err(|e| e.to_string())?;
    let tmp = data_root().join("report.json.tmp");
    std::fs::write(&tmp, s).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, cfg_path()).map_err(|e| e.to_string())
}

/// Số khách đang chờ báo và lúc nhận phản hồi sớm nhất (giây unix).
pub fn pending() -> (usize, Option<u64>) {
    let q = load_queue();
    (q.items.len(), q.items.iter().map(|i| i.first).min())
}

/// Báo ngay ở lượt kế tiếp của tài khoản báo tin (không chờ đủ số phút gom). Trả về số khách đang chờ.
pub fn flush_now() -> usize {
    let _g = LOCK.lock();
    let mut q = load_queue();
    for i in q.items.iter_mut() {
        i.first = 0;
    }
    save_queue(&q);
    q.items.len()
}

/// Một khách phản hồi chưa báo.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Item {
    pub acc: String,
    pub acc_name: String,
    pub name: String,
    pub phone: String,
    /// tin mới nhất của khách
    pub text: String,
    /// số lần khách nhắn (gộp) trong đợt này
    pub count: u32,
    /// lúc nhận phản hồi đầu tiên (giây unix) và giờ hiển thị "HH:MM" của tin mới nhất
    pub first: u64,
    pub at: String,
}

#[derive(Serialize, Deserialize, Default, Debug)]
#[serde(default)]
pub struct Queue {
    pub items: Vec<Item>,
    /// "tài khoản|SĐT" -> dấu nhận biết tin cuối đã ghi (không ghi trùng mỗi lần đọc danh sách)
    pub seen: HashMap<String, String>,
}

fn queue_path() -> std::path::PathBuf {
    data_root().join("report-queue.json")
}

static LOCK: Mutex<()> = Mutex::new(());

fn load_queue() -> Queue {
    std::fs::read_to_string(queue_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save_queue(q: &Queue) {
    let tmp = data_root().join("report-queue.json.tmp");
    if let Ok(s) = serde_json::to_string_pretty(q) {
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, queue_path());
        }
    }
}

/// Khách chiến dịch đã liên hệ của từng tài khoản: id tài khoản -> (SĐT -> tên trong danh sách). Đọc lại mỗi phút.
static CONTACTED: Mutex<Option<(Instant, HashMap<String, HashMap<String, String>>)>> = Mutex::new(None);

fn contacted(acc: &str) -> HashMap<String, String> {
    let mut g = CONTACTED.lock().unwrap();
    if g.as_ref().map_or(true, |(t, _)| t.elapsed() > Duration::from_secs(60)) {
        let mut m: HashMap<String, HashMap<String, String>> = HashMap::new();
        for c in crate::contacts::Store::load().contacts {
            let done = c.progress.get(&c.owner).map_or(false, |p| {
                use crate::contacts::Stage::*;
                matches!(p.stage, Requested | Messaged | Friend)
            });
            if done && !c.owner.is_empty() {
                m.entry(c.owner.clone()).or_default().insert(c.phone.clone(), c.name.clone());
            }
        }
        *g = Some((Instant::now(), m));
    }
    g.as_ref().and_then(|(_, m)| m.get(acc).cloned()).unwrap_or_default()
}

/// Tên trong danh sách của khách chiến dịch `phone` thuộc tài khoản `acc` (đã liên hệ), None nếu không phải.
pub fn contact_name(acc: &str, phone: &str) -> Option<String> {
    contacted(acc).get(phone).cloned()
}

/// Tài khoản này cần được theo dõi / chạy vì báo tin (kể cả khi trợ lý AI và chiến dịch đều tắt).
pub fn watches(acc: &str) -> bool {
    let c = cfg();
    c.enabled && (acc == c.from_acc || (acc != c.to_acc && !contacted(acc).is_empty()))
}

/// Hội thoại giữa tài khoản báo tin và người nhận: trợ lý AI không trả lời.
pub fn is_pair(acc: &str, conv_name: &str) -> bool {
    let c = cfg();
    if !c.enabled {
        return false;
    }
    (acc == c.from_acc && !c.to_name.is_empty() && conv_name.trim() == c.to_name)
        || (!c.to_acc.is_empty() && acc == c.to_acc && !c.from_name.is_empty() && conv_name.trim() == c.from_name)
}

/// SĐT ở cuối tên hội thoại (tên gợi nhớ chiến dịch "Tên 09xxxxxxxx").
pub fn trailing_phone(conv_name: &str) -> Option<String> {
    let last = conv_name.split_whitespace().last()?;
    if last.chars().filter(|c| c.is_ascii_digit()).count() < 9 || !last.chars().all(|c| c.is_ascii_digit() || c == '+' || c == '.') {
        return None;
    }
    crate::contacts::normalize_phone(last)
}

/// Khách nhắn tin trong hội thoại `conv_name` của tài khoản `acc` (`sig` đổi khi có tin mới). Ghi vào hàng đợi nếu đó là
/// khách chiến dịch của tài khoản này. Trả về true nếu vừa ghi.
pub fn observe(acc: &str, acc_name: &str, conv_name: &str, sig: &str, text: &str) -> bool {
    let c = cfg();
    if !c.enabled || acc == c.from_acc || acc == c.to_acc {
        return false;
    }
    let Some(phone) = trailing_phone(conv_name) else { return false };
    let Some(list_name) = contacted(acc).get(&phone).cloned() else { return false };
    let _g = LOCK.lock();
    let mut q = load_queue();
    let key = format!("{acc}|{phone}");
    if q.seen.get(&key).map(|s| s.as_str()) == Some(sig) {
        return false;
    }
    q.seen.insert(key, sig.to_string());
    let now = crate::campaign::unix_now();
    let at = crate::memory::now_str().get(11..16).unwrap_or("").to_string();
    let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match q.items.iter_mut().find(|i| i.acc == acc && i.phone == phone) {
        Some(i) => {
            // cùng một tin thấy hai lần (dòng xem trước bị cắt "…" lúc chưa đọc, rồi bản đầy đủ khi hội thoại mở ra)
            let base = |s: &str| s.trim_end_matches(['…', '.']).trim().to_lowercase();
            let (a, b) = (base(&i.text), base(&text));
            let same = !a.is_empty() && !b.is_empty() && (a.starts_with(&b) || b.starts_with(&a));
            if !same {
                i.count += 1;
                i.at = at;
            }
            if text.chars().count() >= i.text.chars().count() || !same {
                i.text = text;
            }
        }
        None => q.items.push(Item {
            acc: acc.to_string(),
            acc_name: acc_name.to_string(),
            name: list_name,
            phone,
            text,
            count: 1,
            first: now,
            at,
        }),
    }
    save_queue(&q);
    true
}

/// Đã tới lúc báo: có phản hồi chờ và phản hồi sớm nhất đã đợi đủ `batch_minutes` phút.
pub fn due() -> bool {
    let c = cfg();
    if !c.enabled {
        return false;
    }
    let q = load_queue();
    let Some(first) = q.items.iter().map(|i| i.first).min() else { return false };
    crate::campaign::unix_now() >= first + c.batch_minutes.max(1) as u64 * 60
}

/// Tối đa bấy nhiêu khách mỗi tin báo (còn lại để tin sau).
pub const MAX_ITEMS: usize = 15;

/// Tin tổng hợp và số khách trong tin.
pub fn compose() -> Option<(String, usize)> {
    let q = load_queue();
    if q.items.is_empty() {
        return None;
    }
    Some(compose_items(&q.items[..q.items.len().min(MAX_ITEMS)]))
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>().trim_end())
    }
}

pub fn compose_items(items: &[Item]) -> (String, usize) {
    let mut out = format!("🔔 {} khách phản hồi chiến dịch", items.len());
    for (k, i) in items.iter().enumerate() {
        let more = if i.count > 1 { format!(" ({} tin)", i.count) } else { String::new() };
        out.push_str(&format!("\n\n{}) {} · {} {} · {}{more}\n\"{}\"", k + 1, i.acc_name, i.name, i.phone, i.at, cut(&i.text, 220)));
    }
    (out, items.len())
}

/// Đã gửi xong tin báo gồm `n` khách đầu hàng đợi: bỏ khỏi hàng đợi và ghi vào lịch sử đã báo (để xuất Excel).
pub fn take(n: usize) {
    let _g = LOCK.lock();
    let mut q = load_queue();
    let n = n.min(q.items.len());
    let done: Vec<Item> = q.items.drain(..n).collect();
    save_queue(&q);
    let sent_at = crate::memory::now_str();
    let mut h = history();
    h.extend(done.into_iter().map(|item| Sent { sent_at: sent_at.clone(), item }));
    let cut = h.len().saturating_sub(HISTORY_MAX);
    save_history(&h[cut..]);
}

/// Một khách đã được báo: lúc gửi tin báo ("yyyy-mm-dd HH:MM") + nội dung đã báo.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Sent {
    pub sent_at: String,
    #[serde(flatten)]
    pub item: Item,
}

/// Giữ tối đa bấy nhiêu khách trong lịch sử đã báo.
const HISTORY_MAX: usize = 50_000;

fn history_path() -> std::path::PathBuf {
    data_root().join("report-history.json")
}

/// Lịch sử các khách đã báo (cũ -> mới).
pub fn history() -> Vec<Sent> {
    std::fs::read_to_string(history_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save_history(h: &[Sent]) {
    let tmp = data_root().join("report-history.json.tmp");
    if let Ok(s) = serde_json::to_string_pretty(h) {
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, history_path());
        }
    }
}

/// File Excel các khách đã báo (mới nhất trước) và số khách trong file.
pub fn history_xlsx() -> (Vec<u8>, usize) {
    use crate::xlsx::Col;
    let c = |head, width, number, wrap| Col { head, width, number, wrap };
    let cols = [
        c("STT", 6.0, true, false),
        c("Tên khách", 26.0, false, false),
        c("Số điện thoại", 14.0, false, false),
        c("Tài khoản chiến dịch", 22.0, false, false),
        c("Dự án", 28.0, false, false),
        c("Khách nhắn", 70.0, false, true),
        c("Số lần báo", 10.0, true, false),
        c("Báo lần đầu", 17.0, false, false),
        c("Báo gần nhất", 17.0, false, false),
    ];
    let projects: HashMap<String, String> = crate::database_du_an::project_names().into_iter().collect();
    let store = crate::contacts::Store::load();
    let project_of = |acc: &str, phone: &str| -> String {
        store
            .contacts
            .iter()
            .find(|c| c.phone == phone && c.progress.contains_key(acc))
            .and_then(|c| c.progress.get(acc))
            .map(|p| projects.get(&p.project).cloned().unwrap_or_default())
            .unwrap_or_default()
    };
    let rows = group_rows(&history(), project_of);
    (crate::xlsx::build("Khách phản hồi", &cols, &rows), rows.len())
}

/// "yyyy-mm-dd HH:MM" -> "dd/mm/yyyy HH:MM".
fn vn_time(s: &str) -> String {
    match (s.get(..4), s.get(5..7), s.get(8..10), s.get(11..16)) {
        (Some(y), Some(m), Some(d), Some(t)) => format!("{d}/{m}/{y} {t}"),
        _ => s.to_string(),
    }
}

/// Mỗi khách (theo SĐT) một dòng, khách báo gần nhất lên trước. Các tin khách nhắn gộp theo thời gian, mỗi tin một dòng
/// trong ô ("dd/mm HH:MM: nội dung"); bỏ tin trùng và tin rỗng / bị cắt "[...".
fn group_rows(hist: &[Sent], project_of: impl Fn(&str, &str) -> String) -> Vec<Vec<String>> {
    struct G<'a> {
        items: Vec<&'a Sent>,
    }
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, G> = HashMap::new();
    for s in hist {
        let k = s.item.phone.clone();
        groups.entry(k.clone()).or_insert_with(|| {
            order.push(k.clone());
            G { items: Vec::new() }
        });
        groups.get_mut(&k).unwrap().items.push(s);
    }
    let mut list: Vec<&G> = order.iter().filter_map(|k| groups.get(k)).collect();
    list.sort_by(|a, b| b.items.last().map(|s| &s.sent_at).cmp(&a.items.last().map(|s| &s.sent_at)));
    list.iter()
        .enumerate()
        .map(|(k, g)| {
            let last = g.items.last().unwrap();
            let first = g.items.first().unwrap();
            let mut accs: Vec<&str> = Vec::new();
            for s in &g.items {
                if !s.item.acc_name.is_empty() && !accs.contains(&s.item.acc_name.as_str()) {
                    accs.push(&s.item.acc_name);
                }
            }
            let mut texts: Vec<String> = Vec::new();
            let mut seen: Vec<String> = Vec::new();
            for s in &g.items {
                let t = s.item.text.trim();
                let base = t.trim_end_matches(['…', '.']).trim();
                if base.is_empty() || base == "[" || base == "\"" || seen.iter().any(|x| x == base) {
                    continue;
                }
                seen.push(base.to_string());
                let day = s.sent_at.get(8..10).zip(s.sent_at.get(5..7)).map(|(d, m)| format!("{d}/{m}")).unwrap_or_default();
                let at = if s.item.at.is_empty() { s.sent_at.get(11..16).unwrap_or("").to_string() } else { s.item.at.clone() };
                let more = if s.item.count > 1 { format!(" ({} tin)", s.item.count) } else { String::new() };
                texts.push(format!("{day} {at}: {t}{more}"));
            }
            let project = project_of(&last.item.acc, &last.item.phone);
            let name = g.items.iter().rev().map(|s| s.item.name.as_str()).find(|n| !n.is_empty()).unwrap_or("");
            vec![
                (k + 1).to_string(),
                name.to_string(),
                last.item.phone.clone(),
                accs.join(", "),
                project,
                texts.join("\n"),
                g.items.len().to_string(),
                vn_time(&first.sent_at),
                vn_time(&last.sent_at),
            ]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_row_per_customer() {
        let s = |at: &str, acc: &str, name: &str, phone: &str, text: &str, cnt: u32, t: &str| Sent {
            sent_at: at.into(),
            item: Item { acc_name: acc.into(), name: name.into(), phone: phone.into(), text: text.into(), count: cnt, at: t.into(), ..Default::default() },
        };
        let h = vec![
            s("2026-12-04 15:28", "Đặng Nam", "Thaivuong", "0931110010", "[...", 1, "15:17"),
            s("2026-12-08 13:45", "Thanh Vân", "Ngô Văn Huỳnh", "0811110011", "Cuộc gọi video nhỡ", 1, "13:42"),
            s("2026-12-08 13:56", "Thanh Vân", "Ngô Văn Huỳnh", "0811110011", "(khách gửi sticker / hình)", 2, "13:53"),
            s("2026-12-08 14:10", "Thanh Vân", "Ngô Văn Huỳnh", "0811110011", "Cuộc gọi video nhỡ", 1, "14:05"),
        ];
        let r = group_rows(&h, |_, _| "SOLA".into());
        assert_eq!(r.len(), 2);
        assert_eq!(r[0][1..5], ["Ngô Văn Huỳnh", "0811110011", "Thanh Vân", "SOLA"]);
        assert_eq!(r[0][5], "08/12 13:42: Cuộc gọi video nhỡ
08/12 13:53: (khách gửi sticker / hình) (2 tin)");
        assert_eq!(r[0][6..], ["3", "08/12/2026 13:45", "08/12/2026 14:10"]);
        assert_eq!(r[1][5], ""); // "[..." bị bỏ
    }

    #[test]
    fn phone_from_alias() {
        assert_eq!(trailing_phone("Võ Tuấn Kiệt 0911110012").as_deref(), Some("0911110012"));
        assert_eq!(trailing_phone("Mai Thị Ngân 0391110013").as_deref(), Some("0391110013"));
        assert_eq!(trailing_phone("Nhóm SOLA 2024"), None);
        assert_eq!(trailing_phone("Thanh Vân"), None);
    }

    #[test]
    fn report_text() {
        let it = |acc: &str, name: &str, phone: &str, text: &str, count: u32, at: &str| Item {
            acc_name: acc.into(),
            name: name.into(),
            phone: phone.into(),
            text: text.into(),
            count,
            at: at.into(),
            ..Default::default()
        };
        let (s, n) = compose_items(&[
            it("Anh Thẩm", "Mai Thị Ngân", "0391110013", "Gửi chị bảng giá căn view sông", 1, "14:02"),
            it("Thanh Vân", "Võ Tuấn Kiệt", "0911110012", "Ok em, cuối tuần anh qua xem", 3, "14:04"),
        ]);
        assert_eq!(n, 2);
        assert_eq!(
            s,
            "🔔 2 khách phản hồi chiến dịch\n\n1) Anh Thẩm · Mai Thị Ngân 0391110013 · 14:02\n\"Gửi chị bảng giá căn view sông\"\
             \n\n2) Thanh Vân · Võ Tuấn Kiệt 0911110012 · 14:04 (3 tin)\n\"Ok em, cuối tuần anh qua xem\""
        );
    }
}

#[cfg(test)]
mod export_tests {
    /// Xuất thật từ report-history.json trên máy (chạy tay: cargo test --release real_export -- --ignored).
    #[test]
    #[ignore]
    fn real_export() {
        let h = super::history();
        assert!(!h.is_empty(), "lịch sử trống hoặc không đọc được");
        let (b, n) = super::history_xlsx();
        assert!(n > 0 && n <= h.len());
        std::fs::write(std::env::var("XLSX_TEST_OUT").unwrap(), b).unwrap();
    }
}

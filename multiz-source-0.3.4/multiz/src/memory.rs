//! Bộ nhớ dài hạn về từng khách: mỗi hội thoại một file JSON
//! (profiles\<id tài khoản>\ai-memory\<hội thoại>.json), đưa vào prompt làm "HỒ SƠ KHÁCH HÀNG"
//! và được cập nhật từ `extracted_memory` mà AI trả về sau mỗi lượt.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

use crate::util::{profiles_dir, valid_id};

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Profile {
    /// tên hội thoại trên Zalo
    pub conversation: String,
    pub name: Option<String>,
    pub needs: Option<String>,
    pub budget_or_range: Option<String>,
    pub timeline: Option<String>,
    pub key_notes: Vec<String>,
    /// khám phá | tìm hiểu | quan tâm sâu | cần hỗ trợ gấp | khác
    pub lead_intent: String,
    pub last_handoff_reason: String,
    pub turns: u32,
    pub updated_at: String,
    /// Khách yêu cầu dừng liên hệ chủ động.
    pub outreach_opt_out: bool,
    /// đọc từ hồ sơ Zalo: "nam" | "nữ" (None = không công khai / tài khoản kinh doanh)
    pub gender: Option<String>,
    /// ngày sinh đúng như Zalo hiển thị, ví dụ "20 tháng 09, 1960" (None = ẩn)
    pub birthday: Option<String>,
    /// đã thử đọc hồ sơ Zalo (không đọc lại mỗi lượt)
    pub zalo_checked: bool,
    /// id các ảnh trong Kho ảnh đã gửi cho khách này (không gửi lại)
    pub sent_images: Vec<String>,
}

impl Profile {
    /// (ngày, tháng, năm?) từ chuỗi ngày sinh của Zalo: "20 tháng 09, 1960" / "20 tháng 09" / "20/09/1960".
    pub fn birth_parts(&self) -> Option<(u32, u32, Option<u32>)> {
        let b = self.birthday.as_deref()?;
        let nums: Vec<u32> = b.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect();
        match nums.as_slice() {
            [d, m] if (1..=31).contains(d) && (1..=12).contains(m) => Some((*d, *m, None)),
            [d, m, y, ..] if (1..=31).contains(d) && (1..=12).contains(m) && (1900..2100).contains(y) => Some((*d, *m, Some(*y))),
            _ => None,
        }
    }
}

const MAX_NOTES: usize = 20;

fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn file(acc: &str, conv_id: &str) -> Option<PathBuf> {
    if !valid_id(acc) || conv_id.is_empty() {
        return None;
    }
    // id Zalo chỉ gồm chữ/số; id tạm "open:<tên>" thì băm để làm tên file an toàn
    let key: String = conv_id.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let key = if conv_id.starts_with("open:") || key.is_empty() { format!("n{:x}", fnv(conv_id)) } else { key };
    Some(profiles_dir().join(acc).join("ai-memory").join(format!("{key}.json")))
}

/// Một tin trong sổ hội thoại lưu trên máy (đủ từ đầu, không chỉ phần Zalo Web đang hiện).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct HistMsg {
    pub me: bool,
    pub sender: String,
    pub text: String,
    /// id khung tin của Zalo ("message-frame_<mili giây>…") — dùng để gộp không trùng và sắp theo thời gian
    pub frame: String,
}

/// Giữ tối đa bấy nhiêu tin gần nhất trong sổ hội thoại của một khách.
pub const HISTORY_MAX: usize = 3000;

fn history_file(acc: &str, conv_id: &str) -> Option<PathBuf> {
    let f = file(acc, conv_id)?;
    Some(f.parent()?.parent()?.join("ai-history").join(f.file_name()?))
}

/// Sổ hội thoại đã lưu của một khách (cũ -> mới).
pub fn history_load(acc: &str, conv_id: &str) -> Vec<HistMsg> {
    history_file(acc, conv_id)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Gộp `new` (các tin Zalo Web đang hiện, cũ -> mới) vào sổ hội thoại `old`: tin đã có (cùng id khung) thì cập nhật chữ,
/// tin mới thì thêm; sắp theo thời gian trong id khung (tin không có thời gian theo tin đứng trước nó). Giữ HISTORY_MAX tin.
pub fn merge_history(old: &[HistMsg], new: &[HistMsg]) -> Vec<HistMsg> {
    let mut out: Vec<HistMsg> = old.to_vec();
    for m in new {
        if m.text.trim().is_empty() {
            continue;
        }
        if !m.frame.is_empty() {
            if let Some(x) = out.iter_mut().find(|x| x.frame == m.frame) {
                x.text = m.text.clone();
                continue;
            }
        } else if out.iter().rev().take(30).any(|x| x.me == m.me && x.text == m.text) {
            continue;
        }
        out.push(m.clone());
    }
    // thời gian của từng tin (tin không có thời gian lấy theo tin trước) rồi sắp ổn định theo đó
    let mut last = 0u64;
    let mut keyed: Vec<(u64, usize, HistMsg)> = out
        .into_iter()
        .enumerate()
        .map(|(i, m)| {
            if let Some(ms) = crate::nurture::frame_ms(&m.frame) {
                last = ms;
            }
            (last, i, m)
        })
        .collect();
    keyed.sort_by_key(|(ms, i, _)| (*ms, *i));
    let mut v: Vec<HistMsg> = keyed.into_iter().map(|(_, _, m)| m).collect();
    if v.len() > HISTORY_MAX {
        v.drain(..v.len() - HISTORY_MAX);
    }
    v
}

/// Gộp các tin đang hiện vào sổ hội thoại của khách, lưu lại và trả về toàn bộ sổ (cũ -> mới).
pub fn history_update(acc: &str, conv_id: &str, new: &[HistMsg]) -> Vec<HistMsg> {
    let Some(path) = history_file(acc, conv_id) else { return new.to_vec() };
    let merged = merge_history(&history_load(acc, conv_id), new);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(s) = serde_json::to_string(&merged) {
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
    merged
}

pub fn load(acc: &str, conv_id: &str) -> Profile {
    file(acc, conv_id)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save(acc: &str, conv_id: &str, p: &Profile) {
    let Some(path) = file(acc, conv_id) else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(s) = serde_json::to_string_pretty(p) {
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

fn set(slot: &mut Option<String>, v: &str) {
    let v = v.trim();
    if !v.is_empty() && !v.eq_ignore_ascii_case("null") {
        *slot = Some(v.to_string());
    }
}

/// Gộp thông tin AI vừa trích xuất vào hồ sơ (chỉ ghi đè khi có giá trị mới).
pub fn merge(p: &mut Profile, name: &str, needs: &str, budget: &str, timeline: &str, notes: &[String], intent: &str) {
    set(&mut p.name, name);
    set(&mut p.needs, needs);
    set(&mut p.budget_or_range, budget);
    set(&mut p.timeline, timeline);
    for n in notes {
        let n = n.trim();
        if !n.is_empty() && !p.key_notes.iter().any(|x| x.eq_ignore_ascii_case(n)) {
            p.key_notes.push(n.to_string());
        }
    }
    if p.key_notes.len() > MAX_NOTES {
        let drop = p.key_notes.len() - MAX_NOTES;
        p.key_notes.drain(..drop);
    }
    if !intent.trim().is_empty() {
        p.lead_intent = intent.trim().to_string();
    }
    p.turns += 1;
    p.updated_at = now_str();
}

pub fn now_str() -> String {
    unsafe {
        let mut t = std::mem::zeroed();
        GetLocalTime(&mut t);
        format!("{:04}-{:02}-{:02} {:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute)
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;

    #[test]
    fn history_merge() {
        let m = |me: bool, t: &str, f: &str| HistMsg { me, sender: String::new(), text: t.into(), frame: f.into() };
        let old = vec![m(true, "Tin chào mời", "message-frame_1796000001000"), m(false, "Giá sao em", "message-frame_1796000002000")];
        let new = vec![m(false, "Giá sao em", "message-frame_1796000002000"), m(true, "Dạ 59 tỷ anh", "message-frame_1796000003000"), m(false, "Ok", "message-frame_1796000004000")];
        let h = merge_history(&old, &new);
        assert_eq!(h.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), vec!["Tin chào mời", "Giá sao em", "Dạ 59 tỷ anh", "Ok"]);
        assert_eq!(merge_history(&h, &new), h);
        let h2 = merge_history(&h, &[m(false, "Alo", "message-frame_1796000001500")]);
        assert_eq!(h2[1].text, "Alo");
    }
}

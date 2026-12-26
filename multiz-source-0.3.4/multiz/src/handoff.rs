//! Danh sách hội thoại AI đã bàn giao cho người thật (đang tạm dừng), lưu ở %LOCALAPPDATA%\MinhlandChat\handoff.json.
//!
//! Trước đây chỉ nằm trong RAM: app khởi động lại (kể cả lúc tự cập nhật) là AI quên và nhảy vào trả lời khách
//! mà bạn đang tự chăm.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// AI tạm dừng ở hội thoại đã bàn giao trong chừng này giây.
pub const PAUSE_SECS: u64 = 12 * 3600;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Item {
    /// lúc bàn giao (giây unix)
    pub at: u64,
    pub reason: String,
}

impl Item {
    pub fn active(&self, now: u64) -> bool {
        now.saturating_sub(self.at) < PAUSE_SECS
    }
}

/// tên hội thoại viết thường -> lần bàn giao
pub type Chats = HashMap<String, Item>;

/// luồng trợ lý Zalo và luồng Zalo OA cùng ghi một tệp
static LOCK: Mutex<()> = Mutex::new(());

fn read(p: &Path) -> HashMap<String, Chats> {
    std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn write(p: &Path, acc: &str, chats: &Chats, now: u64) -> std::io::Result<()> {
    let mut all = read(p);
    all.insert(acc.to_string(), chats.clone());
    for m in all.values_mut() {
        m.retain(|_, i| i.active(now));
    }
    all.retain(|_, m| !m.is_empty());
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&all)?)?;
    std::fs::rename(&tmp, p)
}

pub fn load(acc: &str) -> Chats {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let now = crate::nurture::now();
    let mut m = read(&crate::util::data_root().join("handoff.json")).remove(acc).unwrap_or_default();
    m.retain(|_, i| i.active(now));
    m
}

pub fn save(acc: &str, chats: &Chats) {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = write(&crate::util::data_root().join("handoff.json"), acc, chats, crate::nurture::now()) {
        crate::util::log(&format!("Không lưu được danh sách khách đã bàn giao: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_restart_and_expires() {
        let p = std::env::temp_dir().join(format!("mlc-handoff-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&p);
        let now = 2_000_000_000;
        let item = |at| Item { at, reason: "khách muốn gặp người thật".into() };
        let a: Chats = [("anh nam".to_string(), item(now - 60)), ("chị hoa".to_string(), item(now - PAUSE_SECS - 1))].into();
        let b: Chats = [("khách oa".to_string(), item(now))].into();
        write(&p, "acc1", &a, now).unwrap();
        write(&p, "acc2", &b, now).unwrap();
        let all = read(&p); // như lúc app mở lại
        assert_eq!(all["acc1"].len(), 1, "lần bàn giao quá 12 giờ phải bị bỏ");
        assert_eq!(all["acc1"]["anh nam"], item(now - 60));
        assert_eq!(all["acc2"], b, "ghi tài khoản này không được mất tài khoản kia");
        write(&p, "acc1", &Chats::new(), now).unwrap();
        assert!(!read(&p).contains_key("acc1"));
        let _ = std::fs::remove_file(&p);
    }
}

//! Tài khoản WhatsApp phải đăng nhập lại (bị đăng xuất, bị khóa…): AI dừng MỌI việc gửi của tài khoản đó tới khi bạn tự cho
//! chạy lại. Lưu ở %LOCALAPPDATA%\MinhlandChat\hold.json nên app khởi động lại vẫn dừng.
//!
//! Trước đây chiến dịch còn số thì tự chạy tiếp ngay khi quét lại mã QR: tài khoản vừa được mở khóa lại nhắn hàng loạt và
//! bị khóa tiếp.
//!
//! Nhận ra "đăng nhập lại" bằng hai dấu hiệu (bot::step): thấy màn hình mã QR, hoặc mã phiên của WhatsApp Web khác lần
//! trước (đăng nhập lại lúc app không theo dõi trang).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::{data_root, log, w};

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
struct Data {
    /// id tài khoản -> lúc bị dừng (giờ máy, để hiện cho người dùng)
    held: HashMap<String, String>,
    /// id tài khoản -> dấu (SHA-256) của phiên đăng nhập thấy lần gần nhất
    session: HashMap<String, String>,
}

impl Data {
    /// Ghi nhận phiên đang đăng nhập; trả về true nếu khác phiên đã biết (vừa đăng nhập lại).
    fn see(&mut self, acc: &str, mark: &str) -> bool {
        if mark.is_empty() || self.session.get(acc).map(|m| m == mark).unwrap_or(false) {
            return false;
        }
        self.session.insert(acc.to_string(), mark.to_string()).is_some()
    }

    fn release(&mut self, acc: &str) {
        self.held.remove(acc);
        // bạn vừa chủ động cho chạy: phiên thấy ở lần đọc kế tiếp là phiên đã được đồng ý
        self.session.remove(acc);
    }
}

fn read(p: &Path) -> Data {
    std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn write(p: &Path, d: &Data) -> std::io::Result<()> {
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(d)?)?;
    std::fs::rename(&tmp, p)
}

static DATA: Mutex<Option<Data>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Data) -> R) -> R {
    let p = data_root().join("hold.json");
    let mut g = DATA.lock().unwrap_or_else(|e| e.into_inner());
    let d = g.get_or_insert_with(|| read(&p));
    let old = d.clone();
    let r = f(d);
    if *d != old {
        if let Err(e) = write(&p, d) {
            log(&format!("Không lưu được danh sách tài khoản đang dừng: {e}"));
        }
    }
    r
}

pub fn is_held(acc: &str) -> bool {
    with(|d| d.held.contains_key(acc))
}

/// Dừng mọi việc gửi của tài khoản. Trả về false nếu đang dừng sẵn.
pub fn set(acc: &str) -> bool {
    with(|d| {
        if d.held.contains_key(acc) {
            return false;
        }
        d.held.insert(acc.to_string(), crate::memory::now_str());
        true
    })
}

/// Bạn cho tài khoản chạy lại (hoặc vừa chủ động bật gửi khi không bị dừng).
pub fn release(acc: &str) {
    with(|d| d.release(acc));
}

pub fn see_session(acc: &str, mark: &str) -> bool {
    with(|d| d.see(acc, mark))
}

/// Trước khi bật bất kỳ việc gửi nào: tài khoản đang dừng thì hỏi lại. Trả về true = được chạy.
pub fn confirm(hwnd: HWND, acc: &str, name: &str) -> bool {
    let Some(at) = with(|d| d.held.get(acc).cloned()) else {
        release(acc);
        return true;
    };
    let say = |t: &str, flags: u32| {
        let (t, c) = (w(t), w("Tài khoản vừa đăng nhập lại"));
        unsafe { MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), flags) }
    };
    if crate::wa::at_login(acc) {
        say(
            &format!("WhatsApp của \"{name}\" chưa đăng nhập.\n\nHãy quét mã QR trước, rồi mới cho AI chạy lại."),
            MB_OK | MB_ICONINFORMATION,
        );
        return false;
    }
    let q = format!(
        "Cho AI chạy lại ở \"{name}\"?\n\n\
         AI đang dừng vì WhatsApp phải đăng nhập lại (từ {at}).\n\n\
         ⚠ Nếu tài khoản vừa bị khóa vì nhắn nhiều, chạy lại ngay rất dễ bị khóa tiếp. Nên tự nhắn tay vài ngày với người \
         quen, rồi chạy lại với số người mỗi ngày thật thấp và chỉ nhắn khách đã đồng ý nhận tin.\n\n\
         Bấm Yes: AI trả lời khách và chăm khách theo cài đặt. Chiến dịch và đợt gửi tin cũ vẫn dừng, tới khi bạn tự bấm chạy."
    );
    if say(&q, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) != IDYES {
        return false;
    }
    release(acc);
    log(&format!("WhatsApp [{name}]: bạn cho AI chạy lại sau khi đăng nhập lại"));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_login_is_noticed_once() {
        let mut d = Data::default();
        assert!(!d.see("a", "phiên 1"), "lần đầu thấy tài khoản: chỉ ghi nhớ");
        assert!(!d.see("a", "phiên 1"), "app mở lại, vẫn phiên cũ");
        assert!(!d.see("a", ""), "chưa đọc được mã phiên thì không kết luận");
        assert!(d.see("a", "phiên 2"), "quét lại mã QR");
        assert!(!d.see("a", "phiên 2"));
        assert!(!d.see("b", "phiên 1"));
    }

    #[test]
    fn starting_right_after_login_is_respected() {
        let mut d = Data::default();
        d.see("a", "phiên 1");
        d.release("a"); // bạn bấm chạy sau khi đăng nhập lại, trước khi app kịp đọc phiên mới
        assert!(!d.see("a", "phiên 2"), "không được dừng việc bạn vừa bật");
        assert!(d.see("a", "phiên 3"));
    }

    #[test]
    fn stays_held_after_restart() {
        let p = std::env::temp_dir().join(format!("mlc-hold-{}.json", std::process::id()));
        let mut d = Data::default();
        d.held.insert("a".into(), "26/12 08:00".into());
        write(&p, &d).unwrap();
        assert_eq!(read(&p), d);
        let _ = std::fs::remove_file(&p);
    }
}

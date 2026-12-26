//! Đo độ mượt: ghi vào log khi giao diện app hoặc trang Zalo đang xem phản hồi chậm, để biết lag do đâu.
//!
//! Một luồng riêng cứ 250 ms gửi một thông điệp rỗng tới cửa sổ chính; app bận thì thông điệp phải chờ, thời gian chờ
//! chính là độ khựng người dùng cảm nhận. Gom lại, mỗi phút ghi nhiều nhất một dòng.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, SMTO_NORMAL, WM_NULL};

use crate::util::log;

/// Chậm hơn chừng này (ms) mới tính là khựng.
const UI_SLOW: u32 = 100;
const PAGE_SLOW: u32 = 300;

static LAST_MSG: AtomicU32 = AtomicU32::new(0);

#[derive(Default, Clone, Debug, PartialEq)]
struct Worst {
    count: u32,
    max: u32,
    what: String,
}

impl Worst {
    fn add(&mut self, ms: u32, what: impl FnOnce() -> String) {
        self.count += 1;
        if ms > self.max {
            self.max = ms;
            self.what = what();
        }
    }
}

static PAGE: Mutex<Worst> = Mutex::new(Worst { count: 0, max: 0, what: String::new() });

/// Cửa sổ chính bắt đầu xử lý một thông điệp (để biết app khựng ở việc gì).
pub fn on_msg(msg: u32) {
    if msg != WM_NULL {
        LAST_MSG.store(msg, Ordering::Relaxed);
    }
}

fn ai_note() -> String {
    crate::ai::busy().map(|w| format!("AI đang {w}")).unwrap_or_else(|| "AI rảnh".into())
}

/// Trang của tài khoản đang xem vừa trả lời sau `ms`.
pub fn page(name: &str, ms: u128) {
    let ms = ms.min(u32::MAX as u128) as u32;
    if ms >= PAGE_SLOW {
        if let Ok(mut p) = PAGE.lock() {
            p.add(ms, || format!("{name}, {}", ai_note()));
        }
    }
}

pub fn start(hwnd: isize) {
    std::thread::spawn(move || {
        let mut ui = Worst::default();
        let mut since = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let t = Instant::now();
            let mut r = 0usize;
            unsafe { SendMessageTimeoutW(hwnd as HWND, WM_NULL, 0, 0, SMTO_NORMAL, 10_000, &mut r) };
            let ms = t.elapsed().as_millis() as u32;
            if ms >= UI_SLOW {
                ui.add(ms, || format!("thông điệp 0x{:X}, {}", LAST_MSG.load(Ordering::Relaxed), ai_note()));
            }
            if since.elapsed() >= Duration::from_secs(60) {
                since = Instant::now();
                let page = PAGE.lock().map(|mut p| std::mem::take(&mut *p)).unwrap_or_default();
                for (name, w) in [("Giao diện app", std::mem::take(&mut ui)), ("Trang đang xem", page)] {
                    if w.count > 0 {
                        log(&format!("Độ mượt: {name} khựng {} lần trong 1 phút, lâu nhất {} ms ({})", w.count, w.max, w.what));
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_worst() {
        let mut w = Worst::default();
        w.add(120, || "a".into());
        w.add(900, || "b".into());
        w.add(300, || "c".into());
        assert_eq!(w, Worst { count: 3, max: 900, what: "b".into() });
    }
}

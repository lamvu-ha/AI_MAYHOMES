//! Biểu tượng khay hệ thống + thông báo góc phải màn hình.

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const WM_TRAY: u32 = 0x8000 + 10;
const TRAY_ID: u32 = 1;

fn copy(dst: &mut [u16], s: &str) {
    let v: Vec<u16> = s.encode_utf16().collect();
    let n = v.len().min(dst.len() - 1);
    dst[..n].copy_from_slice(&v[..n]);
    dst[n] = 0;
}

/// Biểu tượng của ứng dụng. LR_SHARED: Windows nạp một lần rồi dùng chung, không cần giải phóng.
/// (Trước đây mỗi thông báo nạp một biểu tượng mới mà không xóa → sau vài nghìn thông báo
/// tiến trình chạm trần 10.000 đối tượng GDI và giao diện không vẽ được nữa.)
fn app_icon(cx: SYSTEM_METRICS_INDEX, cy: SYSTEM_METRICS_INDEX) -> HICON {
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        LoadImageW(hinst, 1 as *const u16, IMAGE_ICON, GetSystemMetrics(cx), GetSystemMetrics(cy), LR_SHARED) as _
    }
}

fn base(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    d.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    d.hWnd = hwnd;
    d.uID = TRAY_ID;
    d
}

pub fn add(hwnd: HWND, tip: &str) {
    unsafe {
        let mut d = base(hwnd);
        d.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE | NIF_SHOWTIP;
        d.uCallbackMessage = WM_TRAY;
        d.hIcon = app_icon(SM_CXSMICON, SM_CYSMICON);
        copy(&mut d.szTip, tip);
        Shell_NotifyIconW(NIM_ADD, &d);
        d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        Shell_NotifyIconW(NIM_SETVERSION, &d);
    }
}

pub fn set_tip(hwnd: HWND, tip: &str) {
    unsafe {
        let mut d = base(hwnd);
        d.uFlags = NIF_TIP | NIF_SHOWTIP;
        copy(&mut d.szTip, tip);
        Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}

pub fn remove(hwnd: HWND) {
    unsafe {
        let d = base(hwnd);
        Shell_NotifyIconW(NIM_DELETE, &d);
    }
}

/// Hiện thông báo ở góc phải màn hình (Windows 10/11 hiển thị dạng toast).
pub fn notify(hwnd: HWND, title: &str, text: &str) {
    unsafe {
        let mut d = base(hwnd);
        d.uFlags = NIF_INFO;
        copy(&mut d.szInfoTitle, title);
        copy(&mut d.szInfo, if text.is_empty() { " " } else { text });
        d.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON | NIIF_RESPECT_QUIET_TIME;
        d.hBalloonIcon = app_icon(SM_CXICON, SM_CYICON);
        Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}

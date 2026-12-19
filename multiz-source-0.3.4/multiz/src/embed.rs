//! Gắn cửa sổ Zalo Web vào Minhland Chat: nhúng (cửa sổ con) hoặc gắn kèm (cửa sổ nổi đi theo).

use super::*;

pub(crate) fn apply_mode(s: &mut Session, embed: bool, pane: HWND, main: HWND) {
    unsafe {
        let h = s.hwnd;
        if IsIconic(h) != 0 || IsZoomed(h) != 0 {
            ShowWindow(h, SW_RESTORE);
        }
        if embed {
            // còn là cửa sổ thường: cho Chrome lấy đúng tỉ lệ của màn đang đặt app trước khi thành cửa sổ con
            // (Chrome có thể vừa mở trên màn khác, và sau khi nhúng nó không còn nhận thông báo đổi DPI)
            if GetParent(h).is_null() && IsHungAppWindow(h) == 0 {
                dpi_hop(h, main);
            }
            let st = s.orig_style as u32;
            let new_st = (st & !(WS_POPUP | WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU))
                | WS_CHILD
                | WS_CLIPSIBLINGS;
            SetWindowLongPtrW(h, GWL_STYLE, new_st as isize);
            let ex = s.orig_exstyle as u32 & !(WS_EX_APPWINDOW | WS_EX_WINDOWEDGE | WS_EX_DLGMODALFRAME);
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex as isize);
            let prev = SetParent(h, pane);
            if prev.is_null() {
                log(&format!("SetParent lỗi {} — hãy thử chế độ cửa sổ gắn kèm", GetLastError()));
            }
            SetWindowPos(h, HWND_TOP, 0, 0, 10, 10, SWP_FRAMECHANGED | SWP_NOACTIVATE);
            log(&format!("Nhúng xong: parent khớp = {}", GetParent(h) == pane));
        } else {
            let ex = s.orig_exstyle as u32 & !WS_EX_APPWINDOW;
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex as isize);
            SetWindowLongPtrW(h, GWLP_HWNDPARENT, main as isize);
        }
        s.mode = Some(embed);
    }
}

// ---------------- tỉ lệ hiển thị (DPI) của Chrome nhúng ----------------
//
// Chrome nhúng làm cửa sổ con không bao giờ nhận WM_DPICHANGED. Khi màn hình thay đổi (tắt/bật màn, khóa máy,
// cắm/rút màn) nó có thể kẹt ở tỉ lệ của màn khác (ví dụ 175% của màn 4K) và chỉ vẽ trang thành một ô nhỏ ở góc
// trên trái, phần còn lại trắng; đổi kích thước hay di chuyển cửa sổ con đều không chữa được (đã thử 15/12/2026).
// Cách chữa: tạm tách ra thành cửa sổ thường, cho nó chạm góc một màn có DPI khác rồi chạm góc màn của app
// (mỗi lần chỉ 8×8 px nằm ở mép ngoài, người dùng không thấy). Windows gửi WM_DPICHANGED thật, Chrome tính lại tỉ lệ.

struct Monitor {
    h: HMONITOR,
    rc: RECT,
    dpi: u32,
}

unsafe extern "system" fn enum_monitor(h: HMONITOR, _dc: HDC, rc: *mut RECT, data: LPARAM) -> BOOL {
    let v = &mut *(data as *mut Vec<Monitor>);
    let (mut x, mut y) = (96u32, 96u32);
    GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut x, &mut y);
    v.push(Monitor { h, rc: *rc, dpi: x });
    1
}

fn monitors() -> Vec<Monitor> {
    let mut v: Vec<Monitor> = vec![];
    unsafe { EnumDisplayMonitors(null_mut(), null(), Some(enum_monitor), &mut v as *mut _ as LPARAM) };
    v
}

fn overlap(a: &RECT, b: &RECT) -> i64 {
    let w = (a.right.min(b.right) - a.left.max(b.left)).max(0) as i64;
    let h = (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0) as i64;
    w * h
}

/// Chỗ đặt cửa sổ w×h sao cho chỉ chạm góc màn `i` 8×8 px và không chạm màn nào khác.
fn corner_spot(mons: &[Monitor], i: usize, w: i32, h: i32) -> (i32, i32) {
    const K: i32 = 8;
    let m = mons[i].rc;
    let spots = [
        (m.right - K, m.bottom - K),
        (m.left - w + K, m.bottom - K),
        (m.right - K, m.top - h + K),
        (m.left - w + K, m.top - h + K),
    ];
    for (x, y) in spots {
        let r = RECT { left: x, top: y, right: x + w, bottom: y + h };
        if mons.iter().enumerate().all(|(j, o)| j == i || overlap(&r, &o.rc) == 0) {
            return (x, y);
        }
    }
    // màn bị các màn khác bao quanh: đặt hẳn vào giữa màn (lóe lên trong chốc lát)
    (m.left + (m.right - m.left - w) / 2, m.top + (m.bottom - m.top - h) / 2)
}

/// Chờ Chrome xử lý xong các thông điệp vừa nhận (tối đa 0,5 giây, bỏ qua nếu Chrome treo).
unsafe fn flush(h: HWND) {
    let mut r = 0usize;
    SendMessageTimeoutW(h, WM_NULL, 0, 0, SMTO_ABORTIFHUNG, 500, &mut r);
}

/// `h` phải đang là cửa sổ cấp cao nhất. Trả về false nếu mọi màn cùng một DPI (không thể kẹt, không cần làm).
unsafe fn dpi_hop(h: HWND, main: HWND) -> bool {
    let mons = monitors();
    let home_h = MonitorFromWindow(main, MONITOR_DEFAULTTONEAREST);
    let Some(home) = mons.iter().position(|m| m.h == home_h) else { return false };
    let Some(other) = mons.iter().position(|m| m.dpi != mons[home].dpi) else { return false };
    let (w, hh) = (800, 600);
    for i in [other, home] {
        let (x, y) = corner_spot(&mons, i, w, hh);
        SetWindowPos(h, null_mut(), x, y, w, hh, SWP_NOZORDER | SWP_NOACTIVATE);
        flush(h);
    }
    true
}

/// Cho cửa sổ Zalo đang nhúng lấy lại đúng tỉ lệ hiển thị (xem chú thích ở trên). Sau đó gọi place / park.
pub(crate) fn rescale(s: &mut Session, pane: HWND, main: HWND) -> bool {
    unsafe {
        let h = s.hwnd;
        if s.mode != Some(true) || h.is_null() || IsWindow(h) == 0 || GetParent(h) != pane || IsHungAppWindow(h) != 0 {
            return false;
        }
        let st = GetWindowLongPtrW(h, GWL_STYLE);
        SetParent(h, null_mut());
        SetWindowLongPtrW(h, GWL_STYLE, ((st as u32 & !WS_CHILD) | WS_POPUP) as isize);
        // có chủ là cửa sổ chính: không hiện nút trên thanh tác vụ trong lúc tách ra
        SetWindowLongPtrW(h, GWLP_HWNDPARENT, main as isize);
        let done = dpi_hop(h, main);
        SetWindowLongPtrW(h, GWLP_HWNDPARENT, 0);
        SetWindowLongPtrW(h, GWL_STYLE, st);
        SetParent(h, pane);
        done
    }
}

/// Luồng kiểm tra báo về: các tài khoản mà trang không phủ kín cửa sổ (kẹt tỉ lệ).
pub(crate) const WM_APP_RESCALE: u32 = 0x8000 + 21;
static STALE: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
static CHECKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn take_stale() -> Vec<String> {
    STALE.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default()
}

/// Bề rộng trang tính bằng điểm ảnh thật (innerWidth × devicePixelRatio, đã gồm cả mức thu phóng) lệch hẳn
/// bề rộng cửa sổ = Chrome đang vẽ theo tỉ lệ của màn khác.
fn page_mismatch(port: u16, h: HWND) -> Option<(i64, i32)> {
    let mut r: RECT = unsafe { std::mem::zeroed() };
    unsafe {
        if IsWindow(h) == 0 || GetWindowRect(h, &mut r) == 0 {
            return None;
        }
    }
    let win_w = r.right - r.left;
    if win_w < 300 {
        return None;
    }
    let mut c = cdp::Cdp::connect(port).ok()?;
    if c.wa {
        // WhatsApp: tài khoản ẩn cố ý dùng khung nhìn ảo (xem wa.rs)
        return None;
    }
    let v = c.eval_json("JSON.stringify({ w: Math.round(innerWidth * devicePixelRatio) })").ok()?;
    let page_w = v["w"].as_i64()?;
    (page_w > 0 && (page_w - win_w as i64).abs() > 40).then_some((page_w, win_w))
}

/// Kiểm tra (luồng riêng) các trang Zalo `(id, cổng DevTools, cửa sổ)`; trang nào lệch hai lần cách nhau 3 giây
/// thì báo về cửa sổ chính bằng WM_APP_RESCALE.
pub(crate) fn check_scale_async(main: HWND, targets: Vec<(String, u16, HWND)>) {
    use std::sync::atomic::Ordering;
    if targets.is_empty() || CHECKING.swap(true, Ordering::SeqCst) {
        return;
    }
    let main_i = main as isize;
    let targets: Vec<(String, u16, isize)> = targets.into_iter().map(|(id, p, h)| (id, p, h as isize)).collect();
    std::thread::spawn(move || {
        let mut bad = vec![];
        for (id, port, h) in targets {
            let h = h as HWND;
            if let Some((p1, w1)) = page_mismatch(port, h) {
                std::thread::sleep(Duration::from_secs(3));
                if page_mismatch(port, h).is_some() {
                    log(&format!("{id}: trang Zalo không phủ kín cửa sổ (trang {p1}px, cửa sổ {w1}px) — chỉnh lại tỉ lệ"));
                    bad.push(id);
                }
            }
        }
        if !bad.is_empty() {
            if let Ok(mut v) = STALE.lock() {
                v.extend(bad);
            }
            unsafe { PostMessageW(main_i as HWND, WM_APP_RESCALE, 0, 0) };
        }
        CHECKING.store(false, Ordering::SeqCst);
    });
}

/// Ẩn chú thích (tooltip) của Chrome thuộc các tài khoản đang ẩn. Trợ lý AI rê chuột ảo trong trang của tài khoản
/// ẩn nên Chrome hiện chú thích như "Biểu cảm", "Công cụ"; vì cửa sổ nằm ngoài khung nhìn, Windows đẩy chú thích
/// về mép màn hình và nó nằm kẹt ở đó đè lên danh sách tài khoản.
pub(crate) fn hide_stray_tips(main: HWND, pids: &HashSet<u32>) {
    struct Ctx<'a> {
        main: HWND,
        pids: &'a HashSet<u32>,
    }
    unsafe extern "system" fn cb(h: HWND, data: LPARAM) -> BOOL {
        let c = &*(data as *const Ctx);
        if IsWindowVisible(h) == 0 || GetWindow(h, GW_OWNER) != c.main {
            return 1;
        }
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TRANSPARENT == 0 || ex & WS_EX_TOPMOST == 0 {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, &mut pid);
        if c.pids.contains(&pid) {
            ShowWindow(h, SW_HIDE);
        }
        1
    }
    if pids.is_empty() {
        return;
    }
    let ctx = Ctx { main, pids };
    unsafe { EnumWindows(Some(cb), &ctx as *const _ as LPARAM) };
}

pub(crate) fn release(s: &mut Session) {
    unsafe {
        let h = s.hwnd;
        if h.is_null() || IsWindow(h) == 0 {
            s.mode = None;
            return;
        }
        match s.mode {
            Some(true) => {
                SetParent(h, null_mut());
                SetWindowLongPtrW(h, GWL_STYLE, s.orig_style);
                SetWindowLongPtrW(h, GWL_EXSTYLE, s.orig_exstyle);
                SetWindowPos(
                    h,
                    null_mut(),
                    80,
                    80,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            Some(false) => {
                SetWindowLongPtrW(h, GWLP_HWNDPARENT, 0);
                SetWindowLongPtrW(h, GWL_EXSTYLE, s.orig_exstyle);
            }
            None => {}
        }
        s.mode = None;
    }
}

/// Hiện cửa sổ Zalo của tài khoản đang chọn, phủ kín khung bên phải.
pub(crate) fn place(s: &mut Session, embed: bool, pane: HWND, main: HWND) {
    unsafe {
        let h = s.hwnd;
        if h.is_null() {
            return;
        }
        let mut pr: RECT = std::mem::zeroed();
        GetClientRect(pane, &mut pr);
        if embed {
            SetWindowPos(h, HWND_TOP, 0, 0, pr.right, pr.bottom, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        } else {
            if IsIconic(main) != 0 || IsWindowVisible(main) == 0 {
                return;
            }
            let mut wr: RECT = std::mem::zeroed();
            GetWindowRect(pane, &mut wr);
            SetWindowPos(
                h,
                null_mut(),
                wr.left,
                wr.top,
                wr.right - wr.left,
                wr.bottom - wr.top,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
            );
        }
    }
}

/// Cất cửa sổ Zalo của tài khoản không chọn.
/// Chế độ nhúng: vẫn "hiển thị" nhưng nằm ngoài khung nhìn để Zalo tiếp tục cập nhật.
pub(crate) fn park(s: &mut Session, embed: bool, pane: HWND) {
    unsafe {
        let h = s.hwnd;
        if h.is_null() {
            return;
        }
        if embed {
            let mut pr: RECT = std::mem::zeroed();
            GetClientRect(pane, &mut pr);
            let wd = pr.right.max(400);
            SetWindowPos(h, HWND_BOTTOM, -wd - 200, 0, wd, pr.bottom.max(300), SWP_NOACTIVATE | SWP_SHOWWINDOW);
        } else {
            ShowWindow(h, SW_HIDE);
        }
    }
}

/// Cửa sổ Zalo bị nhúng làm cửa sổ con sẽ không bao giờ nhận được tín hiệu "được kích hoạt"
/// từ Windows, nên Zalo (Chromium) không nhận bàn phím. Ta tự gửi tín hiệu kích hoạt + focus.
pub(crate) fn activate_child(h: HWND) {
    unsafe {
        if h.is_null() || IsWindow(h) == 0 {
            return;
        }
        PostMessageW(h, WM_NCACTIVATE, 1, 0);
        PostMessageW(h, WM_ACTIVATE, WA_ACTIVE as usize, 0);
        SetFocus(h);
    }
}

pub(crate) fn deactivate_child(h: HWND) {
    unsafe {
        if h.is_null() || IsWindow(h) == 0 {
            return;
        }
        PostMessageW(h, WM_ACTIVATE, WA_INACTIVE as usize, 0);
        PostMessageW(h, WM_NCACTIVATE, 0, 0);
    }
}

pub(crate) fn adopt(s: &mut Session, wi: &session::WinInfo, embed: bool, pane: HWND, main: HWND, is_sel: bool) {
    unsafe {
        s.hwnd = wi.hwnd;
        s.orig_style = GetWindowLongPtrW(wi.hwnd, GWL_STYLE);
        s.orig_exstyle = GetWindowLongPtrW(wi.hwnd, GWL_EXSTYLE);
        s.state = State::Running;
        s.ever_window = true;
        s.hidden_ticks = 0;
        log(&format!(
            "Gắn cửa sổ pid={} class='{}' title='{}' ({})",
            s.pid,
            wi.class,
            wi.title,
            if embed { "nhúng" } else { "gắn kèm" }
        ));
        apply_mode(s, embed, pane, main);
        if is_sel {
            place(s, embed, pane, main);
            PostMessageW(main, WM_APP_FOCUS, 0, 0);
        } else {
            park(s, embed, pane);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(l: i32, t: i32, r: i32, b: i32, dpi: u32) -> Monitor {
        Monitor { h: null_mut(), rc: RECT { left: l, top: t, right: r, bottom: b }, dpi }
    }

    /// Bố cục máy văn phòng (15/12/2026): màn chính 1080p, màn phải 1080p, màn 4K 175% ở phía trên.
    #[test]
    fn corner_spot_touches_only_target() {
        let mons = vec![
            mon(1920, 0, 3840, 1080, 96),
            mon(0, 0, 1920, 1080, 96),
            mon(0, -2160, 3840, 0, 168),
        ];
        let (w, h) = (800, 600);
        for i in 0..mons.len() {
            let (x, y) = corner_spot(&mons, i, w, h);
            let r = RECT { left: x, top: y, right: x + w, bottom: y + h };
            assert_eq!(overlap(&r, &mons[i].rc), 64, "màn {i}: phải chạm đúng 8×8 px");
            for (j, o) in mons.iter().enumerate() {
                if j != i {
                    assert_eq!(overlap(&r, &o.rc), 0, "màn {i}: không được chạm màn {j}");
                }
            }
        }
    }
}

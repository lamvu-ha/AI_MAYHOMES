//! Trang cấu hình hiện NGAY TRONG app, thay chỗ khung Zalo bên phải, thay vì bung thành cửa sổ rời.
//!
//! Mỗi trang (Trợ lý AI, Database dự án, Danh sách SĐT…) vốn là một hộp thoại có vòng lặp thông điệp riêng. `attach` lấy
//! cửa sổ hộp thoại đó làm cửa sổ con trong khung bên phải; `detach` trả lại khung cho Zalo. Mở trang từ trong trang
//! (Trợ lý AI → Quản lý dự án → Kho ảnh) thì xếp chồng, nút "← Quay lại" đưa về trang trước.
//!
//! Cửa sổ chính KHÔNG bị khóa khi đang mở trang: bấm tài khoản / nút ở cột trái thì trang tự đóng rồi làm việc vừa bấm.
//! Cấu trúc: host (thanh "Quay lại") > view (vùng cuộn được) > hộp thoại.

use std::cell::RefCell;

use windows_sys::Win32::UI::Controls::{SetScrollInfo, ShowScrollBar};

use super::*;

/// Việc vừa bấm ở cột trái, làm sau khi các trang đã đóng hết.
pub(crate) const WM_APP_PAGE_DONE: u32 = 0x8000 + 24;
/// Trang phải đóng trong chừng này thì việc đang chờ mới còn hiệu lực (trang đang bận có thể từ chối đóng).
const PENDING_TTL: Duration = Duration::from_millis(1500);
const TIMER_FOCUS: usize = 1;
const BAR: i32 = 40; // 96 DPI

struct Item {
    dlg: HWND,
    w: i32,
    h: i32,
    title: String,
    sx: i32,
    sy: i32,
    /// ô đang nhập trước khi mở trang con / chuyển sang app khác
    focus: HWND,
}

#[derive(Default)]
struct State {
    host: Option<HWND>,
    view: Option<HWND>,
    font: Option<HFONT>,
    stack: Vec<Item>,
    pending: Option<(Hit, Instant)>,
    hover: bool,
    seen_focus: Option<HWND>,
}

thread_local! {
    static ST: RefCell<State> = RefCell::new(State::default());
}

fn st<R>(f: impl FnOnce(&mut State) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

pub(crate) fn is_open() -> bool {
    st(|s| !s.stack.is_empty())
}

fn scale(h: HWND, v: i32) -> i32 {
    v * unsafe { GetDpiForWindow(h) }.max(96) as i32 / 96
}

/// Chỗ lớn nhất dành cho trang (rộng, cao — điểm ảnh thật): khung bên phải khi cột trái thu gọn, trừ thanh "Quay lại".
/// None = hộp thoại không nằm trong app.
pub(crate) fn room(owner: HWND) -> Option<(i32, i32)> {
    let main = hwnd_main();
    if main.is_null() || (owner != main && unsafe { IsChild(main, owner) } == 0) {
        return None;
    }
    let mut r: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(main, &mut r) };
    Some((r.right - scale(main, 72), r.bottom - scale(main, BAR)))
}

/// Tỉ lệ vẽ cho trang có kích thước thiết kế `cw`×`ch` (96 DPI): trang lớn hơn khung thì co lại cho vừa, nhưng không nhỏ
/// quá 85% để chữ còn dễ đọc (vẫn thiếu chỗ thì có thanh cuộn).
pub(crate) fn fit(owner: HWND, dpi: u32, cw: i32, ch: i32) -> f32 {
    let sc = dpi as f32 / 96.0;
    match room(owner) {
        Some((w, h)) => sc * shrink((w as f32 / sc, h as f32 / sc), (cw as f32, ch as f32)),
        None => sc,
    }
}

fn shrink(room: (f32, f32), want: (f32, f32)) -> f32 {
    // trừ hao 1 px vì các cạnh được làm tròn
    ((room.0 - 1.0) / want.0).min((room.1 - 1.0) / want.1).clamp(0.85, 1.0)
}

/// Hiện hộp thoại `dlg` thành trang trong app. Không nằm trong app (chạy thử riêng) thì hiện như hộp thoại thường.
pub(crate) unsafe fn attach(dlg: HWND, owner: HWND) {
    let main = hwnd_main();
    if main.is_null() || (owner != main && IsChild(main, owner) == 0) {
        EnableWindow(owner, 0);
        ShowWindow(dlg, SW_SHOW);
        return;
    }
    let mut c: RECT = std::mem::zeroed();
    GetClientRect(dlg, &mut c);
    let title = session::window_title(dlg);
    ensure_host(main);
    let (host, view) = st(|s| (s.host.unwrap_or(null_mut()), s.view.unwrap_or(null_mut())));

    let style = GetWindowLongPtrW(dlg, GWL_STYLE) as u32 & !(WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE);
    SetWindowLongPtrW(dlg, GWL_STYLE, (style | WS_CHILD | WS_CLIPSIBLINGS) as isize);
    let ex = GetWindowLongPtrW(dlg, GWL_EXSTYLE) as u32 & !(WS_EX_DLGMODALFRAME | WS_EX_WINDOWEDGE);
    SetWindowLongPtrW(dlg, GWL_EXSTYLE, ex as isize);
    SetParent(dlg, view);
    SetWindowPos(dlg, HWND_TOP, 0, 0, c.right, c.bottom, SWP_FRAMECHANGED | SWP_NOACTIVATE);

    let focus = GetFocus();
    let prev = st(|s| {
        let prev = s.stack.last_mut().map(|p| {
            if IsChild(p.dlg, focus) != 0 {
                p.focus = focus;
            }
            p.dlg
        });
        s.stack.push(Item { dlg, w: c.right, h: c.bottom, title, sx: 0, sy: 0, focus: null_mut() });
        s.pending = None;
        prev
    });
    // nhường khung bên phải (cất Zalo đang xem) + xếp host cho vừa
    with_app(|a| a.set_page(Some(c.right)));
    place_top();
    ShowWindow(dlg, SW_SHOW);
    if let Some(p) = prev {
        ShowWindow(p, SW_HIDE);
    }
    SetWindowPos(host, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
    InvalidateRect(host, null(), 0);
    SetTimer(view, TIMER_FOCUS, 150, None);
    SetFocus(dlg);
}

/// Đóng trang (gọi ngay trước khi hủy `dlg`): hiện lại trang trước, hết trang thì trả khung cho Zalo.
pub(crate) unsafe fn detach(dlg: HWND, owner: HWND) {
    let mine = st(|s| s.stack.iter().any(|i| i.dlg == dlg));
    if !mine {
        EnableWindow(owner, 1);
        SetForegroundWindow(owner);
        return;
    }
    let (host, view, prev, go) = st(|s| {
        s.stack.retain(|i| i.dlg != dlg);
        if s.pending.map(|(_, at)| at.elapsed() > PENDING_TTL).unwrap_or(false) {
            s.pending = None;
        }
        s.seen_focus = None;
        let prev = s.stack.last().map(|p| (p.dlg, p.w));
        (s.host.unwrap_or(null_mut()), s.view.unwrap_or(null_mut()), prev, s.pending.is_some())
    });
    if let Some((p, wd)) = prev {
        with_app(|a| a.set_page(Some(wd)));
        place_top();
        ShowWindow(p, SW_SHOW);
        ShowWindow(dlg, SW_HIDE);
        InvalidateRect(host, null(), 0);
        focus_back();
        if go {
            touch();
            PostMessageW(p, WM_CLOSE, 0, 0); // rời hẳn: đóng tiếp trang bên dưới
        }
        return;
    }
    KillTimer(view, TIMER_FOCUS);
    with_app(|a| a.set_page(None)); // Zalo hiện lại trước khi bỏ trang, khỏi chớp
    ShowWindow(host, SW_HIDE);
    ShowWindow(dlg, SW_HIDE);
    let main = hwnd_main();
    SetFocus(main);
    request_focus();
    if go {
        PostMessageW(main, WM_APP_PAGE_DONE, 0, 0);
    }
}

/// Đang mở trang mà bấm chỗ khác trong app: đóng trang trước, làm `hit` sau. Trả về false nếu không mở trang nào.
pub(crate) fn leave_then(hit: Hit) -> bool {
    let top = st(|s| {
        let d = s.stack.last().map(|i| i.dlg)?;
        s.pending = Some((hit, Instant::now()));
        Some(d)
    });
    if let Some(d) = top {
        unsafe { PostMessageW(d, WM_CLOSE, 0, 0) };
    }
    top.is_some()
}

pub(crate) fn take_pending() -> Option<Hit> {
    st(|s| s.pending.take().map(|(h, _)| h))
}

/// Người dùng chọn ở lại trang: bỏ việc đang chờ.
pub(crate) fn stay() {
    st(|s| s.pending = None);
}

/// Trang vừa hỏi người dùng xong và sắp đóng: tính lại hạn của việc đang chờ.
pub(crate) fn touch() {
    st(|s| {
        if let Some(p) = s.pending.as_mut() {
            p.1 = Instant::now();
        }
    });
}

/// App bị chuyển ra sau: nhớ ô đang nhập.
pub(crate) fn remember_focus() {
    let f = unsafe { GetFocus() };
    st(|s| {
        if let Some(i) = s.stack.last_mut() {
            if unsafe { IsChild(i.dlg, f) } != 0 {
                i.focus = f;
            }
        }
    });
}

/// Trả bàn phím cho trang đang mở. Trả về false nếu không mở trang nào.
pub(crate) fn focus_back() -> bool {
    let Some((dlg, f)) = st(|s| s.stack.last().map(|i| (i.dlg, i.focus))) else { return false };
    unsafe {
        let cur = GetFocus();
        if cur != dlg && IsChild(dlg, cur) == 0 {
            SetFocus(if !f.is_null() && IsWindow(f) != 0 && IsWindowVisible(f) != 0 { f } else { dlg });
        }
    }
    true
}

/// Khung bên phải đổi kích thước.
pub(crate) fn resize(r: &RECT) {
    let Some(host) = st(|s| s.host.filter(|_| !s.stack.is_empty())) else { return };
    unsafe { SetWindowPos(host, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE) };
}

unsafe fn ensure_host(main: HWND) {
    let font = make_font(scale(main, 14), 600, "Segoe UI");
    let old = st(|s| s.font.replace(font));
    if let Some(f) = old {
        DeleteObject(f as _);
    }
    if st(|s| s.host.is_some()) {
        return;
    }
    let hinst = GetModuleHandleW(null());
    let (hc, vc) = (w("MinhlandChatPage"), w("MinhlandChatPageView"));
    for (name, proc_) in [(&hc, host_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT), (&vc, view_proc)] {
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(proc_);
        wc.hInstance = hinst;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hbrBackground = GetStockObject(WHITE_BRUSH) as HBRUSH;
        wc.lpszClassName = name.as_ptr();
        RegisterClassExW(&wc);
    }
    let host =
        CreateWindowExW(0, hc.as_ptr(), null(), WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS, 0, 0, 10, 10, main, null_mut(), hinst, null());
    let view = CreateWindowExW(
        0,
        vc.as_ptr(),
        null(),
        WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_HSCROLL | WS_VSCROLL,
        0,
        0,
        10,
        10,
        host,
        null_mut(),
        hinst,
        null(),
    );
    st(|s| {
        s.host = Some(host);
        s.view = Some(view);
    });
}

/// Phần nhìn thấy được (rộng, cao) sau khi trừ thanh cuộn, và có cần thanh ngang / dọc không.
fn viewport(full: (i32, i32), content: (i32, i32), bar: (i32, i32)) -> ((i32, i32), bool, bool) {
    let (mut hs, mut vs) = (false, false);
    for _ in 0..2 {
        vs = content.1 > full.1 - if hs { bar.1 } else { 0 };
        hs = content.0 > full.0 - if vs { bar.0 } else { 0 };
    }
    ((full.0 - if vs { bar.0 } else { 0 }, full.1 - if hs { bar.1 } else { 0 }), hs, vs)
}

/// Đặt trang trên cùng vào giữa vùng cuộn, theo vị trí cuộn hiện tại.
unsafe fn place_top() {
    let Some((view, dlg, cw, ch, sx, sy)) = st(|s| {
        let v = s.view?;
        s.stack.last().map(|i| (v, i.dlg, i.w, i.h, i.sx, i.sy))
    }) else {
        return;
    };
    let mut r: RECT = std::mem::zeroed();
    GetWindowRect(view, &mut r);
    let sb = (GetSystemMetrics(SM_CXVSCROLL), GetSystemMetrics(SM_CYHSCROLL));
    let ((vw, vh), hs, vs) = viewport((r.right - r.left, r.bottom - r.top), (cw, ch), sb);
    let (sx, sy) = (sx.clamp(0, (cw - vw).max(0)), sy.clamp(0, (ch - vh).max(0)));
    st(|s| {
        if let Some(i) = s.stack.last_mut() {
            i.sx = sx;
            i.sy = sy;
        }
    });
    for (which, on, total, page, pos) in [(SB_HORZ, hs, cw, vw, sx), (SB_VERT, vs, ch, vh, sy)] {
        ShowScrollBar(view, which, on as i32);
        if on {
            let mut si: SCROLLINFO = std::mem::zeroed();
            si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
            si.fMask = SIF_RANGE | SIF_PAGE | SIF_POS;
            si.nMax = total - 1;
            si.nPage = page.max(1) as u32;
            si.nPos = pos;
            SetScrollInfo(view, which, &si, 1);
        }
    }
    let x = if hs { -sx } else { (vw - cw) / 2 };
    SetWindowPos(dlg, null_mut(), x, -sy, cw, ch, SWP_NOZORDER | SWP_NOACTIVATE);
}

unsafe fn scroll_by(dx: i32, dy: i32) {
    st(|s| {
        if let Some(i) = s.stack.last_mut() {
            i.sx += dx;
            i.sy += dy;
        }
    });
    place_top();
}

/// Bấm Tab tới ô nằm ngoài vùng nhìn thấy: cuộn tới ô đó (chỉ khi ô nhập vừa đổi, không giằng với con lăn chuột).
unsafe fn follow_focus(view: HWND) {
    let f = GetFocus();
    let Some(dlg) = st(|s| {
        let d = s.stack.last().map(|i| i.dlg)?;
        (s.seen_focus.replace(f) != Some(f)).then_some(d)
    }) else {
        return;
    };
    if f == dlg || IsChild(dlg, f) == 0 {
        return;
    }
    let (mut fr, mut vr): (RECT, RECT) = (std::mem::zeroed(), std::mem::zeroed());
    GetWindowRect(f, &mut fr);
    GetClientRect(view, &mut vr);
    let mut o = POINT { x: 0, y: 0 };
    ClientToScreen(view, &mut o);
    let step = |lo: i32, hi: i32, size: i32| if lo < 0 { lo - 8 } else if hi > size { (hi - size + 8).min(lo) } else { 0 };
    let dx = step(fr.left - o.x, fr.right - o.x, vr.right);
    let dy = step(fr.top - o.y, fr.bottom - o.y, vr.bottom);
    if dx != 0 || dy != 0 {
        scroll_by(dx, dy);
    }
}

fn back_label() -> String {
    st(|s| match s.stack.len() {
        0 | 1 => "←  Quay lại Zalo".to_string(),
        n => format!("←  Quay lại {}", s.stack[n - 2].title),
    })
}

unsafe extern "system" fn host_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            if let Some(view) = st(|s| s.view) {
                let b = scale(hwnd, BAR);
                MoveWindow(view, 0, b, lo(lp).max(0), (hi(lp) - b).max(0), 1);
                place_top();
            }
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut cr);
            let b = scale(hwnd, BAR);
            let label = back_label();
            let (font, hover) = st(|s| (s.font.unwrap_or(null_mut()), s.hover));
            let mut cv = Canvas::new(hdc);
            cv.fill_rect(rc(0, 0, cr.right, b), if hover { C_HOVER } else { C_BG });
            cv.fill_rect(rc(0, b - 1, cr.right, b), C_LINE);
            cv.text(rc(scale(hwnd, 20), 0, cr.right, b), &label, font, C_ACCENT, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
            cv.finish();
            EndPaint(hwnd, &ps);
            0
        }
        WM_MOUSEMOVE | WM_MOUSELEAVE_X => {
            let over = msg == WM_MOUSEMOVE;
            if over {
                track_leave(hwnd);
            }
            if st(|s| std::mem::replace(&mut s.hover, over)) != over {
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_SETCURSOR if wp as HWND == hwnd => {
            SetCursor(LoadCursorW(null_mut(), IDC_HAND));
            1
        }
        WM_LBUTTONUP => {
            if let Some(d) = st(|s| s.stack.last().map(|i| i.dlg)) {
                PostMessageW(d, WM_CLOSE, 0, 0);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn view_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            follow_focus(hwnd);
            0
        }
        WM_MOUSEWHEEL => {
            let d = ((wp >> 16) & 0xFFFF) as i16 as i32;
            scroll_by(0, -d * scale(hwnd, 60) / 120);
            0
        }
        WM_VSCROLL | WM_HSCROLL => {
            let which = if msg == WM_VSCROLL { SB_VERT } else { SB_HORZ };
            let mut si: SCROLLINFO = std::mem::zeroed();
            si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
            si.fMask = SIF_ALL;
            GetScrollInfo(hwnd, which, &mut si);
            let d = match (wp & 0xFFFF) as i32 {
                SB_LINEUP => -scale(hwnd, 40),
                SB_LINEDOWN => scale(hwnd, 40),
                SB_PAGEUP => -(si.nPage as i32),
                SB_PAGEDOWN => si.nPage as i32,
                SB_THUMBTRACK | SB_THUMBPOSITION => si.nTrackPos - si.nPos,
                _ => 0,
            };
            if which == SB_VERT {
                scroll_by(0, d);
            } else {
                scroll_by(d, 0);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::{shrink, viewport};

    #[test]
    fn shrinks_only_oversized_pages() {
        assert_eq!(shrink((1192.0, 742.0), (720.0, 740.0)), 1.0);
        let s = shrink((1192.0, 741.0), (1300.0, 700.0));
        assert!(s < 0.92 && 1300.0 * s <= 1192.0);
        assert_eq!(shrink((500.0, 400.0), (1300.0, 700.0)), 0.85);
    }

    #[test]
    fn scrollbars_only_when_needed() {
        assert_eq!(viewport((1000, 700), (720, 600), (17, 17)), ((1000, 700), false, false));
        assert_eq!(viewport((1000, 700), (720, 840), (17, 17)), ((983, 700), false, true));
        assert_eq!(viewport((1000, 700), (1300, 600), (17, 17)), ((1000, 683), true, false));
        // vừa khít bề ngang, nhưng thanh dọc lấy mất chỗ -> cần cả thanh ngang
        assert_eq!(viewport((1000, 700), (995, 840), (17, 17)), ((983, 683), true, true));
    }
}

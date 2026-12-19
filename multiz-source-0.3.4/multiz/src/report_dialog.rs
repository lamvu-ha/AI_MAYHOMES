//! Hộp thoại "Báo khách phản hồi chiến dịch": bật / tắt, tài khoản gửi báo, người nhận, số phút gom phản hồi.
//! Lưu vào report.json (report.rs đọc lại mỗi lần nên có hiệu lực ngay, không cần khởi động lại).

use std::cell::RefCell;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Controls::EM_SETCUEBANNER;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::*;
use crate::report::{self, ReportCfg};
use crate::util::{from_w, w};

const SS_LEFT_X: u32 = 0x0000;
const SS_NOPREFIX_X: u32 = 0x0080;
const BS_AUTOCHECKBOX_X: u32 = 0x0003;
const CBS_DROPDOWNLIST_X: u32 = 0x0003;
const ES_NUMBER_X: u32 = 0x2000;
const BM_GETCHECK_X: u32 = 0x00F0;
const BM_SETCHECK_X: u32 = 0x00F1;
const CB_ADDSTRING_X: u32 = 0x0143;
const CB_GETCURSEL_X: u32 = 0x0147;
const CB_SETCURSEL_X: u32 = 0x014E;

const ID_SAVE: i32 = 3201;
const ID_CLOSE: i32 = 3202;
const ID_NOW: i32 = 3203;
const ID_EXPORT: i32 = 3204;
const TIMER_STATUS: usize = 9;

const CW: i32 = 600;
const CH: i32 = 470;
const LX: i32 = 24;
const LW: i32 = 230;
const FX: i32 = 262;
const FW: i32 = CW - FX - LX;

/// mặc định khi chưa từng đặt
const DEFAULT_MINUTES: u32 = 3;

struct Dlg {
    sc: f32,
    done: bool,
    font: HFONT,
    font_b: HFONT,
    /// tài khoản Zalo cá nhân: (id, tên)
    accs: Vec<(String, String)>,
    enabled: HWND,
    from_acc: HWND,
    to_name: HWND,
    to_acc: HWND,
    from_name: HWND,
    minutes: HWND,
    status: HWND,
    grays: Vec<HWND>,
    /// cấu hình lúc mở (giữ to_uid nếu người nhận không đổi)
    orig: ReportCfg,
}

thread_local! {
    static DLG: RefCell<Option<Dlg>> = const { RefCell::new(None) };
}

fn s(sc: f32, v: i32) -> i32 {
    (v as f32 * sc).round() as i32
}

unsafe fn get_text(h: HWND) -> String {
    let n = GetWindowTextLengthW(h).max(0) as usize;
    let mut buf = vec![0u16; n + 1];
    GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..n])
}

unsafe fn set_text(h: HWND, t: &str) {
    let v = w(t);
    SetWindowTextW(h, v.as_ptr());
}

unsafe fn msg(hwnd: HWND, t: &str, icon: u32) {
    let tt = w(t);
    let c = w("Báo khách phản hồi");
    MessageBoxW(hwnd, tt.as_ptr(), c.as_ptr(), MB_OK | icon);
}

fn status_text() -> String {
    let (n, first) = report::pending();
    let h = report::history();
    let people = h.iter().map(|s| s.item.phone.as_str()).collect::<std::collections::HashSet<_>>().len();
    let done = if h.is_empty() { String::new() } else { format!(" Đã báo tổng cộng: {people} khách ({} lượt báo).", h.len()) };
    if n == 0 {
        return format!("Chưa có khách nào chờ báo.{done}");
    }
    let waited = first.map(|f| crate::campaign::unix_now().saturating_sub(f) / 60).unwrap_or(0);
    let min = report::cfg().batch_minutes.max(1) as u64;
    if waited >= min {
        format!("Đang chờ báo: {n} khách — đã đủ {min} phút, sẽ gửi ở lượt kế tiếp của tài khoản gửi báo.{done}")
    } else {
        format!("Đang chờ báo: {n} khách — khách sớm nhất đã chờ {waited} phút, còn khoảng {} phút nữa thì báo.{done}", min - waited)
    }
}

/// Đọc các ô thành cấu hình; Err = thông báo cho người dùng.
unsafe fn collect(d: &Dlg) -> Result<ReportCfg, String> {
    let mut c = d.orig.clone();
    c.enabled = SendMessageW(d.enabled, BM_GETCHECK_X, 0, 0) == 1;
    let fi = SendMessageW(d.from_acc, CB_GETCURSEL_X, 0, 0);
    c.from_acc = if fi >= 0 { d.accs.get(fi as usize).map(|a| a.0.clone()).unwrap_or_default() } else { String::new() };
    // ô "người nhận trong app": mục 0 = không có
    let ti = SendMessageW(d.to_acc, CB_GETCURSEL_X, 0, 0);
    c.to_acc = if ti >= 1 { d.accs.get(ti as usize - 1).map(|a| a.0.clone()).unwrap_or_default() } else { String::new() };
    let to_name = get_text(d.to_name).trim().to_string();
    if to_name != d.orig.to_name {
        c.to_uid.clear(); // đổi người nhận: mở theo tên mới
    }
    c.to_name = to_name;
    c.from_name = get_text(d.from_name).trim().to_string();
    let m: u32 = get_text(d.minutes).trim().parse().map_err(|_| "Số phút gom phản hồi phải là một số từ 1 đến 120.".to_string())?;
    if !(1..=120).contains(&m) {
        return Err("Số phút gom phản hồi phải từ 1 đến 120.".into());
    }
    c.batch_minutes = m;
    if c.enabled {
        if c.from_acc.is_empty() {
            return Err("Chọn tài khoản gửi báo.".into());
        }
        if c.to_name.is_empty() {
            return Err("Nhập tên hội thoại người nhận (đúng như tên hiện trong danh sách chat của tài khoản gửi báo).".into());
        }
        if c.to_acc == c.from_acc {
            return Err("Tài khoản nhận báo phải khác tài khoản gửi báo.".into());
        }
    }
    Ok(c)
}

/// Xuất các khách tài khoản gửi báo đã báo ra file Excel (tên, SĐT, tin khách nhắn…), hỏi có mở file không.
unsafe fn export(hwnd: HWND) {
    if report::history().is_empty() {
        msg(
            hwnd,
            "Chưa có khách nào trong lịch sử đã báo.\n\nLịch sử được ghi từ bản cập nhật này: mỗi lần tài khoản gửi báo gửi tin tổng hợp, \
             các khách trong tin sẽ được lưu lại để xuất Excel.",
            MB_ICONINFORMATION,
        );
        return;
    }
    let mut file = [0u16; 1024];
    let today = crate::memory::now_str();
    let def = w(&format!("bao-khach-phan-hoi-{}.xlsx", today.get(..10).unwrap_or("")));
    file[..def.len()].copy_from_slice(&def);
    let filter: Vec<u16> = "Excel (*.xlsx)\0*.xlsx\0\0".encode_utf16().collect();
    let title = w("Xuất khách đã báo ra Excel");
    let ext = w("xlsx");
    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = hwnd;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file.as_mut_ptr();
    ofn.nMaxFile = file.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.lpstrDefExt = ext.as_ptr();
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if GetSaveFileNameW(&mut ofn) == 0 {
        return;
    }
    let path = from_w(&file);
    let (bytes, n) = report::history_xlsx();
    if let Err(e) = std::fs::write(&path, bytes) {
        msg(hwnd, &format!("Không ghi được file (file có đang mở trong Excel không?): {e}"), MB_ICONWARNING);
        return;
    }
    crate::util::log(&format!("Báo phản hồi: đã xuất {n} khách ra {path}"));
    let tt = w(&format!("Đã xuất {n} khách (mỗi khách một dòng) ra\n{path}\n\nMở file bây giờ?"));
    let c = w("Báo khách phản hồi");
    if MessageBoxW(hwnd, tt.as_ptr(), c.as_ptr(), MB_YESNO | MB_ICONINFORMATION) == IDYES {
        let op = w("open");
        let f = w(&path);
        windows_sys::Win32::UI::Shell::ShellExecuteW(null_mut(), op.as_ptr(), f.as_ptr(), null(), null(), SW_SHOWNORMAL);
    }
}

unsafe fn on_command(hwnd: HWND, id: i32) {
    match id {
        ID_SAVE => {
            let r = DLG.with(|dd| dd.borrow().as_ref().map(|d| collect(d)));
            let Some(r) = r else { return };
            match r.and_then(|c| report::save_cfg(&c).map(|_| c)) {
                Ok(c) => {
                    crate::util::log(&format!(
                        "Báo phản hồi: đã lưu cài đặt ({}, gom {} phút)",
                        if c.enabled { "bật" } else { "tắt" },
                        c.batch_minutes
                    ));
                    DLG.with(|dd| {
                        if let Some(d) = dd.borrow_mut().as_mut() {
                            d.orig = c;
                            set_text(d.status, &status_text());
                        }
                    });
                    msg(hwnd, "Đã lưu. Cài đặt có hiệu lực ngay.", MB_ICONINFORMATION);
                }
                Err(e) => msg(hwnd, &e, MB_ICONWARNING),
            }
        }
        ID_NOW => {
            let n = report::flush_now();
            if n == 0 {
                msg(hwnd, "Chưa có khách nào chờ báo.", MB_ICONINFORMATION);
            } else {
                msg(hwnd, &format!("{n} khách sẽ được báo ở lượt kế tiếp của tài khoản gửi báo (thường trong 1 phút)."), MB_ICONINFORMATION);
            }
            DLG.with(|dd| {
                if let Some(d) = dd.borrow().as_ref() {
                    set_text(d.status, &status_text());
                }
            });
        }
        ID_EXPORT => export(hwnd),
        ID_CLOSE => DLG.with(|d| {
            if let Some(d) = d.borrow_mut().as_mut() {
                d.done = true;
            }
        }),
        _ => {}
    }
}

unsafe extern "system" fn dlg_proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut cr);
            let mut cv = Canvas::new(hdc);
            cv.fill_rect(cr, 0xFFFFFF);
            DLG.with(|d| {
                if let Ok(d) = d.try_borrow() {
                    if let Some(d) = d.as_ref() {
                        let sc = d.sc;
                        cv.text(rc(s(sc, LX), s(sc, 12), cr.right - s(sc, 24), s(sc, 42)), "Báo khách phản hồi chiến dịch", d.font_b, 0x111827, DT_SINGLELINE | DT_VCENTER);
                        let ly = s(sc, 368);
                        cv.fill_rect(rc(s(sc, LX), ly, cr.right - s(sc, 24), ly + 1), 0xE6E8EB);
                    }
                }
            });
            cv.finish();
            EndPaint(hwnd, &ps);
            0
        }
        WM_CTLCOLORSTATIC => {
            let ctl = lp as HWND;
            let (gray, status) = DLG.with(|d| {
                d.try_borrow().ok().and_then(|d| d.as_ref().map(|d| (d.grays.contains(&ctl), d.status == ctl))).unwrap_or((false, false))
            });
            SetBkColor(wp as HDC, cref(0xFFFFFF));
            let col = if status { 0x1D4ED8 } else if gray { 0x6B7280 } else { 0x1F2937 };
            SetTextColor(wp as HDC, cref(col));
            GetStockObject(WHITE_BRUSH) as LRESULT
        }
        WM_TIMER if wp == TIMER_STATUS => {
            DLG.with(|dd| {
                if let Ok(d) = dd.try_borrow() {
                    if let Some(d) = d.as_ref() {
                        set_text(d.status, &status_text());
                    }
                }
            });
            0
        }
        WM_COMMAND => {
            on_command(hwnd, (wp & 0xFFFF) as i32);
            0
        }
        WM_CLOSE => {
            DLG.with(|d| {
                if let Some(d) = d.borrow_mut().as_mut() {
                    d.done = true;
                }
            });
            0
        }
        _ => DefWindowProcW(hwnd, m, wp, lp),
    }
}

/// Mở hộp thoại. `accs` = các tài khoản Zalo cá nhân (id, tên).
pub fn open(owner: HWND, accs: Vec<(String, String)>) {
    if DLG.with(|d| d.try_borrow().map(|d| d.is_some()).unwrap_or(true)) {
        return; // đang mở
    }
    unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = w("MinhlandChatReportDialog");
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(dlg_proc);
        wc.hInstance = hinst;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hbrBackground = GetStockObject(WHITE_BRUSH) as HBRUSH;
        wc.lpszClassName = cls.as_ptr();
        RegisterClassExW(&wc);

        let dpi = GetDpiForWindow(owner).max(96);
        let sc = dpi as f32 / 96.0;
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
        let mut r = rc(0, 0, s(sc, CW), s(sc, CH));
        AdjustWindowRectExForDpi(&mut r, style, 0, WS_EX_DLGMODALFRAME, dpi);
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let mut or: RECT = std::mem::zeroed();
        GetWindowRect(owner, &mut or);
        let x = or.left + ((or.right - or.left) - ww) / 2;
        let y = (or.top + ((or.bottom - or.top) - wh) / 2).max(or.top);
        let title = w("Báo khách phản hồi");
        let dlg = CreateWindowExW(WS_EX_DLGMODALFRAME, cls.as_ptr(), title.as_ptr(), style, x, y, ww, wh, owner, null_mut(), hinst, null());
        let font = make_font(s(sc, 14), 400, "Segoe UI");
        let font_b = make_font(s(sc, 16), 600, "Segoe UI");
        let mk = |class: &str, text: &str, st: u32, x: i32, y: i32, wd: i32, ht: i32, id: i32| -> HWND {
            let c = w(class);
            let t = w(text);
            let h = CreateWindowExW(0, c.as_ptr(), t.as_ptr(), WS_CHILD | WS_VISIBLE | st, s(sc, x), s(sc, y), s(sc, wd), s(sc, ht), dlg, id as isize as HMENU, hinst, null());
            SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
            h
        };
        let label = |t: &str, y: i32| mk("STATIC", t, SS_LEFT_X | SS_NOPREFIX_X, LX, y + 5, LW, 22, -1);
        let note = |t: &str, x: i32, y: i32, wd: i32, ht: i32| mk("STATIC", t, SS_LEFT_X | SS_NOPREFIX_X, x, y, wd, ht, -1);
        let edit = |x: i32, y: i32, wd: i32, extra: u32| mk("EDIT", "", WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32 | extra, x, y, wd, 28, 0);
        let combo = |y: i32| mk("COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST_X, FX, y, FW, 300, 0);
        let btn = |t: &str, x: i32, y: i32, wd: i32, id: i32| mk("BUTTON", t, WS_TABSTOP | BS_PUSHBUTTON as u32, x, y, wd, 32, id);

        let n0 = note(
            "Khi khách chiến dịch nhắn lại, app gom các phản hồi rồi để MỘT tài khoản gửi một tin tổng hợp cho người nhận. \
             Các tài khoản chạy chiến dịch không phải nhắn gì.",
            LX,
            48,
            CW - LX * 2,
            40,
        );
        let enabled = mk("BUTTON", "Bật báo khách phản hồi", WS_TABSTOP | BS_AUTOCHECKBOX_X, LX, 98, 300, 26, 0);
        label("Tài khoản gửi báo", 136);
        let from_acc = combo(136);
        label("Gửi tới hội thoại", 176);
        let to_name = edit(FX, 176, FW, 0);
        let cue = w("tên người nhận trong danh sách chat của tài khoản gửi báo");
        SendMessageW(to_name, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
        label("Người nhận cũng chạy trong app", 216);
        let to_acc = combo(216);
        label("Tên tài khoản gửi báo ở máy nhận", 256);
        let from_name = edit(FX, 256, FW, 0);
        let cue2 = w("để tài khoản nhận không tự trả lời tin báo");
        SendMessageW(from_name, EM_SETCUEBANNER, 1, cue2.as_ptr() as LPARAM);
        label("Gom phản hồi trong", 296);
        let minutes = edit(FX, 296, 70, ES_NUMBER_X);
        let n1 = note("phút (1–120). Khách phản hồi đầu tiên chờ chừng này phút, các khách tới sau được gộp chung một tin.", FX + 80, 294, FW - 80, 40);

        let status = note("", LX, 380, CW - LX * 2, 40);
        btn("Báo ngay", LX, CH - 52, 120, ID_NOW);
        btn("Xuất Excel…", LX + 130, CH - 52, 130, ID_EXPORT);
        btn("Lưu", CW - LX - 110 * 2 - 10, CH - 52, 110, ID_SAVE);
        btn("Đóng", CW - LX - 110, CH - 52, 110, ID_CLOSE);

        // nạp cấu hình hiện tại
        let c = report::cfg();
        let none = w("(không — người nhận ở máy / điện thoại khác)");
        SendMessageW(to_acc, CB_ADDSTRING_X, 0, none.as_ptr() as LPARAM);
        for (_, name) in &accs {
            let t = w(name);
            SendMessageW(from_acc, CB_ADDSTRING_X, 0, t.as_ptr() as LPARAM);
            SendMessageW(to_acc, CB_ADDSTRING_X, 0, t.as_ptr() as LPARAM);
        }
        if let Some(i) = accs.iter().position(|a| a.0 == c.from_acc) {
            SendMessageW(from_acc, CB_SETCURSEL_X, i, 0);
        }
        let ti = accs.iter().position(|a| a.0 == c.to_acc).map(|i| i + 1).unwrap_or(0);
        SendMessageW(to_acc, CB_SETCURSEL_X, ti, 0);
        SendMessageW(enabled, BM_SETCHECK_X, if c.enabled { 1 } else { 0 }, 0);
        set_text(to_name, &c.to_name);
        set_text(from_name, &c.from_name);
        set_text(minutes, &(if c.batch_minutes == 0 { DEFAULT_MINUTES } else { c.batch_minutes }).to_string());
        set_text(status, &status_text());

        let d = Dlg { sc, done: false, font, font_b, accs, enabled, from_acc, to_name, to_acc, from_name, minutes, status, grays: vec![n0, n1], orig: c };
        DLG.with(|dd| *dd.borrow_mut() = Some(d));
        SetTimer(dlg, TIMER_STATUS, 15000, None);

        EnableWindow(owner, 0);
        ShowWindow(dlg, SW_SHOW);
        let mut m: MSG = std::mem::zeroed();
        loop {
            let done = DLG.with(|d| d.borrow().as_ref().map(|d| d.done).unwrap_or(true));
            if done {
                break;
            }
            if GetMessageW(&mut m, null_mut(), 0, 0) <= 0 {
                PostQuitMessage(0);
                break;
            }
            if m.message == WM_KEYDOWN && m.wParam == VK_ESCAPE as usize && (m.hwnd == dlg || IsChild(dlg, m.hwnd) != 0) {
                DLG.with(|d| {
                    if let Some(d) = d.borrow_mut().as_mut() {
                        d.done = true;
                    }
                });
                continue;
            }
            if IsDialogMessageW(dlg, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        KillTimer(dlg, TIMER_STATUS);
        EnableWindow(owner, 1);
        DestroyWindow(dlg);
        SetForegroundWindow(owner);
        if let Some(d) = DLG.with(|d| d.borrow_mut().take()) {
            DeleteObject(d.font as _);
            DeleteObject(d.font_b as _);
        }
    }
}

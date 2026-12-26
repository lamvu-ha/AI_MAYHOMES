//! Trang "Sửa tài liệu": sửa tiêu đề / nội dung một tài liệu của Database dự án rồi lưu (chia chunk lại, tạo vector lại
//! cho phần có thay đổi).

use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::database_du_an as db;
use crate::gfx::*;
use crate::util::w;

const SS_LEFT: u32 = 0x0000;
const SS_NOPREFIX: u32 = 0x0080;
const ID_SAVE: i32 = 4201;
const ID_CLOSE: i32 = 4202;
const ID_FIND: i32 = 4203;
const WM_PROGRESS: u32 = 0x8000 + 50;
const WM_SAVED: u32 = 0x8000 + 51;

const CW: i32 = 900;
const CH: i32 = 760;

static PROGRESS: Mutex<Option<String>> = Mutex::new(None);
static RESULT: Mutex<Option<Result<(usize, usize), String>>> = Mutex::new(None);

struct Ed {
    sc: f32,
    done: bool,
    busy: bool,
    font: HFONT,
    font_b: HFONT,
    heading: String,
    project_id: String,
    doc_id: String,
    title: HWND,
    find: HWND,
    found: HWND,
    text: HWND,
    note: HWND,
    savebtn: HWND,
    closebtn: HWND,
    /// (tiêu đề, nội dung) lúc mở — để biết có thay đổi chưa lưu
    opened: (String, String),
    saved: Option<(usize, usize)>,
}

thread_local! {
    static ED: RefCell<Option<Ed>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Ed) -> R) -> Option<R> {
    ED.with(|e| e.try_borrow_mut().ok().and_then(|mut e| e.as_mut().map(f)))
}

fn s(sc: f32, v: i32) -> i32 {
    (v as f32 * sc).round() as i32
}

/// Chữ trong ô, giữ nguyên "\r\n" (vị trí con trỏ của ô nhập tính cả "\r").
unsafe fn raw_text(h: HWND) -> Vec<u16> {
    let n = GetWindowTextLengthW(h).max(0) as usize;
    let mut buf = vec![0u16; n + 1];
    let got = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
    buf.truncate(got);
    buf
}

unsafe fn get_text(h: HWND) -> String {
    String::from_utf16_lossy(&raw_text(h)).replace("\r\n", "\n")
}

unsafe fn set_text(h: HWND, t: &str) {
    let v = w(&t.replace("\r\n", "\n").replace('\n', "\r\n"));
    SetWindowTextW(h, v.as_ptr());
}

unsafe fn msgbox(hwnd: HWND, t: &str, flags: u32) -> i32 {
    let (t, c) = (w(t), w("Sửa tài liệu"));
    MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), flags)
}

/// Tìm `query` (không phân biệt hoa thường, dấu) từ vị trí `from`; hết văn bản thì quay lại đầu.
/// Vị trí tính theo đơn vị UTF-16 như ô nhập của Windows. Trả về (đầu, cuối, thứ mấy, tổng số chỗ khớp).
fn find_next(text: &[u16], query: &str, from: usize) -> Option<(usize, usize, usize, usize)> {
    let q: Vec<char> = crate::chunk_viewer::plain(query.trim()).chars().collect();
    if q.is_empty() {
        return None;
    }
    // chữ đã bỏ dấu, kèm vị trí đầu / cuối của ký tự gốc
    let mut hay: Vec<(char, usize, usize)> = Vec::with_capacity(text.len());
    let mut at = 0;
    for c in char::decode_utf16(text.iter().copied()).map(|c| c.unwrap_or('\u{FFFD}')) {
        let end = at + c.len_utf16();
        if c.is_ascii() {
            hay.push((c.to_ascii_lowercase(), at, end));
        } else {
            hay.extend(crate::chunk_viewer::plain(c.encode_utf8(&mut [0; 4])).chars().map(|p| (p, at, end)));
        }
        at = end;
    }
    let hits: Vec<(usize, usize)> =
        hay.windows(q.len()).filter(|v| v.iter().zip(&q).all(|(a, b)| a.0 == *b)).map(|v| (v[0].1, v[q.len() - 1].2)).collect();
    let i = hits.iter().position(|h| h.0 >= from).unwrap_or(0);
    hits.get(i).map(|h| (h.0, h.1, i + 1, hits.len()))
}

unsafe fn do_find() {
    let Some((text, find, found)) = with(|e| (e.text, e.find, e.found)) else { return };
    let q = get_text(find);
    if q.trim().is_empty() {
        set_text(found, "");
        SetFocus(find);
        return;
    }
    let (mut a, mut b) = (0u32, 0u32);
    SendMessageW(text, EM_GETSEL, &mut a as *mut _ as WPARAM, &mut b as *mut _ as LPARAM);
    match find_next(&raw_text(text), &q, b as usize) {
        Some((x, y, i, n)) => {
            SendMessageW(text, EM_SETSEL, x, y as LPARAM);
            SendMessageW(text, EM_SCROLLCARET, 0, 0);
            set_text(found, &format!("{i} / {n}"));
        }
        None => set_text(found, "Không tìm thấy"),
    }
}

unsafe fn set_busy(e: &mut Ed, busy: bool) {
    e.busy = busy;
    EnableWindow(e.savebtn, (!busy) as i32);
    EnableWindow(e.closebtn, (!busy) as i32);
    for h in [e.title, e.text] {
        SendMessageW(h, EM_SETREADONLY, busy as usize, 0);
    }
}

unsafe fn is_dirty() -> bool {
    with(|e| get_text(e.title) != e.opened.0 || get_text(e.text) != e.opened.1).unwrap_or(false)
}

/// Lưu ở luồng nền; xong thì WM_SAVED đóng trang.
unsafe fn do_save(hwnd: HWND) {
    if !is_dirty() {
        with(|e| e.done |= !e.busy);
        return;
    }
    let job = with(|e| {
        if e.busy {
            return None;
        }
        set_busy(e, true);
        Some((e.project_id.clone(), e.doc_id.clone(), get_text(e.title), get_text(e.text), e.note))
    });
    let Some(Some((pid, did, title, text, note))) = job else { return };
    set_text(note, "Đang lưu…"); // ngoài `with`: ô chữ vẽ lại ngay và cần đọc ED để lấy màu
    let conn = crate::ai::AiConfig::load().connection;
    let target = hwnd as isize;
    std::thread::spawn(move || {
        let r = db::update_document(&pid, &did, &title, &text, &conn.ollama_url, &conn.embed_model, |m| {
            if let Ok(mut p) = PROGRESS.lock() {
                *p = Some(m);
            }
            unsafe { PostMessageW(target as HWND, WM_PROGRESS, 0, 0) };
        });
        if let Ok(mut a) = RESULT.lock() {
            *a = Some(r);
        }
        unsafe { PostMessageW(target as HWND, WM_SAVED, 0, 0) };
    });
}

/// Rời trang: còn thay đổi chưa lưu thì hỏi. Đang lưu thì ở lại, lưu xong trang tự đóng.
unsafe fn ask_close(hwnd: HWND) {
    if with(|e| e.busy).unwrap_or(true) {
        return;
    }
    if is_dirty() {
        match msgbox(hwnd, "Bạn đã sửa tài liệu mà chưa lưu.\n\nLưu lại trước khi rời trang?", MB_YESNOCANCEL | MB_ICONQUESTION) {
            IDYES => {
                do_save(hwnd);
                return;
            }
            IDNO => crate::page::touch(),
            _ => {
                crate::page::stay();
                return;
            }
        }
    }
    with(|e| e.done = true);
}

unsafe extern "system" fn proc_(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut cr);
            let mut cv = Canvas::new(hdc);
            cv.fill_rect(cr, 0xFFFFFF);
            with(|e| {
                cv.text(
                    rc(s(e.sc, 24), s(e.sc, 12), cr.right - s(e.sc, 24), s(e.sc, 42)),
                    &e.heading,
                    e.font_b,
                    0x111827,
                    DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                );
            });
            cv.finish();
            EndPaint(hwnd, &ps);
            0
        }
        WM_CTLCOLORSTATIC => {
            let ctl = lp as HWND;
            let gray = with(|e| ctl == e.note || ctl == e.found).unwrap_or(false);
            SetBkColor(wp as HDC, cref(0xFFFFFF));
            SetTextColor(wp as HDC, cref(if gray { 0x6B7280 } else { 0x1F2937 }));
            GetStockObject(WHITE_BRUSH) as LRESULT
        }
        WM_PROGRESS => {
            if let Some(t) = PROGRESS.lock().ok().and_then(|mut p| p.take()) {
                if let Some(h) = with(|e| e.note) {
                    set_text(h, &t);
                }
            }
            0
        }
        WM_SAVED => {
            match RESULT.lock().ok().and_then(|mut a| a.take()) {
                Some(Ok(n)) => {
                    crate::page::touch();
                    with(|e| {
                        e.saved = Some(n);
                        e.done = true;
                    });
                }
                r => {
                    // chưa lưu được: ở lại trang, chữ đang sửa còn nguyên
                    crate::page::stay();
                    let msg = match r {
                        Some(Err(e)) => e,
                        _ => "không rõ lý do".into(),
                    };
                    let note = with(|e| {
                        set_busy(e, false);
                        e.note
                    });
                    if let Some(h) = note {
                        set_text(h, "Chưa lưu được. Nội dung bạn sửa vẫn còn trong ô, AI vẫn dùng bản cũ.");
                    }
                    msgbox(hwnd, &format!("Chưa lưu được: {msg}"), MB_OK | MB_ICONWARNING);
                }
            }
            0
        }
        WM_COMMAND => {
            match (wp & 0xFFFF) as i32 {
                ID_SAVE => do_save(hwnd),
                ID_FIND => do_find(),
                ID_CLOSE => ask_close(hwnd),
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            ask_close(hwnd);
            0
        }
        _ => DefWindowProcW(hwnd, m, wp, lp),
    }
}

/// Mở trang sửa. Trả về (tổng số chunk, số chunk tạo lại vector) nếu đã lưu.
pub fn open(owner: HWND, project_id: &str, project_name: &str, doc_id: &str) -> Option<(usize, usize)> {
    let doc = db::document_text(project_id, doc_id)?;
    unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = w("MinhlandChatDocEditor");
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(proc_);
        wc.hInstance = hinst;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hbrBackground = GetStockObject(WHITE_BRUSH) as HBRUSH;
        wc.lpszClassName = cls.as_ptr();
        RegisterClassExW(&wc);

        let dpi = GetDpiForWindow(owner).max(96);
        let sc = crate::page::fit(owner, dpi, CW, CH);
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
        let mut r = rc(0, 0, s(sc, CW), s(sc, CH));
        AdjustWindowRectExForDpi(&mut r, style, 0, WS_EX_DLGMODALFRAME, dpi);
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let mut or: RECT = std::mem::zeroed();
        GetWindowRect(owner, &mut or);
        let x = (or.left + ((or.right - or.left) - ww) / 2).max(0);
        let y = (or.top + ((or.bottom - or.top) - wh) / 2).max(0);
        let title = w("Sửa tài liệu");
        let wnd = CreateWindowExW(WS_EX_DLGMODALFRAME, cls.as_ptr(), title.as_ptr(), style, x, y, ww, wh, owner, null_mut(), hinst, null());
        let font = make_font(s(sc, 14), 400, "Segoe UI");
        let font_b = make_font(s(sc, 18), 600, "Segoe UI");
        let mk = |class: &str, text: &str, st: u32, x: i32, y: i32, wd: i32, ht: i32, id: i32| -> HWND {
            let (c, t) = (w(class), w(text));
            let h = CreateWindowExW(0, c.as_ptr(), t.as_ptr(), WS_CHILD | WS_VISIBLE | st, s(sc, x), s(sc, y), s(sc, wd), s(sc, ht), wnd, id as isize as HMENU, hinst, null());
            SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
            h
        };
        let line = WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32;
        mk("STATIC", "Tiêu đề", SS_LEFT | SS_NOPREFIX, 24, 58, 70, 22, -1);
        let title_e = mk("EDIT", "", line, 100, 54, CW - 124, 28, 0);
        mk("STATIC", "Tìm", SS_LEFT | SS_NOPREFIX, 24, 96, 70, 22, -1);
        let find = mk("EDIT", "", line, 100, 92, 380, 28, 0);
        let cue = w("mã căn, giá… (gõ có dấu hay không đều được)");
        SendMessageW(find, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
        mk("BUTTON", "Tìm tiếp", WS_TABSTOP | BS_PUSHBUTTON as u32, 488, 90, 100, 32, ID_FIND);
        let found = mk("STATIC", "", SS_LEFT | SS_NOPREFIX, 600, 96, 200, 22, -1);
        let text = mk(
            "EDIT",
            "",
            WS_TABSTOP
                | WS_BORDER
                | WS_VSCROLL
                | (ES_MULTILINE | ES_WANTRETURN | ES_AUTOVSCROLL | ES_NOHIDESEL) as u32,
            24,
            132,
            CW - 48,
            CH - 132 - 72,
            0,
        );
        SendMessageW(text, EM_SETLIMITTEXT, 0, 0); // mặc định chỉ nhận ~30.000 ký tự
        let hint = if doc.rebuilt {
            "Nội dung này ghép lại từ dữ liệu đã nạp, tiêu đề mục có dấu # ở đầu dòng.\nXuống dòng có thể hơi khác bản gốc, số liệu giữ nguyên."
        } else {
            "Lưu xong AI dùng ngay nội dung mới. Sửa ít thì lưu nhanh, đổi tiêu đề thì lâu hơn vì phải xử lý lại cả tài liệu."
        };
        let note = mk("STATIC", hint, SS_LEFT | SS_NOPREFIX, 24, CH - 58, CW - 48 - 262, 44, -1);
        let savebtn = mk("BUTTON", "Lưu", WS_TABSTOP | BS_PUSHBUTTON as u32, CW - 24 - 246, CH - 52, 120, 32, ID_SAVE);
        let closebtn = mk("BUTTON", "Đóng", WS_TABSTOP | BS_PUSHBUTTON as u32, CW - 24 - 118, CH - 52, 118, 32, ID_CLOSE);
        set_text(title_e, &doc.title);
        set_text(text, &doc.text);

        let ed = Ed {
            sc,
            done: false,
            busy: false,
            font,
            font_b,
            heading: format!("Sửa tài liệu — {project_name}"),
            project_id: project_id.to_string(),
            doc_id: doc_id.to_string(),
            title: title_e,
            find,
            found,
            text,
            note,
            savebtn,
            closebtn,
            opened: (get_text(title_e), get_text(text)),
            saved: None,
        };
        ED.with(|e| *e.borrow_mut() = Some(ed));

        crate::page::attach(wnd, owner);
        SetFocus(text);
        SendMessageW(text, EM_SETSEL, 0, 0);
        let mut m: MSG = std::mem::zeroed();
        loop {
            if with(|e| e.done).unwrap_or(true) {
                break;
            }
            if GetMessageW(&mut m, null_mut(), 0, 0) <= 0 {
                PostQuitMessage(0);
                break;
            }
            if m.message == WM_KEYDOWN && (m.hwnd == wnd || IsChild(wnd, m.hwnd) != 0) {
                let key = m.wParam as u16;
                if key == VK_ESCAPE {
                    ask_close(wnd);
                    continue;
                }
                if key == VK_RETURN && m.hwnd == find {
                    do_find();
                    continue;
                }
                if key == b'F' as u16 && GetKeyState(VK_CONTROL as i32) < 0 {
                    SetFocus(find);
                    SendMessageW(find, EM_SETSEL, 0, -1);
                    continue;
                }
            }
            if IsDialogMessageW(wnd, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        crate::page::detach(wnd, owner);
        DestroyWindow(wnd);
        ED.with(|e| e.borrow_mut().take()).and_then(|e| {
            DeleteObject(e.font as _);
            DeleteObject(e.font_b as _);
            e.saved
        })
    }
}

#[cfg(test)]
mod tests {
    use super::find_next;

    #[test]
    fn find_ignores_accents_and_wraps() {
        let t: Vec<u16> = "Căn A-12 giá 3 tỷ\r\n😀 GIÁ 4 tỷ".encode_utf16().collect();
        let at = |a: usize, b: usize| String::from_utf16_lossy(&t[a..b]);
        let (a, b, i, n) = find_next(&t, "gia", 0).unwrap();
        assert_eq!((at(a, b).as_str(), i, n), ("giá", 1, 2));
        let (a, b, i, _) = find_next(&t, "gia", b).unwrap();
        assert_eq!((at(a, b).as_str(), i), ("GIÁ", 2));
        assert_eq!(find_next(&t, "gia", b).unwrap().2, 1); // hết thì quay lại đầu
        assert!(find_next(&t, "không có", 0).is_none());
        assert!(find_next(&t, "  ", 0).is_none());
    }
}

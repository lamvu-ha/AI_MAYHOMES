//! Cửa sổ "Xem chunk": xem từng chunk của một tài liệu (hoặc cả dự án) đúng như AI nhận được,
//! lọc theo chữ (không phân biệt dấu).

use std::cell::RefCell;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::database_du_an::store::{self, StoredChunk};
use crate::gfx::*;
use crate::util::w;

const SS_LEFT: u32 = 0x0000;
const SS_NOPREFIX: u32 = 0x0080;
/// SS_EDITCONTROL: xuống dòng theo từ như ô nhập (dòng dài không bị cắt ngang)
const SS_EDITCONTROL_X: u32 = 0x2000;
const ID_FILTER: i32 = 4101;
const ID_LIST: i32 = 4102;
const ID_CLOSE: i32 = 4103;
const EN_CHANGE_X: u32 = 0x0300;

const CW: i32 = 1040;
const CH: i32 = 720;
const LW: i32 = 430;

struct View {
    sc: f32,
    done: bool,
    font: HFONT,
    font_b: HFONT,
    mono: HFONT,
    heading: String,
    /// (tên tài liệu, chunk)
    chunks: Vec<(String, StoredChunk)>,
    /// tổng số chunk của từng tài liệu (để hiện "chunk i/n")
    totals: Vec<usize>,
    rows: Vec<usize>,
    all_docs: bool,
    filter: HWND,
    count: HWND,
    list: HWND,
    head: HWND,
    text: HWND,
    grays: Vec<HWND>,
}

thread_local! {
    static VIEW: RefCell<Option<View>> = const { RefCell::new(None) };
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
    let v = w(&t.replace("\r\n", "\n").replace('\n', "\r\n"));
    SetWindowTextW(h, v.as_ptr());
}

/// Chữ thường, bỏ dấu tiếng Việt, "²"→"2", "đ"→"d" — để lọc "lien ke" ra "liền kề", "m2" ra "m²".
pub fn plain(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    s.nfd()
        .filter(|c| !('\u{0300}'..='\u{036F}').contains(c))
        .map(|c| match c {
            'đ' | 'Đ' => 'd',
            '²' => '2',
            '³' => '3',
            _ => c,
        })
        .collect::<String>()
        .to_lowercase()
}

fn words(t: &str) -> usize {
    t.split_whitespace().count()
}

/// Đổ lại danh sách theo ô lọc; chọn dòng đầu.
unsafe fn refill(v: &mut View) {
    let q = plain(get_text(v.filter).trim());
    v.rows = (0..v.chunks.len())
        .filter(|&i| {
            if q.is_empty() {
                return true;
            }
            let (doc, c) = &v.chunks[i];
            plain(&c.text).contains(&q) || plain(&c.section).contains(&q) || (v.all_docs && plain(doc).contains(&q))
        })
        .collect();
    SendMessageW(v.list, WM_SETREDRAW, 0, 0);
    SendMessageW(v.list, LVM_DELETEALLITEMS, 0, 0);
    for (row, &i) in v.rows.iter().enumerate() {
        let (doc, c) = &v.chunks[i];
        // câu đầu của chunk (phân biệt các chunk cùng một mục); xem cả dự án thì kèm tên tài liệu
        let first: String = c.text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect();
        let place = if v.all_docs { format!("[{doc}] {first}") } else { first };
        let cols = [(c.idx + 1).to_string(), place, c.text.chars().count().to_string()];
        let mut t0 = w(&cols[0]);
        let mut it: LVITEMW = std::mem::zeroed();
        it.mask = LVIF_TEXT | LVIF_PARAM;
        it.iItem = row as i32;
        it.pszText = t0.as_mut_ptr();
        it.lParam = i as LPARAM;
        let r = SendMessageW(v.list, LVM_INSERTITEMW, 0, &it as *const _ as LPARAM);
        for (k, text) in cols.iter().enumerate().skip(1) {
            let mut tk = w(text);
            let mut sub: LVITEMW = std::mem::zeroed();
            sub.iSubItem = k as i32;
            sub.pszText = tk.as_mut_ptr();
            SendMessageW(v.list, LVM_SETITEMTEXTW, r as WPARAM, &sub as *const _ as LPARAM);
        }
    }
    SendMessageW(v.list, WM_SETREDRAW, 1, 0);
    InvalidateRect(v.list, null(), 1);
    set_text(
        v.count,
        &if q.is_empty() { format!("{} chunk", v.chunks.len()) } else { format!("{} / {} chunk khớp", v.rows.len(), v.chunks.len()) },
    );
    if v.rows.is_empty() {
        set_text(v.head, "");
        set_text(v.text, "");
    } else {
        let mut st: LVITEMW = std::mem::zeroed();
        st.stateMask = LVIS_SELECTED | LVIS_FOCUSED;
        st.state = LVIS_SELECTED | LVIS_FOCUSED;
        SendMessageW(v.list, LVM_SETITEMSTATE, 0, &st as *const _ as LPARAM);
        show(v, 0);
    }
}

/// Hiện chunk ở dòng `row` của danh sách.
unsafe fn show(v: &View, row: usize) {
    let Some(&i) = v.rows.get(row) else { return };
    let (doc, c) = &v.chunks[i];
    let total = v.totals.get(i).copied().unwrap_or(0);
    set_text(
        v.head,
        &format!(
            "Tài liệu: {doc}\nMục: {}\nChunk {}/{} · {} từ · {} ký tự",
            if c.section.trim().is_empty() { "(đầu tài liệu)" } else { c.section.trim() },
            c.idx + 1,
            total,
            words(&c.text),
            c.text.chars().count()
        ),
    );
    set_text(v.text, &c.text);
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
            VIEW.with(|v| {
                if let Ok(v) = v.try_borrow() {
                    if let Some(v) = v.as_ref() {
                        cv.text(
                            rc(s(v.sc, 24), s(v.sc, 12), cr.right - s(v.sc, 24), s(v.sc, 42)),
                            &v.heading,
                            v.font_b,
                            0x111827,
                            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                        );
                    }
                }
            });
            cv.finish();
            EndPaint(hwnd, &ps);
            0
        }
        WM_CTLCOLORSTATIC => {
            let ctl = lp as HWND;
            let gray = VIEW.with(|v| v.try_borrow().ok().and_then(|v| v.as_ref().map(|v| v.grays.contains(&ctl))).unwrap_or(false));
            SetBkColor(wp as HDC, cref(0xFFFFFF));
            SetTextColor(wp as HDC, cref(if gray { 0x6B7280 } else { 0x1F2937 }));
            GetStockObject(WHITE_BRUSH) as LRESULT
        }
        WM_NOTIFY => {
            let hdr = &*(lp as *const NMHDR);
            if hdr.idFrom == ID_LIST as usize && hdr.code == LVN_ITEMCHANGED {
                let nm = &*(lp as *const NMLISTVIEW);
                if nm.uNewState & LVIS_SELECTED != 0 && nm.uOldState & LVIS_SELECTED == 0 {
                    VIEW.with(|v| {
                        if let Ok(v) = v.try_borrow() {
                            if let Some(v) = v.as_ref() {
                                show(v, nm.iItem.max(0) as usize);
                            }
                        }
                    });
                }
            }
            0
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            match id {
                ID_FILTER if code == EN_CHANGE_X => VIEW.with(|v| {
                    if let Ok(mut v) = v.try_borrow_mut() {
                        if let Some(v) = v.as_mut() {
                            refill(v);
                        }
                    }
                }),
                ID_CLOSE => VIEW.with(|v| {
                    if let Some(v) = v.borrow_mut().as_mut() {
                        v.done = true;
                    }
                }),
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            VIEW.with(|v| {
                if let Some(v) = v.borrow_mut().as_mut() {
                    v.done = true;
                }
            });
            0
        }
        _ => DefWindowProcW(hwnd, m, wp, lp),
    }
}

/// Mở cửa sổ xem chunk của dự án `project_id`; `doc_id` = None: mọi tài liệu.
pub fn open(owner: HWND, project_id: &str, doc_id: Option<&str>) {
    let Some(p) = store::load_meta(project_id) else { return };
    let mut chunks: Vec<(String, StoredChunk)> = p
        .chunks
        .iter()
        .filter(|c| doc_id.map(|d| c.doc_id == d).unwrap_or(true))
        .map(|c| (p.doc_title(&c.doc_id).to_string(), c.clone()))
        .collect();
    // theo thứ tự tài liệu rồi thứ tự chunk
    let order = |id: &str| p.documents.iter().position(|d| d.id == id).unwrap_or(usize::MAX);
    chunks.sort_by_key(|(_, c)| (order(&c.doc_id), c.idx));
    let totals: Vec<usize> = chunks.iter().map(|(_, c)| p.chunk_count(&c.doc_id)).collect();
    let heading = match doc_id {
        Some(d) => format!("Chunk — {} · {}", p.doc_title(d), p.name),
        None => format!("Chunk — tất cả tài liệu của {}", p.name),
    };
    unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = w("MinhlandChatChunkViewer");
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(proc_);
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
        if owner.is_null() || GetWindowRect(owner, &mut or) == 0 || or.right <= or.left {
            or = rc(0, 0, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        }
        let x = (or.left + ((or.right - or.left) - ww) / 2).max(0);
        let y = (or.top + ((or.bottom - or.top) - wh) / 2).max(0);
        let title = w("Xem chunk");
        let wnd = CreateWindowExW(WS_EX_DLGMODALFRAME, cls.as_ptr(), title.as_ptr(), style, x, y, ww, wh, owner, null_mut(), hinst, null());
        let font = make_font(s(sc, 14), 400, "Segoe UI");
        let font_b = make_font(s(sc, 17), 600, "Segoe UI");
        let mono = make_font(s(sc, 15), 400, "Segoe UI");
        let mk = |class: &str, text: &str, st: u32, x: i32, y: i32, wd: i32, ht: i32, id: i32, f: HFONT| -> HWND {
            let c = w(class);
            let t = w(text);
            let h = CreateWindowExW(0, c.as_ptr(), t.as_ptr(), WS_CHILD | WS_VISIBLE | st, s(sc, x), s(sc, y), s(sc, wd), s(sc, ht), wnd, id as isize as HMENU, hinst, null());
            SendMessageW(h, WM_SETFONT, f as WPARAM, 1);
            h
        };
        mk("STATIC", "Lọc", SS_LEFT | SS_NOPREFIX, 24, 56, 40, 22, -1, font);
        let filter = mk("EDIT", "", WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32, 64, 52, LW - 40 - 110, 28, ID_FILTER, font);
        let cue = w("chữ cần tìm (gõ có dấu hay không đều được), ví dụ: lien ke, 120 m2");
        SendMessageW(filter, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
        let count = mk("STATIC", "", SS_LEFT | SS_NOPREFIX, LW - 80, 56, 140, 22, -1, font);
        let list = mk(
            "SysListView32",
            "",
            WS_TABSTOP | WS_BORDER | LVS_REPORT | LVS_SHOWSELALWAYS | LVS_SINGLESEL,
            24,
            92,
            LW,
            CH - 92 - 64,
            ID_LIST,
            font,
        );
        SendMessageW(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_FULLROWSELECT | LVS_EX_GRIDLINES | LVS_EX_DOUBLEBUFFER) as LPARAM);
        for (i, (t, cx)) in [("#", 46), ("Nội dung (đầu chunk)", LW - 46 - 70 - 24), ("Ký tự", 70)].iter().enumerate() {
            let mut tt = w(t);
            let mut col: LVCOLUMNW = std::mem::zeroed();
            col.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_SUBITEM;
            col.cx = s(sc, *cx);
            col.pszText = tt.as_mut_ptr();
            col.iSubItem = i as i32;
            SendMessageW(list, LVM_INSERTCOLUMNW, i, &col as *const _ as LPARAM);
        }
        let rx = 24 + LW + 16;
        let rw = CW - rx - 24;
        let head = mk("STATIC", "", SS_LEFT | SS_NOPREFIX | SS_EDITCONTROL_X, rx, 92, rw, 64, -1, font);
        let text = mk(
            "EDIT",
            "",
            WS_TABSTOP | WS_BORDER | WS_VSCROLL | ES_MULTILINE as u32 | ES_AUTOVSCROLL as u32 | ES_READONLY as u32,
            rx,
            160,
            rw,
            CH - 160 - 64,
            0,
            mono,
        );
        let note = mk(
            "STATIC",
            "Đây đúng là nội dung AI nhận được khi chunk này được tìm thấy. Bôi đen rồi Ctrl+C để chép.",
            SS_LEFT | SS_NOPREFIX,
            24,
            CH - 46,
            CW - 24 - 150,
            22,
            -1,
            font,
        );
        mk("BUTTON", "Đóng", WS_TABSTOP | BS_PUSHBUTTON as u32, CW - 24 - 110, CH - 50, 110, 32, ID_CLOSE, font);

        let mut v = View {
            sc,
            done: false,
            font,
            font_b,
            mono,
            heading,
            chunks,
            totals,
            rows: vec![],
            all_docs: doc_id.is_none(),
            filter,
            count,
            list,
            head,
            text,
            grays: vec![count, note],
        };
        refill(&mut v);
        VIEW.with(|vv| *vv.borrow_mut() = Some(v));

        EnableWindow(owner, 0);
        ShowWindow(wnd, SW_SHOW);
        SetFocus(list);
        let mut m: MSG = std::mem::zeroed();
        loop {
            let done = VIEW.with(|v| v.borrow().as_ref().map(|v| v.done).unwrap_or(true));
            if done {
                break;
            }
            if GetMessageW(&mut m, null_mut(), 0, 0) <= 0 {
                PostQuitMessage(0);
                break;
            }
            if m.message == WM_KEYDOWN && m.wParam == VK_ESCAPE as usize {
                VIEW.with(|v| {
                    if let Some(v) = v.borrow_mut().as_mut() {
                        v.done = true;
                    }
                });
                continue;
            }
            if IsDialogMessageW(wnd, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        EnableWindow(owner, 1);
        SetForegroundWindow(owner);
        DestroyWindow(wnd);
        if let Some(v) = VIEW.with(|v| v.borrow_mut().take()) {
            DeleteObject(v.font as _);
            DeleteObject(v.font_b as _);
            DeleteObject(v.mono as _);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn plain_filter() {
        assert_eq!(super::plain("Liền Kề 120 m² — Đường"), "lien ke 120 m2 — duong");
        assert!(super::plain("DT đất 75 m²").contains(&super::plain("dat 75 m2")));
    }
}

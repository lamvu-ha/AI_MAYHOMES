//! Cửa sổ chọn ảnh từ "Kho ảnh" của một dự án: lưới ảnh thu nhỏ có ô tick, lọc theo mô tả.
//! Dùng cho Chiến dịch kết bạn (ảnh gửi kèm câu nhắn đầu tiên).

use std::cell::RefCell;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::*;
use crate::images::ImageItem;
use crate::util::w;

const SS_LEFT: u32 = 0x0000;
const SS_NOPREFIX: u32 = 0x0080;
const ID_FILTER: i32 = 4201;
const ID_LIST: i32 = 4202;
const ID_OK: i32 = 4203;
const ID_CANCEL: i32 = 4204;
const ID_CLEAR: i32 = 4205;
const ID_OPEN: i32 = 4206;

const CW: i32 = 860;
const CH: i32 = 640;
const TW: i32 = 150;
const TH: i32 = 112;

struct Picker {
    done: bool,
    ok: bool,
    project_id: String,
    items: Vec<ImageItem>,
    /// thứ tự trong `items` của các ảnh đang hiện
    shown: Vec<usize>,
    /// id ảnh đã tick, theo thứ tự tick
    chosen: Vec<String>,
    max: usize,
    /// đang dựng lại danh sách → bỏ qua thông báo đổi tick
    building: bool,
    list: HWND,
    filter: HWND,
    count: HWND,
    font: HFONT,
    imgl: HIMAGELIST,
}

thread_local! {
    static PK: RefCell<Option<Picker>> = const { RefCell::new(None) };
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

fn label_of(it: &ImageItem) -> String {
    let c = it.caption.trim();
    if c.is_empty() {
        it.orig_name.clone()
    } else {
        c.to_string()
    }
}

unsafe fn set_count(p: &Picker) {
    let t = w(&format!("Đã chọn {} / tối đa {} ảnh", p.chosen.len(), p.max));
    SetWindowTextW(p.count, t.as_ptr());
}

/// Dựng lại lưới theo ô lọc (giữ nguyên các ảnh đã tick).
unsafe fn rebuild(p: &mut Picker) {
    p.building = true;
    SendMessageW(p.list, LVM_DELETEALLITEMS, 0, 0);
    let q = crate::chunk_viewer::plain(&get_text(p.filter));
    let words: Vec<&str> = q.split_whitespace().collect();
    p.shown = (0..p.items.len())
        .filter(|&i| {
            let hay = crate::chunk_viewer::plain(&format!("{} {}", p.items[i].caption, p.items[i].orig_name));
            words.iter().all(|wd| hay.contains(wd))
        })
        .collect();
    for (row, &i) in p.shown.iter().enumerate() {
        let txt = w(&label_of(&p.items[i]));
        let mut lv: LVITEMW = std::mem::zeroed();
        lv.mask = LVIF_TEXT | LVIF_IMAGE | LVIF_PARAM;
        lv.iItem = row as i32;
        lv.pszText = txt.as_ptr() as *mut u16;
        lv.iImage = i as i32;
        lv.lParam = i as LPARAM;
        let r = SendMessageW(p.list, LVM_INSERTITEMW, 0, &lv as *const _ as LPARAM);
        if r >= 0 && p.chosen.contains(&p.items[i].id) {
            let mut st: LVITEMW = std::mem::zeroed();
            st.stateMask = LVIS_STATEIMAGEMASK;
            st.state = 2 << 12;
            SendMessageW(p.list, LVM_SETITEMSTATE, r as WPARAM, &st as *const _ as LPARAM);
        }
    }
    p.building = false;
    set_count(p);
}

unsafe fn on_check(hwnd: HWND, row: i32, checked: bool) {
    let over = PK.with(|pk| {
        let mut b = pk.borrow_mut();
        let Some(p) = b.as_mut() else { return false };
        if p.building {
            return false;
        }
        let Some(&i) = p.shown.get(row as usize) else { return false };
        let id = p.items[i].id.clone();
        let mut over = false;
        if checked {
            if !p.chosen.contains(&id) {
                if p.chosen.len() >= p.max {
                    over = true;
                    p.building = true;
                    let mut st: LVITEMW = std::mem::zeroed();
                    st.stateMask = LVIS_STATEIMAGEMASK;
                    st.state = 1 << 12;
                    SendMessageW(p.list, LVM_SETITEMSTATE, row as WPARAM, &st as *const _ as LPARAM);
                    p.building = false;
                } else {
                    p.chosen.push(id);
                }
            }
        } else {
            p.chosen.retain(|x| *x != id);
        }
        set_count(p);
        over
    });
    if over {
        let max = PK.with(|pk| pk.borrow().as_ref().map(|p| p.max).unwrap_or(0));
        let t = w(&format!("Mỗi chiến dịch gửi kèm tối đa {max} ảnh. Bỏ tick ảnh khác trước."));
        let c = w("Chọn ảnh");
        MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONINFORMATION);
    }
}

/// Mở ảnh đang chọn (focus) bằng trình xem ảnh của Windows.
unsafe fn open_focused() {
    let path = PK.with(|pk| {
        let b = pk.borrow();
        let p = b.as_ref()?;
        let row = SendMessageW(p.list, LVM_GETNEXTITEM, usize::MAX, LVNI_FOCUSED as LPARAM);
        let &i = p.shown.get(usize::try_from(row).ok()?)?;
        crate::images::file(&p.project_id, &p.items[i].id)
    });
    if let Some(f) = path {
        let (op, f) = (w("open"), w(&f.to_string_lossy()));
        ShellExecuteW(null_mut(), op.as_ptr(), f.as_ptr(), null(), null(), SW_SHOWNORMAL);
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_CTLCOLORSTATIC => {
            SetBkColor(wp as HDC, cref(0xFFFFFF));
            SetTextColor(wp as HDC, cref(0x374151));
            GetStockObject(WHITE_BRUSH) as LRESULT
        }
        WM_NOTIFY => {
            let hdr = &*(lp as *const NMHDR);
            if hdr.idFrom == ID_LIST as usize {
                if hdr.code == LVN_ITEMCHANGED {
                    let nm = &*(lp as *const NMLISTVIEW);
                    if nm.uChanged & LVIF_STATE != 0 && (nm.uNewState ^ nm.uOldState) & LVIS_STATEIMAGEMASK != 0 && nm.uOldState & LVIS_STATEIMAGEMASK != 0 {
                        on_check(hwnd, nm.iItem, (nm.uNewState & LVIS_STATEIMAGEMASK) >> 12 == 2);
                    }
                } else if hdr.code == NM_DBLCLK {
                    open_focused();
                }
            }
            0
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            match id {
                ID_FILTER if code == EN_CHANGE => PK.with(|pk| {
                    if let Some(p) = pk.borrow_mut().as_mut() {
                        rebuild(p);
                    }
                }),
                ID_CLEAR => PK.with(|pk| {
                    if let Some(p) = pk.borrow_mut().as_mut() {
                        p.chosen.clear();
                        rebuild(p);
                    }
                }),
                ID_OPEN => open_focused(),
                ID_OK | ID_CANCEL => PK.with(|pk| {
                    if let Some(p) = pk.borrow_mut().as_mut() {
                        p.done = true;
                        p.ok = id == ID_OK;
                    }
                }),
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            PK.with(|pk| {
                if let Some(p) = pk.borrow_mut().as_mut() {
                    p.done = true;
                }
            });
            0
        }
        _ => DefWindowProcW(hwnd, m, wp, lp),
    }
}

/// Mở cửa sổ chọn ảnh của dự án. `preset`: id ảnh đã chọn sẵn; `max`: số ảnh tối đa được tick.
/// Trả về danh sách id theo thứ tự tick, hoặc None nếu bấm Hủy.
pub fn pick(owner: HWND, project_id: &str, project_name: &str, preset: &[String], max: usize) -> Option<Vec<String>> {
    let items = crate::images::list(project_id);
    unsafe {
        if items.is_empty() {
            let t = w(&format!(
                "Dự án \"{project_name}\" chưa có ảnh trong Kho ảnh.\n\nVào Database dự án → chọn dự án → Kho ảnh… để nhập ảnh trước."
            ));
            let c = w("Chọn ảnh");
            MessageBoxW(owner, t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONINFORMATION);
            return None;
        }
        let hinst = GetModuleHandleW(null());
        let cls = w("MinhlandChatImagePick");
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
        GetWindowRect(owner, &mut or);
        let x = or.left + ((or.right - or.left) - ww) / 2;
        let y = (or.top + ((or.bottom - or.top) - wh) / 2).max(or.top);
        let title = w(&format!("Chọn ảnh gửi kèm — {project_name}"));
        let dlg = CreateWindowExW(WS_EX_DLGMODALFRAME, cls.as_ptr(), title.as_ptr(), style, x, y, ww, wh, owner, null_mut(), hinst, null());
        let font = make_font(s(sc, 14), 400, "Segoe UI");
        let mk = |class: &str, text: &str, st: u32, x: i32, y: i32, wd: i32, ht: i32, id: i32| -> HWND {
            let (c, t) = (w(class), w(text));
            let h = CreateWindowExW(0, c.as_ptr(), t.as_ptr(), WS_CHILD | WS_VISIBLE | st, s(sc, x), s(sc, y), s(sc, wd), s(sc, ht), dlg, id as isize as HMENU, hinst, null());
            SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
            h
        };
        let btn = |t: &str, x: i32, y: i32, wd: i32, id: i32| mk("BUTTON", t, WS_TABSTOP | BS_PUSHBUTTON as u32, x, y, wd, 32, id);

        mk("STATIC", "Lọc theo mô tả:", SS_LEFT | SS_NOPREFIX, 20, 20, 110, 22, -1);
        let filter = mk("EDIT", "", WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32, 132, 16, 300, 28, ID_FILTER);
        let cue = w("ví dụ: AS82, song lập, phối cảnh…");
        SendMessageW(filter, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
        let count = mk("STATIC", "", SS_LEFT | SS_NOPREFIX, 450, 20, 380, 22, -1);
        let list = mk(
            "SysListView32",
            "",
            WS_TABSTOP | WS_BORDER | LVS_ICON | LVS_SHOWSELALWAYS | LVS_SINGLESEL | LVS_AUTOARRANGE,
            20,
            56,
            CW - 40,
            CH - 56 - 70,
            ID_LIST,
        );
        SendMessageW(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_CHECKBOXES | LVS_EX_DOUBLEBUFFER) as LPARAM);
        mk(
            "STATIC",
            "Tick ô vuông để chọn · bấm đúp để xem ảnh lớn",
            SS_LEFT | SS_NOPREFIX,
            20,
            CH - 52,
            360,
            22,
            -1,
        );
        btn("Xem ảnh", CW - 20 - 110 * 4 - 30, CH - 52, 110, ID_OPEN);
        btn("Bỏ chọn hết", CW - 20 - 110 * 3 - 20, CH - 52, 110, ID_CLEAR);
        btn("Hủy", CW - 20 - 110 * 2 - 10, CH - 52, 110, ID_CANCEL);
        btn("Chọn", CW - 20 - 110, CH - 52, 110, ID_OK);

        // ảnh thu nhỏ: chỉ số trong ImageList = chỉ số trong `items`
        let (tw, th) = (s(sc, TW), s(sc, TH));
        let imgl = ImageList_Create(tw, th, ILC_COLOR24, items.len() as i32, 8);
        SetCursor(LoadCursorW(null_mut(), IDC_WAIT));
        for it in &items {
            let hb = crate::images::file(project_id, &it.id)
                .map(|f| thumb_hbitmap(&f, tw, th, 0xF3F4F6))
                .unwrap_or(null_mut());
            let hb = if hb.is_null() { thumb_blank(tw, th) } else { hb };
            ImageList_Add(imgl, hb, null_mut());
            DeleteObject(hb as _);
        }
        SendMessageW(list, LVM_SETIMAGELIST, LVSIL_NORMAL as WPARAM, imgl as LPARAM);
        SendMessageW(list, LVM_SETICONSPACING, 0, ((s(sc, TW + 24) as u32) | ((s(sc, TH + 56) as u32) << 16)) as LPARAM);

        let chosen: Vec<String> = preset.iter().filter(|id| items.iter().any(|i| &i.id == *id)).take(max).cloned().collect();
        let mut p = Picker {
            done: false,
            ok: false,
            project_id: project_id.to_string(),
            items,
            shown: vec![],
            chosen,
            max,
            building: false,
            list,
            filter,
            count,
            font,
            imgl,
        };
        rebuild(&mut p);
        PK.with(|pk| *pk.borrow_mut() = Some(p));

        EnableWindow(owner, 0);
        ShowWindow(dlg, SW_SHOW);
        SetFocus(filter);
        let mut m: MSG = std::mem::zeroed();
        loop {
            if PK.with(|pk| pk.borrow().as_ref().map(|p| p.done).unwrap_or(true)) {
                break;
            }
            if GetMessageW(&mut m, null_mut(), 0, 0) <= 0 {
                PostQuitMessage(0);
                break;
            }
            if m.message == WM_KEYDOWN && m.wParam == VK_ESCAPE as usize {
                PK.with(|pk| {
                    if let Some(p) = pk.borrow_mut().as_mut() {
                        p.done = true;
                    }
                });
                continue;
            }
            if IsDialogMessageW(dlg, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        EnableWindow(owner, 1);
        SetForegroundWindow(owner);
        DestroyWindow(dlg);
        let p = PK.with(|pk| pk.borrow_mut().take())?;
        DeleteObject(p.font as _);
        ImageList_Destroy(p.imgl);
        p.ok.then_some(p.chosen)
    }
}

/// Ô xám thay cho ảnh hỏng / không đọc được.
unsafe fn thumb_blank(wd: i32, ht: i32) -> HBITMAP {
    let sdc = GetDC(null_mut());
    let dc = CreateCompatibleDC(sdc);
    let hb = CreateCompatibleBitmap(sdc, wd, ht);
    let old = SelectObject(dc, hb as _);
    let br = CreateSolidBrush(cref(0xE5E7EB));
    let r = rc(0, 0, wd, ht);
    FillRect(dc, &r, br);
    DeleteObject(br as _);
    SelectObject(dc, old);
    DeleteDC(dc);
    ReleaseDC(null_mut(), sdc);
    hb
}

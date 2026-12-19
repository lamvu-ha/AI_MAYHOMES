//! Cửa sổ "Kho ảnh" của một dự án: nhập ảnh (tự thu nhỏ + nén), sửa mô tả để AI chọn đúng ảnh, xem, xóa.

use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::*;
use crate::images::{self, ImageItem};
use crate::util::w;

const SS_LEFT: u32 = 0x0000;
const SS_NOPREFIX: u32 = 0x0080;

const ID_ADD: i32 = 4101;
const ID_VIEW: i32 = 4102;
const ID_DEL: i32 = 4103;
const ID_SAVECAP: i32 = 4104;
const ID_CLOSE: i32 = 4105;
const ID_LIST: i32 = 4106;
const WM_PROGRESS: u32 = 0x8000 + 50;
const WM_ADD_DONE: u32 = 0x8000 + 51;
/// đổi ảnh xem trước (Post, để không đụng RefCell đang mượn khi danh sách đổi dòng chọn)
const WM_PREVIEW: u32 = 0x8000 + 52;

const CW: i32 = 1180;
const CH: i32 = 600;
/// danh sách ảnh bên trái, khung xem trước bên phải
const LIST_W: i32 = 640;
const PV_X: i32 = 24 + LIST_W + 16;
const PV_Y: i32 = 96;
const PV_W: i32 = CW - 24 - PV_X;
const PV_H: i32 = 276;

fn pv_rect(sc: f32) -> RECT {
    rc(s(sc, PV_X), s(sc, PV_Y), s(sc, PV_X + PV_W), s(sc, PV_Y + PV_H))
}

static PROGRESS: Mutex<Option<String>> = Mutex::new(None);
/// (số ảnh thêm được, id ảnh đầu tiên vừa thêm, các lỗi "tên file: lý do")
static ADD_RESULT: Mutex<Option<(usize, Option<String>, Vec<String>)>> = Mutex::new(None);

struct Dlg {
    sc: f32,
    done: bool,
    busy: bool,
    font: HFONT,
    font_b: HFONT,
    project_id: String,
    title: String,
    list: HWND,
    caption: HWND,
    progress: HWND,
    addbtn: HWND,
    grays: Vec<HWND>,
    items: Vec<ImageItem>,
    /// ảnh xem trước đã thu nhỏ vừa khung (id ảnh, ảnh)
    preview: Option<(String, Image)>,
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
    let v = w(&t.replace("\r\n", "\n").replace('\n', "\r\n"));
    SetWindowTextW(h, v.as_ptr());
}

unsafe fn msgbox(hwnd: HWND, t: &str, flags: u32) -> i32 {
    let tt = w(t);
    let c = w("Kho ảnh");
    MessageBoxW(hwnd, tt.as_ptr(), c.as_ptr(), flags)
}

unsafe fn selected(d: &Dlg) -> Option<usize> {
    let i = SendMessageW(d.list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as LPARAM);
    (i >= 0 && (i as usize) < d.items.len()).then_some(i as usize)
}

/// Nạp lại danh sách ảnh, chọn ảnh `select` nếu có.
unsafe fn reload(d: &mut Dlg, select: Option<&str>) {
    d.items = images::list(&d.project_id);
    SendMessageW(d.list, LVM_DELETEALLITEMS, 0, 0);
    for (row, it) in d.items.iter().enumerate() {
        let cap = if it.caption.trim().is_empty() { "(chưa có mô tả — AI sẽ không dùng ảnh này)".to_string() } else { it.caption.clone() };
        let cols = [
            cap,
            format!("{} × {}", it.width, it.height),
            format!("{} → {}", images::human_size(it.orig_bytes), images::human_size(it.bytes)),
            it.added_at.clone(),
        ];
        let mut t0 = w(&cols[0]);
        let mut lv: LVITEMW = std::mem::zeroed();
        lv.mask = LVIF_TEXT;
        lv.iItem = row as i32;
        lv.pszText = t0.as_mut_ptr();
        let r = SendMessageW(d.list, LVM_INSERTITEMW, 0, &lv as *const _ as LPARAM);
        for (k, text) in cols.iter().enumerate().skip(1) {
            let mut tk = w(text);
            let mut sub: LVITEMW = std::mem::zeroed();
            sub.iSubItem = k as i32;
            sub.pszText = tk.as_mut_ptr();
            SendMessageW(d.list, LVM_SETITEMTEXTW, r as WPARAM, &sub as *const _ as LPARAM);
        }
    }
    let row = select.and_then(|id| d.items.iter().position(|i| i.id == id));
    match row {
        Some(r) => {
            let mut lv: LVITEMW = std::mem::zeroed();
            lv.stateMask = LVIS_SELECTED | LVIS_FOCUSED;
            lv.state = LVIS_SELECTED | LVIS_FOCUSED;
            SendMessageW(d.list, LVM_SETITEMSTATE, r, &lv as *const _ as LPARAM);
            SendMessageW(d.list, LVM_ENSUREVISIBLE, r, 0);
            set_text(d.caption, &d.items[r].caption);
        }
        None => set_text(d.caption, ""),
    }
    if !d.busy {
        let total: u64 = d.items.iter().map(|i| i.bytes).sum();
        let missing = d.items.iter().filter(|i| i.caption.trim().is_empty()).count();
        let mut t = format!("{} ảnh · {}", d.items.len(), images::human_size(total));
        if missing > 0 {
            t.push_str(&format!(" · {missing} ảnh chưa có mô tả"));
        }
        set_text(d.progress, &t);
    }
}

/// Hộp chọn nhiều file ảnh của Windows.
unsafe fn pick_files(owner: HWND) -> Vec<std::path::PathBuf> {
    let mut buf = vec![0u16; 65536];
    let filter: Vec<u16> = "Ảnh (*.jpg; *.jpeg; *.png; *.bmp; *.gif; *.tif)\0*.jpg;*.jpeg;*.png;*.bmp;*.gif;*.tif;*.tiff\0Mọi file\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title = w("Chọn ảnh để nhập vào Kho ảnh");
    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_ALLOWMULTISELECT | OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY;
    if GetOpenFileNameW(&mut ofn) == 0 {
        return vec![];
    }
    // một file: "đường dẫn\0\0"; nhiều file: "thư mục\0tên1\0tên2\0\0"
    let parts: Vec<String> = buf.split(|c| *c == 0).take_while(|p| !p.is_empty()).map(String::from_utf16_lossy).collect();
    match parts.len() {
        0 => vec![],
        1 => vec![std::path::PathBuf::from(&parts[0])],
        _ => parts[1..].iter().map(|n| std::path::Path::new(&parts[0]).join(n)).collect(),
    }
}

unsafe fn do_add(hwnd: HWND) {
    let pid = DLG.with(|dd| dd.borrow().as_ref().filter(|d| !d.busy).map(|d| d.project_id.clone()));
    let Some(pid) = pid else { return };
    let files = pick_files(hwnd);
    if files.is_empty() {
        return;
    }
    DLG.with(|dd| {
        if let Some(d) = dd.borrow_mut().as_mut() {
            d.busy = true;
            EnableWindow(d.addbtn, 0);
            set_text(d.progress, &format!("Đang nén 0/{} ảnh…", files.len()));
        }
    });
    let target = hwnd as isize;
    std::thread::spawn(move || {
        let total = files.len();
        let (mut ok, mut first, mut errs) = (0usize, None, vec![]);
        for (i, f) in files.iter().enumerate() {
            match images::add(&pid, f) {
                Ok(it) => {
                    ok += 1;
                    first.get_or_insert(it.id);
                }
                Err(e) => errs.push(format!("{}: {e}", f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())),
            }
            if let Ok(mut p) = PROGRESS.lock() {
                *p = Some(format!("Đang nén {}/{total} ảnh…", i + 1));
            }
            unsafe { PostMessageW(target as HWND, WM_PROGRESS, 0, 0) };
        }
        if let Ok(mut a) = ADD_RESULT.lock() {
            *a = Some((ok, first, errs));
        }
        unsafe { PostMessageW(target as HWND, WM_ADD_DONE, 0, 0) };
    });
}

unsafe fn do_view() {
    let path = DLG.with(|dd| {
        dd.borrow().as_ref().and_then(|d| selected(d).and_then(|i| images::file(&d.project_id, &d.items[i].id)))
    });
    if let Some(p) = path {
        let op = w("open");
        let f = w(&p.to_string_lossy());
        ShellExecuteW(null_mut(), op.as_ptr(), f.as_ptr(), null(), null(), SW_SHOWNORMAL);
    }
}

unsafe fn do_delete(hwnd: HWND) {
    let job = DLG.with(|dd| {
        dd.borrow().as_ref().and_then(|d| selected(d).map(|i| (d.project_id.clone(), d.items[i].id.clone(), d.items[i].caption.clone())))
    });
    let Some((pid, id, cap)) = job else { return };
    let q = format!("Xóa ảnh \"{}\" khỏi Kho ảnh?", if cap.is_empty() { "(chưa có mô tả)" } else { &cap });
    if msgbox(hwnd, &q, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) != IDYES {
        return;
    }
    if let Err(e) = images::remove(&pid, &id) {
        msgbox(hwnd, &format!("Không xóa được: {e}"), MB_OK | MB_ICONWARNING);
    }
    DLG.with(|dd| {
        if let Some(d) = dd.borrow_mut().as_mut() {
            reload(d, None);
        }
    });
}

unsafe fn do_save_caption(hwnd: HWND) {
    let job = DLG.with(|dd| {
        dd.borrow().as_ref().and_then(|d| selected(d).map(|i| (d.project_id.clone(), d.items[i].id.clone(), get_text(d.caption))))
    });
    let Some((pid, id, cap)) = job else {
        msgbox(hwnd, "Hãy chọn một ảnh trong danh sách trước.", MB_OK | MB_ICONINFORMATION);
        return;
    };
    if let Err(e) = images::set_caption(&pid, &id, &cap) {
        msgbox(hwnd, &format!("Không lưu được: {e}"), MB_OK | MB_ICONWARNING);
        return;
    }
    DLG.with(|dd| {
        if let Some(d) = dd.borrow_mut().as_mut() {
            // chuyển sang ảnh kế tiếp chưa có mô tả để điền nhanh
            let next = d
                .items
                .iter()
                .position(|i| i.id == id)
                .and_then(|p| d.items.iter().skip(p + 1).chain(d.items.iter().take(p)).find(|i| i.caption.trim().is_empty()))
                .map(|i| i.id.clone());
            reload(d, Some(next.as_deref().unwrap_or(&id)));
            SetFocus(d.caption);
        }
    });
}

/// Nạp ảnh xem trước cho dòng đang chọn (không giữ khóa file gốc).
unsafe fn refresh_preview(hwnd: HWND) {
    let want = DLG.with(|dd| {
        let b = dd.try_borrow().ok()?;
        let d = b.as_ref()?;
        let cur = d.preview.as_ref().map(|p| p.0.clone());
        let sel = selected(d).map(|i| d.items[i].id.clone());
        let path = sel.as_ref().and_then(|id| images::file(&d.project_id, id));
        (cur != sel).then_some((sel, path, d.sc))
    });
    let Some((id, path, sc)) = want else { return };
    let img = path.and_then(|p| load_image_fit(&p, s(sc, PV_W) - 2, s(sc, PV_H) - 2));
    DLG.with(|dd| {
        if let Ok(mut b) = dd.try_borrow_mut() {
            if let Some(d) = b.as_mut() {
                d.preview = id.zip(img);
            }
        }
    });
    let mut r = pv_rect(sc);
    r.bottom += s(sc, 26); // dòng gợi ý dưới ảnh
    InvalidateRect(hwnd, &r, 1);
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
                        cv.text(
                            rc(s(sc, 24), s(sc, 12), cr.right - s(sc, 24), s(sc, 42)),
                            &format!("Kho ảnh — {}", d.title),
                            d.font_b,
                            0x111827,
                            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                        );
                        let r = pv_rect(sc);
                        cv.fill_round(r.left, r.top, r.right - r.left, r.bottom - r.top, s(sc, 6), 0xF3F4F6);
                        match &d.preview {
                            Some((_, img)) => {
                                let x = r.left + (r.right - r.left - img.w as i32) / 2;
                                let y = r.top + (r.bottom - r.top - img.h as i32) / 2;
                                cv.image_at(img, x, y);
                                cv.text(
                                    rc(r.left, r.bottom + s(sc, 4), r.right, r.bottom + s(sc, 24)),
                                    "Bấm vào ảnh (hoặc nhấp đúp dòng) để xem cỡ lớn",
                                    d.font,
                                    0x6B7280,
                                    DT_SINGLELINE | DT_CENTER | DT_VCENTER,
                                );
                            }
                            None => cv.text(
                                r,
                                if d.items.is_empty() { "Chưa có ảnh — bấm \"Thêm ảnh…\"" } else { "Chọn một ảnh trong danh sách để xem trước" },
                                d.font,
                                0x6B7280,
                                DT_SINGLELINE | DT_CENTER | DT_VCENTER,
                            ),
                        }
                    }
                }
            });
            cv.finish();
            EndPaint(hwnd, &ps);
            0
        }
        WM_CTLCOLORSTATIC => {
            let ctl = lp as HWND;
            let gray = DLG.with(|d| d.try_borrow().ok().and_then(|d| d.as_ref().map(|d| d.grays.contains(&ctl))).unwrap_or(false));
            SetBkColor(wp as HDC, cref(0xFFFFFF));
            SetTextColor(wp as HDC, cref(if gray { 0x6B7280 } else { 0x1F2937 }));
            GetStockObject(WHITE_BRUSH) as LRESULT
        }
        WM_NOTIFY => {
            let hdr = &*(lp as *const NMHDR);
            if hdr.idFrom == ID_LIST as usize {
                if hdr.code == LVN_ITEMCHANGED {
                    let nm = &*(lp as *const NMLISTVIEW);
                    if (nm.uNewState ^ nm.uOldState) & LVIS_SELECTED != 0 {
                        PostMessageW(hwnd, WM_PREVIEW, 0, 0);
                    }
                    if nm.uNewState & LVIS_SELECTED != 0 {
                        DLG.with(|dd| {
                            if let Some(d) = dd.try_borrow().ok().as_deref().and_then(|d| d.as_ref()) {
                                if let Some(it) = d.items.get(nm.iItem as usize) {
                                    set_text(d.caption, &it.caption);
                                }
                            }
                        });
                    }
                } else if hdr.code == NM_DBLCLK {
                    do_view();
                }
            }
            0
        }
        WM_PREVIEW => {
            refresh_preview(hwnd);
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
            let hit = DLG.with(|d| d.try_borrow().ok().and_then(|d| d.as_ref().map(|d| d.preview.is_some() && contains(&pv_rect(d.sc), x, y))));
            if hit == Some(true) {
                do_view();
            }
            0
        }
        WM_SETCURSOR => {
            let mut pt: POINT = std::mem::zeroed();
            GetCursorPos(&mut pt);
            ScreenToClient(hwnd, &mut pt);
            let over = DLG.with(|d| {
                d.try_borrow().ok().and_then(|d| d.as_ref().map(|d| d.preview.is_some() && contains(&pv_rect(d.sc), pt.x, pt.y)))
            });
            if over == Some(true) && (lp & 0xFFFF) as u32 == HTCLIENT {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                return 1;
            }
            DefWindowProcW(hwnd, m, wp, lp)
        }
        WM_PROGRESS => {
            let t = PROGRESS.lock().ok().and_then(|mut p| p.take());
            if let Some(t) = t {
                DLG.with(|d| {
                    if let Some(d) = d.try_borrow().ok().as_deref().and_then(|d| d.as_ref()) {
                        set_text(d.progress, &t);
                    }
                });
            }
            0
        }
        WM_ADD_DONE => {
            let r = ADD_RESULT.lock().ok().and_then(|mut a| a.take());
            let errs = DLG.with(|dd| {
                let mut b = dd.borrow_mut();
                let d = b.as_mut()?;
                d.busy = false;
                EnableWindow(d.addbtn, 1);
                let (ok, first, errs) = r?;
                reload(d, first.as_deref());
                if ok > 0 {
                    set_text(
                        d.progress,
                        &format!("Đã nhập {ok} ảnh. Hãy viết mô tả cho từng ảnh (AI chọn ảnh theo mô tả) rồi bấm \"Lưu mô tả\"."),
                    );
                    SetFocus(d.caption);
                }
                Some(errs)
            });
            if let Some(errs) = errs.filter(|e| !e.is_empty()) {
                let list = errs.iter().take(10).cloned().collect::<Vec<_>>().join("\n");
                msgbox(hwnd, &format!("Không nhập được {} ảnh:\n\n{list}", errs.len()), MB_OK | MB_ICONWARNING);
            }
            0
        }
        WM_COMMAND => {
            match (wp & 0xFFFF) as i32 {
                ID_ADD => do_add(hwnd),
                ID_VIEW => do_view(),
                ID_DEL => do_delete(hwnd),
                ID_SAVECAP => do_save_caption(hwnd),
                ID_CLOSE => DLG.with(|d| {
                    if let Some(d) = d.borrow_mut().as_mut() {
                        if !d.busy {
                            d.done = true;
                        }
                    }
                }),
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            DLG.with(|d| {
                if let Some(d) = d.borrow_mut().as_mut() {
                    if !d.busy {
                        d.done = true;
                    }
                }
            });
            0
        }
        _ => DefWindowProcW(hwnd, m, wp, lp),
    }
}

/// Mở Kho ảnh của dự án `project_id` (cửa sổ modal trên `owner`).
pub fn open(owner: HWND, project_id: &str, project_name: &str) {
    unsafe {
        let icc = INITCOMMONCONTROLSEX { dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_LISTVIEW_CLASSES };
        InitCommonControlsEx(&icc);
        let hinst = GetModuleHandleW(null());
        let cls = w("MinhlandChatImageDialog");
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
        let title = w("Kho ảnh dự án");
        let dlg = CreateWindowExW(WS_EX_DLGMODALFRAME, cls.as_ptr(), title.as_ptr(), style, x, y, ww, wh, owner, null_mut(), hinst, null());
        let font = make_font(s(sc, 14), 400, "Segoe UI");
        let font_b = make_font(s(sc, 18), 600, "Segoe UI");
        let mk = |class: &str, text: &str, st: u32, x: i32, y: i32, wd: i32, ht: i32, id: i32| -> HWND {
            let c = w(class);
            let t = w(text);
            let h = CreateWindowExW(
                0,
                c.as_ptr(),
                t.as_ptr(),
                WS_CHILD | WS_VISIBLE | st,
                s(sc, x),
                s(sc, y),
                s(sc, wd),
                s(sc, ht),
                dlg,
                id as isize as HMENU,
                hinst,
                null(),
            );
            SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
            h
        };
        let btn = |t: &str, x: i32, y: i32, wd: i32, id: i32| mk("BUTTON", t, WS_TABSTOP | BS_PUSHBUTTON as u32, x, y, wd, 32, id);

        let note1 = mk(
            "STATIC",
            "Ảnh được tự thu nhỏ (cạnh dài tối đa 1600 px), nén JPEG khoảng 150–450 KB và xóa thông tin EXIF/GPS trước khi lưu. \
             AI chọn ảnh theo MÔ TẢ — ảnh chưa có mô tả sẽ không được gửi. Mỗi khách không nhận lại ảnh đã gửi.",
            SS_LEFT | SS_NOPREFIX,
            24,
            48,
            CW - 48,
            40,
            -1,
        );
        let list = mk("SysListView32", "", WS_TABSTOP | WS_BORDER | LVS_REPORT | LVS_SHOWSELALWAYS | LVS_SINGLESEL, 24, 96, LIST_W, 300, ID_LIST);
        SendMessageW(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_FULLROWSELECT | LVS_EX_GRIDLINES | LVS_EX_DOUBLEBUFFER) as LPARAM);
        for (i, (t, cx)) in
            [("Mô tả (AI chọn ảnh theo cột này)", 360), ("Kích thước", 95), ("Dung lượng gốc → nén", 150), ("Ngày thêm", 130)].iter().enumerate()
        {
            let mut tt = w(t);
            let mut col: LVCOLUMNW = std::mem::zeroed();
            col.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_SUBITEM;
            col.cx = s(sc, *cx);
            col.pszText = tt.as_mut_ptr();
            col.iSubItem = i as i32;
            SendMessageW(list, LVM_INSERTCOLUMNW, i, &col as *const _ as LPARAM);
        }
        let addbtn = btn("Thêm ảnh…", 24, 406, 130, ID_ADD);
        btn("Xem ảnh", 162, 406, 100, ID_VIEW);
        btn("Xóa ảnh", 270, 406, 100, ID_DEL);
        let progress = mk("STATIC", "", SS_LEFT | SS_NOPREFIX, 384, 412, CW - 408, 22, -1);

        mk("STATIC", "Mô tả ảnh đang chọn", SS_LEFT | SS_NOPREFIX, 24, 462, 150, 22, -1);
        let caption = mk("EDIT", "", WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32, 178, 458, CW - 24 - 178 - 132, 28, 0);
        let cue = w("ví dụ: Mặt bằng căn 2PN 65m2 tòa S1");
        SendMessageW(caption, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
        btn("Lưu mô tả", CW - 24 - 124, 456, 124, ID_SAVECAP);
        let note2 = mk(
            "STATIC",
            "Mô tả ngắn, cụ thể: loại ảnh + căn / khu nào. Ví dụ \"Phối cảnh tổng thể dự án\", \"Hồ bơi tầng 5\", \
             \"Nhà mẫu căn 3PN\", \"Sổ hồng mẫu\". Khách hỏi tới đúng thứ đó, AI mới gửi.",
            SS_LEFT | SS_NOPREFIX,
            178,
            494,
            CW - 24 - 178,
            40,
            -1,
        );
        btn("Đóng", CW - 24 - 110, CH - 48, 110, ID_CLOSE);

        let mut d = Dlg {
            sc,
            done: false,
            busy: false,
            font,
            font_b,
            project_id: project_id.to_string(),
            title: project_name.to_string(),
            list,
            caption,
            progress,
            addbtn,
            grays: vec![note1, note2, progress],
            items: vec![],
            preview: None,
        };
        reload(&mut d, None);
        let first = d.items.first().map(|i| i.id.clone());
        DLG.with(|dd| *dd.borrow_mut() = Some(d));
        // chọn sẵn ảnh đầu để khung xem trước có ảnh ngay
        if let Some(id) = first {
            DLG.with(|dd| {
                if let Some(d) = dd.borrow_mut().as_mut() {
                    reload(d, Some(&id));
                }
            });
        }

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
            if m.message == WM_KEYDOWN && m.wParam == VK_ESCAPE as usize {
                DLG.with(|d| {
                    if let Some(d) = d.borrow_mut().as_mut() {
                        if !d.busy {
                            d.done = true;
                        }
                    }
                });
                continue;
            }
            // Enter trong ô mô tả = Lưu mô tả
            if m.message == WM_KEYDOWN && m.wParam == VK_RETURN as usize {
                let in_caption = DLG.with(|d| d.borrow().as_ref().map(|d| d.caption == m.hwnd).unwrap_or(false));
                if in_caption {
                    do_save_caption(dlg);
                    continue;
                }
            }
            if IsDialogMessageW(dlg, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        EnableWindow(owner, 1);
        SetForegroundWindow(owner);
        DestroyWindow(dlg);
        if let Some(d) = DLG.with(|d| d.borrow_mut().take()) {
            DeleteObject(d.font as _);
            DeleteObject(d.font_b as _);
        }
    }
}

#[cfg(test)]
mod tests {
    /// Mở Kho ảnh của dự án đầu tiên, chọn dòng 14 sau 3 giây, đóng sau 10 giây.
    /// `cargo test live_image_dialog -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_image_dialog() {
        use windows_sys::Win32::UI::Controls::{LVIS_FOCUSED, LVIS_SELECTED, LVITEMW, LVM_ENSUREVISIBLE, LVM_SETITEMSTATE};
        use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, FindWindowW, PostMessageW, SendMessageW, WM_CLOSE};
        crate::gfx::gdiplus_init();
        let (pid, name) = crate::database_du_an::project_names().into_iter().next().expect("chưa có dự án");
        std::thread::spawn(|| unsafe {
            let sleep = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
            sleep(3000);
            let cls = crate::util::w("MinhlandChatImageDialog");
            let dlg = FindWindowW(cls.as_ptr(), std::ptr::null());
            let lv = crate::util::w("SysListView32");
            let list = FindWindowExW(dlg, std::ptr::null_mut(), lv.as_ptr(), std::ptr::null());
            let mut it: LVITEMW = std::mem::zeroed();
            it.stateMask = LVIS_SELECTED | LVIS_FOCUSED;
            it.state = LVIS_SELECTED | LVIS_FOCUSED;
            SendMessageW(list, LVM_SETITEMSTATE, 13, &it as *const _ as isize);
            SendMessageW(list, LVM_ENSUREVISIBLE, 13, 0);
            println!("đã chọn dòng 14");
            sleep(7000);
            PostMessageW(dlg, WM_CLOSE, 0, 0);
        });
        super::open(std::ptr::null_mut(), &pid, &name);
        println!("đã đóng kho ảnh {name}");
    }
}

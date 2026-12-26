//! Cửa sổ "Database dự án": tạo dự án, dán tài liệu (tự chia chunk + tạo vector), hỏi thử truy xuất.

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

use crate::database_du_an::{self as db, store};
use crate::gfx::*;
use crate::util::w;

const SS_LEFT: u32 = 0x0000;
const SS_NOPREFIX: u32 = 0x0080;

const ID_PROJECT: i32 = 4001;
const ID_CREATE: i32 = 4002;
const ID_DELPROJ: i32 = 4003;
const ID_DELDOC: i32 = 4004;
const ID_ADD: i32 = 4005;
const ID_SEARCH: i32 = 4006;
const ID_CLOSE: i32 = 4007;
const ID_IMAGES: i32 = 4008;
const ID_VIEW: i32 = 4009;
const ID_EDITDOC: i32 = 4010;
const WM_PROGRESS: u32 = 0x8000 + 40;
const WM_ADD_DONE: u32 = 0x8000 + 41;
const WM_SEARCH_DONE: u32 = 0x8000 + 42;

const CW: i32 = 900;
const CH: i32 = 760;

static PROGRESS: Mutex<Option<String>> = Mutex::new(None);
static ADD_RESULT: Mutex<Option<Result<usize, String>>> = Mutex::new(None);
static SEARCH_RESULT: Mutex<Option<Result<String, String>>> = Mutex::new(None);

struct Dlg {
    sc: f32,
    done: bool,
    busy: bool,
    font: HFONT,
    font_b: HFONT,
    projects: Vec<(String, String, usize, usize)>,
    cur: Option<usize>,
    combo: HWND,
    newname: HWND,
    docs: HWND,
    info: HWND,
    imgbtn: HWND,
    title: HWND,
    paste: HWND,
    addbtn: HWND,
    progress: HWND,
    query: HWND,
    searchbtn: HWND,
    results: HWND,
    grays: Vec<HWND>,
    /// nút phải khóa khi đang nạp tài liệu (sửa / xóa lúc này sẽ bị bản đang nạp ghi đè)
    lock: Vec<HWND>,
    doc_ids: Vec<String>,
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
    String::from_utf16_lossy(&buf[..n]).replace("\r\n", "\n")
}

unsafe fn set_text(h: HWND, t: &str) {
    let v = w(&t.replace("\r\n", "\n").replace('\n', "\r\n"));
    SetWindowTextW(h, v.as_ptr());
}

unsafe fn msgbox(hwnd: HWND, t: &str, flags: u32) -> i32 {
    let tt = w(t);
    let c = w("Database dự án");
    MessageBoxW(hwnd, tt.as_ptr(), c.as_ptr(), flags)
}

fn cur_id(d: &Dlg) -> Option<String> {
    d.cur.and_then(|i| d.projects.get(i)).map(|p| p.0.clone())
}

/// Nạp lại danh sách dự án vào ô chọn, giữ dự án `select` nếu có.
unsafe fn reload_projects(d: &mut Dlg, select: Option<String>) {
    d.projects = store::list();
    SendMessageW(d.combo, CB_RESETCONTENT, 0, 0);
    for (_, name, ndoc, nch) in &d.projects {
        let v = w(&format!("{name}  ({ndoc} tài liệu, {nch} chunk)"));
        SendMessageW(d.combo, CB_ADDSTRING, 0, v.as_ptr() as LPARAM);
    }
    d.cur = select
        .and_then(|id| d.projects.iter().position(|p| p.0 == id))
        .or(if d.projects.is_empty() { None } else { Some(0) });
    if let Some(i) = d.cur {
        SendMessageW(d.combo, CB_SETCURSEL, i, 0);
    }
    reload_docs(d);
}

/// Đổ danh sách tài liệu của dự án đang chọn.
unsafe fn reload_docs(d: &mut Dlg) {
    SendMessageW(d.docs, LVM_DELETEALLITEMS, 0, 0);
    d.doc_ids.clear();
    let Some(id) = cur_id(d) else {
        set_text(d.info, "Chưa có dự án — nhập tên rồi bấm \"Tạo dự án\".");
        set_text(d.imgbtn, "Kho ảnh…");
        EnableWindow(d.imgbtn, 0);
        return;
    };
    EnableWindow(d.imgbtn, 1);
    set_text(d.imgbtn, &format!("Kho ảnh ({})…", crate::images::list(&id).len()));
    let Some(p) = store::load(&id) else { return };
    for (row, doc) in p.documents.iter().enumerate() {
        let cols = [doc.title.clone(), p.chunk_count(&doc.id).to_string(), doc.chars.to_string(), if doc.edited_at.is_empty() { doc.added_at.clone() } else { doc.edited_at.clone() }];
        let mut t0 = w(&cols[0]);
        let mut it: LVITEMW = std::mem::zeroed();
        it.mask = LVIF_TEXT | LVIF_PARAM;
        it.iItem = row as i32;
        it.pszText = t0.as_mut_ptr();
        it.lParam = row as LPARAM;
        let r = SendMessageW(d.docs, LVM_INSERTITEMW, 0, &it as *const _ as LPARAM);
        for (k, text) in cols.iter().enumerate().skip(1) {
            let mut tk = w(text);
            let mut sub: LVITEMW = std::mem::zeroed();
            sub.iSubItem = k as i32;
            sub.pszText = tk.as_mut_ptr();
            SendMessageW(d.docs, LVM_SETITEMTEXTW, r as WPARAM, &sub as *const _ as LPARAM);
        }
        d.doc_ids.push(doc.id.clone());
    }
    let model = if p.embed_model.is_empty() { String::new() } else { format!(" · {}", p.embed_model.trim_end_matches(":latest")) };
    set_text(d.info, &format!("{} tài liệu · {} chunk{model}", p.documents.len(), p.chunks.len()));
}

unsafe fn set_busy(d: &mut Dlg, busy: bool) {
    d.busy = busy;
    EnableWindow(d.addbtn, (!busy) as i32);
    EnableWindow(d.searchbtn, (!busy) as i32);
    for h in &d.lock {
        EnableWindow(*h, (!busy) as i32);
    }
}

unsafe fn do_create(hwnd: HWND) {
    let name = DLG.with(|dd| dd.borrow().as_ref().map(|d| get_text(d.newname))).unwrap_or_default();
    match store::create(&name) {
        Ok(p) => DLG.with(|dd| {
            if let Some(d) = dd.borrow_mut().as_mut() {
                set_text(d.newname, "");
                reload_projects(d, Some(p.id));
            }
        }),
        Err(e) => {
            msgbox(hwnd, &e, MB_OK | MB_ICONWARNING);
        }
    }
}

unsafe fn do_delete_project(hwnd: HWND) {
    let Some((id, name)) = DLG.with(|dd| {
        dd.borrow().as_ref().and_then(|d| d.cur.and_then(|i| d.projects.get(i)).map(|p| (p.0.clone(), p.1.clone())))
    }) else {
        return;
    };
    let q = format!("Xóa dự án \"{name}\" cùng toàn bộ tài liệu và chunk?\n\nTài khoản nào đang dùng dự án này cho AI sẽ không còn dữ liệu tra cứu.");
    if msgbox(hwnd, &q, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) != IDYES {
        return;
    }
    if let Err(e) = store::delete(&id) {
        msgbox(hwnd, &format!("Không xóa được: {e}"), MB_OK | MB_ICONWARNING);
    }
    DLG.with(|dd| {
        if let Some(d) = dd.borrow_mut().as_mut() {
            reload_projects(d, None);
        }
    });
}

/// (dự án, tài liệu đang chọn trong danh sách); chưa chọn tài liệu thì nhắc.
unsafe fn selected_doc(hwnd: HWND) -> Option<(String, String)> {
    let job = DLG.with(|dd| {
        dd.borrow().as_ref().filter(|d| !d.busy).map(|d| {
            let i = SendMessageW(d.docs, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as LPARAM);
            if i < 0 {
                return None;
            }
            Some((cur_id(d)?, d.doc_ids.get(i as usize)?.clone()))
        })
    })?;
    if job.is_none() {
        msgbox(hwnd, "Hãy bấm chọn một tài liệu trong danh sách trước.", MB_OK | MB_ICONINFORMATION);
    }
    job
}

unsafe fn do_edit_doc(hwnd: HWND) {
    let Some((pid, did)) = selected_doc(hwnd) else { return };
    let name = DLG.with(|dd| dd.borrow().as_ref().and_then(|d| d.projects.get(d.cur?).map(|p| p.1.clone()))).unwrap_or_default();
    let Some((n, redone)) = crate::doc_editor::open(hwnd, &pid, &name, &did) else { return };
    DLG.with(|dd| {
        if let Some(d) = dd.borrow_mut().as_mut() {
            reload_projects(d, Some(pid));
            set_text(d.progress, &format!("Đã lưu tài liệu: {n} chunk, {redone} chunk có thay đổi. AI dùng nội dung mới từ bây giờ."));
        }
    });
}

unsafe fn do_delete_doc(hwnd: HWND) {
    let Some((pid, did)) = selected_doc(hwnd) else { return };
    let title = store::load_meta(&pid).map(|p| p.doc_title(&did).to_string()).unwrap_or_default();
    if msgbox(hwnd, &format!("Xóa tài liệu \"{title}\"?\n\nAI sẽ không còn tra được nội dung này."), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) != IDYES {
        return;
    }
    if let Err(e) = db::remove_document(&pid, &did) {
        msgbox(hwnd, &e, MB_OK | MB_ICONWARNING);
    }
    DLG.with(|dd| {
        if let Some(d) = dd.borrow_mut().as_mut() {
            reload_projects(d, Some(pid));
        }
    });
}

/// Xem chunk của tài liệu đang chọn (không chọn tài liệu nào: mọi chunk của dự án).
unsafe fn do_view(hwnd: HWND) {
    let job = DLG.with(|dd| {
        dd.borrow().as_ref().filter(|d| !d.busy).and_then(|d| {
            let i = SendMessageW(d.docs, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as LPARAM);
            let doc = if i >= 0 { d.doc_ids.get(i as usize).cloned() } else { None };
            Some((cur_id(d)?, doc))
        })
    });
    if let Some((pid, doc)) = job {
        crate::chunk_viewer::open(hwnd, &pid, doc.as_deref());
    }
}

unsafe fn do_add(hwnd: HWND) {
    let job = DLG.with(|dd| {
        let mut b = dd.borrow_mut();
        let d = b.as_mut()?;
        if d.busy {
            return None;
        }
        let pid = cur_id(d)?;
        let text = get_text(d.paste);
        if text.trim().is_empty() {
            set_text(d.progress, "Hãy dán văn bản vào ô bên trên.");
            return None;
        }
        set_busy(d, true);
        Some((pid, get_text(d.title), text))
    });
    let Some((pid, title, text)) = job else {
        if DLG.with(|dd| dd.borrow().as_ref().map(|d| d.cur.is_none()).unwrap_or(false)) {
            msgbox(hwnd, "Hãy tạo hoặc chọn một dự án trước.", MB_OK | MB_ICONINFORMATION);
        }
        return;
    };
    let conn = crate::ai::AiConfig::load().connection;
    let target = hwnd as isize;
    std::thread::spawn(move || {
        let r = db::add_document(&pid, &title, &text, &conn.ollama_url, &conn.embed_model, |m| {
            if let Ok(mut p) = PROGRESS.lock() {
                *p = Some(m);
            }
            unsafe { PostMessageW(target as HWND, WM_PROGRESS, 0, 0) };
        });
        if let Ok(mut a) = ADD_RESULT.lock() {
            *a = Some(r);
        }
        unsafe { PostMessageW(target as HWND, WM_ADD_DONE, 0, 0) };
    });
}

unsafe fn do_search(_hwnd: HWND) {
    let job = DLG.with(|dd| {
        let mut b = dd.borrow_mut();
        let d = b.as_mut()?;
        if d.busy {
            return None;
        }
        let pid = cur_id(d)?;
        let q = get_text(d.query);
        if q.trim().is_empty() {
            return None;
        }
        set_busy(d, true);
        set_text(d.results, "Đang tìm…");
        Some((pid, q))
    });
    let Some((pid, q)) = job else { return };
    let conn = crate::ai::AiConfig::load().connection;
    let target = _hwnd as isize;
    std::thread::spawn(move || {
        let r = db::retrieve(&pid, &q, &conn.ollama_url, &conn.embed_model, 5).map(|found| {
            if found.is_empty() {
                "Không có đoạn nào đủ liên quan — AI sẽ trả lời là chưa có thông tin.".to_string()
            } else {
                found
                    .iter()
                    .enumerate()
                    .map(|(i, f)| {
                        let src = if f.section.is_empty() { f.title.clone() } else { format!("{} › {}", f.title, f.section) };
                        let preview: String = f.text.chars().take(300).collect();
                        format!("#{}  độ khớp {:.2}  từ khóa {:.1}  [{src}]\n{preview}…", i + 1, f.cosine, f.bm25)
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n")
            }
        });
        if let Ok(mut s) = SEARCH_RESULT.lock() {
            *s = Some(r);
        }
        unsafe { PostMessageW(target as HWND, WM_SEARCH_DONE, 0, 0) };
    });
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
                            "Database dự án — tài liệu cho trợ lý AI",
                            d.font_b,
                            0x111827,
                            DT_SINGLELINE | DT_VCENTER,
                        );
                        for y in [312, 556] {
                            let ly = s(sc, y);
                            cv.fill_rect(rc(s(sc, 24), ly, cr.right - s(sc, 24), ly + 1), 0xE6E8EB);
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
            DLG.with(|dd| {
                if let Some(d) = dd.borrow_mut().as_mut() {
                    set_busy(d, false);
                    match r {
                        Some(Ok(n)) => {
                            set_text(d.progress, &format!("Xong: đã chia {n} chunk và tạo vector. AI đã có thể dùng tài liệu này."));
                            set_text(d.paste, "");
                            set_text(d.title, "");
                            let id = cur_id(d);
                            reload_projects(d, id);
                        }
                        Some(Err(e)) => set_text(d.progress, &format!("Lỗi: {e}")),
                        None => {}
                    }
                }
            });
            0
        }
        WM_SEARCH_DONE => {
            let r = SEARCH_RESULT.lock().ok().and_then(|mut a| a.take());
            DLG.with(|dd| {
                if let Some(d) = dd.borrow_mut().as_mut() {
                    set_busy(d, false);
                    match r {
                        Some(Ok(t)) => set_text(d.results, &t),
                        Some(Err(e)) => set_text(d.results, &format!("Lỗi: {e}")),
                        None => {}
                    }
                }
            });
            0
        }
        WM_NOTIFY => {
            // nhấp đúp vào một tài liệu: xem các chunk của nó
            let hdr = &*(lp as *const NMHDR);
            let is_docs = DLG.with(|d| d.try_borrow().ok().and_then(|d| d.as_ref().map(|d| d.docs == hdr.hwndFrom)).unwrap_or(false));
            if is_docs && hdr.code == NM_DBLCLK {
                do_view(hwnd);
            }
            0
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            match id {
                ID_CREATE => do_create(hwnd),
                ID_DELPROJ => do_delete_project(hwnd),
                ID_DELDOC => do_delete_doc(hwnd),
                ID_VIEW => do_view(hwnd),
                ID_EDITDOC => do_edit_doc(hwnd),
                ID_ADD => do_add(hwnd),
                ID_SEARCH => do_search(hwnd),
                ID_IMAGES => {
                    let job = DLG.with(|dd| {
                        dd.borrow()
                            .as_ref()
                            .filter(|d| !d.busy)
                            .and_then(|d| d.cur.and_then(|i| d.projects.get(i)).map(|p| (p.0.clone(), p.1.clone())))
                    });
                    if let Some((pid, name)) = job {
                        crate::image_dialog::open(hwnd, &pid, &name);
                        DLG.with(|dd| {
                            if let Some(d) = dd.borrow_mut().as_mut() {
                                reload_docs(d);
                            }
                        });
                    }
                }
                ID_CLOSE => DLG.with(|d| {
                    if let Some(d) = d.borrow_mut().as_mut() {
                        d.done = true;
                    }
                }),
                ID_PROJECT if code == CBN_SELCHANGE => DLG.with(|dd| {
                    if let Some(d) = dd.borrow_mut().as_mut() {
                        let sel = SendMessageW(d.combo, CB_GETCURSEL, 0, 0);
                        d.cur = (sel >= 0).then_some(sel as usize);
                        reload_docs(d);
                    }
                }),
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            DLG.with(|d| {
                if let Some(d) = d.borrow_mut().as_mut() {
                    if d.busy {
                        return; // đang xử lý nền: đợi xong
                    }
                    d.done = true;
                }
            });
            0
        }
        _ => DefWindowProcW(hwnd, m, wp, lp),
    }
}

/// Mở cửa sổ; `select`: dự án chọn sẵn. Trả về id dự án đang chọn khi đóng.
pub fn open(owner: HWND, select: Option<String>) -> Option<String> {
    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES,
        };
        InitCommonControlsEx(&icc);
        let hinst = GetModuleHandleW(null());
        let cls = w("MinhlandChatProjectDialog");
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(dlg_proc);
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
        let x = or.left + ((or.right - or.left) - ww) / 2;
        let y = (or.top + ((or.bottom - or.top) - wh) / 2).max(or.top);
        let title = w("Database dự án");
        let dlg = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            cls.as_ptr(),
            title.as_ptr(),
            style,
            x,
            y,
            ww,
            wh,
            owner,
            null_mut(),
            hinst,
            null(),
        );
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
        let label = |t: &str, x: i32, y: i32, wd: i32| mk("STATIC", t, SS_LEFT | SS_NOPREFIX, x, y + 4, wd, 22, -1);
        let edit = |x: i32, y: i32, wd: i32| mk("EDIT", "", WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32, x, y, wd, 28, 0);
        let btn = |t: &str, x: i32, y: i32, wd: i32, id: i32| mk("BUTTON", t, WS_TABSTOP | BS_PUSHBUTTON as u32, x, y, wd, 32, id);
        let cue = |h: HWND, t: &str| {
            let v = w(t);
            SendMessageW(h, EM_SETCUEBANNER, 1, v.as_ptr() as LPARAM);
        };

        label("Dự án", 24, 54, 56);
        let combo = mk("COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32, 80, 54, 330, 300, ID_PROJECT);
        let newname = edit(424, 54, 200);
        cue(newname, "Tên dự án mới");
        let mut lock = vec![btn("Tạo dự án", 632, 52, 120, ID_CREATE), btn("Xóa dự án", 760, 52, 116, ID_DELPROJ)];

        let docs = mk("SysListView32", "", WS_TABSTOP | WS_BORDER | LVS_REPORT | LVS_SHOWSELALWAYS | LVS_SINGLESEL, 24, 94, CW - 48, 168, 0);
        SendMessageW(docs, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_FULLROWSELECT | LVS_EX_GRIDLINES | LVS_EX_DOUBLEBUFFER) as LPARAM);
        for (i, (t, cx)) in [("Tài liệu", 420), ("Chunk", 80), ("Ký tự", 100), ("Cập nhật", 150)].iter().enumerate() {
            let mut tt = w(t);
            let mut col: LVCOLUMNW = std::mem::zeroed();
            col.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_SUBITEM;
            col.cx = s(sc, *cx);
            col.pszText = tt.as_mut_ptr();
            col.iSubItem = i as i32;
            SendMessageW(docs, LVM_INSERTCOLUMNW, i, &col as *const _ as LPARAM);
        }
        lock.push(btn("Sửa tài liệu…", 24, 270, 130, ID_EDITDOC));
        lock.push(btn("Xóa tài liệu", 162, 270, 120, ID_DELDOC));
        lock.push(btn("Xem chunk…", 290, 270, 110, ID_VIEW));
        let info = mk("STATIC", "", SS_LEFT | SS_NOPREFIX, 410, 276, CW - 434 - 180, 22, -1);
        let imgbtn = btn("Kho ảnh…", CW - 24 - 170, 270, 170, ID_IMAGES);

        label("Thêm tài liệu — tiêu đề", 24, 322, 170);
        let title_e = edit(200, 322, 420);
        cue(title_e, "ví dụ: Bảng giá đợt 1, Chính sách bán hàng 11/2026");
        let paste = mk(
            "EDIT",
            "",
            WS_TABSTOP | WS_BORDER | WS_VSCROLL | ES_MULTILINE as u32 | ES_WANTRETURN as u32 | ES_AUTOVSCROLL as u32,
            24,
            358,
            CW - 48,
            148,
            0,
        );
        cue(paste, "Dán nội dung tài liệu (văn bản, bảng copy từ Word/Excel…). Hệ thống tự chuẩn hóa, chia chunk theo mục và tạo vector.");
        SendMessageW(paste, EM_SETLIMITTEXT, 0, 0); // mặc định dán quá ~30.000 ký tự là bị cắt
        let addbtn = btn("Thêm && chia chunk", 24, 514, 200, ID_ADD);
        let progress = mk("STATIC", "", SS_LEFT | SS_NOPREFIX, 234, 520, CW - 258, 22, -1);

        label("Hỏi thử (xem AI sẽ lấy đoạn nào)", 24, 566, 250);
        let query = edit(280, 566, 476);
        cue(query, "ví dụ: căn 2 phòng ngủ giá bao nhiêu?");
        let searchbtn = btn("Tìm", 766, 564, 110, ID_SEARCH);
        let results = mk(
            "EDIT",
            "",
            WS_BORDER | WS_VSCROLL | ES_MULTILINE as u32 | ES_AUTOVSCROLL as u32 | ES_READONLY as u32,
            24,
            604,
            CW - 48,
            96,
            0,
        );
        btn("Đóng", CW - 24 - 110, CH - 48, 110, ID_CLOSE);

        let mut d = Dlg {
            sc,
            done: false,
            busy: false,
            font,
            font_b,
            projects: vec![],
            cur: None,
            combo,
            newname,
            docs,
            info,
            imgbtn,
            title: title_e,
            paste,
            addbtn,
            progress,
            query,
            searchbtn,
            results,
            grays: vec![info, progress],
            lock,
            doc_ids: vec![],
        };
        reload_projects(&mut d, select);
        DLG.with(|dd| *dd.borrow_mut() = Some(d));

        crate::page::attach(dlg, owner);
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
            if IsDialogMessageW(dlg, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        crate::page::detach(dlg, owner);
        DestroyWindow(dlg);
        DLG.with(|d| d.borrow_mut().take()).and_then(|d| {
            DeleteObject(d.font as _);
            DeleteObject(d.font_b as _);
            cur_id(&d)
        })
    }
}

#[cfg(test)]
mod tests {
    /// Mở thật cửa sổ Database dự án với dữ liệu hiện có, tự đóng sau 3 giây.
    /// Lỗi mượn RefCell lồng nhau trong dlg_proc sẽ làm tiến trình test bị hủy.
    /// `cargo test live_open_project_dialog -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_open_project_dialog() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_CLOSE};
        crate::gfx::gdiplus_init();
        use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, SendMessageW, CB_SETCURSEL, WM_COMMAND};
        std::thread::spawn(|| unsafe {
            let sleep = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
            sleep(1500);
            let cls = crate::util::w("MinhlandChatProjectDialog");
            let h = FindWindowW(cls.as_ptr(), std::ptr::null());
            println!("cửa sổ dự án: {:?}", h);
            let cb = crate::util::w("ComboBox");
            let combo = FindWindowExW(h, std::ptr::null_mut(), cb.as_ptr(), std::ptr::null());
            let lvc = crate::util::w("SysListView32");
            let lv = FindWindowExW(h, std::ptr::null_mut(), lvc.as_ptr(), std::ptr::null());
            for i in [0usize, 1, 2, 1, 0] {
                SendMessageW(combo, CB_SETCURSEL, i, 0);
                SendMessageW(h, WM_COMMAND, (super::ID_PROJECT as usize) | (1 << 16), combo as isize);
                // chọn từng dòng tài liệu (như người dùng bấm vào)
                let n = SendMessageW(lv, 0x1004, 0, 0); // LVM_GETITEMCOUNT
                for r in 0..n {
                    let mut it: windows_sys::Win32::UI::Controls::LVITEMW = std::mem::zeroed();
                    it.stateMask = 0x0002 | 0x0001; // LVIS_SELECTED | LVIS_FOCUSED
                    it.state = 0x0003;
                    SendMessageW(lv, 0x102B, r as usize, &it as *const _ as isize); // LVM_SETITEMSTATE
                }
                println!("  dự án #{i}: {n} tài liệu");
                sleep(300);
            }
            // gõ câu hỏi vào mọi ô nhập rồi bấm "Tìm thử" (đợi kết quả từ Ollama)
            let ec = crate::util::w("Edit");
            let q = crate::util::w("giá bán bao nhiêu");
            let mut e = FindWindowExW(h, std::ptr::null_mut(), ec.as_ptr(), std::ptr::null());
            while !e.is_null() {
                SendMessageW(e, windows_sys::Win32::UI::WindowsAndMessaging::WM_SETTEXT, 0, q.as_ptr() as isize);
                e = FindWindowExW(h, e, ec.as_ptr(), std::ptr::null());
            }
            SendMessageW(h, WM_COMMAND, super::ID_SEARCH as usize, 0);
            println!("  đã bấm Tìm thử");
            sleep(8000);
            // mở Kho ảnh rồi đóng
            PostMessageW(h, WM_COMMAND, super::ID_IMAGES as usize, 0);
            sleep(1500);
            let ic = crate::util::w("MinhlandChatImageDialog");
            let ih = FindWindowW(ic.as_ptr(), std::ptr::null());
            println!("  kho ảnh: {:?}", ih);
            PostMessageW(ih, WM_CLOSE, 0, 0);
            sleep(800);
            PostMessageW(h, WM_CLOSE, 0, 0);
        });
        let r = super::open(std::ptr::null_mut(), None);
        println!("đóng bình thường, dự án đang chọn: {r:?}");
    }

    /// Mở "Xem chunk" cho tài liệu thứ 3 của dự án thứ 3, lọc chữ "m2", giữ 12 giây (để chụp màn hình) rồi đóng.
    /// `cargo test live_chunk_viewer -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_chunk_viewer() {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        crate::gfx::gdiplus_init();
        std::thread::spawn(|| unsafe {
            let sleep = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
            sleep(1500);
            let cls = crate::util::w("MinhlandChatProjectDialog");
            let h = FindWindowW(cls.as_ptr(), std::ptr::null());
            let cb = crate::util::w("ComboBox");
            let combo = FindWindowExW(h, std::ptr::null_mut(), cb.as_ptr(), std::ptr::null());
            SendMessageW(combo, CB_SETCURSEL, 2, 0);
            SendMessageW(h, WM_COMMAND, (super::ID_PROJECT as usize) | (1 << 16), combo as isize);
            let lvc = crate::util::w("SysListView32");
            let lv = FindWindowExW(h, std::ptr::null_mut(), lvc.as_ptr(), std::ptr::null());
            let mut it: windows_sys::Win32::UI::Controls::LVITEMW = std::mem::zeroed();
            it.stateMask = 0x0003;
            it.state = 0x0003;
            SendMessageW(lv, 0x102B, 2, &it as *const _ as isize);
            PostMessageW(h, WM_COMMAND, super::ID_VIEW as usize, 0);
            sleep(1500);
            let vc = crate::util::w("MinhlandChatChunkViewer");
            let v = FindWindowW(vc.as_ptr(), std::ptr::null());
            println!("cửa sổ xem chunk: {v:?}");
            let ec = crate::util::w("Edit");
            let filter = FindWindowExW(v, std::ptr::null_mut(), ec.as_ptr(), std::ptr::null());
            let q = crate::util::w("m2");
            SendMessageW(filter, WM_SETTEXT, 0, q.as_ptr() as isize);
            let vlv = FindWindowExW(v, std::ptr::null_mut(), lvc.as_ptr(), std::ptr::null());
            println!("  sau lọc \"m2\": {} chunk", SendMessageW(vlv, 0x1004, 0, 0));
            // chọn dòng thứ 2 (như người dùng bấm)
            let mut sel: windows_sys::Win32::UI::Controls::LVITEMW = std::mem::zeroed();
            sel.stateMask = 0x0003;
            sel.state = 0x0003;
            SendMessageW(vlv, 0x102B, 1, &sel as *const _ as isize);
            sleep(12000);
            PostMessageW(v, WM_CLOSE, 0, 0);
            sleep(800);
            PostMessageW(h, WM_CLOSE, 0, 0);
        });
        super::open(std::ptr::null_mut(), None);
        println!("đóng bình thường");
    }
}

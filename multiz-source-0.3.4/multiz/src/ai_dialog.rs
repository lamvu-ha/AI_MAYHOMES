//! Trang "Trợ lý AI": Cơ bản (6 mục hay dùng) / Chăm khách chủ động / Nâng cao (Khi nào trả lời, Nội dung trả lời,
//! Giọng nhắn, Kết nối AI).
//! Trang "Kết nối AI" dùng chung; các trang còn lại riêng cho tài khoản đang chọn.

use std::cell::RefCell;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::ai::{self, AccountAi, AiConfig, Mode, Schedule};
use crate::gfx::*;
use crate::util::{log, w};

#[path = "ai_copy.rs"]
mod copy;
#[path = "power_dialog.rs"]
pub mod power_page;

// kiểu STATIC (winuser.h); windows-sys để chúng trong feature SystemServices nên khai báo tại đây
const SS_LEFT: u32 = 0x0000;
const SS_NOPREFIX: u32 = 0x0080;

const ID_SAVE: i32 = 1001;
const ID_CANCEL: i32 = 1002;
const ID_TEST: i32 = 1003;
const ID_PROMPT: i32 = 1004;
const ID_PROJECTS: i32 = 1005;
const ID_IMAGES: i32 = 1006;
const ID_CONTACTS: i32 = 1007;
const ID_BROADCAST: i32 = 1008;
const ID_COPY: i32 = 1009;

// các trang
const P_CONN: usize = 0;
const P_WHEN: usize = 1;
const P_CONTENT: usize = 2;
const P_STYLE: usize = 3;
pub const P_NURTURE: usize = 4;
pub const P_BASIC: usize = 5;
/// Hàng tab thường thấy; bấm "Nâng cao" thì đổi sang TABS_MORE.
const TABS_MAIN: [(usize, &str); 3] = [(P_BASIC, "Cơ bản"), (P_NURTURE, "Chăm khách chủ động"), (P_WHEN, "Nâng cao  ›")];
const TABS_MORE: [(usize, &str); 5] = [
    (P_BASIC, "‹  Cơ bản"),
    (P_WHEN, "Khi nào trả lời"),
    (P_CONTENT, "Nội dung trả lời"),
    (P_STYLE, "Giọng nhắn"),
    (P_CONN, "Kết nối AI"),
];

fn tabs_for(page: usize) -> &'static [(usize, &'static str)] {
    if page == P_BASIC || page == P_NURTURE {
        &TABS_MAIN
    } else {
        &TABS_MORE
    }
}
const DAYS: [&str; 7] = ["T2", "T3", "T4", "T5", "T6", "T7", "CN"];
const THINK: [&str; 5] = ["Mặc định của model", "off", "low", "medium", "high"];
const ADDRESS: [&str; 4] = ["em - anh/chị", "mình - bạn", "tôi - quý khách", "em - quý khách"];
const MODEL_HINTS: [&str; 4] = ["qwen4:35b-a3b", "qwen3-vl:30b-a3b-instruct", "gpt-oss:120b-fast", "gpt-oss:120b"];
const PROVIDERS: [&str; 2] = ["Ollama trên máy này", "OpenRouter (qua Internet)"];
const OR_HINTS: [&str; 2] = ["openai/gpt-4o-mini", "google/gemini-2.5-flash"];

// kích thước khung (đơn vị 96 DPI)
const CW: i32 = 720;
const CH: i32 = 740;
const LX: i32 = 24; // cột nhãn
const LW: i32 = 230;
const FX: i32 = 260; // cột ô nhập
const FW: i32 = 430;

struct Dlg {
    sc: f32,
    page: usize,
    done: bool,
    saved: bool,
    heading: String,
    font: HFONT,
    font_b: HFONT,
    /// (control, trang): trang 99 = luôn hiện
    ctls: Vec<(HWND, usize)>,
    notes: Vec<HWND>,
    tab_rects: Vec<RECT>,
    dlg: HWND,
    account_id: String,
    account_name: String,
    cfg: AiConfig,
    /// nội dung các ô lúc mới mở, để biết có thay đổi chưa lưu
    opened: String,
    // trang 0
    url: HWND,
    model: HWND,
    think: HWND,
    temp: HWND,
    top_p: HWND,
    repeat: HWND,
    max_tokens: HWND,
    timeout: HWND,
    status: HWND,
    provider: HWND,
    or_key: HWND,
    or_model: HWND,
    or_fallback: HWND,
    // trang 1
    mode: HWND,
    private_: HWND,
    group: HWND,
    schedule: HWND,
    from: HWND,
    to: HWND,
    days: Vec<HWND>,
    delay: HWND,
    per_chat: HWND,
    per_day: HWND,
    triggers: HWND,
    ignore: HWND,
    handoff: HWND,
    // trang 2
    persona: HWND,
    knowledge: HWND,
    /// danh sách dự án có ô tích (một tài khoản dùng được nhiều dự án)
    project: HWND,
    /// id dự án theo thứ tự các dòng trong danh sách
    project_ids: Vec<String>,
    img_on: HWND,
    img_turn: HWND,
    img_day: HWND,
    address: HWND,
    max_chars: HWND,
    context: HWND,
    away: HWND,
    signature: HWND,
    // trang "Giọng nhắn"
    seller: HWND,
    examples: HWND,
    // trang "Chăm khách chủ động"
    n_goal: HWND,
    n_script: HWND,
    n_share: HWND,
    n_img_on: HWND,
    n_img: HWND,
    n_tags: HWND,
    n_from: HWND,
    n_to: HWND,
    n_per_day: HWND,
    n_gap: HWND,
    n_follow: HWND,
}

thread_local! {
    static DLG: RefCell<Option<Dlg>> = const { RefCell::new(None) };
}

fn s(sc: f32, v: i32) -> i32 {
    (v as f32 * sc).round() as i32
}

/// "\n" -> "\r\n" cho ô nhập nhiều dòng
fn to_crlf(t: &str) -> String {
    t.replace("\r\n", "\n").replace('\n', "\r\n")
}

unsafe fn get_text(h: HWND) -> String {
    let n = GetWindowTextLengthW(h).max(0) as usize;
    let mut buf = vec![0u16; n + 1];
    GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..n]).replace("\r\n", "\n")
}

unsafe fn set_text(h: HWND, t: &str) {
    let v = w(t);
    SetWindowTextW(h, v.as_ptr());
}

unsafe fn checked(h: HWND) -> bool {
    SendMessageW(h, BM_GETCHECK, 0, 0) == BST_CHECKED as isize
}

unsafe fn cur_sel(h: HWND) -> usize {
    SendMessageW(h, CB_GETCURSEL, 0, 0).max(0) as usize
}

unsafe fn num(h: HWND, default: u32, max: u32) -> u32 {
    get_text(h).trim().parse::<u32>().map(|v| v.min(max)).unwrap_or(default)
}

/// Tạo control con, gắn font và ghi nhớ trang của nó.
struct Builder {
    dlg: HWND,
    hinst: HINSTANCE,
    font: HFONT,
    sc: f32,
    page: usize,
    ctls: Vec<(HWND, usize)>,
    notes: Vec<HWND>,
}

impl Builder {
    unsafe fn mk(&mut self, class: &str, text: &str, style: u32, ex: u32, x: i32, y: i32, wd: i32, ht: i32, id: i32) -> HWND {
        let c = w(class);
        let t = w(text);
        let sc = self.sc;
        let h = CreateWindowExW(
            ex,
            c.as_ptr(),
            t.as_ptr(),
            WS_CHILD | style,
            s(sc, x),
            s(sc, y),
            s(sc, wd),
            s(sc, ht),
            self.dlg,
            id as isize as HMENU,
            self.hinst,
            null(),
        );
        SendMessageW(h, WM_SETFONT, self.font as WPARAM, 1);
        self.ctls.push((h, self.page));
        h
    }
    unsafe fn label(&mut self, text: &str, x: i32, y: i32, wd: i32) -> HWND {
        self.mk("STATIC", text, SS_LEFT as u32 | SS_NOPREFIX as u32, 0, x, y + 4, wd, 22, -1)
    }
    unsafe fn note(&mut self, text: &str, x: i32, y: i32, wd: i32, ht: i32) -> HWND {
        let h = self.mk("STATIC", text, SS_LEFT as u32 | SS_NOPREFIX as u32, 0, x, y, wd, ht, -1);
        self.notes.push(h);
        h
    }
    unsafe fn edit(&mut self, text: &str, x: i32, y: i32, wd: i32) -> HWND {
        self.mk("EDIT", text, WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32, 0, x, y, wd, 28, 0)
    }
    unsafe fn edit_multi(&mut self, text: &str, x: i32, y: i32, wd: i32, ht: i32) -> HWND {
        let st = WS_TABSTOP | WS_BORDER | WS_VSCROLL | ES_MULTILINE as u32 | ES_WANTRETURN as u32 | ES_AUTOVSCROLL as u32;
        self.mk("EDIT", &to_crlf(text), st, 0, x, y, wd, ht, 0)
    }
    unsafe fn check(&mut self, text: &str, on: bool, x: i32, y: i32, wd: i32) -> HWND {
        let h = self.mk("BUTTON", text, WS_TABSTOP | BS_AUTOCHECKBOX as u32, 0, x, y, wd, 26, 0);
        SendMessageW(h, BM_SETCHECK, if on { BST_CHECKED as usize } else { 0 }, 0);
        h
    }
    unsafe fn combo(&mut self, items: &[&str], sel: Option<usize>, text: &str, editable: bool, x: i32, y: i32, wd: i32) -> HWND {
        let kind = (if editable { CBS_DROPDOWN } else { CBS_DROPDOWNLIST }) as u32;
        let h = self.mk("COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | kind | CBS_AUTOHSCROLL as u32, 0, x, y, wd, 240, 0);
        for it in items {
            let v = w(it);
            SendMessageW(h, CB_ADDSTRING, 0, v.as_ptr() as LPARAM);
        }
        if let Some(i) = sel {
            SendMessageW(h, CB_SETCURSEL, i, 0);
        }
        if editable {
            set_text(h, text);
        }
        h
    }
    /// Danh sách một cột có ô tích ở mỗi dòng.
    unsafe fn checklist(&mut self, x: i32, y: i32, wd: i32, ht: i32) -> HWND {
        let icc = INITCOMMONCONTROLSEX { dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_LISTVIEW_CLASSES };
        InitCommonControlsEx(&icc);
        let st = WS_TABSTOP | WS_BORDER | WS_VSCROLL | LVS_REPORT | LVS_NOCOLUMNHEADER | LVS_SINGLESEL | LVS_SHOWSELALWAYS;
        let h = self.mk("SysListView32", "", st, 0, x, y, wd, ht, 0);
        SendMessageW(h, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as LPARAM);
        let mut col: LVCOLUMNW = std::mem::zeroed();
        col.mask = LVCF_WIDTH;
        col.cx = s(self.sc, wd - 26);
        SendMessageW(h, LVM_INSERTCOLUMNW, 0, &col as *const _ as LPARAM);
        h
    }
    unsafe fn button(&mut self, text: &str, x: i32, y: i32, wd: i32, id: i32) -> HWND {
        self.mk("BUTTON", text, WS_TABSTOP | BS_PUSHBUTTON as u32, 0, x, y, wd, 32, id)
    }
}

const LVIS_STATEIMAGEMASK_: u32 = 0xF000;
const STATE_CHECKED: u32 = 2 << 12;
const STATE_UNCHECKED: u32 = 1 << 12;

/// Đổ mọi dự án vào danh sách có ô tích, tích sẵn các dự án trong `checked`.
unsafe fn fill_projects(list: HWND, ids: &mut Vec<String>, checked: &[String]) {
    fill_checks(list, crate::database_du_an::project_names(), ids, checked);
}

/// Đổ các dòng (id, chữ hiện) vào danh sách có ô tích, tích sẵn các id trong `checked`.
unsafe fn fill_checks(list: HWND, rows: Vec<(String, String)>, ids: &mut Vec<String>, checked: &[String]) {
    SendMessageW(list, LVM_DELETEALLITEMS, 0, 0);
    ids.clear();
    for (row, (id, name)) in rows.into_iter().enumerate() {
        let mut t = w(&name);
        let mut it: LVITEMW = std::mem::zeroed();
        it.mask = LVIF_TEXT;
        it.iItem = row as i32;
        it.pszText = t.as_mut_ptr();
        let r = SendMessageW(list, LVM_INSERTITEMW, 0, &it as *const _ as LPARAM);
        set_check(list, r as usize, checked.contains(&id));
        ids.push(id);
    }
}

/// Tích / bỏ tích một dòng (`usize::MAX` = mọi dòng).
unsafe fn set_check(list: HWND, row: usize, on: bool) {
    let mut st: LVITEMW = std::mem::zeroed();
    st.stateMask = LVIS_STATEIMAGEMASK_;
    st.state = if on { STATE_CHECKED } else { STATE_UNCHECKED };
    SendMessageW(list, LVM_SETITEMSTATE, row, &st as *const _ as LPARAM);
}

/// Nút "Kho ảnh…": menu các dự án kèm số ảnh (dự án đang tích có dấu ✓), chọn để mở kho ảnh — xem AI có ảnh gì,
/// thêm ảnh, sửa mô tả.
unsafe fn pick_image_store(hwnd: HWND) {
    let cur = DLG
        .with(|d| d.try_borrow().ok().and_then(|d| d.as_ref().map(|d| checked_projects(d.project, &d.project_ids))))
        .unwrap_or_default();
    let names = crate::database_du_an::project_names();
    if names.is_empty() {
        let t = w("Chưa có dự án nào. Bấm \"Quản lý…\" để tạo dự án trước, rồi thêm ảnh vào kho ảnh của dự án.");
        let c = w("Kho ảnh");
        MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONINFORMATION);
        return;
    }
    let menu = CreatePopupMenu();
    for (i, (id, name)) in names.iter().enumerate() {
        let all = crate::images::list(id).len();
        let ok = crate::images::usable(id).len();
        let mut text = match all {
            0 => format!("{name}  —  chưa có ảnh"),
            _ => format!("{name}  —  {all} ảnh"),
        };
        if ok < all {
            text.push_str(&format!(" ({} ảnh chưa có mô tả, AI không dùng)", all - ok));
        }
        let t = w(&text);
        let flags = MF_STRING | if cur.contains(id) { MF_CHECKED } else { MF_UNCHECKED };
        AppendMenuW(menu, flags, i + 1, t.as_ptr());
    }
    let mut r: RECT = std::mem::zeroed();
    GetWindowRect(GetDlgItem(hwnd, ID_IMAGES), &mut r);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN, r.left, r.bottom, 0, hwnd, null());
    DestroyMenu(menu);
    if cmd > 0 {
        if let Some((id, name)) = names.get(cmd as usize - 1) {
            crate::image_dialog::open(hwnd, id, name);
        }
    }
}

/// id các dự án đang được tích.
unsafe fn checked_projects(list: HWND, ids: &[String]) -> Vec<String> {
    ids.iter()
        .enumerate()
        .filter(|(i, _)| {
            let st = SendMessageW(list, LVM_GETITEMSTATE, *i, LVIS_STATEIMAGEMASK_ as LPARAM) as u32;
            st & LVIS_STATEIMAGEMASK_ == STATE_CHECKED
        })
        .map(|(_, id)| id.clone())
        .collect()
}

unsafe fn show_page(d: &mut Dlg, page: usize) {
    d.page = page;
    for (h, p) in &d.ctls {
        ShowWindow(*h, if *p == page || *p == 99 { SW_SHOW } else { SW_HIDE });
    }
    // vùng bấm các tab
    d.tab_rects.clear();
    let mut tx = LX;
    let hdc = GetDC(d.dlg);
    for (_, t) in tabs_for(page) {
        let wd = (text_width(hdc, t, d.font) as f32 / d.sc) as i32 + 28;
        d.tab_rects.push(rc(s(d.sc, tx), s(d.sc, 54), s(d.sc, tx + wd), s(d.sc, 88)));
        tx += wd + 8;
    }
    ReleaseDC(d.dlg, hdc);
    sync_hours(d);
}

/// Khung giờ và ngày làm việc chỉ có tác dụng khi AI chạy theo giờ, hoặc có tin nhắn ngoài giờ: không dùng tới thì làm mờ.
unsafe fn sync_hours(d: &Dlg) {
    let used = Schedule::ALL[cur_sel(d.schedule).min(2)] != Schedule::Always || !get_text(d.away).trim().is_empty();
    for h in [d.from, d.to].iter().chain(&d.days) {
        EnableWindow(*h, used as i32);
    }
}

unsafe fn test_openrouter(d: &Dlg) {
    let typed = get_text(d.or_key).trim().to_string();
    let key = if typed.is_empty() { crate::https::unprotect(&d.cfg.connection.openrouter_key) } else { typed };
    if key.is_empty() {
        set_text(d.status, "✗ Chưa nhập API key OpenRouter.");
        return;
    }
    set_text(d.status, "Đang kiểm tra key OpenRouter…");
    UpdateWindow(d.status);
    match ai::openrouter_check(&key) {
        Ok((info, models)) => {
            let current = get_text(d.or_model);
            SendMessageW(d.or_model, CB_RESETCONTENT, 0, 0);
            for m in &models {
                let v = w(m);
                SendMessageW(d.or_model, CB_ADDSTRING, 0, v.as_ptr() as LPARAM);
            }
            set_text(d.or_model, &current);
            let mut msg = format!("✓ Key OpenRouter hợp lệ — {info}. Có {} model.", models.len());
            let cur = current.trim();
            if cur.is_empty() {
                msg.push_str("\r\nChọn một model trong danh sách.");
            } else if !models.is_empty() && !models.iter().any(|m| m == cur) {
                msg.push_str(&format!("\r\n⚠ Không có model \"{cur}\" trên OpenRouter — hãy chọn lại."));
            }
            set_text(d.status, &msg);
        }
        Err(e) => set_text(d.status, &format!("✗ {e}")),
    }
}

unsafe fn test_connection(d: &Dlg) {
    if cur_sel(d.provider) == 1 {
        test_openrouter(d);
        return;
    }
    let url = get_text(d.url);
    set_text(d.status, "Đang kiểm tra kết nối…");
    UpdateWindow(d.status);
    match ai::list_models(&url) {
        Ok(models) => {
            let current = get_text(d.model);
            SendMessageW(d.model, CB_RESETCONTENT, 0, 0);
            for m in &models {
                let v = w(m);
                SendMessageW(d.model, CB_ADDSTRING, 0, v.as_ptr() as LPARAM);
            }
            set_text(d.model, &current);
            let mut msg = format!("✓ Kết nối được Ollama — có {} mô hình.", models.len());
            if !current.trim().is_empty() && !models.iter().any(|m| m == current.trim()) {
                msg.push_str(&format!("\r\n⚠ Mô hình \"{}\" chưa có trong Ollama, hãy chọn lại trong danh sách.", current.trim()));
            }
            set_text(d.status, &msg);
        }
        Err(e) => set_text(d.status, &format!("✗ {e}")),
    }
}

/// Đọc các ô nhập vào cấu hình. Trả về Err(trang, thông báo) nếu dữ liệu sai.
unsafe fn collect(d: &Dlg) -> Result<AiConfig, (usize, String)> {
    let mut cfg = d.cfg.clone();
    // ---- kết nối ----
    let c = &mut cfg.connection;
    c.ollama_url = get_text(d.url).trim().trim_end_matches('/').to_string();
    if !c.ollama_url.starts_with("http://") {
        return Err((P_CONN, "Địa chỉ Ollama phải bắt đầu bằng http:// (ví dụ http://127.0.0.1:11434).".into()));
    }
    c.model = get_text(d.model).trim().to_string();
    if c.model.is_empty() {
        return Err((P_CONN, "Hãy chọn mô hình AI.".into()));
    }
    c.think = match cur_sel(d.think) {
        0 => String::new(),
        i => THINK[i.min(THINK.len() - 1)].to_string(),
    };
    c.temperature = match get_text(d.temp).trim().replace(',', ".").parse::<f32>() {
        Ok(v) if (0.0..=2.0).contains(&v) => v,
        _ => return Err((P_CONN, "Độ sáng tạo phải là số từ 0 đến 1 (ví dụ 0.7).".into())),
    };
    c.top_p = match get_text(d.top_p).trim().replace(',', ".").parse::<f32>() {
        Ok(v) if v > 0.0 && v <= 1.0 => v,
        _ => return Err((P_CONN, "Top-P phải là số lớn hơn 0 và không quá 1 (ví dụ 0.9).".into())),
    };
    c.repeat_penalty = match get_text(d.repeat).trim().replace(',', ".").parse::<f32>() {
        Ok(v) if (1.0..=2.0).contains(&v) => v,
        _ => return Err((P_CONN, "Phạt lặp từ phải là số từ 1 đến 2 (1 = tắt, ví dụ 1.1).".into())),
    };
    c.max_tokens = num(d.max_tokens, 400, 8192).max(16);
    c.timeout_secs = num(d.timeout, 120, 1800).max(10);
    c.provider = if cur_sel(d.provider) == 1 { ai::PROVIDER_OPENROUTER.into() } else { ai::PROVIDER_OLLAMA.into() };
    let typed = get_text(d.or_key).trim().to_string();
    if !typed.is_empty() {
        c.openrouter_key = crate::https::protect(&typed);
    }
    c.openrouter_model = get_text(d.or_model).trim().to_string();
    c.cloud_fallback = checked(d.or_fallback);
    if c.provider == ai::PROVIDER_OPENROUTER {
        if c.openrouter_key.is_empty() {
            return Err((P_CONN, "Nhập API key OpenRouter (tạo ở openrouter.ai → Keys).".into()));
        }
        if c.openrouter_model.is_empty() {
            return Err((P_CONN, "Chọn model OpenRouter (bấm \"Kiểm tra kết nối\" để lấy danh sách).".into()));
        }
    }

    // ---- tài khoản ----
    let mut a: AccountAi = cfg.account(&d.account_id);
    a.mode = Mode::ALL[cur_sel(d.mode).min(2)];
    a.reply_private = checked(d.private_);
    a.reply_group_mention = checked(d.group);
    a.schedule = Schedule::ALL[cur_sel(d.schedule).min(2)];
    a.hours_from = get_text(d.from).trim().to_string();
    a.hours_to = get_text(d.to).trim().to_string();
    if !ai::valid_hhmm(&a.hours_from) || !ai::valid_hhmm(&a.hours_to) {
        return Err((P_BASIC, "Khung giờ làm việc phải có dạng HH:MM, ví dụ 08:00 và 17:30.".into()));
    }
    for (i, h) in d.days.iter().enumerate() {
        a.days[i] = checked(*h);
    }
    a.delay_secs = num(d.delay, 60, 3600);
    a.max_per_chat_hour = num(d.per_chat, 5, 1000);
    a.max_per_day = num(d.per_day, 100, 100_000);
    a.trigger_keywords = ai::split_list(&get_text(d.triggers));
    a.ignore_chats = get_text(d.ignore).lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    a.handoff_keywords = ai::split_list(&get_text(d.handoff));
    if a.mode != Mode::Off && !a.reply_private && !a.reply_group_mention {
        return Err((P_WHEN, "Hãy chọn ít nhất một loại tin để trả lời (cá nhân hoặc nhóm).".into()));
    }

    a.project_ids = checked_projects(d.project, &d.project_ids);
    a.project_id = a.project_ids.first().cloned().unwrap_or_default();
    a.persona = get_text(d.persona).trim().to_string();
    a.knowledge = get_text(d.knowledge).trim().to_string();
    a.send_images = checked(d.img_on);
    a.images_per_turn = num(d.img_turn, 3, 5);
    a.images_per_day = num(d.img_day, 20, 500);
    a.address_style = get_text(d.address).trim().to_string();
    a.max_chars = num(d.max_chars, 500, 5000).max(50);
    a.context_messages = num(d.context, 10, 100);
    a.away_message = get_text(d.away).trim().to_string();
    a.signature = get_text(d.signature).trim().to_string();
    if a.mode != Mode::Off && a.persona.is_empty() {
        return Err((P_CONTENT, "Hãy viết vai trò & hướng dẫn cho AI trước khi bật.".into()));
    }
    a.seller_info = get_text(d.seller).trim().to_string();
    a.examples = get_text(d.examples).trim().to_string();

    a.nurture_goal = get_text(d.n_goal).trim().to_string();
    a.nurture_script = get_text(d.n_script).replace("\r\n", "\n").trim().to_string();
    a.nurture_share_info = checked(d.n_share);
    a.classify_tags = checked(d.n_tags);
    a.nurture_images = if checked(d.n_img_on) { num(d.n_img, 2, 5).clamp(1, 5) } else { 0 };
    a.nurture_from = get_text(d.n_from).trim().to_string();
    a.nurture_to = get_text(d.n_to).trim().to_string();
    if !ai::valid_hhmm(&a.nurture_from) || !ai::valid_hhmm(&a.nurture_to) {
        return Err((P_NURTURE, "Khung giờ chăm khách phải có dạng HH:MM, ví dụ 08:30 và 20:00.".into()));
    }
    a.nurture_max_per_day = num(d.n_per_day, 15, 200);
    a.nurture_gap_days = num(d.n_gap, 5, 365).max(1);
    let mut follow = vec![];
    for part in ai::split_list(&get_text(d.n_follow)) {
        match part.parse::<u32>() {
            Ok(v) if (1..=90).contains(&v) => follow.push(v),
            _ => return Err((P_NURTURE, "Mốc nhắn lại là các số ngày từ 1 đến 90, cách nhau bởi dấu phẩy (ví dụ 3, 7).".into())),
        }
    }
    if follow.len() > 5 {
        return Err((P_NURTURE, "Tối đa 5 lần nhắn lại khi khách chưa trả lời.".into()));
    }
    a.nurture_followups = follow;
    cfg.accounts.insert(d.account_id.clone(), a);
    Ok(cfg)
}

/// Nội dung mọi ô nhập / ô tích hiện tại, gộp thành một chuỗi để so sánh.
unsafe fn snapshot(d: &Dlg) -> String {
    let mut out = String::new();
    for (h, _) in &d.ctls {
        let mut cls = [0u16; 32];
        let n = GetClassNameW(*h, cls.as_mut_ptr(), 32).max(0) as usize;
        match String::from_utf16_lossy(&cls[..n]).to_ascii_lowercase().as_str() {
            "button" => out.push(if checked(*h) { '1' } else { '0' }),
            "edit" | "combobox" => out.push_str(&get_text(*h)),
            _ => {}
        }
        out.push('\u{1}');
    }
    out + &checked_projects(d.project, &d.project_ids).join(",")
}

/// Rời trang (nút Quay lại, Esc, bấm chỗ khác trong app): còn thay đổi chưa lưu thì hỏi, không lặng lẽ bỏ mất.
unsafe fn ask_close(hwnd: HWND) {
    let dirty = DLG.with(|d| d.try_borrow().ok().and_then(|d| d.as_ref().map(|d| snapshot(d) != d.opened))).unwrap_or(false);
    if dirty {
        let t = w("Bạn có thay đổi chưa lưu ở Trợ lý AI.\n\nLưu lại trước khi rời trang?");
        let c = w("Trợ lý AI");
        match MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), MB_YESNOCANCEL | MB_ICONQUESTION) {
            IDYES => {
                do_save(hwnd);
                // có ô nhập sai thì chưa lưu được: ở lại trang để sửa
                if DLG.with(|d| d.borrow().as_ref().map(|d| d.done).unwrap_or(true)) {
                    crate::page::touch();
                } else {
                    crate::page::stay();
                }
                return;
            }
            IDNO => crate::page::touch(),
            _ => {
                crate::page::stay();
                return;
            }
        }
    }
    DLG.with(|d| {
        if let Some(d) = d.borrow_mut().as_mut() {
            d.done = true;
        }
    });
}

/// Báo ô nhập sai và mở đúng trang có ô đó.
unsafe fn show_error(hwnd: HWND, page: usize, msg: &str) {
    DLG.with(|d| {
        if let Some(d) = d.borrow_mut().as_mut() {
            show_page(d, page);
        }
    });
    InvalidateRect(hwnd, null(), 1);
    let t = w(msg);
    let c = w("Trợ lý AI");
    MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONWARNING);
}

unsafe fn do_save(hwnd: HWND) {
    let res = DLG.with(|d| d.borrow().as_ref().map(|d| collect(d)));
    match res {
        Some(Ok(new)) => {
            // chỉ ghi phần kết nối và tài khoản này lên bản mới nhất trên đĩa: trong lúc trang đang mở, tài khoản khác có
            // thể đã được đổi (sao chép cấu hình, nút "Tắt AI")
            let (id, name) = DLG.with(|d| d.borrow().as_ref().map(|d| (d.account_id.clone(), d.account_name.clone()))).unwrap_or_default();
            let mut cfg = AiConfig::load();
            cfg.connection = new.connection.clone();
            let mut acc = new.account(&id);
            if crate::power::account_off(&id) {
                if acc.mode == Mode::Off {
                    acc.mode = cfg.mode_of(&id); // vẫn tắt ở trang "Bật / tắt AI": giữ chế độ cũ để bật lại như trước
                } else {
                    crate::power::set_account(&id, true); // vừa chọn lại chế độ chạy ở đây = bật
                    log(&format!("Bật lại AI của {name}"));
                }
            }
            cfg.accounts.insert(id.clone(), acc);
            cfg.save();
            log("Đã lưu cấu hình trợ lý AI");
            // tài khoản đang dừng vì vừa đăng nhập lại: hỏi có cho chạy lại luôn không (chọn Không thì vẫn lưu, vẫn dừng)
            if cfg.mode_of(&id) != Mode::Off && !crate::power::account_off(&id) {
                crate::hold::confirm(hwnd, &id, &name);
            }
            DLG.with(|d| {
                if let Some(d) = d.borrow_mut().as_mut() {
                    d.cfg = cfg;
                    d.saved = true;
                    d.done = true;
                }
            });
        }
        Some(Err((page, msg))) => show_error(hwnd, page, &msg),
        None => {}
    }
}

unsafe extern "system" fn dlg_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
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
                            rc(s(sc, LX), s(sc, 14), cr.right - s(sc, 24), s(sc, 44)),
                            &d.heading,
                            d.font_b,
                            0x111827,
                            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                        );
                        let tabs = tabs_for(d.page);
                        for (i, r) in d.tab_rects.iter().enumerate() {
                            let active = tabs[i].0 == d.page;
                            cv.text(
                                *r,
                                tabs[i].1,
                                d.font,
                                if active { 0x4F46E5 } else { 0x6B7280 },
                                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                            );
                            if active {
                                cv.fill_rect(rc(r.left, r.bottom - s(sc, 3), r.right, r.bottom), 0x4F46E5);
                            }
                        }
                        let ly = d.tab_rects.first().map(|r| r.bottom).unwrap_or(0);
                        cv.fill_rect(rc(0, ly, cr.right, ly + 1), 0xE6E8EB);
                        let by = cr.bottom - s(sc, 64);
                        cv.fill_rect(rc(0, by, cr.right, by + 1), 0xE6E8EB);
                    }
                }
            });
            cv.finish();
            EndPaint(hwnd, &ps);
            0
        }
        WM_LBUTTONUP => {
            let x = (lp & 0xFFFF) as i16 as i32;
            let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
            let mut changed = false;
            DLG.with(|d| {
                if let Some(d) = d.borrow_mut().as_mut() {
                    if let Some(i) = d.tab_rects.iter().position(|r| contains(r, x, y)) {
                        let to = tabs_for(d.page)[i].0;
                        if to != d.page {
                            show_page(d, to);
                            changed = true;
                        }
                    }
                }
            });
            if changed {
                InvalidateRect(hwnd, null(), 1);
            }
            0
        }
        WM_SETCURSOR => {
            let mut pt: POINT = std::mem::zeroed();
            GetCursorPos(&mut pt);
            ScreenToClient(hwnd, &mut pt);
            let over = DLG.with(|d| {
                d.borrow().as_ref().map(|d| d.tab_rects.iter().any(|r| contains(r, pt.x, pt.y))).unwrap_or(false)
            });
            if over && (lp & 0xFFFF) as u32 == HTCLIENT {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                return 1;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_CTLCOLORSTATIC => {
            let ctl = lp as HWND;
            let gray = DLG.with(|d| d.try_borrow().ok().and_then(|d| d.as_ref().map(|d| d.notes.contains(&ctl))).unwrap_or(false));
            SetBkColor(wp as HDC, cref(0xFFFFFF));
            SetTextColor(wp as HDC, cref(if gray { 0x6B7280 } else { 0x1F2937 }));
            GetStockObject(WHITE_BRUSH) as LRESULT
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            if ((wp >> 16) & 0xFFFF) as u32 == CBN_SELCHANGE {
                DLG.with(|d| {
                    if let Some(d) = d.try_borrow().ok().as_ref().and_then(|d| d.as_ref()) {
                        if d.schedule == lp as HWND {
                            sync_hours(d);
                        }
                    }
                });
                return 0;
            }
            match id {
                ID_SAVE => do_save(hwnd),
                ID_COPY => {
                    let got = DLG.with(|d| d.borrow().as_ref().map(|d| (collect(d), d.account_id.clone(), d.account_name.clone())));
                    match got {
                        Some((Ok(cfg), acc, name)) => copy::open(hwnd, &acc, &name, cfg.account(&acc)),
                        Some((Err((page, msg)), ..)) => show_error(hwnd, page, &msg),
                        None => {}
                    }
                }
                ID_CANCEL => DLG.with(|d| {
                    if let Some(d) = d.borrow_mut().as_mut() {
                        d.done = true;
                    }
                }),
                ID_TEST => DLG.with(|d| {
                    if let Some(d) = d.borrow().as_ref() {
                        test_connection(d);
                    }
                }),
                ID_PROJECTS => {
                    // mở Database dự án, xong thì nạp lại ô chọn và chọn dự án vừa xem
                    // giữ nguyên các dự án đang tích (dự án vừa tạo / xóa sẽ hiện / mất khỏi danh sách)
                    let cur = DLG.with(|d| {
                        d.try_borrow().ok().and_then(|d| d.as_ref().map(|d| checked_projects(d.project, &d.project_ids)))
                    })
                    .unwrap_or_default();
                    crate::project_dialog::open(hwnd, cur.first().cloned());
                    DLG.with(|d| {
                        if let Some(d) = d.borrow_mut().as_mut() {
                            fill_projects(d.project, &mut d.project_ids, &cur);
                        }
                    });
                }
                ID_IMAGES => pick_image_store(hwnd),
                ID_BROADCAST => {
                    let acc = DLG.with(|d| d.try_borrow().ok().and_then(|d| d.as_ref().map(|d| d.account_id.clone())));
                    if let Some(acc) = acc {
                        let name = crate::config::Config::load().accounts.into_iter().find(|x| x.id == acc).map(|x| x.name).unwrap_or_default();
                        crate::broadcast_dialog::open(hwnd, &acc, &name);
                    }
                }
                ID_CONTACTS => {
                    // danh sách số điện thoại (kết bạn & nhắn tin đầu tiên)
                    let accounts: Vec<(String, String)> =
                        crate::config::Config::load().accounts.into_iter().map(|x| (x.id, x.name)).collect();
                    let sel = DLG.with(|d| d.try_borrow().ok().and_then(|d| d.as_ref().map(|d| d.account_id.clone())));
                    crate::store_dialog::open(hwnd, accounts, sel);
                }
                ID_PROMPT => {
                    // prompt hệ thống dùng chung, sửa bằng Notepad
                    let p = crate::bot::ensure_prompt_file();
                    let op = w("open");
                    let exe = w("notepad.exe");
                    let arg = w(&format!("\"{}\"", p.display()));
                    windows_sys::Win32::UI::Shell::ShellExecuteW(
                        hwnd,
                        op.as_ptr(),
                        exe.as_ptr(),
                        arg.as_ptr(),
                        null(),
                        SW_SHOWNORMAL,
                    );
                }
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            ask_close(hwnd);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Mở hộp thoại cho tài khoản `account_id`. Trả về Some(cấu hình mới) nếu người dùng bấm Lưu.
/// Mở sẵn trang `page` (`P_BASIC` = "Cơ bản", `P_NURTURE` = "Chăm khách chủ động").
pub fn open_page(owner: HWND, account_id: &str, account_name: &str, page: usize) -> Option<AiConfig> {
    unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = w("MinhlandChatAiDialog");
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
        let title = w("Trợ lý AI");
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
        let cfg = AiConfig::load();
        let c = cfg.connection.clone();
        let mut a = cfg.account(account_id);
        if crate::power::account_off(account_id) {
            a.mode = Mode::Off; // đang tắt ở trang "Bật / tắt AI"
        }
        let mut b = Builder { dlg, hinst, font, sc, page: 0, ctls: vec![], notes: vec![] };

        // ---------- Cơ bản: những mục hay phải đổi ----------
        b.page = P_BASIC;
        b.label("AI trả lời khách", LX, 104, LW);
        let mode_labels: Vec<&str> = Mode::ALL.iter().map(|m| m.label()).collect();
        let mode_idx = Mode::ALL.iter().position(|m| *m == a.mode).unwrap_or(0);
        let mode = b.combo(&mode_labels, Some(mode_idx), "", false, FX, 104, FW);
        b.note("Mới dùng thì nên bắt đầu bằng \"Chỉ gợi ý\".", FX, 136, FW, 22);
        b.label("Dự án đang bán", LX, 170, LW);
        b.note("AI lấy giá, chính sách và ảnh từ các dự án được tích", LX, 198, LW - 20, 40);
        let project = b.checklist(FX, 170, 300, 92);
        let mut project_ids = vec![];
        fill_projects(project, &mut project_ids, &a.project_ids);
        b.button("Quản lý…", FX + 310, 170, 120, ID_PROJECTS);
        b.button("Kho ảnh…", FX + 310, 208, 120, ID_IMAGES);
        b.label("Cách xưng hô", LX, 280, LW);
        let addr_idx = ADDRESS.iter().position(|x| *x == a.address_style);
        let address = b.combo(&ADDRESS, addr_idx, &a.address_style, true, FX, 280, 260);
        b.label("Giờ hoạt động", LX, 322, LW);
        let sch_labels: Vec<&str> = Schedule::ALL.iter().map(|x| x.label()).collect();
        let sch_idx = Schedule::ALL.iter().position(|x| *x == a.schedule).unwrap_or(0);
        let schedule = b.combo(&sch_labels, Some(sch_idx), "", false, FX, 322, 260);
        b.label("Giờ làm việc", LX, 360, LW);
        let from = b.edit(&a.hours_from, FX, 360, 70);
        b.label("đến", FX + 80, 360, 36);
        let to = b.edit(&a.hours_to, FX + 120, 360, 70);
        let mut days = vec![];
        for (i, dname) in DAYS.iter().enumerate() {
            days.push(b.check(dname, a.days[i], FX + i as i32 * 60, 394, 56));
        }
        b.label("Giới thiệu về bạn — AI dùng khi khách hỏi về người bán", LX, 434, CW - LX * 2);
        let seller = b.edit_multi(&a.seller_info, LX, 462, CW - LX * 2, 84);
        b.note("Ví dụ: Nam, 32 tuổi, làm môi giới từ 2018, chuyên The Global City, hỗ trợ khách vay ngân hàng.", LX, 550, CW - LX * 2, 22);
        b.label("Chuyển cho người thật khi có", LX, 586, LW);
        let handoff = b.edit(&a.handoff_keywords.join(", "), FX, 586, FW);
        b.note("Gặp các từ này AI dừng và báo bạn. Cách nhau bằng dấu phẩy.", FX, 618, FW + 6, 22);

        // ---------- Nâng cao: Kết nối AI (dùng chung) ----------
        b.page = P_CONN;
        b.label("Địa chỉ Ollama", LX, 104, LW);
        let url = b.edit(&c.ollama_url, FX, 104, FW);
        b.label("Mô hình (model)", LX, 144, LW);
        let model = b.combo(&MODEL_HINTS, None, &c.model, true, FX, 144, 300);
        b.label("Mức suy nghĩ (off = tắt)", LX, 184, LW);
        let think_idx = THINK.iter().position(|t| *t == c.think).unwrap_or(0);
        let think = b.combo(&THINK, Some(think_idx), "", false, FX, 184, 220);
        b.label("Độ sáng tạo (0 – 1)", LX, 224, LW);
        let temp = b.edit(&format!("{}", c.temperature), FX, 224, 80);
        b.label("Top-P", FX + 100, 224, 60);
        let top_p = b.edit(&format!("{}", c.top_p), FX + 160, 224, 70);
        b.label("Phạt lặp từ", FX + 248, 224, 100);
        let repeat = b.edit(&format!("{}", c.repeat_penalty), FX + 350, 224, 70);
        b.label("Độ dài trả lời tối đa (token)", LX, 264, LW);
        let max_tokens = b.edit(&c.max_tokens.to_string(), FX, 264, 80);
        b.note("Gợi ý: sáng tạo 0.6–0.8, Top-P 0.9, phạt lặp 1.1.", FX + 100, 270, FW - 100, 22);
        b.label("Chờ AI tối đa (giây)", LX, 304, LW);
        let timeout = b.edit(&c.timeout_secs.to_string(), FX, 304, 80);
        b.label("Nơi chạy AI soạn tin", LX, 344, LW);
        let provider = b.combo(&PROVIDERS, Some(if c.provider == ai::PROVIDER_OPENROUTER { 1 } else { 0 }), "", false, FX, 344, 260);
        b.label("API key OpenRouter", LX, 384, LW);
        let or_key = b.mk("EDIT", "", WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32, 0, FX, 384, FW, 28, 0);
        let cue = w(if c.openrouter_key.is_empty() { "sk-or-… (tạo ở openrouter.ai → Keys)" } else { "đã lưu key — để trống nếu không đổi" });
        SendMessageW(or_key, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
        b.label("Model OpenRouter", LX, 424, LW);
        let or_model = b.combo(&OR_HINTS, None, &c.openrouter_model, true, FX, 424, FW);
        let or_fallback = b.check("OpenRouter lỗi (mất mạng, hết tiền…) thì tạm dùng Ollama", c.cloud_fallback, FX, 462, FW);
        b.button("Kiểm tra kết nối", FX, 500, 170, ID_TEST);
        let status = b.note("Bấm \"Kiểm tra kết nối\" để lấy danh sách mô hình (Ollama hoặc OpenRouter theo lựa chọn ở trên).", FX, 540, FW, 56);
        b.note(
            "Phần kết nối dùng chung cho mọi tài khoản. Chọn Ollama: nội dung hội thoại chỉ gửi tới Ollama (mặc định chính máy này). \
             Chọn OpenRouter: tin của khách, hồ sơ khách và dữ liệu dự án được gửi qua Internet tới OpenRouter và nhà cung cấp model; \
             tính tiền theo lượng dùng. Database dự án (tìm đoạn tài liệu) luôn chạy bằng Ollama trên máy.",
            LX,
            604,
            CW - LX * 2,
            76,
        );

        // ---------- Nâng cao: Khi nào trả lời ----------
        b.page = P_WHEN;
        b.label("Loại tin AI trả lời", LX, 104, LW);
        let private_ = b.check("Tin nhắn cá nhân (1-1)", a.reply_private, FX, 104, FW);
        let group = b.check("Tin trong nhóm khi được @nhắc tên", a.reply_group_mention, FX, 132, FW);
        b.label("Chờ trước khi trả lời (giây)", LX, 176, LW);
        let delay = b.edit(&a.delay_secs.to_string(), FX, 176, 80);
        b.note("Nếu bạn tự trả lời trước, AI sẽ bỏ qua.", FX + 92, 182, FW - 92, 22);
        b.label("Tối đa mỗi hội thoại / giờ", LX, 220, LW);
        let per_chat = b.edit(&a.max_per_chat_hour.to_string(), FX, 220, 80);
        b.label("Tối đa mỗi ngày", FX + 100, 220, 130);
        let per_day = b.edit(&a.max_per_day.to_string(), FX + 236, 220, 80);
        b.label("Chỉ trả lời khi có từ khóa", LX, 264, LW);
        let triggers = b.edit(&a.trigger_keywords.join(", "), FX, 264, FW);
        b.note("Cách nhau bằng dấu phẩy. Để trống = trả lời mọi tin.", FX, 296, FW, 22);
        b.label("Hội thoại tắt AI", LX, 332, LW);
        let ignore = b.edit_multi(&a.ignore_chats.join("\n"), FX, 332, FW, 180);
        b.note("Mỗi dòng một tên. Hoặc bấm nút \"Tắt AI\" trên thanh trên khi đang mở hội thoại.", FX, 516, FW, 40);
        b.note(
            "⚠ Gửi tin tự động hàng loạt có thể khiến Zalo hạn chế tài khoản. Nên đặt giới hạn thấp.",
            LX,
            584,
            CW - LX * 2,
            44,
        );

        // ---------- Nâng cao: Nội dung trả lời ----------
        b.page = P_CONTENT;
        b.label("Vai trò của AI ở tài khoản này", LX, 100, CW - LX * 2);
        let persona = b.edit_multi(&a.persona, LX, 128, CW - LX * 2, 130);
        b.label("Thông tin thêm / câu hỏi thường gặp (ngoài tài liệu trong Database dự án)", LX, 268, CW - LX * 2);
        let knowledge = b.edit_multi(&a.knowledge, LX, 296, CW - LX * 2, 90);
        b.label("Ảnh từ Kho ảnh dự án", LX, 402, LW);
        let img_on = b.check("Cho AI gửi ảnh, tối đa", a.send_images, FX, 402, 190);
        let img_turn = b.edit(&a.images_per_turn.to_string(), FX + 194, 402, 44);
        b.label("ảnh/lượt,", FX + 244, 402, 72);
        let img_day = b.edit(&a.images_per_day.to_string(), FX + 318, 402, 50);
        b.label("ảnh/ngày", FX + 372, 402, 60);
        b.label("Độ dài tối đa (ký tự)", LX, 442, LW);
        let max_chars = b.edit(&a.max_chars.to_string(), FX, 442, 80);
        b.label("Số tin AI đọc lại", FX + 100, 442, 160);
        let context = b.edit(&a.context_messages.to_string(), FX + 266, 442, 80);
        b.label("Tin nhắn ngoài giờ", LX, 482, LW);
        let away = b.edit_multi(&a.away_message, FX, 482, FW, 54);
        b.note("Để trống = AI tự soạn như bình thường.", FX, 540, FW, 22);
        b.label("Chữ ký cuối tin", LX, 574, LW);
        let signature = b.edit(&a.signature, FX, 574, FW);
        b.button("Sửa prompt hệ thống…", LX, 620, 200, ID_PROMPT);
        b.note("Quy tắc chung cho mọi tài khoản. Chỉ sửa khi bạn hiểu rõ.", LX + 212, 626, FW, 22);

        // ---------- Nâng cao: Giọng nhắn ----------
        b.page = P_STYLE;
        b.label("Hội thoại mẫu — AI học nhịp nhắn và cách phản xạ (dòng \"Khách: …\" / \"Em: …\")", LX, 100, CW - LX * 2);
        let examples = b.edit_multi(&a.examples, LX, 128, CW - LX * 2, 460);
        b.note(
            "Viết 3–8 tình huống đúng giọng bạn muốn. AI bắt chước cách nói, không chép nguyên văn. \
             Đừng ghi giá hay dữ kiện dự án ở đây (để ở Database dự án).",
            LX,
            596,
            CW - LX * 2,
            40,
        );

        // ---------- trang "Chăm khách chủ động" ----------
        b.page = P_NURTURE;
        b.note(
            "AI chủ động nhắn khách đang chăm (nút \"♡ Chăm khách\") theo kịch bản: thông tin + ảnh trước, rồi hỏi.",
            LX,
            100,
            CW - LX * 2 - 270,
            40,
        );
        b.button("✉ Gửi tin cho khách đã kết bạn…", CW - LX - 260, 100, 260, ID_BROADCAST);
        b.label("Mục tiêu khi chủ động nhắn", LX, 144, CW - LX * 2);
        let n_goal = b.edit_multi(&a.nurture_goal, LX, 168, CW - LX * 2, 48);
        b.label("Kịch bản nhắn theo lượt — mỗi dòng là chủ đề của một lượt (lượt 1 = dòng 1, lượt 2 = dòng 2…)", LX, 222, CW - LX * 2);
        let n_script = b.edit_multi(&a.nurture_script, LX, 248, CW - LX * 2, 96);
        b.note(
            "Hết dòng thì AI tự chọn chủ đề mới. Ảnh, thông tin lấy từ dự án đã tích ở trang \"Cơ bản\".",
            LX,
            348,
            CW - LX * 2,
            22,
        );
        b.label("Gửi kèm mỗi lượt", LX, 376, LW);
        let n_share = b.check("Thông tin dự án (giá, chính sách, tiến độ…)", a.nurture_share_info, FX, 376, FW);
        let n_img_on = b.check("Ảnh từ Kho ảnh, tối đa", a.nurture_images > 0, FX, 404, 190);
        let n_img = b.edit(&a.nurture_images.max(1).min(5).to_string(), FX + 194, 404, 44);
        b.label("ảnh / lượt (1–5)", FX + 246, 404, 150);
        b.label("Khung giờ được nhắn", LX, 442, LW);
        let n_from = b.edit(&a.nurture_from, FX, 442, 70);
        b.label("đến", FX + 80, 442, 36);
        let n_to = b.edit(&a.nurture_to, FX + 120, 442, 70);
        b.note("Mọi ngày trong tuần.", FX + 200, 448, 200, 22);
        b.label("Tối đa lượt chủ động / ngày", LX, 478, LW);
        let n_per_day = b.edit(&a.nurture_max_per_day.to_string(), FX, 478, 80);
        b.note("Mỗi lượt cách nhau 3–8 phút.", FX + 92, 484, FW - 92, 22);
        b.label("Khách chưa trả lời: nhắn lại sau", LX, 514, LW);
        let follow_txt = a.nurture_followups.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(", ");
        let n_follow = b.edit(&follow_txt, FX, 514, 120);
        b.note("ngày (ví dụ \"3, 7\"); hết lượt thì tự dừng.", FX + 130, 520, FW - 130, 22);
        b.label("Trò chuyện xong, hỏi thăm lại sau", LX, 550, LW);
        let n_gap = b.edit(&a.nurture_gap_days.to_string(), FX, 550, 80);
        b.note("ngày", FX + 92, 556, 50, 22);
        let n_tags = b.check("Tự gắn thẻ phân loại khách trên Zalo", a.classify_tags, FX + 150, 550, FW - 150);
        let list = crate::nurture::list(account_id);
        b.label(&format!("Khách đang chăm ({})", list.iter().filter(|c| c.active()).count()), LX, 588, LW);
        let list_txt = if list.is_empty() {
            "(chưa có — mở hội thoại với khách rồi bấm \"♡ Chăm khách\")".to_string()
        } else {
            list.iter().map(|c| format!("• {} — {}", c.name, crate::nurture::describe(c, &a))).collect::<Vec<_>>().join("\n")
        };
        let n_list = b.edit_multi(&list_txt, FX, 586, FW - 170, 50);
        SendMessageW(n_list, EM_SETREADONLY, 1, 0);
        let phones = crate::contacts::Store::load().contacts.len();
        b.button(&format!("Danh sách SĐT ({phones})…"), FX + FW - 160, 586, 160, ID_CONTACTS);
        b.note(
            "⚠ Chỉ nhắn khách đã từng trao đổi với bạn và đồng ý nhận tư vấn. Nhắn chủ động hàng loạt \
             có thể khiến Zalo hạn chế tài khoản; giữ số lượt / ngày thấp.",
            LX,
            644,
            CW - LX * 2,
            40,
        );

        // ---------- nút chung ----------
        b.page = 99;
        let bw = 110;
        b.button("Hủy", CW - LX - bw * 2 - 10, CH - 48, bw, ID_CANCEL);
        b.button("Lưu", CW - LX - bw, CH - 48, bw, ID_SAVE);
        b.button("Sao chép sang tài khoản khác…", LX, CH - 48, 240, ID_COPY);

        let Builder { ctls, notes, .. } = b;
        DLG.with(|dd| {
            *dd.borrow_mut() = Some(Dlg {
                sc,
                page: 0,
                done: false,
                saved: false,
                heading: format!("Trợ lý AI — {account_name}"),
                font,
                font_b,
                ctls,
                notes,
                tab_rects: vec![], // show_page tính
                dlg,
                account_id: account_id.to_string(),
                account_name: account_name.to_string(),
                cfg,
                opened: String::new(),
                url,
                model,
                think,
                temp,
                top_p,
                repeat,
                max_tokens,
                timeout,
                status,
                provider,
                or_key,
                or_model,
                or_fallback,
                mode,
                private_,
                group,
                schedule,
                from,
                to,
                days,
                delay,
                per_chat,
                per_day,
                triggers,
                ignore,
                handoff,
                persona,
                knowledge,
                project,
                project_ids,
                img_on,
                img_turn,
                img_day,
                address,
                max_chars,
                context,
                away,
                signature,
                seller,
                examples,
                n_goal,
                n_script,
                n_share,
                n_tags,
                n_img_on,
                n_img,
                n_from,
                n_to,
                n_per_day,
                n_gap,
                n_follow,
            })
        });
        DLG.with(|d| {
            if let Some(d) = d.borrow_mut().as_mut() {
                show_page(d, page.min(P_BASIC));
                d.opened = snapshot(d);
            }
        });

        crate::page::attach(dlg, owner);

        let mut msg: MSG = std::mem::zeroed();
        loop {
            let done = DLG.with(|d| d.borrow().as_ref().map(|d| d.done).unwrap_or(true));
            if done {
                break;
            }
            if GetMessageW(&mut msg, null_mut(), 0, 0) <= 0 {
                PostQuitMessage(0);
                break;
            }
            if msg.message == WM_KEYDOWN && msg.wParam == VK_ESCAPE as usize {
                ask_close(dlg);
                continue;
            }
            if IsDialogMessageW(dlg, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        crate::page::detach(dlg, owner);
        DestroyWindow(dlg);
        DLG.with(|d| d.borrow_mut().take()).and_then(|d| {
            DeleteObject(d.font as _);
            DeleteObject(d.font_b as _);
            if d.saved {
                Some(d.cfg)
            } else {
                None
            }
        })
    }
}

#[cfg(test)]
mod tests {
    /// Trợ lý AI → "Database dự án…" → đóng → Hủy (không lưu gì).
    /// `cargo test live_ai_dialog_projects -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_ai_dialog_projects() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_CLOSE, WM_COMMAND};
        crate::gfx::gdiplus_init();
        std::thread::spawn(|| unsafe {
            let sleep = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
            let find = |c: &str| {
                let w = crate::util::w(c);
                FindWindowW(w.as_ptr(), std::ptr::null())
            };
            sleep(1500);
            let ai = find("MinhlandChatAiDialog");
            println!("trợ lý AI: {ai:?}");
            // MLC_HOLD=<giây>: giữ cửa sổ mở để xem / chụp màn hình trước khi bấm Hủy
            let hold: u64 = std::env::var("MLC_HOLD").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
            // MLC_IMG=1: bấm "Kho ảnh…", chọn dự án đầu trong menu, giữ kho ảnh mở 15 giây
            if std::env::var("MLC_IMG").is_ok() {
                use windows_sys::Win32::UI::Input::KeyboardAndMouse::{keybd_event, VK_DOWN, VK_RETURN};
                sleep(6000); // chờ chụp trang "Nội dung trả lời"
                windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(ai);
                PostMessageW(ai, WM_COMMAND, super::ID_IMAGES as usize, 0);
                sleep(5000); // chờ chụp menu
                for k in [VK_DOWN, VK_RETURN] {
                    keybd_event(k as u8, 0, 0, 0);
                    keybd_event(k as u8, 0, 2, 0);
                    sleep(300);
                }
                sleep(3000);
                let im = find("MinhlandChatImageDialog");
                println!("kho ảnh: {im:?}");
                sleep(12000);
                PostMessageW(im, WM_CLOSE, 0, 0);
                sleep(1500);
                PostMessageW(ai, WM_COMMAND, super::ID_CANCEL as usize, 0);
                return;
            }
            if hold > 0 {
                sleep(hold * 1000);
                PostMessageW(ai, WM_COMMAND, super::ID_CANCEL as usize, 0);
                return;
            }
            PostMessageW(ai, WM_COMMAND, super::ID_PROJECTS as usize, 0);
            sleep(2000);
            let pd = find("MinhlandChatProjectDialog");
            println!("database dự án: {pd:?}");
            PostMessageW(pd, WM_CLOSE, 0, 0);
            sleep(1500);
            println!("đã đóng database dự án, bấm Hủy");
            PostMessageW(ai, WM_COMMAND, super::ID_CANCEL as usize, 0);
        });
        let r = super::open_page(std::ptr::null_mut(), "acc1a211fde9d5", "Đặng Nam", 1);
        println!("đóng bình thường, lưu: {}", r.is_some());
    }
}

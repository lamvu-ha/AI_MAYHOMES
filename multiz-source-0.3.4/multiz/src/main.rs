#![windows_subsystem = "windows"]
//! Minhland Chat — quản lý nhiều tài khoản Zalo Web trong một cửa sổ.
//! Dựa trên MultiZ của Sudo Software — https://sudo.vn (giấy phép MIT).

mod actions;
mod ai;
mod ai_dialog;
mod avatar;
mod bot;
mod broadcast;
mod budget;
mod broadcast_dialog;
mod classify;
mod campaign;
mod campaign_dialog;
mod cdp;
mod chunk_viewer;
mod config;
mod contacts;
mod database_du_an;
mod dialog;
mod doc_editor;
mod project_dialog;
mod store_dialog;
mod split_dialog;
mod stall;
mod embed;
mod gfx;
mod http;
mod https;
mod image_dialog;
mod image_pick;
mod images;
mod memory;
mod nurture;
mod oa;
mod oa_dialog;
mod page;
mod power;
mod playbook;
mod report;
mod report_dialog;
mod followup;
mod handoff;
mod hold;
mod login;
mod session;
mod tooltip;
mod tray;
mod ui;
mod update;
mod util;
mod watcher;
mod wa;
mod xlsx;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use config::{Account, Config, COLORS};
use gfx::*;
use session::{Session, State};
use util::{initials, log, w};

use actions::*;
use embed::*;
use tooltip::*;
use ui::*;

pub const APP_NAME: &str = "Minhland Chat";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEVELOPER: &str = "Sudo Software";
pub const DEVELOPER_URL: &str = "https://sudo.vn";

const MAIN_CLASS: &str = "MinhlandChatMain";
const PANE_CLASS: &str = "MinhlandChatPane";
const TIMER_TICK: usize = 1;
const WM_MOUSELEAVE_X: u32 = 0x02A3;
const HSHELL_FLASH_X: usize = 0x8006;
const NOTIFY_COOLDOWN: Duration = Duration::from_secs(8);
/// thông điệp nội bộ: trao quyền bàn phím cho cửa sổ Zalo đang chọn
const WM_APP_FOCUS: u32 = 0x8000 + 20;
/// `MinhlandChat.exe --quit` gửi tới bản đang chạy: đóng êm mọi tài khoản rồi thoát, không hỏi (dùng khi cài bản mới).
const WM_APP_QUIT: u32 = 0x8000 + 22;
/// luồng nền đọc xong hội thoại đang mở cho nút "Tắt AI" / "Chăm khách" (xem actions::open_chat_read)
const WM_APP_OPEN_READ: u32 = 0x8000 + 23;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Act {
    Start,
    Stop,
    Restart,
    Reattach,
    Settings,
    Download,
    PickExe,
    AddAcc,
    Ai,
    /// bật / tắt AI cho hội thoại đang mở
    AiChat,
    /// bật / tắt chăm khách cho hội thoại đang mở
    Nurture,
    /// cho AI chạy lại ở tài khoản WhatsApp vừa đăng nhập lại (hold.rs)
    Release,
    /// trang "Bật / tắt AI" chung cho mọi tài khoản (power.rs)
    Power,
    /// kho dữ liệu khách hàng
    Store,
    /// Database dự án (tài liệu cho AI)
    Projects,
    Developer,
    /// thay bản mới ngay
    Update,
    Toggle,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    None,
    Account(usize),
    Btn(Act),
}

struct Pending {
    count: u32,
    title: String,
    text: String,
}

struct App {
    hwnd: HWND,
    pane: HWND,
    cfg: Config,
    sessions: HashMap<String, Session>,
    failed: HashMap<String, String>,
    zalo: Option<PathBuf>,
    dpi: u32,
    fonts: Fonts,
    hits: Vec<(RECT, Hit)>,
    pane_hits: Vec<(RECT, Hit)>,
    hover: Hit,
    pane_hover: Hit,
    queue: VecDeque<String>,
    last_auto: Instant,
    sig: String,
    // tin mới / thông báo
    has_new: HashSet<String>,
    last_notify: HashMap<String, Instant>,
    pending: HashMap<String, Pending>,
    flash_pending: HashMap<String, Instant>,
    last_notified_id: Option<String>,
    hidden_to_tray: bool,
    avatars: HashMap<String, Image>,
    /// cấu hình trợ lý AI (ai.json)
    ai: ai::AiConfig,
    ai_mtime: Option<std::time::SystemTime>,
    /// số liên hệ trong kho dữ liệu (hiện trên nút)
    contacts_count: usize,
    // danh sách tài khoản
    scroll: usize,
    list_rect: RECT,
    tip: HWND,
    /// tài khoản đã đóng vì Windows sắp tắt máy (mở lại nếu lệnh tắt bị hủy)
    suspended: Vec<String>,
    /// màn hình vừa thay đổi: tới lúc này thì chỉnh lại tỉ lệ cho mọi cửa sổ Zalo nhúng (xem embed::rescale)
    rescale_at: Option<Instant>,
    /// các tài khoản chờ chỉnh tỉ lệ, mỗi nhịp làm một cái để app không khựng
    rescale_queue: VecDeque<String>,
    /// khung vừa đổi kích thước: các tài khoản đang cất chờ xếp lại theo khung mới, làm dần sau khi thả chuột
    park_queue: VecDeque<String>,
    park_at: Instant,
    /// đang mở trang cấu hình trong khung bên phải: bề rộng trang (xem page.rs)
    page: Option<i32>,
    /// lần kiểm tra định kỳ gần nhất xem trang Zalo có phủ kín cửa sổ không
    last_scale_check: Instant,
    tick_n: u32,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static SHELL_MSG: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static TASKBAR_MSG: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Mượn App an toàn: nếu đang được mượn (gọi lồng), trả về None thay vì panic.
/// Bảo bản đang chạy (cửa sổ `h`) đóng êm rồi thoát, chờ nó tắt hẳn (tối đa 45 giây).
unsafe fn quit_running(h: HWND) {
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    if h.is_null() {
        return;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, &mut pid);
    let p = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
    PostMessageW(h, WM_APP_QUIT, 0, 0);
    if !p.is_null() {
        WaitForSingleObject(p, 45_000);
        CloseHandle(p);
    }
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| match a.try_borrow_mut() {
        Ok(mut g) => g.as_mut().map(f),
        Err(_) => None,
    })
}

fn lo(lp: LPARAM) -> i32 {
    (lp & 0xFFFF) as i16 as i32
}
fn hi(lp: LPARAM) -> i32 {
    ((lp >> 16) & 0xFFFF) as i16 as i32
}

fn short(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        format!("{}…", t.trim_end())
    } else {
        t
    }
}

impl App {
    fn s(&self, v: i32) -> i32 {
        (v as f32 * self.dpi as f32 / 96.0).round() as i32
    }
    fn sc(&self) -> f32 {
        self.dpi as f32 / 96.0
    }
    /// Cột trái đang thu gọn: do bạn chọn, hoặc trang đang mở rộng quá thì tạm thu để nhường chỗ.
    fn collapsed(&self) -> bool {
        self.cfg.sidebar_collapsed || self.page.map(|w| w + self.s(248) > self.client_w()).unwrap_or(false)
    }

    fn client_w(&self) -> i32 {
        unsafe {
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(self.hwnd, &mut r);
            r.right
        }
    }

    /// Mở trang cấu hình trong khung bên phải (rộng `Some(w)` px) / đóng hết trang (None).
    fn set_page(&mut self, page: Option<i32>) {
        let was = (self.page.is_some(), self.sidebar_w());
        self.page = page;
        let sel = self.selected_id();
        if was != (page.is_some(), self.sidebar_w()) {
            self.layout();
        }
        self.place_one(sel.as_deref());
        self.invalidate();
    }

    /// Tài khoản mà cửa sổ Zalo đang hiện trong khung bên phải (None khi khung đang dành cho trang cấu hình).
    fn on_stage(&self) -> Option<String> {
        if self.page.is_some() {
            return None;
        }
        self.selected_id()
    }

    fn sidebar_w(&self) -> i32 {
        if self.collapsed() {
            self.s(72)
        } else {
            self.s(248)
        }
    }

    fn toggle_sidebar(&mut self) {
        self.cfg.sidebar_collapsed = !self.cfg.sidebar_collapsed;
        self.cfg.save();
        self.hover = Hit::None;
        hide_tip(self.tip);
        self.layout();
    }

    /// Chú thích khi rê chuột (thanh thu gọn chỉ có biểu tượng)
    fn tip_for(&self, h: Hit) -> Option<(String, RECT)> {
        let r = self.hits.iter().rev().find(|(_, x)| *x == h).map(|(r, _)| *r)?;
        let collapsed = self.collapsed();
        let t = match h {
            Hit::Account(i) if collapsed => {
                let a = self.cfg.accounts.get(i)?;
                let (st, _, _) = self.status_of(&a.id);
                format!("{} — {}", a.name, st)
            }
            Hit::Btn(Act::AddAcc) if collapsed => "Thêm tài khoản".into(),
            Hit::Btn(Act::Store) if collapsed => format!("Chăm khách chủ động ({} số điện thoại trong danh sách)", self.contacts_count),
            Hit::Btn(Act::Projects) if collapsed => "Database dự án (tài liệu cho AI)".into(),
            Hit::Btn(Act::Power) if collapsed => format!("Bật / tắt AI — {}", self.ai_summary().0),
            Hit::Btn(Act::AiChat) => {
                let id = self.selected_id()?;
                let name = bot::open_conversation(&id)?;
                let off = bot::is_ai_off(&self.ai.account(&id), &name);
                if off {
                    format!("Hội thoại đang mở: {name}\nAI đang TẮT ở hội thoại này. Bấm để bật lại.")
                } else if let Some(reason) = bot::paused_reason(&id, &name) {
                    format!(
                        "Hội thoại đang mở: {name}\nAI đã chuyển hội thoại này cho bạn: {reason}\nBấm để AI tiếp tục trả lời."
                    )
                } else {
                    format!("Hội thoại đang mở: {name}\nAI đang bật ở hội thoại này. Bấm để tắt.")
                }
            }
            Hit::Btn(Act::Nurture) => {
                let id = self.selected_id()?;
                let name = bot::open_conversation(&id)?;
                match nurture::get(&id, &name) {
                    Some(c) if c.active() => format!(
                        "Đang chăm khách: {name}\n{}\nKhách trả lời thì AI tự trò chuyện tiếp. Bấm để tắt.",
                        nurture::describe(&c, &self.ai.account(&id))
                    ),
                    Some(c) => format!(
                        "Chăm khách: {name}\n{}\nBấm để bật lại.",
                        nurture::describe(&c, &self.ai.account(&id))
                    ),
                    None => format!(
                        "Chăm khách: {name}\nAI chủ động nhắn hỏi thăm khách cũ theo lịch,\nkhách trả lời thì AI tự trò chuyện như người thật. Bấm để bật."
                    ),
                }
            }
            Hit::Btn(Act::Toggle) => {
                if collapsed {
                    "Mở rộng thanh tài khoản".into()
                } else {
                    "Thu gọn thanh tài khoản".into()
                }
            }
            _ => return None,
        };
        Some((t, r))
    }
    fn header_h(&self) -> i32 {
        self.s(56)
    }

    fn selected_index(&self) -> Option<usize> {
        self.cfg.selected.as_ref().and_then(|id| self.cfg.index_of(id))
    }
    fn selected_id(&self) -> Option<String> {
        self.selected_index().map(|i| self.cfg.accounts[i].id.clone())
    }
    fn account(&self, id: &str) -> Option<&Account> {
        self.cfg.accounts.iter().find(|a| a.id == id)
    }
    fn is_oa(&self, id: &str) -> bool {
        self.account(id).map(|a| a.is_oa()).unwrap_or(false)
    }

    fn invalidate(&self) {
        unsafe {
            InvalidateRect(self.hwnd, null(), 0);
            InvalidateRect(self.pane, null(), 0);
        }
    }

    /// Người dùng đang nhìn vào MultiZ?
    /// Tài khoản đang hiện trên màn hình: đang chọn và cửa sổ Minhland Chat đang mở (không cần đang được focus —
    /// bạn có thể nhìn nó trong lúc gõ ở cửa sổ khác).
    fn shown_id(&self) -> Option<String> {
        unsafe {
            if self.hidden_to_tray || IsWindowVisible(self.hwnd) == 0 || IsIconic(self.hwnd) != 0 {
                return None;
            }
        }
        self.on_stage()
    }

    fn app_active(&self) -> bool {
        unsafe {
            if self.page.is_some() || self.hidden_to_tray || IsWindowVisible(self.hwnd) == 0 || IsIconic(self.hwnd) != 0 {
                return false;
            }
            let fg = GetForegroundWindow();
            if fg == self.hwnd {
                return true;
            }
            if let Some(id) = self.selected_id() {
                if let Some(s) = self.sessions.get(&id) {
                    let mut pid = 0u32;
                    GetWindowThreadProcessId(fg, &mut pid);
                    return s.pids().contains(&pid);
                }
            }
            false
        }
    }

    /// cửa sổ Zalo đang chọn (chỉ khi nhúng)
    fn embedded_selected(&self) -> HWND {
        if !self.cfg.embed || self.page.is_some() {
            return null_mut();
        }
        self.selected_id().and_then(|id| self.sessions.get(&id).map(|s| s.hwnd)).unwrap_or(null_mut())
    }

    // ---------------- bố cục ----------------
    fn layout(&mut self) {
        // thu nhỏ xuống thanh tác vụ cũng gửi WM_SIZE (kích thước 0): bỏ qua. Nếu không, mỗi lần thu nhỏ / mở lại là
        // mọi trang Zalo bị ép về ô 400×300 rồi phóng ra lại, cả chục trang cùng dàn trang nên app khựng
        if unsafe { IsIconic(self.hwnd) } != 0 {
            return;
        }
        let old = self.pane_size();
        unsafe {
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(self.hwnd, &mut cr);
            let (sw, hh) = (self.sidebar_w(), self.header_h());
            // trang cấu hình che cả thanh tiêu đề (các nút ở đó là của hội thoại Zalo)
            page::resize(&rc(sw, 0, cr.right.max(sw), cr.bottom));
            MoveWindow(self.pane, sw, hh, (cr.right - sw).max(0), (cr.bottom - hh).max(0), 1);
        }
        if self.cfg.embed {
            // kéo giãn cửa sổ: chỉ tài khoản đang xem đổi theo ngay; bắt cả chục trang Zalo đang cất dàn lại trang
            // ở mỗi nhịp kéo thì app khựng, nên chúng làm dần sau (park_step)
            let sel = self.on_stage();
            if self.pane_size() != old {
                self.park_queue = self.sessions.keys().filter(|id| Some(*id) != sel.as_ref()).cloned().collect();
                self.park_at = Instant::now() + Duration::from_millis(500);
            }
            self.place_one(sel.as_deref());
        } else {
            self.place_all();
        }
        self.invalidate();
    }

    fn pane_size(&self) -> (i32, i32) {
        unsafe {
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(self.pane, &mut r);
            (r.right, r.bottom)
        }
    }

    /// Xếp cửa sổ của một tài khoản: đang chọn thì hiện, không thì cất.
    fn place_one(&mut self, id: Option<&str>) {
        let Some(id) = id else { return };
        let is_sel = self.on_stage().as_deref() == Some(id);
        let (embed, pane, main) = (self.cfg.embed, self.pane, self.hwnd);
        if let Some(s) = self.sessions.get_mut(id).filter(|s| !s.hwnd.is_null()) {
            if is_sel {
                place(s, embed, pane, main);
            } else {
                park(s, embed, pane);
            }
        }
    }

    /// Mỗi nhịp xếp lại vài tài khoản đang cất theo kích thước khung mới.
    fn park_step(&mut self) {
        if self.park_queue.is_empty() || Instant::now() < self.park_at || unsafe { IsIconic(self.hwnd) } != 0 || unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } < 0 {
            return;
        }
        for _ in 0..3 {
            let Some(id) = self.park_queue.pop_front() else { break };
            // cửa sổ đang treo: đợi nó tỉnh, không để app chờ theo
            if self.sessions.get(&id).map(|s| unsafe { IsHungAppWindow(s.hwnd) } != 0).unwrap_or(false) {
                self.park_queue.push_back(id);
                break;
            }
            self.place_one(Some(&id));
        }
    }

    fn place_all(&mut self) {
        let sel = self.on_stage();
        let embed = self.cfg.embed;
        let (pane, main) = (self.pane, self.hwnd);
        for (id, s) in self.sessions.iter_mut() {
            if s.hwnd.is_null() {
                continue;
            }
            if Some(id) == sel.as_ref() {
                place(s, embed, pane, main);
            } else {
                park(s, embed, pane);
            }
        }
    }

    // ---------------- phiên ----------------
    fn start(&mut self, id: &str) {
        if self.sessions.contains_key(id) {
            return;
        }
        if !util::valid_id(id) {
            log(&format!("Bỏ qua tài khoản có id không hợp lệ: {id:?}"));
            return;
        }
        if self.zalo.is_none() {
            self.zalo = session::find_browser(self.cfg.zalo_path.as_deref());
        }
        let Some(exe) = self.zalo.clone() else {
            self.invalidate();
            return;
        };
        self.failed.remove(id);
        let profile = util::profiles_dir().join(id);
        // Chrome của tài khoản này đang chạy ngoài app (Windows mở lại sau khi cập nhật, hoặc bản app trước chưa
        // tắt hẳn): mở thêm chỉ tạo cửa sổ rời + trang Zalo thứ hai ("đang mở Zalo trên một Tab khác") -> đóng trước
        session::close_orphans(std::slice::from_ref(&profile), 3000);
        let url = match self.account(id).map(|a| a.kind.as_str()).unwrap_or("") {
            "oa" => oa::OA_MANAGER_URL,
            "wa" => session::WA_WEB_URL,
            _ => session::ZALO_WEB_URL,
        };
        match session::start(&exe, &profile, url) {
            Ok(s) => {
                self.sessions.insert(id.to_string(), s);
            }
            Err(e) => {
                log(&format!("Lỗi mở {id}: {e}"));
                self.failed.insert(id.to_string(), e);
            }
        }
        self.update_tray_tip();
        self.invalidate();
    }

    /// Windows sắp tắt / khởi động lại: tự đóng Chrome của các tài khoản ngay. Nếu để Windows đóng, Chrome được
    /// Windows mở lại sau khi khởi động thành các cửa sổ Zalo rời bên ngoài app (Chrome tự đăng ký việc này).
    /// App thì tự đăng ký để được mở lại (xem main) và mở lại các tài khoản nhúng đúng chỗ.
    fn end_session(&mut self) {
        if self.sessions.is_empty() {
            return;
        }
        log(&format!("Windows sắp tắt / khởi động lại: đóng {} tài khoản đang chạy", self.sessions.len()));
        let ids: Vec<String> = self.sessions.keys().cloned().collect();
        let sessions: Vec<Session> = self.sessions.drain().map(|(_, s)| s).collect();
        // Windows chỉ cho khoảng 5 giây trước khi coi app là bị treo
        close_sessions(sessions, Duration::from_millis(4200));
        self.suspended = ids;
        self.cfg.save();
    }

    /// Lệnh tắt máy bị hủy: mở lại các tài khoản vừa đóng.
    fn resume_session(&mut self) {
        let ids = std::mem::take(&mut self.suspended);
        if ids.is_empty() {
            return;
        }
        log(&format!("Windows hủy tắt máy: mở lại {} tài khoản", ids.len()));
        for id in ids {
            if !self.queue.contains(&id) {
                self.queue.push_back(id);
            }
        }
        self.invalidate();
    }

    fn stop(&mut self, id: &str) {
        self.queue.retain(|x| x != id);
        if let Some(s) = self.sessions.remove(id) {
            unsafe {
                if !s.hwnd.is_null() {
                    ShowWindow(s.hwnd, SW_HIDE);
                }
            }
            session::stop(&s);
            log(&format!("Đã tắt phiên {id}"));
        }
        self.failed.remove(id);
        self.has_new.remove(id);
        self.pending.remove(id);
        self.update_tray_tip();
        self.invalidate();
    }

    fn reattach(&mut self, id: &str) {
        let embed = self.cfg.embed;
        let (pane, main) = (self.pane, self.hwnd);
        let is_sel = self.on_stage().as_deref() == Some(id);
        if let Some(s) = self.sessions.get_mut(id) {
            if !s.hwnd.is_null() && unsafe { IsWindow(s.hwnd) } != 0 {
                release(s);
            }
            s.hwnd = null_mut();
            let pids = s.pids();
            if let Some(wi) = session::best_window(&pids, true, null_mut()) {
                unsafe {
                    if IsWindowVisible(wi.hwnd) == 0 {
                        ShowWindow(wi.hwnd, SW_SHOW);
                    }
                }
                adopt(s, &wi, embed, pane, main, is_sel);
            } else {
                log(&format!("Gắn lại: không tìm thấy cửa sổ nào của {id} (pids {:?})", pids));
            }
        }
        self.invalidate();
    }

    /// Màn hình vừa thay đổi (tắt/bật màn, khóa máy, đổi DPI...): hẹn chỉnh lại tỉ lệ cho mọi cửa sổ Zalo nhúng.
    fn schedule_rescale(&mut self, why: &str, delay: Duration) {
        if !self.cfg.embed || self.sessions.is_empty() {
            return;
        }
        if self.rescale_at.is_none() {
            log(&format!("{why}: sẽ chỉnh lại tỉ lệ hiển thị các cửa sổ Zalo"));
        }
        self.rescale_at = Some(Instant::now() + delay);
    }

    fn queue_rescale(&mut self, ids: Vec<String>) {
        for id in ids {
            if !self.rescale_queue.contains(&id) {
                self.rescale_queue.push_back(id);
            }
        }
    }

    /// Mỗi nhịp: chỉnh tỉ lệ một cửa sổ đang chờ, ẩn chú thích Chrome bị kẹt, kiểm tra định kỳ trang có phủ kín không.
    fn scale_upkeep(&mut self) {
        self.tick_n = self.tick_n.wrapping_add(1);
        if !self.cfg.embed {
            self.rescale_at = None;
            self.rescale_queue.clear();
            return;
        }
        let sel = self.on_stage();
        let main_ok = unsafe { IsIconic(self.hwnd) == 0 && IsWindowVisible(self.hwnd) != 0 };
        if main_ok && self.rescale_at.map(|t| Instant::now() >= t).unwrap_or(false) {
            self.rescale_at = None;
            let mut ids: Vec<String> = self.sessions.keys().cloned().collect();
            ids.sort_by_key(|id| Some(id) != sel.as_ref()); // tài khoản đang xem trước
            self.queue_rescale(ids);
        }
        if main_ok {
            if let Some(id) = self.rescale_queue.pop_front() {
                let is_sel = Some(&id) == sel.as_ref();
                let active = self.app_active();
                let (pane, main) = (self.pane, self.hwnd);
                if let Some(s) = self.sessions.get_mut(&id) {
                    if rescale(s, pane, main) {
                        if is_sel {
                            place(s, true, pane, main);
                            if active {
                                unsafe { PostMessageW(main, WM_APP_FOCUS, 0, 0) };
                            }
                        } else {
                            park(s, true, pane);
                        }
                    }
                }
            }
        }
        if self.tick_n % 5 == 0 {
            let pids: HashSet<u32> = self
                .sessions
                .iter()
                .filter(|(id, _)| Some(*id) != sel.as_ref())
                .flat_map(|(_, s)| s.pids())
                .collect();
            hide_stray_tips(self.hwnd, &pids);
        }
        if main_ok && self.last_scale_check.elapsed() >= Duration::from_secs(120) {
            self.last_scale_check = Instant::now();
            let targets: Vec<(String, u16, HWND)> = self
                .sessions
                .iter()
                .filter(|(id, s)| {
                    s.debug_port != 0
                        && s.mode == Some(true)
                        && !s.hwnd.is_null()
                        && !self.is_oa(id)
                        && !self.account(id).map(|a| a.is_wa()).unwrap_or(false)
                })
                .map(|(id, s)| (id.clone(), s.debug_port, s.hwnd))
                .collect();
            check_scale_async(self.hwnd, targets);
        }
    }

    fn select(&mut self, idx: usize) {
        let Some(acc) = self.cfg.accounts.get(idx) else { return };
        let id = acc.id.clone();
        let prev = self.cfg.selected.clone().filter(|p| *p != id);
        if prev.is_some() {
            deactivate_child(self.embedded_selected());
        }
        self.cfg.selected = Some(id.clone());
        self.cfg.save();
        self.has_new.remove(&id);
        self.pending.remove(&id);
        // tài khoản đang tắt thì chỉ chọn, người dùng tự bấm "Mở Zalo" khi cần.
        // Chỉ hai cửa sổ đổi chỗ (mới hiện, cũ cất); các tài khoản khác đã cất sẵn, không cần đụng tới
        self.place_one(Some(&id));
        self.place_one(prev.as_deref());
        self.update_tray_tip();
        self.invalidate();
        unsafe { PostMessageW(self.hwnd, WM_APP_FOCUS, 0, 0) };
    }

    fn select_id(&mut self, id: &str) {
        if let Some(i) = self.cfg.index_of(id) {
            // cuộn để thấy tài khoản
            if i < self.scroll {
                self.scroll = i;
            }
            self.select(i);
        }
    }

    fn set_mode(&mut self, embed: bool) {
        if self.cfg.embed == embed {
            return;
        }
        self.cfg.embed = embed;
        self.cfg.save();
        let (pane, main) = (self.pane, self.hwnd);
        for s in self.sessions.values_mut() {
            if s.hwnd.is_null() || unsafe { IsWindow(s.hwnd) } == 0 {
                continue;
            }
            release(s);
            apply_mode(s, embed, pane, main);
        }
        self.place_all();
        log(&format!("Đổi chế độ hiển thị: {}", if embed { "nhúng" } else { "gắn kèm" }));
        self.invalidate();
    }

    // ---------------- tin mới / thông báo ----------------
    fn new_message(&mut self, id: &str, title: &str, text: &str) {
        let active = self.selected_id().as_deref() == Some(id) && self.app_active();
        if active {
            return;
        }
        let Some(acc) = self.account(id).cloned() else { return };
        let first = self.has_new.insert(id.to_string());
        self.flash_pending.remove(id);
        log(&format!(
            "Tin mới ở {} ({})",
            acc.name,
            if title.is_empty() { "không rõ hội thoại" } else { "có nội dung" }
        ));
        if first {
            self.invalidate();
        }
        self.update_tray_tip();
        if !self.cfg.notify || acc.muted {
            return;
        }
        let recent = self.last_notify.get(id).map(|t| t.elapsed() < NOTIFY_COOLDOWN).unwrap_or(false);
        if recent {
            let p = self.pending.entry(id.to_string()).or_insert(Pending {
                count: 0,
                title: String::new(),
                text: String::new(),
            });
            p.count += 1;
            p.title = title.to_string();
            p.text = text.to_string();
        } else {
            self.send_notification(id, 1, title, text);
        }
    }

    fn send_notification(&mut self, id: &str, count: u32, title: &str, text: &str) {
        let Some(acc) = self.account(id).cloned() else { return };
        let (t, body) = if count > 1 {
            (acc.name.clone(), format!("{count} tin nhắn mới"))
        } else if self.cfg.hide_content || text.is_empty() {
            (acc.name.clone(), "Có tin nhắn mới".to_string())
        } else if title.is_empty() {
            (acc.name.clone(), short(text, 200))
        } else {
            (format!("{} · {}", acc.name, short(title, 40)), short(text, 200))
        };
        tray::notify(self.hwnd, &t, &body);
        self.last_notify.insert(id.to_string(), Instant::now());
        self.last_notified_id = Some(id.to_string());
        unsafe {
            if !self.hidden_to_tray && !self.app_active() {
                let fi = FLASHWINFO {
                    cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
                    hwnd: self.hwnd,
                    dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
                    uCount: 3,
                    dwTimeout: 0,
                };
                FlashWindowEx(&fi);
            }
        }
    }

    fn update_tray_tip(&self) {
        let n = self.sessions.len();
        let tip = if !self.has_new.is_empty() {
            let names: Vec<String> =
                self.cfg.accounts.iter().filter(|a| self.has_new.contains(&a.id)).map(|a| a.name.clone()).collect();
            format!("{APP_NAME} – tin mới: {}", names.join(", "))
        } else if n == 0 {
            format!("{APP_NAME}")
        } else {
            format!("{APP_NAME} – {n} tài khoản đang chạy")
        };
        tray::set_tip(self.hwnd, &short(&tip, 120));
    }

    fn show_main(&mut self) {
        unsafe {
            self.hidden_to_tray = false;
            ShowWindow(self.hwnd, SW_SHOW);
            if IsIconic(self.hwnd) != 0 {
                ShowWindow(self.hwnd, SW_RESTORE);
            }
            SetForegroundWindow(self.hwnd);
        }
        self.place_all();
        self.invalidate();
    }

    fn tick(&mut self) {
        gdi_watch();
        self.scale_upkeep();
        self.park_step();
        let sel = self.on_stage();
        let embed = self.cfg.embed;
        let (pane, main) = (self.pane, self.hwnd);
        let mut switch_to: Option<String> = None;
        let mut dead: Vec<(String, Option<String>)> = vec![];

        for (id, s) in self.sessions.iter_mut() {
            let is_sel = Some(id) == sel.as_ref();
            let pids = s.pids();
            if pids.is_empty() {
                let quick = !s.ever_window && s.started.elapsed().as_secs() < 20;
                let why = if quick {
                    Some("Cửa sổ Zalo Web đã tự đóng ngay sau khi mở. Thường là do tài khoản này đang được mở ở một cửa sổ trình duyệt khác (ví dụ lối tắt Zalo Web cũ). Hãy đóng cửa sổ đó rồi bấm \"Thử lại\".".to_string())
                } else {
                    None
                };
                log(&format!(
                    "Phiên {id} đã thoát (sau {}s, từng có cửa sổ: {})",
                    s.started.elapsed().as_secs(),
                    s.ever_window
                ));
                dead.push((id.clone(), why));
                continue;
            }
            unsafe {
                if !s.hwnd.is_null() && IsWindow(s.hwnd) == 0 {
                    log(&format!("Cửa sổ của {id} đã đóng, tìm cửa sổ mới"));
                    s.hwnd = null_mut();
                    s.mode = None;
                }
                if s.hwnd.is_null() {
                    if let Some(wi) = session::best_window(&pids, false, null_mut()) {
                        adopt(s, &wi, embed, pane, main, is_sel);
                    }
                } else if is_sel {
                    if IsWindowVisible(s.hwnd) == 0 && IsWindowVisible(main) != 0 {
                        s.hidden_ticks += 1;
                        if let Some(wi) = session::best_window(&pids, false, s.hwnd) {
                            log(&format!("{id}: cửa sổ chính bị ẩn, chuyển sang cửa sổ mới '{}'", wi.title));
                            release(s);
                            adopt(s, &wi, embed, pane, main, true);
                        } else if s.hidden_ticks >= 5 {
                            s.hidden_ticks = 0;
                            place(s, embed, pane, main);
                        }
                    } else {
                        s.hidden_ticks = 0;
                        if IsIconic(s.hwnd) != 0 || IsZoomed(s.hwnd) != 0 {
                            ShowWindow(s.hwnd, SW_RESTORE);
                            place(s, embed, pane, main);
                        } else if !embed
                            && IsIconic(main) == 0
                            && IsWindowVisible(main) != 0
                            && GetAsyncKeyState(VK_LBUTTON as i32) >= 0
                        {
                            // chế độ gắn kèm: nếu cửa sổ Zalo bị kéo lệch thì đưa về đúng chỗ
                            let mut a: RECT = std::mem::zeroed();
                            let mut b: RECT = std::mem::zeroed();
                            GetWindowRect(s.hwnd, &mut a);
                            GetWindowRect(pane, &mut b);
                            if a.left != b.left || a.top != b.top || a.right != b.right || a.bottom != b.bottom {
                                place(s, embed, pane, main);
                            }
                        }
                    }
                } else if embed {
                    // tài khoản không chọn: giữ cửa sổ "đang hiển thị" nhưng nằm ngoài khung nhìn,
                    // để Zalo vẫn cập nhật giao diện (giúp phát hiện tin mới)
                    if IsWindowVisible(s.hwnd) == 0 && IsWindowVisible(main) != 0 {
                        park(s, embed, pane);
                    }
                } else if IsWindowVisible(s.hwnd) != 0 {
                    // Zalo tự hiện cửa sổ (bấm biểu tượng khay / thông báo của Zalo) -> chuyển sang tab đó
                    log(&format!("{id}: Zalo tự hiện cửa sổ, chuyển tab"));
                    switch_to = Some(id.clone());
                }
                if !s.hwnd.is_null() {
                    s.unread = session::parse_unread(&session::window_title(s.hwnd));
                }
            }
        }
        for (id, why) in dead {
            if let Some(s) = self.sessions.remove(&id) {
                unsafe { CloseHandle(s.job) };
            }
            if let Some(w) = why {
                self.failed.insert(id, w);
            }
            self.update_tray_tip();
        }
        if let Some(id) = switch_to {
            self.select_id(&id);
        }

        // tài khoản đang xem: xóa dấu tin mới
        let active = self.app_active();
        if active {
            if let Some(id) = self.selected_id() {
                if self.has_new.remove(&id) {
                    self.pending.remove(&id);
                    self.update_tray_tip();
                    self.invalidate();
                }
            }
        }

        // gửi các thông báo đang chờ (gom tin dồn dập)
        let ready: Vec<String> = self
            .pending
            .keys()
            .filter(|id| self.last_notify.get(*id).map(|t| t.elapsed() >= NOTIFY_COOLDOWN).unwrap_or(true))
            .cloned()
            .collect();
        for id in ready {
            if let Some(p) = self.pending.remove(&id) {
                if self.has_new.contains(&id) {
                    self.send_notification(&id, p.count, &p.title, &p.text);
                }
            }
        }
        // tín hiệu "nhấp nháy" của Zalo mà chưa đọc được nội dung -> báo chung
        let flashed: Vec<String> = self
            .flash_pending
            .iter()
            .filter(|(_, t)| t.elapsed() > Duration::from_secs(3))
            .map(|(id, _)| id.clone())
            .collect();
        for id in flashed {
            self.flash_pending.remove(&id);
            self.new_message(&id, "", "");
        }

        // cập nhật danh sách cho luồng theo dõi tin mới
        let targets: Vec<watcher::Target> = self
            .sessions
            .iter()
            // Zalo Web / WhatsApp Web: bot::start_page_watcher đọc qua DevTools, nhẹ hơn nhiều
            .filter(|(id, s)| !s.hwnd.is_null() && (s.debug_port == 0 || self.is_oa(id)))
            .map(|(id, s)| watcher::Target {
                id: id.clone(),
                hwnd: s.hwnd as isize,
                active: active && Some(id) == sel.as_ref(),
            })
            .collect();
        watcher::set_targets(targets);

        // ai.json đổi (lưu từ hộp thoại hoặc sửa tay) -> cập nhật nhãn trạng thái AI
        let m = ai::AiConfig::modified();
        if m != self.ai_mtime {
            self.ai_mtime = m;
            self.ai = ai::AiConfig::load();
            self.invalidate();
        }

        // danh sách phiên cho trợ lý AI (luồng riêng, điều khiển qua DevTools)
        let bot_targets: Vec<bot::Target> = self
            .sessions
            .iter()
            .filter(|(id, s)| s.debug_port != 0 && !self.is_oa(id))
            .map(|(id, s)| bot::Target {
                id: id.clone(),
                name: self.account(id).map(|a| a.name.clone()).unwrap_or_default(),
                port: s.debug_port,
                active: active && Some(id) == sel.as_ref(),
            })
            .collect();
        bot::set_targets(bot_targets);
        login::set_targets(
            self.sessions
                .iter()
                .filter(|(_, s)| s.debug_port != 0)
                .filter_map(|(id, s)| {
                    let a = self.account(id)?;
                    Some(login::Target { id: id.clone(), name: a.name.clone(), kind: a.kind.clone(), port: s.debug_port })
                })
                .collect(),
        );
        // khung nhìn của trang WhatsApp: kích thước thật cho tài khoản đang hiện, khung ảo lớn cho tài khoản ẩn
        let wa_accounts: Vec<(String, u16)> = self
            .sessions
            .iter()
            .filter(|(id, s)| s.debug_port != 0 && self.account(id).map(|a| a.is_wa()).unwrap_or(false))
            .map(|(id, s)| (id.clone(), s.debug_port))
            .collect();
        wa::set_view(wa_accounts, self.shown_id());
        // tài khoản Zalo OA đang mở: AI trả lời qua API chính thức (không đọc trang web)
        let oa_targets: Vec<bot::Target> = self
            .sessions
            .iter()
            .filter(|(id, _)| self.is_oa(id))
            .map(|(id, s)| bot::Target {
                id: id.clone(),
                name: self.account(id).map(|a| a.name.clone()).unwrap_or_default(),
                port: s.debug_port.max(1),
                active: active && Some(id) == sel.as_ref(),
            })
            .collect();
        bot::set_oa_targets(oa_targets);

        // tự mở lần lượt các tài khoản khi khởi động
        if !self.queue.is_empty() && !update::opening() && self.last_auto.elapsed().as_millis() > 1500 {
            if let Some(id) = self.queue.pop_front() {
                if self.cfg.index_of(&id).is_some() {
                    self.start(&id);
                }
                self.last_auto = Instant::now();
            }
        }
        // vẽ lại khi trạng thái đổi
        let mut sig = String::new();
        for a in &self.cfg.accounts {
            let st = match self.sessions.get(&a.id) {
                Some(s) => format!("{:?}{}{}", s.state, s.hwnd.is_null(), s.unread),
                None => format!("off{}", self.failed.contains_key(&a.id)),
            };
            sig.push_str(&st);
            if let Some(s) = self.sessions.get(&a.id) {
                if s.hwnd.is_null() && s.started.elapsed().as_secs() > 20 {
                    sig.push('!');
                }
            }
        }
        if sig != self.sig {
            self.sig = sig;
            self.invalidate();
        }
    }

    fn on_flash(&mut self, h: HWND) {
        if h == self.hwnd || h.is_null() {
            return;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, &mut pid) };
        // bỏ qua nhấp nháy trong phút đầu sau khi mở (Zalo nhấp nháy khi tải tin cũ)
        let id = self
            .sessions
            .iter()
            .find(|(_, s)| s.hwnd == h || s.pids().contains(&pid))
            .filter(|(_, s)| s.started.elapsed() > Duration::from_secs(60))
            .map(|(id, _)| id.clone());
        if let Some(id) = id {
            let active = self.selected_id().as_deref() == Some(id.as_str()) && self.app_active();
            if !active && !self.has_new.contains(&id) {
                self.flash_pending.entry(id).or_insert_with(Instant::now);
            }
        }
    }
}

/// Ghi số đối tượng GDI / USER của tiến trình vào log mỗi 30 phút (Windows giới hạn 10.000;
/// chạm trần thì giao diện trắng xóa). Số tăng mãi theo thời gian = có chỗ rò rỉ.
fn gdi_watch() {
    use std::sync::Mutex;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS};
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let Ok(mut last) = LAST.lock() else { return };
    if last.map(|t| t.elapsed() < Duration::from_secs(30 * 60)).unwrap_or(false) {
        return;
    }
    *last = Some(Instant::now());
    let (gdi, user) = unsafe {
        let p = GetCurrentProcess();
        (GetGuiResources(p, GR_GDIOBJECTS), GetGuiResources(p, GR_USEROBJECTS))
    };
    log(&format!("Tài nguyên giao diện: GDI={gdi}, USER={user}{}", if gdi > 5000 { " — CAO BẤT THƯỜNG" } else { "" }));
}

fn request_focus() {
    let h = hwnd_main();
    if !h.is_null() {
        unsafe { PostMessageW(h, WM_APP_FOCUS, 0, 0) };
    }
}

// ---------------- window procedure ----------------

fn hit_at(hits: &[(RECT, Hit)], x: i32, y: i32) -> Hit {
    hits.iter().rev().find(|(r, _)| contains(r, x, y)).map(|(_, h)| *h).unwrap_or(Hit::None)
}

unsafe fn double_buffer(hwnd: HWND, f: impl FnOnce(HDC)) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut cr);
    let mdc = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, cr.right.max(1), cr.bottom.max(1));
    let old = SelectObject(mdc, bmp as _);
    f(mdc);
    BitBlt(hdc, 0, 0, cr.right, cr.bottom, mdc, 0, 0, SRCCOPY);
    SelectObject(mdc, old);
    DeleteObject(bmp as _);
    DeleteDC(mdc);
    EndPaint(hwnd, &ps);
}

fn track_leave(hwnd: HWND) {
    let mut t = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    unsafe { TrackMouseEvent(&mut t) };
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    stall::on_msg(msg);
    // thông điệp đăng ký động
    let shell = SHELL_MSG.with(|c| c.get());
    if shell != 0 && msg == shell {
        if (wp & 0xFFFF) == HSHELL_FLASH_X {
            with_app(|a| a.on_flash(lp as HWND));
        }
        return 0;
    }
    let tb = TASKBAR_MSG.with(|c| c.get());
    if tb != 0 && msg == tb {
        // Explorer khởi động lại: thêm lại biểu tượng khay
        tray::add(hwnd, APP_NAME);
        with_app(|a| a.update_tray_tip());
        return 0;
    }
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut done = false;
            double_buffer(hwnd, |hdc| {
                done = with_app(|a| a.paint_main(hdc)).is_some();
            });
            if !done {
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_SIZE => {
            with_app(|a| a.layout());
            0
        }
        WM_MOVE | WM_WINDOWPOSCHANGED => {
            with_app(|a| {
                if !a.cfg.embed {
                    a.place_all();
                }
            });
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_GETMINMAXINFO => {
            let mm = &mut *(lp as *mut MINMAXINFO);
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            mm.ptMinTrackSize.x = 860 * dpi / 96;
            mm.ptMinTrackSize.y = 600 * dpi / 96;
            0
        }
        WM_DISPLAYCHANGE => {
            with_app(|a| a.schedule_rescale("Màn hình thay đổi", Duration::from_secs(3)));
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_POWERBROADCAST => {
            // PBT_APMRESUMEAUTOMATIC: máy vừa thức dậy từ chế độ ngủ
            if wp == 0x12 {
                with_app(|a| a.schedule_rescale("Máy thức dậy từ chế độ ngủ", Duration::from_secs(5)));
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_WTSSESSION_CHANGE => {
            // WTS_SESSION_UNLOCK: mở khóa máy (màn hình thường vừa tắt/bật lại)
            if wp == 0x8 {
                with_app(|a| a.schedule_rescale("Mở khóa máy", Duration::from_secs(3)));
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_APP_RESCALE => {
            let ids = take_stale();
            with_app(|a| a.queue_rescale(ids));
            0
        }
        WM_DPICHANGED => {
            let r = &*(lp as *const RECT);
            with_app(|a| {
                a.dpi = (wp & 0xFFFF) as u32;
                a.fonts.free();
                a.fonts = Fonts::new(a.sc());
                // app sang màn có DPI khác: các Chrome nhúng cũng phải theo tỉ lệ mới
                a.schedule_rescale("Cửa sổ chuyển sang màn có tỉ lệ khác", Duration::from_secs(1));
            });
            SetWindowPos(
                hwnd,
                null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            0
        }
        WM_MOUSEMOVE => {
            track_leave(hwnd);
            with_app(|a| {
                let h = hit_at(&a.hits, lo(lp), hi(lp));
                if h != a.hover {
                    a.hover = h;
                    InvalidateRect(hwnd, null(), 0);
                    match a.tip_for(h) {
                        Some((t, r)) => {
                            let mut pt = POINT { x: a.sidebar_w() + a.s(6), y: (r.top + r.bottom) / 2 - a.s(12) };
                            if h == Hit::Btn(Act::Toggle) && !a.collapsed() {
                                pt = POINT { x: r.right + a.s(6), y: r.top };
                            }
                            if h == Hit::Btn(Act::AiChat) || h == Hit::Btn(Act::Nurture) {
                                pt = POINT { x: r.left, y: r.bottom + a.s(6) };
                            }
                            ClientToScreen(hwnd, &mut pt);
                            show_tip(a.tip, &t, pt.x, pt.y);
                        }
                        None => hide_tip(a.tip),
                    }
                }
            });
            0
        }
        WM_MOUSELEAVE_X => {
            with_app(|a| {
                hide_tip(a.tip);
                if a.hover != Hit::None {
                    a.hover = Hit::None;
                    InvalidateRect(hwnd, null(), 0);
                }
            });
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp >> 16) & 0xFFFF) as i16 as i32;
            let mut pt = POINT { x: lo(lp), y: hi(lp) };
            ScreenToClient(hwnd, &mut pt);
            with_app(|a| {
                if contains(&a.list_rect, pt.x, pt.y) {
                    if delta > 0 {
                        a.scroll = a.scroll.saturating_sub(1);
                    } else {
                        a.scroll += 1;
                    }
                    a.invalidate();
                }
            });
            0
        }
        WM_SETCURSOR => {
            if (lp & 0xFFFF) as u32 == HTCLIENT
                && wp as HWND == hwnd
                && with_app(|a| a.hover != Hit::None).unwrap_or(false)
            {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                return 1;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let (x, y) = (lo(lp), hi(lp));
            let h = with_app(|a| {
                hide_tip(a.tip);
                hit_at(&a.hits, x, y)
            })
            .unwrap_or(Hit::None);
            let mut pt = POINT { x, y };
            ClientToScreen(hwnd, &mut pt);
            if msg == WM_RBUTTONUP {
                if let Hit::Account(i) = h {
                    // đang mở trang cấu hình: rời trang trước (menu có mục xóa tài khoản đang cấu hình)
                    if !page::leave_then(h) {
                        account_menu(i, pt.x, pt.y);
                    }
                }
            } else {
                if h == Hit::Btn(Act::Settings) {
                    if let Some(r) = with_app(|a| a.hits.iter().find(|(_, hh)| *hh == h).map(|(r, _)| *r)).flatten() {
                        let mut p2 = POINT { x: r.left, y: r.bottom + 4 };
                        ClientToScreen(hwnd, &mut p2);
                        pt = p2;
                    }
                }
                do_hit(h, pt);
            }
            0
        }
        WM_ACTIVATE => {
            if (wp & 0xFFFF) as u32 == WA_INACTIVE {
                page::remember_focus();
                if let Some(h) = with_app(|a| a.embedded_selected()) {
                    deactivate_child(h);
                }
            } else {
                request_focus();
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_SETFOCUS => {
            request_focus();
            0
        }
        WM_APP_QUIT => {
            log("Nhận lệnh --quit: đóng êm các tài khoản rồi thoát");
            close_all_and_quit();
            0
        }
        WM_APP_FOCUS => {
            // chỉ trao bàn phím cho Zalo khi MultiZ đang được dùng và không có hộp thoại mở
            if GetForegroundWindow() == hwnd && IsWindowEnabled(hwnd) != 0 && !page::focus_back() {
                if let Some(h) = with_app(|a| a.embedded_selected()) {
                    activate_child(h);
                }
            }
            0
        }
        WM_TIMER => {
            if wp == TIMER_TICK {
                with_app(|a| a.tick());
            }
            0
        }
        tray::WM_TRAY => {
            let ev = (lp & 0xFFFF) as u32;
            match ev {
                0x0405 => {
                    // NIN_BALLOONUSERCLICK: bấm vào thông báo -> mở đúng tài khoản
                    with_app(|a| {
                        a.show_main();
                    });
                    let idx = with_app(|a| a.last_notified_id.as_deref().and_then(|id| a.cfg.index_of(id))).flatten();
                    if let Some(i) = idx {
                        if !page::leave_then(Hit::Account(i)) {
                            with_app(|a| {
                                if let Some(id) = a.last_notified_id.clone() {
                                    a.select_id(&id);
                                }
                            });
                        }
                    }
                }
                WM_LBUTTONUP | 0x0400 | 0x0401 => {
                    with_app(|a| a.show_main());
                }
                WM_CONTEXTMENU | WM_RBUTTONUP => {
                    let x = (wp & 0xFFFF) as i16 as i32;
                    let y = ((wp >> 16) & 0xFFFF) as i16 as i32;
                    tray_menu(x, y);
                }
                _ => {}
            }
            0
        }
        update::WM_UPDATE_READY => {
            update::apply_ready(page::is_open() || IsWindowEnabled(hwnd) == 0);
            0
        }
        bot::WM_BOT_EVENT => {
            let notify = with_app(|a| a.cfg.notify).unwrap_or(true);
            for e in bot::take_events() {
                if notify {
                    tray::notify(hwnd, &e.title, &e.body);
                }
            }
            // hội thoại đang mở có thể đã đổi -> vẽ lại nút "Tắt AI ở chat này" và cập nhật chú thích
            with_app(|a| {
                a.invalidate();
                if a.hover == Hit::Btn(Act::AiChat) || a.hover == Hit::Btn(Act::Nurture) {
                    match a.tip_for(a.hover) {
                        Some((t, r)) => {
                            let mut pt = POINT { x: r.left, y: r.bottom + a.s(6) };
                            ClientToScreen(a.hwnd, &mut pt);
                            show_tip(a.tip, &t, pt.x, pt.y);
                        }
                        None => hide_tip(a.tip),
                    }
                }
            });
            0
        }
        page::WM_APP_PAGE_DONE => {
            // trang cấu hình đã đóng: làm tiếp việc vừa bấm ở cột trái
            if let Some(h) = page::take_pending() {
                let mut pt: POINT = std::mem::zeroed();
                GetCursorPos(&mut pt);
                do_hit(h, pt);
            }
            0
        }
        WM_APP_OPEN_READ => {
            open_chat_read();
            0
        }
        watcher::WM_WATCH_EVENT => {
            for e in watcher::take_events() {
                with_app(|a| a.new_message(&e.id, &e.title, &e.text));
            }
            0
        }
        WM_CLOSE => {
            let to_tray = with_app(|a| a.cfg.close_to_tray).unwrap_or(false);
            if to_tray {
                let first = with_app(|a| {
                    a.hidden_to_tray = true;
                    let f = !a.cfg.tray_hint_shown;
                    a.cfg.tray_hint_shown = true;
                    a.cfg.save();
                    f
                })
                .unwrap_or(false);
                ShowWindow(hwnd, SW_HIDE);
                if first {
                    tray::notify(
                        hwnd,
                        &format!("{APP_NAME} vẫn đang chạy"),
                        &format!("Bạn vẫn nhận được thông báo tin nhắn. Chuột phải biểu tượng {APP_NAME} ở khay hệ thống để thoát."),
                    );
                }
            } else {
                exit_app();
            }
            0
        }
        WM_QUERYENDSESSION => {
            with_app(|a| a.end_session());
            1
        }
        WM_ENDSESSION => {
            if wp == 0 {
                with_app(|a| a.resume_session());
            }
            0
        }
        WM_DESTROY => {
            tray::remove(hwnd);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn pane_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    stall::on_msg(msg);
    match msg {
        WM_PARENTNOTIFY => {
            // người dùng bấm chuột vào cửa sổ Zalo nhúng -> trao bàn phím cho Zalo
            let ev = (wp & 0xFFFF) as u32;
            if ev == WM_LBUTTONDOWN || ev == WM_RBUTTONDOWN || ev == WM_MBUTTONDOWN || ev == 0x0246 {
                request_focus();
            }
            0
        }
        WM_MOUSEACTIVATE => {
            request_focus();
            MA_ACTIVATE as LRESULT
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut done = false;
            double_buffer(hwnd, |hdc| {
                done = with_app(|a| a.paint_pane(hdc)).is_some();
            });
            if !done {
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_MOUSEMOVE => {
            track_leave(hwnd);
            with_app(|a| {
                let h = hit_at(&a.pane_hits, lo(lp), hi(lp));
                if h != a.pane_hover {
                    a.pane_hover = h;
                    InvalidateRect(hwnd, null(), 0);
                }
            });
            0
        }
        WM_MOUSELEAVE_X => {
            with_app(|a| {
                if a.pane_hover != Hit::None {
                    a.pane_hover = Hit::None;
                    InvalidateRect(hwnd, null(), 0);
                }
            });
            0
        }
        WM_SETCURSOR => {
            if (lp & 0xFFFF) as u32 == HTCLIENT
                && wp as HWND == hwnd
                && with_app(|a| a.pane_hover != Hit::None).unwrap_or(false)
            {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                return 1;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_LBUTTONUP => {
            let (x, y) = (lo(lp), hi(lp));
            let h = with_app(|a| hit_at(&a.pane_hits, x, y)).unwrap_or(Hit::None);
            let mut pt = POINT { x, y };
            ClientToScreen(hwnd, &mut pt);
            do_hit(h, pt);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn main() {
    // lệnh phát hành (tạo khóa / ký bản mới): chạy xong thoát luôn, không mở giao diện
    if let Some(code) = update::cli() {
        std::process::exit(code);
    }
    // panic = "abort": app tắt ngay mà không để lại dấu vết — ghi lý do + vị trí vào log trước khi tắt
    std::panic::set_hook(Box::new(|info| {
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        let at = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        log(&format!("LỖI NGHIÊM TRỌNG (app sẽ tắt): {msg} tại {at}"));
        // vừa tự cập nhật mà bản mới lỗi ngay -> quay lại bản cũ
        update::on_panic();
    }));
    // sau khi tự cập nhật: chờ bản cũ tắt hẳn rồi mới chạy tiếp
    update::on_start();
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let start_in_tray = std::env::args().any(|a| a == "--tray");
        let quit_only = std::env::args().any(|a| a == "--quit");

        // chỉ cho chạy một bản
        // bản debug: đặt MLC_THU để chạy thử song song với bản đang dùng (nhớ đổi cả LOCALAPPDATA sang thư mục tạm)
        let trial = cfg!(debug_assertions) && std::env::var_os("MLC_THU").is_some();
        let mname = w(if trial { "Local\\Minhland.Chat.Thu" } else { "Local\\Minhland.Chat.SingleInstance" });
        CreateMutexW(null(), 0, mname.as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let c = w(MAIN_CLASS);
            let h = FindWindowW(c.as_ptr(), null());
            if quit_only {
                quit_running(h);
                return;
            }
            if !h.is_null() {
                ShowWindow(h, SW_SHOW);
                ShowWindow(h, SW_RESTORE);
                SetForegroundWindow(h);
            }
            return;
        }
        if quit_only {
            return; // không có bản nào đang chạy
        }

        log(&format!("=== {APP_NAME} {APP_VERSION} khởi động ==="));
        if !trial {
            migrate_autorun();
        }
        gdiplus_init();
        let hinst = GetModuleHandleW(null());
        let icon = LoadIconW(hinst, 1 as *const u16);

        let mc = w(MAIN_CLASS);
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.style = CS_HREDRAW | CS_VREDRAW;
        wc.lpfnWndProc = Some(main_proc);
        wc.hInstance = hinst;
        wc.hIcon = icon;
        wc.hIconSm = icon;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.lpszClassName = mc.as_ptr();
        RegisterClassExW(&wc);

        let pc = w(PANE_CLASS);
        let mut wc2: WNDCLASSEXW = std::mem::zeroed();
        wc2.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc2.lpfnWndProc = Some(pane_proc);
        wc2.hInstance = hinst;
        wc2.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc2.lpszClassName = pc.as_ptr();
        RegisterClassExW(&wc2);

        let sdpi = GetDpiForSystem().max(96) as i32;
        let (mut ww, mut wh) = (1280 * sdpi / 96, 820 * sdpi / 96);
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        ww = ww.min(sw - 40);
        wh = wh.min(sh - 80);
        let title = w(&format!("{APP_NAME} – nhiều tài khoản Zalo"));
        let hwnd = CreateWindowExW(
            0,
            mc.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            (sw - ww) / 2,
            (sh - wh) / 2,
            ww,
            wh,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );
        let pane = CreateWindowExW(
            0,
            pc.as_ptr(),
            null(),
            WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            0,
            0,
            10,
            10,
            hwnd,
            null_mut(),
            hinst,
            null(),
        );

        let mut cfg = Config::load();
        let zalo = session::find_browser(cfg.zalo_path.as_deref());
        log(&format!("Trình duyệt cho Zalo Web: {:?}", zalo));
        // Windows Update khởi động lại máy: Windows mở lại Chrome của các tài khoản thành cửa sổ rời (ngoài app,
        // Zalo bị mở 2 trang -> "đang mở Zalo trên một Tab khác"). Đóng hết một lượt trước khi mở lại trong app.
        let dirs: Vec<PathBuf> = cfg.accounts.iter().filter(|a| util::valid_id(&a.id)).map(|a| util::profiles_dir().join(&a.id)).collect();
        session::close_orphans(&dirs, 5000);
        // để Windows mở lại app (thay vì các cửa sổ Chrome rời) sau khi khởi động lại máy vì cập nhật
        {
            use windows_sys::Win32::System::Recovery::*;
            let args = w("--restarted");
            RegisterApplicationRestart(args.as_ptr(), RESTART_NO_CRASH | RESTART_NO_HANG | RESTART_NO_PATCH);
        }
        let dpi = GetDpiForWindow(hwnd).max(96);

        // hàng đợi tự mở: tài khoản đang chọn trước
        let mut queue: VecDeque<String> = VecDeque::new();
        if zalo.is_some() {
            if let Some(sel) = &cfg.selected {
                if cfg.accounts.iter().any(|a| &a.id == sel && a.autostart) {
                    queue.push_back(sel.clone());
                }
            }
            for a in &cfg.accounts {
                if a.autostart && !queue.contains(&a.id) {
                    queue.push_back(a.id.clone());
                }
            }
        }
        if cfg.selected.as_ref().map(|s| cfg.index_of(s).is_none()).unwrap_or(true) {
            cfg.selected = cfg.accounts.first().map(|a| a.id.clone());
        }
        let avatars = avatar::load_all(&cfg);

        let app = App {
            hwnd,
            pane,
            cfg,
            sessions: HashMap::new(),
            failed: HashMap::new(),
            zalo,
            dpi,
            fonts: Fonts::new(dpi as f32 / 96.0),
            hits: vec![],
            pane_hits: vec![],
            hover: Hit::None,
            pane_hover: Hit::None,
            queue,
            last_auto: Instant::now() - Duration::from_secs(10),
            sig: String::new(),
            has_new: HashSet::new(),
            last_notify: HashMap::new(),
            pending: HashMap::new(),
            flash_pending: HashMap::new(),
            last_notified_id: None,
            hidden_to_tray: start_in_tray,
            avatars,
            ai: ai::AiConfig::load(),
            ai_mtime: ai::AiConfig::modified(),
            contacts_count: contacts::Store::load().contacts.len(),
            scroll: 0,
            list_rect: rc(0, 0, 0, 0),
            tip: create_tip(hwnd),
            suspended: vec![],
            rescale_at: None,
            rescale_queue: VecDeque::new(),
            park_queue: VecDeque::new(),
            park_at: Instant::now(),
            page: None,
            last_scale_check: Instant::now(),
            tick_n: 0,
        };
        APP.with(|a| *a.borrow_mut() = Some(app));

        // khay hệ thống + bắt tín hiệu nhấp nháy của cửa sổ
        tray::add(hwnd, APP_NAME);
        let shell_name = w("SHELLHOOK");
        SHELL_MSG.with(|c| c.set(RegisterWindowMessageW(shell_name.as_ptr())));
        RegisterShellHookWindow(hwnd);
        let tb_name = w("TaskbarCreated");
        TASKBAR_MSG.with(|c| c.set(RegisterWindowMessageW(tb_name.as_ptr())));

        with_app(|a| a.layout());
        if !start_in_tray {
            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
        }
        SetTimer(hwnd, TIMER_TICK, 400, None);
        // nhận tin mở khóa máy (WM_WTSSESSION_CHANGE) để chỉnh lại tỉ lệ cửa sổ Zalo
        windows_sys::Win32::System::RemoteDesktop::WTSRegisterSessionNotification(hwnd, 0);
        watcher::start(hwnd as isize);
        bot::start(hwnd as isize);
        bot::start_oa(hwnd as isize);
        bot::start_page_watcher(hwnd as isize);
        stall::start(hwnd as isize);
        login::start(hwnd as isize);
        wa::start_viewport_keeper();
        if !trial || std::env::var_os("MLC_CAP_NHAT").is_some() {
            update::start(hwnd as isize);
        }
        if let Some(from) = update::updated_from() {
            tray::notify(hwnd, APP_NAME, &format!("Đã tự cập nhật lên bản {APP_VERSION} (từ {from})."));
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        log(&format!("{APP_NAME} đã thoát"));
    }
}

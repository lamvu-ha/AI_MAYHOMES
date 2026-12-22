//! Khởi chạy Zalo Web (chat.zalo.me) trong một "vùng dữ liệu" riêng cho từng tài khoản.
//!
//! Cách tách: chạy Chrome/Edge ở chế độ ứng dụng (`--app`) với `--user-data-dir`
//! trỏ vào thư mục riêng của tài khoản. Trình duyệt tôn trọng tham số này, nên mỗi
//! tài khoản có cookie / phiên đăng nhập riêng. (Zalo PC 26.x bỏ qua biến môi
//! trường APPDATA và chỉ cho chạy một phiên, nên cách cũ không còn dùng được.)
//! Mỗi phiên được gom vào một Job Object để theo dõi toàn bộ tiến trình con và tắt sạch.

use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::Instant;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::{from_w, log, w};

pub const ZALO_WEB_URL: &str = "https://chat.zalo.me/";
pub const WA_WEB_URL: &str = "https://web.whatsapp.com/";

/// Thư mục dữ liệu trình duyệt của một tài khoản: profiles\<id>\ChromeData
pub fn browser_data_dir(profile: &Path) -> PathBuf {
    profile.join("ChromeData")
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Starting,
    Running,
}

pub struct Session {
    pub job: HANDLE,
    pub pid: u32,
    pub hwnd: HWND,
    /// chế độ đã áp dụng cho hwnd: Some(true)=nhúng, Some(false)=gắn kèm
    pub mode: Option<bool>,
    pub orig_style: isize,
    pub orig_exstyle: isize,
    pub state: State,
    pub started: Instant,
    pub hidden_ticks: u32,
    pub unread: u32,
    pub ever_window: bool,
    /// cổng Chrome DevTools Protocol (chỉ nghe 127.0.0.1) để trợ lý AI đọc / gửi tin
    pub debug_port: u16,
}

/// Lấy một cổng TCP còn trống trên 127.0.0.1.
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map(|a| a.port()).unwrap_or(0)
}

impl Session {
    pub fn pids(&self) -> Vec<u32> {
        job_pids(self.job)
    }
}

pub fn job_pids(job: HANDLE) -> Vec<u32> {
    // header (2 x u32) + danh sách ULONG_PTR
    let mut buf = vec![0usize; 1 + 2048];
    let ok = unsafe {
        QueryInformationJobObject(
            job,
            JobObjectBasicProcessIdList,
            buf.as_mut_ptr() as *mut _,
            (buf.len() * std::mem::size_of::<usize>()) as u32,
            null_mut(),
        )
    };
    if ok == 0 {
        return vec![];
    }
    let hdr = buf.as_ptr() as *const u32;
    let n = unsafe { *hdr.add(1) } as usize;
    buf[1..1 + n.min(2048)].iter().map(|&p| p as u32).collect()
}

pub fn start(exe: &Path, profile: &Path, url: &str) -> Result<Session, String> {
    let data = browser_data_dir(profile);
    std::fs::create_dir_all(&data).map_err(|e| format!("Không tạo được thư mục dữ liệu: {e}"))?;

    let debug_port = free_port();
    let debug_arg =
        if debug_port != 0 { format!(" --remote-debugging-port={debug_port}") } else { String::new() };
    let mut cmd = w(&format!(
        "\"{}\" --user-data-dir=\"{}\" --app={url} --no-first-run --no-default-browser-check{debug_arg}",
        exe.display(),
        data.display()
    ));
    let cwd = exe.parent().map(|d| w(&d.to_string_lossy())).unwrap_or_else(|| w(""));

    unsafe {
        let job = CreateJobObjectW(null(), null());
        if job.is_null() {
            return Err("Không tạo được Job Object".into());
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );

        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let ok = CreateProcessW(
            null(),
            cmd.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_SUSPENDED,
            null(), // dùng môi trường hiện tại; tách tài khoản bằng --user-data-dir
            if exe.parent().is_some() { cwd.as_ptr() } else { null() },
            &si,
            &mut pi,
        );
        if ok == 0 {
            let err = GetLastError();
            CloseHandle(job);
            return Err(format!("Không mở được trình duyệt (mã lỗi {err})"));
        }
        if AssignProcessToJobObject(job, pi.hProcess) == 0 {
            log(&format!("AssignProcessToJobObject lỗi {}", GetLastError()));
        }
        ResumeThread(pi.hThread);
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        log(&format!("Đã mở {} pid={} cổng={} profile={}", if url.contains("whatsapp") { "WhatsApp Web" } else { "Zalo Web" }, pi.dwProcessId, debug_port, profile.display()));
        Ok(Session {
            job,
            pid: pi.dwProcessId,
            hwnd: null_mut(),
            mode: None,
            orig_style: 0,
            orig_exstyle: 0,
            state: State::Starting,
            started: Instant::now(),
            hidden_ticks: 0,
            unread: 0,
            ever_window: false,
            debug_port,
        })
    }
}

// ---------------- trình duyệt "mồ côi" ----------------
//
// Chrome tự đăng ký với Windows để được mở lại sau khi Windows Update khởi động lại máy. Vì vậy sau một lần
// cập nhật, Windows mở lại Chrome của từng tài khoản thành cửa sổ rời, nằm ngoài Minhland Chat. Chrome còn mở
// thêm một trang chat.zalo.me thứ hai trong cùng hồ sơ, nên Zalo báo "Bạn đang mở Zalo trên một Tab khác".
// Khi đó, lệnh mở trình duyệt của app chỉ chuyển tiếp sang bản Chrome đang chạy rồi thoát, nên cửa sổ không
// được nhúng và trang Zalo lại bị nhân đôi. Cách xử lý: trước khi mở, tìm trình duyệt đang giữ thư mục dữ liệu
// của tài khoản (Chrome giữ file `lockfile` trong suốt lúc chạy) qua Restart Manager và đóng nó.

/// Các tiến trình trình duyệt đang giữ thư mục dữ liệu `ChromeData` của tài khoản.
pub fn holders(profile: &Path) -> Vec<u32> {
    use windows_sys::Win32::System::RestartManager::*;
    let lock = browser_data_dir(profile).join("lockfile");
    if !lock.exists() {
        return vec![];
    }
    let lock_w = w(&lock.to_string_lossy());
    let mut out = vec![];
    unsafe {
        let mut sess = 0u32;
        let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
        if RmStartSession(&mut sess, 0, key.as_mut_ptr()) != 0 {
            return vec![];
        }
        let files = [lock_w.as_ptr()];
        if RmRegisterResources(sess, 1, files.as_ptr(), 0, null(), 0, null()) == 0 {
            let mut infos: Vec<RM_PROCESS_INFO> = vec![std::mem::zeroed(); 8];
            let (mut needed, mut n, mut reasons) = (0u32, infos.len() as u32, 0u32);
            if RmGetList(sess, &mut needed, &mut n, infos.as_mut_ptr(), &mut reasons) == 0 {
                for i in &infos[..(n as usize).min(infos.len())] {
                    let pid = i.Process.dwProcessId;
                    if pid != 0 && is_browser(&process_path(pid)) {
                        out.push(pid);
                    }
                }
            }
        }
        RmEndSession(sess);
    }
    out
}

fn process_path(pid: u32) -> PathBuf {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return PathBuf::new();
        }
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut n);
        CloseHandle(h);
        if ok == 0 {
            return PathBuf::new();
        }
        PathBuf::from(String::from_utf16_lossy(&buf[..n as usize]))
    }
}

unsafe extern "system" fn close_cb(hwnd: HWND, lp: LPARAM) -> BOOL {
    let pids = &*(lp as *const Vec<u32>);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pids.contains(&pid) && IsWindowVisible(hwnd) != 0 && GetWindow(hwnd, GW_OWNER).is_null() {
        PostMessageW(hwnd, WM_CLOSE, 0, 0);
    }
    1
}

/// Đóng các trình duyệt đang chiếm thư mục dữ liệu của những tài khoản này mà không thuộc phiên nào của app.
/// Đóng êm trước (Chrome kịp lưu cookie đăng nhập), quá `wait_ms` mới buộc tắt. Trả về số trình duyệt đã đóng.
pub fn close_orphans(profiles: &[PathBuf], wait_ms: u64) -> usize {
    let pids: Vec<u32> = profiles.iter().flat_map(|p| holders(p)).collect();
    if pids.is_empty() {
        return 0;
    }
    log(&format!(
        "Thấy {} trình duyệt Zalo chạy ngoài app (thường do Windows tự mở lại sau khi cập nhật) — đóng để mở lại đúng chỗ: pid {:?}",
        pids.len(),
        pids
    ));
    let handles: Vec<HANDLE> = pids
        .iter()
        .map(|&p| unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, p) })
        .filter(|h| !h.is_null())
        .collect();
    unsafe {
        EnumWindows(Some(close_cb), &pids as *const Vec<u32> as LPARAM);
        let deadline = Instant::now() + std::time::Duration::from_millis(wait_ms);
        for &h in &handles {
            let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u32;
            if WaitForSingleObject(h, left) != WAIT_OBJECT_0 {
                TerminateProcess(h, 0);
                WaitForSingleObject(h, 3000);
            }
            CloseHandle(h);
        }
    }
    pids.len()
}

/// Thời gian chờ Chrome tự đóng êm trước khi buộc tắt (thường chỉ mất dưới 1 giây).
pub const CLOSE_WAIT_MS: u64 = 25_000;

/// Yêu cầu trình duyệt tự đóng êm. Quan trọng với WhatsApp: khóa đăng nhập nằm trong localStorage, Chrome chỉ ghi
/// xuống đĩa sau một lúc — buộc tắt là mất phần chưa ghi và WhatsApp bắt quét lại mã QR.
/// Lệnh DevTools chạy ở luồng riêng (không chờ); không gọi được thì đóng cửa sổ như bình thường.
pub fn request_close(s: &Session) {
    let (port, hwnd) = (s.debug_port, s.hwnd as isize);
    std::thread::spawn(move || {
        if port != 0 && crate::cdp::Cdp::close_browser(port).is_ok() {
            return;
        }
        let hwnd = hwnd as HWND;
        unsafe {
            if !hwnd.is_null() && IsWindow(hwnd) != 0 {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
        }
    });
}

/// Nghỉ một nhịp nhưng vẫn nhận tin nhắn các cửa sổ khác gửi thẳng tới luồng này: cửa sổ Chrome nhúng trong app báo
/// cho cửa sổ cha khi đóng, luồng giao diện đứng im thì Chrome phải chờ và không đóng xong được.
fn pause_pumping(ms: u64) {
    unsafe {
        let mut m: MSG = std::mem::zeroed();
        PeekMessageW(&mut m, null_mut(), 0, 0, PM_NOREMOVE | (QS_SENDMESSAGE << 16));
    }
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

/// Chờ tối đa `ms` mili giây cho mọi tiến trình của phiên thoát.
pub fn wait_exit(s: &Session, ms: u64) -> bool {
    let deadline = Instant::now() + std::time::Duration::from_millis(ms);
    while Instant::now() < deadline {
        if job_pids(s.job).is_empty() {
            return true;
        }
        pause_pumping(50);
    }
    job_pids(s.job).is_empty()
}

pub fn stop(s: &Session) {
    request_close(s);
    // đóng êm trước, quá lâu mới buộc tắt
    if !wait_exit(s, CLOSE_WAIT_MS) {
        log(&format!("pid={} chưa tự đóng sau {} giây, buộc tắt", s.pid, CLOSE_WAIT_MS / 1000));
    }
    unsafe {
        TerminateJobObject(s.job, 0);
        // chờ tối đa 3 giây cho các tiến trình thoát hẳn (giải phóng file khóa)
        for _ in 0..30 {
            if job_pids(s.job).is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        CloseHandle(s.job);
    }
}

// ---------------- tìm cửa sổ ----------------

#[derive(Clone, Debug)]
pub struct WinInfo {
    pub hwnd: HWND,
    pub area: i64,
    pub visible: bool,
    pub class: String,
    pub title: String,
}

struct EnumCtx {
    pids: Vec<u32>,
    out: Vec<WinInfo>,
}

unsafe extern "system" fn enum_cb(hwnd: HWND, lp: LPARAM) -> BOOL {
    let ctx = &mut *(lp as *mut EnumCtx);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if !ctx.pids.contains(&pid) {
        return 1;
    }
    if !GetWindow(hwnd, GW_OWNER).is_null() {
        return 1;
    }
    let mut r: RECT = std::mem::zeroed();
    GetWindowRect(hwnd, &mut r);
    let (wd, ht) = ((r.right - r.left) as i64, (r.bottom - r.top) as i64);
    let mut cls = [0u16; 128];
    GetClassNameW(hwnd, cls.as_mut_ptr(), 128);
    let mut title = [0u16; 256];
    GetWindowTextW(hwnd, title.as_mut_ptr(), 256);
    let class = from_w(&cls);
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    if ex & WS_EX_TOOLWINDOW != 0 {
        return 1;
    }
    if class.contains("tooltip") || class.starts_with("IME") || class == "MSCTFIME UI" {
        return 1;
    }
    if wd < 250 || ht < 250 {
        return 1;
    }
    ctx.out.push(WinInfo { hwnd, area: wd * ht, visible: IsWindowVisible(hwnd) != 0, class, title: from_w(&title) });
    1
}

pub fn list_windows(pids: &[u32]) -> Vec<WinInfo> {
    if pids.is_empty() {
        return vec![];
    }
    let mut ctx = EnumCtx { pids: pids.to_vec(), out: vec![] };
    unsafe {
        EnumWindows(Some(enum_cb), &mut ctx as *mut _ as LPARAM);
    }
    ctx.out
}

/// Cửa sổ chính tốt nhất: ưu tiên đang hiện, lớn nhất.
pub fn best_window(pids: &[u32], include_hidden: bool, exclude: HWND) -> Option<WinInfo> {
    let mut v: Vec<WinInfo> = list_windows(pids)
        .into_iter()
        .filter(|x| x.hwnd != exclude)
        .filter(|x| x.visible || (include_hidden && !x.title.is_empty()))
        .collect();
    v.sort_by_key(|x| {
        (std::cmp::Reverse(x.visible), std::cmp::Reverse(x.class == "Chrome_WidgetWin_1"), std::cmp::Reverse(x.area))
    });
    v.into_iter().next()
}

/// "(3) Zalo" -> 3
pub fn parse_unread(title: &str) -> u32 {
    let t = title.trim();
    if let Some(rest) = t.strip_prefix('(') {
        if let Some(end) = rest.find(')') {
            let n = rest[..end].trim_end_matches('+');
            return n.parse().unwrap_or(0);
        }
    }
    0
}

pub fn window_title(hwnd: HWND) -> String {
    let mut title = [0u16; 256];
    unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), 256) };
    from_w(&title)
}

// ---------------- tìm trình duyệt (Chrome / Edge) ----------------

/// Chỉ nhận trình duyệt nhân Chromium hỗ trợ --user-data-dir và --app.
pub fn is_browser(p: &Path) -> bool {
    let n = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    matches!(n.as_str(), "chrome.exe" | "msedge.exe" | "brave.exe")
}

pub fn find_browser(user_choice: Option<&str>) -> Option<PathBuf> {
    if let Some(u) = user_choice {
        let p = PathBuf::from(u);
        if p.is_file() && is_browser(&p) {
            return Some(p);
        }
    }
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let mut c: Vec<PathBuf> = vec![];
    for k in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(p) = env(k) {
            c.push(p.join("Google\\Chrome\\Application\\chrome.exe"));
        }
    }
    for k in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(p) = env(k) {
            c.push(p.join("Microsoft\\Edge\\Application\\msedge.exe"));
        }
    }
    c.into_iter().find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chrome thật, hồ sơ tạm, nhúng vào cửa sổ của luồng này như trong app: phải đóng êm nhanh, không bị buộc tắt.
    /// `cargo test embedded_browser_closes -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn embedded_browser_closes_gracefully() {
        let exe = find_browser(None).expect("chưa cài Chrome/Edge");
        let dir = std::env::temp_dir().join(format!("mlc-close-test-{}", std::process::id()));
        unsafe {
            let cls = w("STATIC");
            let parent = CreateWindowExW(0, cls.as_ptr(), cls.as_ptr(), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 50, 50, 700, 500, null_mut(), null_mut(), null_mut(), null());
            let mut all = vec![];
            for i in 0..3 {
                let mut s = start(&exe, &dir.join(i.to_string()), "about:blank").unwrap();
                for _ in 0..100 {
                    pause_pumping(100);
                    if let Some(x) = best_window(&s.pids(), false, null_mut()) {
                        s.hwnd = x.hwnd;
                        break;
                    }
                }
                assert!(!s.hwnd.is_null());
                let st = GetWindowLongPtrW(s.hwnd, GWL_STYLE);
                SetWindowLongPtrW(s.hwnd, GWL_STYLE, (st & !(WS_POPUP as isize)) | WS_CHILD as isize);
                SetParent(s.hwnd, parent);
                all.push(s);
            }
            pause_pumping(1500);
            let t = Instant::now();
            for s in &all {
                request_close(s);
            }
            for s in &all {
                assert!(wait_exit(s, 10_000), "Chrome không tự đóng êm");
            }
            println!("đóng êm {} trình duyệt: {} ms", all.len(), t.elapsed().as_millis());
            for (i, s) in all.iter().enumerate() {
                let p = std::fs::read_to_string(browser_data_dir(&dir.join(i.to_string())).join("Default").join("Preferences")).unwrap();
                assert!(p.contains("\"exit_type\":\"Normal\""), "Chrome ghi nhận tắt không đúng cách");
                CloseHandle(s.job);
            }
            DestroyWindow(parent);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Chạy một Chrome thật với hồ sơ tạm (ngoài app, như Chrome do Windows mở lại sau khi cập nhật):
    /// `holders` phải thấy nó, `close_orphans` phải đóng được. `cargo test orphan -- --ignored`
    #[test]
    #[ignore]
    fn orphan_browser_is_found_and_closed() {
        let exe = find_browser(None).expect("chưa cài Chrome/Edge");
        let profile = std::env::temp_dir().join(format!("mlc-orphan-test-{}", std::process::id()));
        let data = browser_data_dir(&profile);
        std::fs::create_dir_all(&data).unwrap();
        assert!(holders(&profile).is_empty());
        let mut child = std::process::Command::new(&exe)
            .arg(format!("--user-data-dir={}", data.display()))
            .args(["--app=about:blank", "--no-first-run", "--no-default-browser-check"])
            .spawn()
            .unwrap();
        let mut found = vec![];
        for _ in 0..50 {
            found = holders(&profile);
            if !found.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        assert_eq!(found, vec![child.id()], "phải thấy đúng tiến trình Chrome đang giữ thư mục dữ liệu");
        assert_eq!(close_orphans(std::slice::from_ref(&profile), 5000), 1);
        assert!(child.try_wait().unwrap().is_some(), "Chrome phải đã thoát");
        assert!(holders(&profile).is_empty());
        let _ = std::fs::remove_dir_all(&profile);
    }
}

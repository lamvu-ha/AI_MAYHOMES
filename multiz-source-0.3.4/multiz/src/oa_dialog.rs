//! Hộp thoại "Zalo OA API": kết nối API chính thức của OA (App ID, Secret Key, cấp quyền OAuth),
//! kiểm tra kết nối, và xem / sửa / gửi các tin AI soạn sẵn ở chế độ "Chỉ gợi ý".

use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::EM_SETCUEBANNER;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::ai::{AiConfig, Mode};
use crate::cdp::Cdp;
use crate::gfx::*;
use crate::oa::{self, Draft, OaAuth};
use crate::util::{log, w};

const SS_LEFT: u32 = 0x0000;
const SS_NOPREFIX: u32 = 0x0080;
const ES_PASSWORD_X: u32 = 0x0020;
const LBS_NOTIFY_X: u32 = 0x0001;
const LBN_SELCHANGE_X: u32 = 1;

const ID_CONNECT: i32 = 3101;
const ID_CHECK: i32 = 3102;
const ID_DISCONNECT: i32 = 3103;
const ID_USE_TOKEN: i32 = 3104;
const ID_LIST: i32 = 3105;
const ID_SEND: i32 = 3106;
const ID_DROP: i32 = 3107;
const ID_CLOSE: i32 = 3108;
const ID_HELP: i32 = 3109;
const WM_TASK_DONE: u32 = 0x8000 + 41;
const TIMER_DRAFTS: usize = 7;

const CW: i32 = 760;
const CH: i32 = 700;
const LX: i32 = 24;
const LW: i32 = 150;
const FX: i32 = 180;
const FW: i32 = 556;

pub const DEFAULT_CALLBACK: &str = "https://ai.minhland.com/zalo-oa-callback";

/// kết quả việc chạy nền: (loại việc, kết quả)
static DONE: Mutex<Vec<(&'static str, Result<String, String>)>> = Mutex::new(Vec::new());
static CANCEL: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);

struct Dlg {
    sc: f32,
    done: bool,
    font: HFONT,
    font_b: HFONT,
    acc: String,
    port: u16,
    status: HWND,
    app_id: HWND,
    secret: HWND,
    callback: HWND,
    token: HWND,
    list: HWND,
    text: HWND,
    btns: Vec<HWND>,
    grays: Vec<HWND>,
    drafts: Vec<Draft>,
    sel_user: String,
    ok_status: bool,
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

unsafe fn msg(hwnd: HWND, t: &str, icon: u32) {
    let tt = w(t);
    let c = w("Zalo OA API");
    MessageBoxW(hwnd, tt.as_ptr(), c.as_ptr(), MB_OK | icon);
}

fn mode_name(m: Mode) -> &'static str {
    match m {
        Mode::Off => "Tắt",
        Mode::Suggest => "Chỉ gợi ý",
        Mode::Auto => "Tự động",
    }
}

fn status_text(acc: &str) -> (String, bool) {
    let a = oa::load(acc);
    let mode = AiConfig::load().account(acc).mode;
    let ai = format!("Trợ lý AI của tài khoản này: {} (đổi trong nút \"Trợ lý AI\").", mode_name(mode));
    if !a.connected() {
        return (format!("Chưa kết nối API.\n{ai}"), false);
    }
    let left = (a.expires_at - oa::now_secs()) / 3600;
    let who = if !a.oa_name.is_empty() { a.oa_name.clone() } else if !a.oa_id.is_empty() { format!("OA {}", a.oa_id) } else { "OA".into() };
    let pkg = if a.package.is_empty() { String::new() } else { format!(" · gói {}", a.package) };
    let tok = if left > 0 { format!("mã truy cập còn ~{left} giờ, tự làm mới") } else { "mã truy cập sẽ được làm mới ở lần gọi tới".into() };
    let err = if a.last_error.is_empty() { String::new() } else { format!("\nLỗi gần nhất: {}", a.last_error) };
    (format!("Đã kết nối: {who}{pkg} · {tok}.\n{ai}{err}"), a.last_error.is_empty())
}

unsafe fn refresh_status(d: &mut Dlg) {
    let (t, ok) = status_text(&d.acc);
    d.ok_status = ok;
    set_text(d.status, &t);
    InvalidateRect(d.status, null(), 1);
}

/// Nạp lại danh sách bản nháp; giữ khách đang chọn. `force_text`: luôn nạp lại nội dung ô soạn.
unsafe fn refresh_drafts(d: &mut Dlg, force_text: bool) {
    let list = oa::drafts(&d.acc);
    let same = list.len() == d.drafts.len() && list.iter().zip(&d.drafts).all(|(a, b)| a.user_id == b.user_id && a.created == b.created);
    if same && !force_text {
        return;
    }
    d.drafts = list;
    SendMessageW(d.list, LB_RESETCONTENT, 0, 0);
    for x in &d.drafts {
        let img = if x.images.is_empty() { String::new() } else { format!(" · {} ảnh", x.images.len()) };
        let label = w(&format!("{} — {}{img}", x.name, x.created.get(11..16).unwrap_or(&x.created)));
        SendMessageW(d.list, LB_ADDSTRING, 0, label.as_ptr() as LPARAM);
    }
    let idx = d.drafts.iter().position(|x| x.user_id == d.sel_user).or(if d.drafts.is_empty() { None } else { Some(0) });
    match idx {
        Some(i) => {
            SendMessageW(d.list, LB_SETCURSEL, i, 0);
            let changed = d.sel_user != d.drafts[i].user_id;
            if changed || force_text {
                d.sel_user = d.drafts[i].user_id.clone();
                set_text(d.text, &d.drafts[i].text);
            }
        }
        None => {
            d.sel_user.clear();
            set_text(d.text, "");
        }
    }
}

fn collect_auth(acc: &str, app_id: &str, secret: &str, callback: &str) -> Result<OaAuth, String> {
    let mut a = oa::load(acc);
    let app_id = app_id.trim();
    let secret = secret.trim();
    let callback = callback.trim();
    if app_id.is_empty() || !app_id.chars().all(|c| c.is_ascii_digit()) {
        return Err("App ID là dãy số, xem ở developers.zalo.me → ứng dụng của bạn → Thông tin ứng dụng.".into());
    }
    if secret.is_empty() {
        return Err("Hãy nhập Secret Key của ứng dụng (cùng trang với App ID).".into());
    }
    if !callback.starts_with("https://") && !callback.starts_with("http://") {
        return Err("Callback URL phải bắt đầu bằng https://".into());
    }
    if a.app_id != app_id {
        // đổi ứng dụng: mã cũ không còn giá trị
        a.access_token.clear();
        a.refresh_token.clear();
        a.expires_at = 0;
    }
    a.app_id = app_id.to_string();
    a.secret_key = secret.to_string();
    a.callback_url = callback.to_string();
    Ok(a)
}

fn run_task(hwnd: HWND, kind: &'static str, f: impl FnOnce() -> Result<String, String> + Send + 'static) {
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let target = hwnd as isize;
    std::thread::spawn(move || {
        let r = f();
        BUSY.store(false, Ordering::SeqCst);
        if let Ok(mut v) = DONE.lock() {
            v.push((kind, r));
        }
        unsafe { PostMessageW(target as HWND, WM_TASK_DONE, 0, 0) };
    });
}

const CALLBACK_HTML: &str = r#"<!doctype html><html><head><meta charset="utf-8"><title>Minhland Chat</title>
<meta http-equiv="refresh" content="3;url=https://oa.zalo.me/manage/oa"></head>
<body style="font-family:Segoe UI,sans-serif;padding:48px;color:#1f2937">
<h2>Đã nhận quyền truy cập Zalo OA</h2><p>Minhland Chat đang hoàn tất kết nối. Trang sẽ quay lại trang quản lý OA sau vài giây…</p>
</body></html>"#;

/// Cấp quyền OAuth ngay trong cửa sổ OA đang nhúng (đã đăng nhập Zalo).
fn connect_flow(acc: String, port: u16, auth: OaAuth) -> Result<String, String> {
    if port == 0 {
        return Err("Tài khoản OA chưa mở. Hãy mở tài khoản (chuột phải → Mở Zalo), đăng nhập rồi thử lại.".into());
    }
    oa::save(&acc, &auth)?;
    let p = oa::new_pkce();
    let url = oa::permission_url(&auth.app_id, &auth.callback_url, &p);
    let mut cdp = Cdp::connect_where(port, |u| !u.starts_with("devtools://") && !u.starts_with("chrome-extension://"), "Không thấy cửa sổ trang OA")?;
    let prefix = auth.callback_url.split(['?', '#']).next().unwrap_or("").to_string();
    log(&format!("Zalo OA [{acc}]: mở trang cấp quyền, chờ chuyển về {prefix}"));
    let back = cdp.catch_redirect(&url, &prefix, CALLBACK_HTML, Duration::from_secs(300), &CANCEL);
    let got = match back {
        Ok(u) => u,
        Err(e) => {
            let _ = cdp.navigate(oa::OA_MANAGER_URL);
            return Err(format!("Chưa nhận được quyền: {e}"));
        }
    };
    let code = crate::https::query_param(&got, "code").unwrap_or_default();
    let state = crate::https::query_param(&got, "state").unwrap_or_default();
    if code.is_empty() {
        let why = crate::https::query_param(&got, "error_description")
            .or_else(|| crate::https::query_param(&got, "error"))
            .unwrap_or_else(|| "Zalo không trả về mã cấp quyền".into());
        let _ = cdp.navigate(oa::OA_MANAGER_URL);
        return Err(format!("Không được cấp quyền: {why}"));
    }
    if !state.is_empty() && state != p.state {
        return Err("Mã cấp quyền không khớp phiên (state). Hãy thử lại.".into());
    }
    let a = oa::exchange_code(&acc, auth, &code, &p.verifier)?;
    Ok(format!("Đã kết nối API với {}.", if a.oa_name.is_empty() { "Zalo OA".to_string() } else { a.oa_name }))
}

fn check_flow(acc: String) -> Result<String, String> {
    let d = oa::get_oa(&acc)?;
    let name = d["name"].as_str().unwrap_or("?");
    let mut out = format!("Kết nối tốt.\nOA: {name}\nOA ID: {}", d["oa_id"].as_str().map(String::from).unwrap_or_else(|| d["oa_id"].to_string()));
    if let Some(p) = d["package_name"].as_str() {
        out.push_str(&format!("\nGói: {p}"));
    }
    if let Some(n) = d["num_follower"].as_i64() {
        out.push_str(&format!("\nNgười quan tâm: {n}"));
    }
    match oa::recent_chats(&acc, 0, 10) {
        Ok(v) => {
            let mut names: Vec<String> = vec![];
            for m in &v {
                let n = m.user_name();
                if !n.is_empty() && !names.contains(&n) {
                    names.push(n);
                }
            }
            out.push_str(&format!("\nĐọc được tin gần đây: {} tin ({}).", v.len(), names.join(", ")));
        }
        Err(e) => out.push_str(&format!("\nChưa đọc được tin nhắn: {e}\n(Gói OA có thể chưa mở quyền dùng API tin nhắn.)")),
    }
    Ok(out)
}

unsafe fn on_command(hwnd: HWND, id: i32, code: u32) {
    match id {
        ID_CONNECT | ID_USE_TOKEN => {
            let Some((acc, port, app, sec, cb, tok)) = DLG.with(|dd| {
                dd.borrow().as_ref().map(|d| (d.acc.clone(), d.port, get_text(d.app_id), get_text(d.secret), get_text(d.callback), get_text(d.token)))
            }) else {
                return;
            };
            let auth = match collect_auth(&acc, &app, &sec, &cb) {
                Ok(a) => a,
                Err(e) => return msg(hwnd, &e, MB_ICONWARNING),
            };
            if BUSY.load(Ordering::SeqCst) {
                return msg(hwnd, "Đang làm việc khác, chờ chút nhé.", MB_ICONINFORMATION);
            }
            CANCEL.store(false, Ordering::SeqCst);
            if id == ID_CONNECT {
                DLG.with(|dd| {
                    if let Ok(d) = dd.try_borrow() {
                        if let Some(d) = d.as_ref() {
                            set_text(d.status, "Đang mở trang cấp quyền của Zalo trong cửa sổ OA…\nHãy chọn OA và bấm \"Cho phép\" ở khung bên phải (hộp thoại này có thể kéo sang bên).");
                        }
                    }
                });
                run_task(hwnd, "connect", move || connect_flow(acc, port, auth));
            } else {
                if tok.trim().len() < 20 {
                    return msg(hwnd, "Dán refresh token của OA vào ô bên trái nút này.", MB_ICONWARNING);
                }
                run_task(hwnd, "token", move || {
                    oa::save(&acc, &auth)?;
                    let a = oa::use_refresh_token(&acc, auth, &tok)?;
                    Ok(format!("Đã kết nối API với {}.", if a.oa_name.is_empty() { "Zalo OA".to_string() } else { a.oa_name }))
                });
            }
        }
        ID_CHECK => {
            let Some(acc) = DLG.with(|dd| dd.borrow().as_ref().map(|d| d.acc.clone())) else { return };
            run_task(hwnd, "check", move || check_flow(acc));
        }
        ID_DISCONNECT => {
            let Some(acc) = DLG.with(|dd| dd.borrow().as_ref().map(|d| d.acc.clone())) else { return };
            let q = w("Ngắt kết nối API? AI sẽ không đọc / trả lời tin của OA nữa cho tới khi bạn kết nối lại.");
            let c = w("Zalo OA API");
            if MessageBoxW(hwnd, q.as_ptr(), c.as_ptr(), MB_YESNO | MB_ICONQUESTION) == IDYES {
                oa::disconnect(&acc);
                DLG.with(|dd| {
                    if let Some(d) = dd.borrow_mut().as_mut() {
                        refresh_status(d);
                    }
                });
            }
        }
        ID_LIST if code == LBN_SELCHANGE_X => {
            DLG.with(|dd| {
                if let Some(d) = dd.borrow_mut().as_mut() {
                    let i = SendMessageW(d.list, LB_GETCURSEL, 0, 0);
                    if i >= 0 && (i as usize) < d.drafts.len() {
                        d.sel_user = d.drafts[i as usize].user_id.clone();
                        set_text(d.text, &d.drafts[i as usize].text);
                    }
                }
            });
        }
        ID_SEND => {
            let Some(draft) = DLG.with(|dd| {
                dd.borrow().as_ref().and_then(|d| {
                    d.drafts.iter().find(|x| x.user_id == d.sel_user).cloned().map(|mut x| {
                        x.text = get_text(d.text);
                        x
                    })
                })
            }) else {
                return msg(hwnd, "Chưa có bản nháp nào được chọn.", MB_ICONINFORMATION);
            };
            if draft.text.trim().is_empty() && draft.images.is_empty() {
                return msg(hwnd, "Nội dung trống.", MB_ICONWARNING);
            }
            run_task(hwnd, "send", move || crate::bot::send_draft(&draft));
        }
        ID_DROP => {
            DLG.with(|dd| {
                if let Some(d) = dd.borrow_mut().as_mut() {
                    if !d.sel_user.is_empty() {
                        oa::remove_draft(&d.acc, &d.sel_user);
                        d.sel_user.clear();
                        refresh_drafts(d, true);
                    }
                }
            });
        }
        ID_HELP => msg(
            hwnd,
            "Chuẩn bị (một lần):\n\
             1. Vào developers.zalo.me → tạo / mở ứng dụng → liên kết với OA của bạn.\n\
             2. Trong ứng dụng → Official Account → Thiết lập chung: khai báo \"Official Account Callback Url\" đúng như ô Callback URL ở đây \
             (trang đó không cần chạy thật: Minhland Chat tự bắt mã khi Zalo chuyển về). Nếu Zalo yêu cầu xác thực tên miền, dùng một tên miền bạn quản lý.\n\
             3. Bật các quyền (API) tin nhắn / người dùng cho ứng dụng.\n\
             4. Chép App ID và Secret Key vào đây, bấm \"Kết nối với Zalo OA\", chọn OA và bấm Cho phép ở khung bên phải.\n\n\
             Cách khác: dùng công cụ API Explorer của Zalo lấy refresh token của OA rồi dán vào ô bên dưới.\n\n\
             Lưu ý: gửi tin tư vấn qua API phụ thuộc gói dịch vụ OA và chỉ trong thời hạn Zalo cho phép sau lần khách nhắn gần nhất.",
            MB_ICONINFORMATION,
        ),
        ID_CLOSE => DLG.with(|d| {
            if let Some(d) = d.borrow_mut().as_mut() {
                d.done = true;
            }
        }),
        _ => {}
    }
}

unsafe fn on_task_done(hwnd: HWND) {
    let items: Vec<(&'static str, Result<String, String>)> = DONE.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default();
    for (kind, r) in items {
        DLG.with(|dd| {
            if let Some(d) = dd.borrow_mut().as_mut() {
                refresh_status(d);
                if kind == "send" && r.is_ok() {
                    d.sel_user.clear();
                    refresh_drafts(d, true);
                }
                if kind == "token" && r.is_ok() {
                    set_text(d.token, "");
                }
            }
        });
        match r {
            Ok(t) => msg(hwnd, &t, MB_ICONINFORMATION),
            Err(e) => msg(hwnd, &e, MB_ICONWARNING),
        }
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
                        cv.text(rc(s(sc, LX), s(sc, 12), cr.right - s(sc, 24), s(sc, 42)), "Kết nối API Zalo OA", d.font_b, 0x111827, DT_SINGLELINE | DT_VCENTER);
                        let ly = s(sc, 392);
                        cv.fill_rect(rc(s(sc, LX), ly, cr.right - s(sc, 24), ly + 1), 0xE6E8EB);
                        cv.text(
                            rc(s(sc, LX), s(sc, 402), cr.right - s(sc, 24), s(sc, 430)),
                            "Tin AI soạn sẵn (chế độ \"Chỉ gợi ý\") — sửa nếu cần rồi bấm Gửi",
                            d.font_b,
                            0x111827,
                            DT_SINGLELINE | DT_VCENTER,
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
            let (gray, status, ok) = DLG.with(|d| {
                d.try_borrow()
                    .ok()
                    .and_then(|d| d.as_ref().map(|d| (d.grays.contains(&ctl), d.status == ctl, d.ok_status)))
                    .unwrap_or((false, false, false))
            });
            SetBkColor(wp as HDC, cref(0xFFFFFF));
            let col = if status { if ok { 0x047857 } else { 0x92400E } } else if gray { 0x6B7280 } else { 0x1F2937 };
            SetTextColor(wp as HDC, cref(col));
            GetStockObject(WHITE_BRUSH) as LRESULT
        }
        WM_TIMER if wp == TIMER_DRAFTS => {
            DLG.with(|dd| {
                if let Ok(mut d) = dd.try_borrow_mut() {
                    if let Some(d) = d.as_mut() {
                        refresh_drafts(d, false);
                    }
                }
            });
            0
        }
        WM_TASK_DONE => {
            on_task_done(hwnd);
            0
        }
        WM_COMMAND => {
            on_command(hwnd, (wp & 0xFFFF) as i32, ((wp >> 16) & 0xFFFF) as u32);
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

/// Mở hộp thoại cho tài khoản OA `acc` (cổng DevTools của cửa sổ OA, 0 nếu chưa mở).
pub fn open(owner: HWND, acc: &str, name: &str, port: u16) {
    if DLG.with(|d| d.try_borrow().map(|d| d.is_some()).unwrap_or(true)) {
        return; // đang mở
    }
    if let Ok(mut v) = DONE.lock() {
        v.clear();
    }
    unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = w("MinhlandChatOaDialog");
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
        let title = w(&format!("Zalo OA API · {name}"));
        let dlg = CreateWindowExW(WS_EX_DLGMODALFRAME, cls.as_ptr(), title.as_ptr(), style, x, y, ww, wh, owner, null_mut(), hinst, null());
        let font = make_font(s(sc, 14), 400, "Segoe UI");
        let font_b = make_font(s(sc, 16), 600, "Segoe UI");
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
        let note = |t: &str, x: i32, y: i32, wd: i32, ht: i32| mk("STATIC", t, SS_LEFT | SS_NOPREFIX, x, y, wd, ht, -1);
        let edit = |x: i32, y: i32, wd: i32, extra: u32| mk("EDIT", "", WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32 | extra, x, y, wd, 28, 0);
        let btn = |t: &str, x: i32, y: i32, wd: i32, id: i32| mk("BUTTON", t, WS_TABSTOP | BS_PUSHBUTTON as u32, x, y, wd, 32, id);

        let status = note("", LX, 50, CW - LX * 2, 58);
        label("App ID", LX, 116, LW);
        let app_id = edit(FX, 116, 260, 0);
        btn("Hướng dẫn…", CW - LX - 120, 114, 120, ID_HELP);
        label("Secret Key", LX, 154, LW);
        let secret = edit(FX, 154, FW, ES_PASSWORD_X);
        label("Callback URL", LX, 192, LW);
        let callback = edit(FX, 192, FW, 0);
        let n1 = note(
            "Khai báo đúng địa chỉ này trong ứng dụng ở developers.zalo.me (Official Account → Thiết lập chung). Trang không cần tồn tại: Minhland Chat tự bắt mã cấp quyền.",
            FX,
            226,
            FW,
            38,
        );
        let b1 = btn("Kết nối với Zalo OA", FX, 272, 190, ID_CONNECT);
        let b2 = btn("Kiểm tra", FX + 200, 272, 110, ID_CHECK);
        let b3 = btn("Ngắt kết nối", FX + 320, 272, 130, ID_DISCONNECT);
        label("Refresh token", LX, 320, LW);
        let token = edit(FX, 320, FW - 140, ES_PASSWORD_X);
        let cue = w("không bắt buộc — dán từ API Explorer nếu không dùng nút Kết nối");
        SendMessageW(token, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
        let b4 = btn("Dùng token này", FX + FW - 130, 318, 130, ID_USE_TOKEN);
        let n2 = note("Khóa và mã truy cập được mã hoá bằng tài khoản Windows của bạn, chỉ lưu trên máy này.", FX, 356, FW, 22);

        let list = mk("LISTBOX", "", WS_TABSTOP | WS_BORDER | WS_VSCROLL | LBS_NOTIFY_X, LX, 438, 250, 196, ID_LIST);
        let text = mk(
            "EDIT",
            "",
            WS_TABSTOP | WS_BORDER | WS_VSCROLL | ES_MULTILINE as u32 | ES_WANTRETURN as u32 | ES_AUTOVSCROLL as u32,
            LX + 262,
            438,
            CW - LX * 2 - 262,
            196,
            0,
        );
        let n3 = note("Các tin cách nhau bằng một dòng trống sẽ gửi thành từng tin riêng.", LX, CH - 54, 330, 40);
        let b5 = btn("Bỏ bản nháp", CW - LX - 110 * 3 - 20, CH - 52, 110, ID_DROP);
        let b6 = btn("Gửi", CW - LX - 110 * 2 - 10, CH - 52, 110, ID_SEND);
        btn("Đóng", CW - LX - 110, CH - 52, 110, ID_CLOSE);

        let a = oa::load(acc);
        set_text(app_id, &a.app_id);
        set_text(secret, &a.secret_key);
        set_text(callback, if a.callback_url.is_empty() { DEFAULT_CALLBACK } else { &a.callback_url });

        let mut d = Dlg {
            sc,
            done: false,
            font,
            font_b,
            acc: acc.to_string(),
            port,
            status,
            app_id,
            secret,
            callback,
            token,
            list,
            text,
            btns: vec![b1, b2, b3, b4, b5, b6],
            grays: vec![n1, n2, n3],
            drafts: vec![],
            sel_user: String::new(),
            ok_status: false,
        };
        refresh_status(&mut d);
        refresh_drafts(&mut d, true);
        DLG.with(|dd| *dd.borrow_mut() = Some(d));
        SetTimer(dlg, TIMER_DRAFTS, 3000, None);

        // không khóa cửa sổ chính: bạn cần bấm "Cho phép" trên trang Zalo ở khung bên phải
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
        CANCEL.store(true, Ordering::SeqCst);
        KillTimer(dlg, TIMER_DRAFTS);
        DestroyWindow(dlg);
        if let Some(d) = DLG.with(|d| d.borrow_mut().take()) {
            let _ = d.btns;
            DeleteObject(d.font as _);
            DeleteObject(d.font_b as _);
        }
    }
}

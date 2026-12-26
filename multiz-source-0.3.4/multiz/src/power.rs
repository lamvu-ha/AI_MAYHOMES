//! Công tắc AI dùng chung (trang "Bật / tắt AI"):
//!   • tắt / bật AI cho từng nhóm tài khoản — tắt là AI không gửi gì ở tài khoản đó (trả lời khách, chăm khách, chiến dịch,
//!     gửi tin chủ động); mọi cài đặt giữ nguyên nên bật lại là chạy như cũ;
//!   • tắt hẳn AI: mọi tài khoản dừng và Ollama gỡ mô hình khỏi bộ nhớ card màn hình; bật lại thì nạp lại mô hình.
//!
//! Lưu ở %LOCALAPPDATA%\MinhlandChat\switch.json nên app khởi động lại vẫn giữ nguyên.

use std::collections::HashSet;
use std::net::{Shutdown, TcpStream};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::ai::{AiConfig, Connection, Mode};
use crate::util::{data_root, log, w};

/// Lỗi trả về cho mọi lượt gọi AI khi đang tắt hẳn.
pub const OFF_MSG: &str = "AI đang tắt hẳn (bật lại ở trang \"Bật / tắt AI\")";

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
struct Data {
    /// tắt hẳn AI cho cả app
    all_off: bool,
    /// id các tài khoản đang tắt AI
    off: HashSet<String>,
    /// id các tài khoản đã tích ở trang "Bật / tắt AI" (nhớ cho lần sau)
    ticked: HashSet<String>,
}

fn read(p: &Path) -> Data {
    std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn write(p: &Path, d: &Data) -> std::io::Result<()> {
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(d)?)?;
    std::fs::rename(&tmp, p)
}

static DATA: Mutex<Option<Data>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Data) -> R) -> R {
    let p = data_root().join("switch.json");
    let mut g = DATA.lock().unwrap_or_else(|e| e.into_inner());
    let d = g.get_or_insert_with(|| read(&p));
    let old = d.clone();
    let r = f(d);
    if *d != old {
        if let Err(e) = write(&p, d) {
            log(&format!("Không lưu được trạng thái bật / tắt AI: {e}"));
        }
    }
    r
}

pub fn all_off() -> bool {
    with(|d| d.all_off)
}

/// Tài khoản này bị tắt riêng ở trang "Bật / tắt AI" (không tính tắt hẳn)?
pub fn account_off(acc: &str) -> bool {
    with(|d| d.off.contains(acc))
}

/// AI không được gửi gì ở tài khoản này (tắt riêng, hoặc đang tắt hẳn)?
pub fn is_off(acc: &str) -> bool {
    with(|d| d.all_off || d.off.contains(acc))
}

pub fn set_account(acc: &str, on: bool) {
    with(|d| {
        if on {
            d.off.remove(acc);
        } else {
            d.off.insert(acc.to_string());
        }
    });
}

pub fn ticked() -> Vec<String> {
    with(|d| d.ticked.iter().cloned().collect())
}

pub fn set_ticked(ids: Vec<String>) {
    with(|d| d.ticked = ids.into_iter().collect());
}

// ---------------- trạng thái từng tài khoản ----------------

/// AI đang làm gì ở một tài khoản (chưa tính tắt hẳn).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Acc {
    Auto,
    Suggest,
    /// không tự trả lời, nhưng còn chiến dịch / gửi tin chủ động / chăm khách đang chạy
    SendOnly,
    Off,
    /// WhatsApp vừa đăng nhập lại (hold.rs)
    Held,
}

impl Acc {
    pub fn label(self) -> &'static str {
        match self {
            Acc::Auto => "Bật · tự động trả lời",
            Acc::Suggest => "Bật · chỉ gợi ý",
            Acc::SendOnly => "Bật · chỉ gửi tin đã đặt lịch",
            Acc::Off => "Tắt",
            Acc::Held => "Dừng: vừa đăng nhập lại",
        }
    }

    pub fn on(self) -> bool {
        matches!(self, Acc::Auto | Acc::Suggest | Acc::SendOnly)
    }
}

fn state(held: bool, off: bool, mode: Mode, sending: bool) -> Acc {
    match mode {
        _ if held => Acc::Held,
        _ if off => Acc::Off,
        Mode::Auto => Acc::Auto,
        Mode::Suggest => Acc::Suggest,
        Mode::Off if sending => Acc::SendOnly,
        Mode::Off => Acc::Off,
    }
}

/// Có việc gửi đang chạy (chiến dịch, gửi tin chủ động, chăm khách)?
pub fn sending(acc: &str) -> bool {
    crate::campaign::is_running(acc) || crate::broadcast::is_running(acc) || crate::nurture::active_count(acc) > 0
}

pub fn state_of(cfg: &AiConfig, acc: &str) -> Acc {
    state(crate::hold::is_held(acc), account_off(acc), cfg.mode_of(acc), sending(acc))
}

/// Trước khi bật một việc gửi (chiến dịch, gửi tin chủ động, chăm khách) ở tài khoản đang tắt AI: hỏi bật lại.
/// Trả về true = được chạy.
pub fn confirm(hwnd: HWND, acc: &str, name: &str) -> bool {
    let say = |t: &str, flags: u32| {
        let (t, c) = (w(t), w("AI đang tắt"));
        unsafe { MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), flags) }
    };
    if all_off() {
        say("AI đang tắt hẳn nên chưa chạy được.\n\nBấm \"Bật / tắt AI\" ở cột trái, bật lại AI rồi thử lại.", MB_OK | MB_ICONINFORMATION);
        return false;
    }
    if account_off(acc) {
        let q = format!("AI của \"{name}\" đang tắt.\n\nBật lại để chạy luôn? AI cũng sẽ làm tiếp các việc khác của tài khoản này như trước khi tắt.");
        if say(&q, MB_YESNO | MB_ICONQUESTION) != IDYES {
            return false;
        }
        set_account(acc, true);
        log(&format!("Bật lại AI của {name}"));
    }
    true
}

// ---------------- các lượt gọi AI đang chạy ----------------

/// Kết nối tới Ollama đang chờ AI viết, để tắt hẳn thì ngắt ngay (Ollama tự hủy lượt viết khi kết nối bị ngắt).
static CALLS: Mutex<Vec<(u64, TcpStream)>> = Mutex::new(Vec::new());
static NEXT_CALL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub struct Call(u64);

impl Drop for Call {
    fn drop(&mut self) {
        CALLS.lock().unwrap_or_else(|e| e.into_inner()).retain(|(id, _)| *id != self.0);
    }
}

/// Ghi nhận một lượt gọi AI trên kết nối `s`. Đang tắt hẳn thì không cho gọi. Kiểm tra trong khóa CALLS: hoặc lượt này
/// thấy AI đã tắt, hoặc `abort_calls` thấy lượt này.
pub fn register(s: &TcpStream) -> Result<Call, String> {
    let mut c = CALLS.lock().unwrap_or_else(|e| e.into_inner());
    if all_off() {
        return Err(OFF_MSG.into());
    }
    let id = NEXT_CALL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    c.push((id, s.try_clone().map_err(|e| e.to_string())?));
    Ok(Call(id))
}

fn abort_calls() {
    for (_, s) in CALLS.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let _ = s.shutdown(Shutdown::Both);
    }
}

// ---------------- tắt hẳn / bật lại ----------------

#[derive(Clone, PartialEq, Debug, Default)]
pub enum Work {
    #[default]
    Idle,
    Stopping,
    Starting,
}

static WORK: Mutex<Work> = Mutex::new(Work::Idle);
/// kết quả lần tắt / bật gần nhất, hiện ở trang "Bật / tắt AI"
static NOTE: Mutex<String> = Mutex::new(String::new());

pub fn work() -> Work {
    WORK.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn note() -> String {
    NOTE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_note(s: String) {
    *NOTE.lock().unwrap_or_else(|e| e.into_inner()) = s;
}

/// Nhận việc nếu đang rảnh (bấm hai lần liền thì lần sau bị bỏ qua).
fn begin(to: Work) -> bool {
    let mut g = WORK.lock().unwrap_or_else(|e| e.into_inner());
    if *g != Work::Idle {
        return false;
    }
    *g = to;
    set_note(String::new());
    true
}

/// Kết thúc việc: ghi kết quả, báo giao diện vẽ lại.
fn finish(hwnd: isize, title: &str, note: String) {
    log(&format!("{title}: {note}"));
    set_note(note.clone());
    *WORK.lock().unwrap_or_else(|e| e.into_inner()) = Work::Idle;
    crate::bot::push_event(hwnd, title.into(), note);
}

fn base(conn: &Connection) -> String {
    conn.ollama_url.trim().trim_end_matches('/').to_string()
}

/// Ollama chạy ngay trên máy này? (Ollama ở máy khác thì có thể máy khác cũng đang dùng: không tự gỡ mô hình.)
fn is_local(url: &str) -> bool {
    let host = url.trim().trim_start_matches("http://").split(['/', ':']).next().unwrap_or("").to_ascii_lowercase();
    matches!(host.as_str(), "127.0.0.1" | "localhost" | "0.0.0.0")
}

/// Các mô hình Ollama đang giữ trong bộ nhớ: (tên, số byte trên card màn hình).
fn loaded(url: &str) -> Result<Vec<(String, u64)>, String> {
    let (st, body) = crate::http::get(&format!("{url}/api/ps"), Duration::from_secs(5))?;
    if st != 200 {
        return Err(format!("Ollama trả về {st}"));
    }
    parse_loaded(&body)
}

fn parse_loaded(body: &str) -> Result<Vec<(String, u64)>, String> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    let list = v["models"].as_array().cloned().unwrap_or_default();
    Ok(list.iter().filter_map(|m| Some((m["name"].as_str()?.to_string(), m["size_vram"].as_u64().unwrap_or(0)))).collect())
}

/// Bộ nhớ card màn hình mô hình AI đang chiếm (byte); None = không hỏi được / Ollama ở máy khác.
pub fn gpu_used() -> Option<u64> {
    let url = base(&AiConfig::load().connection);
    if !is_local(&url) {
        return None;
    }
    loaded(&url).ok().map(|v| v.iter().map(|m| m.1).sum())
}

pub fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1024f64.powi(3)).replace('.', ",")
}

/// Tắt hẳn AI: dừng mọi tài khoản ngay, ngắt lượt đang viết, rồi gỡ mô hình khỏi bộ nhớ (chạy nền).
pub fn stop_all(hwnd: isize) {
    if !begin(Work::Stopping) {
        return;
    }
    with(|d| d.all_off = true);
    abort_calls();
    log("Tắt hẳn AI: mọi tài khoản dừng, đang gỡ mô hình khỏi bộ nhớ");
    std::thread::spawn(move || {
        let conn = AiConfig::load().connection;
        let url = base(&conn);
        let note = if !is_local(&url) {
            "AI đã dừng ở mọi tài khoản. Mô hình chạy ở máy khác nên không gỡ (máy khác có thể đang dùng).".to_string()
        } else {
            match unload(&url) {
                Ok(0) => "AI đã dừng ở mọi tài khoản. Mô hình không chiếm card màn hình.".into(),
                Ok(b) => format!("AI đã dừng ở mọi tài khoản. Đã trả lại {} bộ nhớ card màn hình.", gb(b)),
                Err(e) => format!("AI đã dừng ở mọi tài khoản, nhưng chưa gỡ được mô hình khỏi card màn hình: {e}"),
            }
        };
        finish(hwnd, "Đã tắt hẳn AI", note);
    });
}

/// Bảo Ollama gỡ mọi mô hình, chờ tới khi gỡ xong. Trả về số byte card màn hình đã trả lại.
fn unload(url: &str) -> Result<u64, String> {
    let before = match loaded(url) {
        Ok(v) => v,
        Err(_) if !alive(url) => return Ok(0), // Ollama không chạy: không giữ gì
        Err(e) => return Err(e),
    };
    let until = Instant::now() + Duration::from_secs(60);
    let mut left = before.clone();
    while !left.is_empty() {
        if Instant::now() > until {
            return Err(format!("Ollama vẫn giữ {}", left.iter().map(|m| m.0.as_str()).collect::<Vec<_>>().join(", ")));
        }
        // gửi lại mỗi vòng: mô hình có thể vừa được nạp lại bởi một lượt gọi dở lúc tắt
        for (m, _) in &left {
            let body = serde_json::json!({ "model": m, "keep_alive": 0 }).to_string();
            crate::http::post_json(&format!("{url}/api/generate"), &body, Duration::from_secs(20))?;
        }
        std::thread::sleep(Duration::from_millis(700));
        left = loaded(url)?;
    }
    Ok(before.iter().map(|m| m.1).sum())
}

fn alive(url: &str) -> bool {
    crate::http::get(&format!("{url}/api/version"), Duration::from_secs(3)).map(|(st, _)| st == 200).unwrap_or(false)
}

/// Bật lại AI: mở Ollama nếu chưa chạy, nạp mô hình xong mới cho các tài khoản chạy (chạy nền).
pub fn start_all(hwnd: isize) {
    if !begin(Work::Starting) {
        return;
    }
    log("Bật lại AI: đang nạp mô hình");
    std::thread::spawn(move || {
        let t = Instant::now();
        let conn = AiConfig::load().connection;
        let r = if conn.is_cloud() { Ok(()) } else { load(&conn) };
        match r {
            Ok(()) => {
                with(|d| d.all_off = false);
                let n = format!("AI chạy lại như trước khi tắt (khởi động mất {} giây).", t.elapsed().as_secs());
                finish(hwnd, "Đã bật lại AI", n);
            }
            Err(e) => finish(hwnd, "Chưa bật lại được AI", format!("{e}. AI vẫn đang tắt, bạn thử bật lại sau.")),
        }
    });
}

fn load(conn: &Connection) -> Result<(), String> {
    let url = base(conn);
    if !alive(&url) {
        if !is_local(&url) {
            return Err(format!("Không kết nối được tới Ollama ở {url}"));
        }
        launch_ollama()?;
        let until = Instant::now() + Duration::from_secs(60);
        while !alive(&url) {
            if Instant::now() > until {
                return Err("Đã mở Ollama nhưng sau 1 phút vẫn chưa chạy".into());
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    // không gửi tùy chọn nào: phải giống lượt gọi thật, nếu không Ollama lại nạp thêm lần nữa
    let body = serde_json::json!({ "model": conn.model }).to_string();
    let (st, resp) = crate::http::post_json(&format!("{url}/api/generate"), &body, Duration::from_secs(900))?;
    if st != 200 {
        return Err(format!("Ollama không nạp được mô hình {} ({st}: {})", conn.model, resp.chars().take(160).collect::<String>()));
    }
    Ok(())
}

fn launch_ollama() -> Result<(), String> {
    let dir = std::env::var("LOCALAPPDATA").map_err(|e| e.to_string())?;
    let exe = Path::new(&dir).join("Programs").join("Ollama").join("ollama app.exe");
    if !exe.is_file() {
        return Err("Ollama chưa chạy và không tìm thấy chương trình Ollama trên máy".into());
    }
    log("Ollama chưa chạy: đang mở");
    std::process::Command::new(exe).spawn().map(|_| ()).map_err(|e| format!("không mở được Ollama: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_state() {
        assert_eq!(state(false, false, Mode::Auto, false), Acc::Auto);
        assert_eq!(state(false, true, Mode::Auto, true), Acc::Off, "tắt ở công tắc chung thì tắt cả chiến dịch");
        assert_eq!(state(false, false, Mode::Off, true), Acc::SendOnly);
        assert_eq!(state(false, false, Mode::Off, false), Acc::Off);
        assert_eq!(state(true, false, Mode::Auto, true), Acc::Held, "WhatsApp vừa đăng nhập lại vẫn phải tự cho chạy riêng");
        assert!(!Acc::Held.on() && !Acc::Off.on() && Acc::Suggest.on());
    }

    #[test]
    fn local_ollama_only() {
        assert!(is_local("http://127.0.0.1:11434"));
        assert!(is_local("http://localhost:11434/"));
        assert!(!is_local("http://192.168.1.20:11434"));
    }

    #[test]
    fn reads_loaded_models() {
        let v = parse_loaded(r#"{"models":[{"name":"a","size":9,"size_vram":8},{"name":"b","size":2}]}"#).unwrap();
        assert_eq!(v, vec![("a".to_string(), 8), ("b".to_string(), 0)]);
        assert!(parse_loaded(r#"{"models":[]}"#).unwrap().is_empty());
        assert_eq!(gb(9_448_928_051), "8,8 GB");
    }

    #[test]
    fn survives_restart() {
        let p = std::env::temp_dir().join(format!("mlc-switch-{}.json", std::process::id()));
        let d = Data { all_off: true, off: ["a".to_string()].into(), ticked: ["b".to_string()].into() };
        write(&p, &d).unwrap();
        assert_eq!(read(&p), d);
        let _ = std::fs::remove_file(&p);
    }
}

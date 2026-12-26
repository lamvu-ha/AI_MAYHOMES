//! Tự cập nhật qua GitHub Releases.
//!
//! Máy làm app: `phat-hanh.ps1` tăng phiên bản, build, ký rồi đưa `MinhlandChat.exe` + `latest.json` lên một bản
//! phát hành trên GitHub (kho `REPO`, chỉ chứa file exe, không có mã nguồn).
//! Máy dùng app: đọc `latest.json` của bản phát hành mới nhất ngay khi mở app rồi cứ CHECK_EVERY giây một lần. Có bản mới
//! hơn thì tải về, kiểm tra chữ ký (ECDSA P-256; khóa bí mật chỉ nằm ở máy làm app, nên không ai tráo được file giả) và
//! mã SHA-256, rồi thay:
//!   • vừa mở app: thay luôn, trước khi mở các tài khoản (`opening`);
//!   • bạn bấm "Cập nhật ngay" (cột trái, hoặc Cài đặt): thay ngay khi lượt nhắn tin đang dở xong;
//!   • còn lại: TỰ thay (không hỏi) khi máy rảnh: không ai thao tác chuột / bàn phím AUTO_IDLE_SECS giây, không đang mở
//!     trang cấu hình, không có lượt nhắn tin / AI soạn tin / tin chờ gửi nốt nào đang dở.
//! Lúc thay: dừng các vòng nhắn tin ở giữa hai lượt, đổi tên
//! exe đang chạy thành `.old`, chép bản mới vào đúng chỗ cũ, mở bản mới và tắt bản cũ. Bản mới gặp lỗi nghiêm trọng
//! trong 3 phút đầu -> tự quay lại bản cũ và không cập nhật lên bản đó nữa.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;
use windows_sys::core::PCWSTR;
use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::Security::Cryptography::*;
use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE};
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::https;
use crate::util::{data_root, log};
use crate::APP_VERSION;

/// Kho GitHub chứa các bản phát hành, dạng "tên-tài-khoản/tên-kho". Để trống = tắt tự cập nhật.
pub const REPO: &str = "lamvu-ha/minhland-chat-releases";
/// Khóa công khai để kiểm tra chữ ký (BCRYPT_ECCPUBLIC_BLOB, base64), tạo bằng `--release-keygen`.
const PUBKEY: &str = "RUNTMSAAAADu27WfWjB8xQfqCuoDZYq1mzTs70rxgZpDcQZXkuZYwGZ0iiIHvafENNogaS8k46akSlhwdJXmI5vVxF/Exo8N";

/// Báo giao diện: bản mới đã sẵn sàng và máy đang rảnh — thay bản mới ngay (luồng giao diện).
pub const WM_UPDATE_READY: u32 = 0x8000 + 70;

/// Chỉ tự cập nhật khi không ai thao tác chuột / bàn phím trong chừng này giây (không tắt app ngay trước mặt bạn).
const AUTO_IDLE_SECS: u64 = 60;
/// Kiểm tra bản mới mỗi chừng này giây.
const CHECK_EVERY: u64 = 120;
/// Mở app: chờ kết quả kiểm tra bản mới tối đa chừng này giây rồi mới mở các tài khoản.
const OPENING_CHECK_SECS: u64 = 8;
/// Mở app và thấy có bản mới: chờ tải + thay tối đa chừng này giây.
const OPENING_APPLY_SECS: u64 = 60;
/// Sau khi dừng các vòng nhắn tin, chờ lượt đang dở xong tối đa chừng này giây; quá thì cho chạy lại, thử lần sau.
const HOLD_WAIT_SECS: u64 = 120;

/// Thời gian "thử" bản mới: lỗi nghiêm trọng trong khoảng này thì quay lại bản cũ.
const PROBATION_SECS: u64 = 180;

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Manifest {
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
    pub notes: String,
    pub sig: String,
}

/// Bản mới đã tải và kiểm tra xong, chờ máy rảnh để thay.
static READY: Mutex<Option<(Manifest, PathBuf)>> = Mutex::new(None);
static PROBATION: AtomicBool = AtomicBool::new(false);
/// bạn bấm "Cập nhật ngay": không chờ máy rảnh
static NOW: AtomicBool = AtomicBool::new(false);
/// giao diện chưa thay được lúc này (đang mở trang cấu hình / hộp hỏi)
static DECLINED: AtomicBool = AtomicBool::new(false);
/// đang trong giai đoạn "vừa mở app, xem có bản mới không" tới lúc này
static OPENING: Mutex<Option<Instant>> = Mutex::new(None);

fn set_opening(secs: Option<u64>) {
    *OPENING.lock().unwrap_or_else(|e| e.into_inner()) = secs.map(|s| Instant::now() + Duration::from_secs(s));
}

/// Vừa mở app và đang kiểm tra / thay bản mới: khoan mở các tài khoản (khỏi mở rồi lại phải đóng).
pub fn opening() -> bool {
    OPENING.lock().unwrap_or_else(|e| e.into_inner()).map(|t| Instant::now() < t).unwrap_or(false)
}

/// Bản mới đã tải xong, chờ thay (để hiện nút "Cập nhật").
pub fn ready_version() -> Option<String> {
    READY.lock().ok().and_then(|r| r.as_ref().map(|(m, _)| m.version.trim().to_string()))
}

/// Bạn bấm "Cập nhật ngay": kiểm tra bản mới (nếu chưa tải) và thay luôn.
pub fn update_now() {
    NOW.store(true, Ordering::SeqCst);
}

pub fn updating_now() -> bool {
    NOW.load(Ordering::SeqCst)
}

/// Nơi lấy bản mới. Bản debug: đặt MLC_CAP_NHAT để thử cập nhật từ máy chủ giả.
fn source() -> String {
    if cfg!(debug_assertions) {
        if let Ok(u) = std::env::var("MLC_CAP_NHAT") {
            return u;
        }
    }
    format!("https://github.com/{REPO}/releases/latest/download")
}

fn dir() -> PathBuf {
    data_root().join("update")
}

fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s: OsString = p.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn parse_ver(v: &str) -> Vec<u32> {
    v.trim().trim_start_matches('v').split('.').map(|x| x.trim().parse().unwrap_or(0)).collect()
}

/// `a` mới hơn `b` không (so từng số: 0.4.10 > 0.4.9).
pub fn newer(a: &str, b: &str) -> bool {
    let (x, y) = (parse_ver(a), parse_ver(b));
    for i in 0..x.len().max(y.len()) {
        let (p, q) = (x.get(i).copied().unwrap_or(0), y.get(i).copied().unwrap_or(0));
        if p != q {
            return p > q;
        }
    }
    false
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Nội dung được ký: tên app, phiên bản và mã SHA-256 của file exe.
fn signed_message(version: &str, sha: &str) -> Vec<u8> {
    format!("minhland-chat|{}|{}", version.trim(), sha.trim().to_lowercase()).into_bytes()
}

/// Bản bị lỗi lúc mới chạy (đã quay lại bản cũ): không mời cập nhật lên bản này nữa.
fn skipped() -> String {
    std::fs::read_to_string(dir().join("skip.txt")).unwrap_or_default().trim().to_string()
}

// ---------------- ký / kiểm tra chữ ký (CNG của Windows, không cần thư viện ngoài) ----------------

struct Key(BCRYPT_KEY_HANDLE);
impl Drop for Key {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { BCryptDestroyKey(self.0) };
        }
    }
}

fn st(code: i32, what: &str) -> Result<(), String> {
    if code == 0 {
        Ok(())
    } else {
        Err(format!("{what} lỗi (mã {:#x})", code as u32))
    }
}

fn export(k: &Key, kind: PCWSTR) -> Result<Vec<u8>, String> {
    unsafe {
        let mut n = 0u32;
        st(BCryptExportKey(k.0, null_mut(), kind, null_mut(), 0, &mut n, 0), "xuất khóa")?;
        let mut v = vec![0u8; n as usize];
        st(BCryptExportKey(k.0, null_mut(), kind, v.as_mut_ptr(), n, &mut n, 0), "xuất khóa")?;
        v.truncate(n as usize);
        Ok(v)
    }
}

fn import(blob: &[u8], kind: PCWSTR) -> Result<Key, String> {
    unsafe {
        let mut k = Key(null_mut());
        st(BCryptImportKeyPair(BCRYPT_ECDSA_P256_ALG_HANDLE, null_mut(), kind, &mut k.0, blob.as_ptr(), blob.len() as u32, 0), "nạp khóa")?;
        Ok(k)
    }
}

fn verify(msg: &[u8], sig_b64: &str) -> bool {
    let (Some(pk), Some(sig)) = (https::unb64(PUBKEY), https::unb64(sig_b64.trim())) else {
        return false;
    };
    if pk.is_empty() || sig.len() != 64 {
        return false;
    }
    let Ok(k) = import(&pk, BCRYPT_ECCPUBLIC_BLOB) else {
        return false;
    };
    let hash = https::sha256(msg);
    unsafe { BCryptVerifySignature(k.0, null(), hash.as_ptr(), 32, sig.as_ptr(), 64, 0) == 0 }
}

/// Tạo cặp khóa mới: khóa bí mật mã hóa bằng DPAPI (chỉ tài khoản Windows này mở được) ghi vào `key_file`,
/// trả về khóa công khai (base64) để dán vào `PUBKEY`.
fn keygen(key_file: &Path) -> Result<String, String> {
    if key_file.exists() {
        return Err(format!("{} đã có, không ghi đè (xóa tay nếu thật sự muốn tạo khóa mới)", key_file.display()));
    }
    let k = unsafe {
        let mut k = Key(null_mut());
        st(BCryptGenerateKeyPair(BCRYPT_ECDSA_P256_ALG_HANDLE, &mut k.0, 256, 0), "tạo khóa")?;
        st(BCryptFinalizeKeyPair(k.0, 0), "tạo khóa")?;
        k
    };
    let private = export(&k, BCRYPT_ECCPRIVATE_BLOB)?;
    let public = https::b64(&export(&k, BCRYPT_ECCPUBLIC_BLOB)?);
    std::fs::write(key_file, https::protect(&https::b64(&private))).map_err(|e| format!("ghi {}: {e}", key_file.display()))?;
    std::fs::write(with_suffix(key_file, ".pub"), &public).map_err(|e| e.to_string())?;
    Ok(public)
}

fn sign(key_file: &Path, msg: &[u8]) -> Result<String, String> {
    let raw = std::fs::read_to_string(key_file).map_err(|e| format!("đọc {}: {e}", key_file.display()))?;
    let private = https::unb64(&https::unprotect(raw.trim()))
        .filter(|v| !v.is_empty())
        .ok_or("không mở được tệp khóa (chỉ mở được trên đúng máy và tài khoản Windows đã tạo khóa)")?;
    let k = import(&private, BCRYPT_ECCPRIVATE_BLOB)?;
    let hash = https::sha256(msg);
    let mut out = vec![0u8; 64];
    let mut n = 0u32;
    unsafe { st(BCryptSignHash(k.0, null(), hash.as_ptr(), 32, out.as_mut_ptr(), 64, &mut n, 0), "ký")? };
    out.truncate(n as usize);
    Ok(https::b64(&out))
}

/// Tạo `latest.json` cho một bản phát hành (đã ký). Tự kiểm tra lại chữ ký bằng khóa công khai trong app.
fn write_manifest(exe: &Path, version: &str, key_file: &Path, out: &Path, notes_file: Option<&Path>) -> Result<(), String> {
    if REPO.is_empty() || PUBKEY.is_empty() {
        return Err("chưa đặt REPO / PUBKEY trong src/update.rs".into());
    }
    let data = std::fs::read(exe).map_err(|e| format!("đọc {}: {e}", exe.display()))?;
    let sha = hex(&https::sha256(&data));
    let msg = signed_message(version, &sha);
    let sig = sign(key_file, &msg)?;
    if !verify(&msg, &sig) {
        return Err("chữ ký không khớp khóa công khai PUBKEY trong app (tệp khóa khác?)".into());
    }
    let notes = notes_file.map(|p| std::fs::read_to_string(p).unwrap_or_default()).unwrap_or_default();
    let m = json!({
        "version": version.trim(),
        "url": format!("https://github.com/{REPO}/releases/download/v{}/MinhlandChat.exe", version.trim()),
        "sha256": sha,
        "size": data.len(),
        "notes": notes.trim_start_matches('\u{feff}').trim(),
        "sig": sig,
    });
    std::fs::write(out, serde_json::to_string_pretty(&m).unwrap_or_default()).map_err(|e| e.to_string())
}

/// Lệnh dòng lệnh cho việc phát hành (không mở giao diện). Trả về mã thoát nếu là lệnh phát hành.
/// - `--release-keygen <tệp khóa>`
/// - `--release-sign <exe> <phiên bản> <tệp khóa> <latest.json> [<tệp ghi chú>]`
///
/// Lỗi ghi vào `<tệp cuối>.err` (app không có cửa sổ dòng lệnh).
pub fn cli() -> Option<i32> {
    let a: Vec<String> = std::env::args().collect();
    let (r, err_file) = match a.get(1).map(|s| s.as_str()) {
        Some("--release-keygen") if a.len() >= 3 => (keygen(Path::new(&a[2])).map(|_| ()), with_suffix(Path::new(&a[2]), ".err")),
        Some("--release-sign") if a.len() >= 6 => (
            write_manifest(Path::new(&a[2]), &a[3], Path::new(&a[4]), Path::new(&a[5]), a.get(6).map(Path::new)),
            with_suffix(Path::new(&a[5]), ".err"),
        ),
        _ => return None,
    };
    let _ = std::fs::remove_file(&err_file);
    match r {
        Ok(()) => Some(0),
        Err(e) => {
            let _ = std::fs::write(&err_file, &e);
            Some(1)
        }
    }
}

// ---------------- máy dùng app: kiểm tra, tải, hỏi, thay file ----------------

fn arg_after(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1).cloned())
}

/// Gọi đầu `main` (trước khi kiểm tra "chỉ chạy một bản"): chờ bản cũ tắt hẳn, dọn file sau lần cập nhật trước,
/// bật giai đoạn thử nếu vừa cập nhật.
pub fn on_start() {
    if let Some(pid) = arg_after("--after-pid").and_then(|p| p.parse::<u32>().ok()) {
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                // bản cũ đóng êm các tài khoản (tối đa ~5 giây); quá 60 giây thì buộc tắt
                if WaitForSingleObject(h, 60_000) != 0 {
                    TerminateProcess(h, 0);
                    WaitForSingleObject(h, 5_000);
                }
                CloseHandle(h);
            }
        }
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let old = with_suffix(&exe, ".old");
    let _ = std::fs::remove_file(with_suffix(&exe, ".bad"));
    match arg_after("--updated-from") {
        Some(from) => {
            PROBATION.store(true, Ordering::SeqCst);
            log(&format!("Tự cập nhật: đã lên bản {APP_VERSION} (từ {from}), đang chạy thử {} phút", PROBATION_SECS / 60));
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(PROBATION_SECS));
                PROBATION.store(false, Ordering::SeqCst);
                let _ = std::fs::remove_file(&old);
                if let Ok(rd) = std::fs::read_dir(dir()) {
                    for e in rd.flatten() {
                        if e.file_name().to_string_lossy().ends_with(".exe") {
                            let _ = std::fs::remove_file(e.path());
                        }
                    }
                }
                log(&format!("Tự cập nhật: bản {APP_VERSION} chạy ổn, đã xóa bản cũ"));
            });
        }
        None => {
            let _ = std::fs::remove_file(&old);
        }
    }
}

/// Gọi trong panic hook: bản vừa cập nhật lỗi nghiêm trọng lúc mới chạy -> trả bản cũ về chỗ cũ và mở lại.
pub fn on_panic() {
    if !PROBATION.swap(false, Ordering::SeqCst) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let old = with_suffix(&exe, ".old");
    let bad = with_suffix(&exe, ".bad");
    if !old.exists() {
        return;
    }
    let _ = std::fs::remove_file(&bad);
    if std::fs::rename(&exe, &bad).is_err() {
        return;
    }
    if std::fs::rename(&old, &exe).is_err() {
        let _ = std::fs::rename(&bad, &exe);
        return;
    }
    let _ = std::fs::create_dir_all(dir());
    let _ = std::fs::write(dir().join("skip.txt"), APP_VERSION);
    log(&format!("Tự cập nhật: bản {APP_VERSION} bị lỗi lúc mới chạy — đã quay lại bản cũ và sẽ không cập nhật lên bản này nữa"));
    let _ = std::process::Command::new(&exe).args(["--after-pid", &std::process::id().to_string()]).spawn();
}

/// Đọc `latest.json`; có bản mới hơn thì tải, kiểm tra và giữ sẵn. Trả về true khi có bản chờ cập nhật.
fn check() -> Result<bool, String> {
    if READY.lock().map(|r| r.is_some()).unwrap_or(false) {
        return Ok(true);
    }
    let url = format!("{}/latest.json", source());
    let (code, body) = https::request("GET", &url, &[], &[], Duration::from_secs(30))?;
    if code == 404 {
        return Ok(false); // chưa có bản phát hành nào
    }
    if code != 200 {
        return Err(format!("đọc thông tin bản mới lỗi HTTP {code}"));
    }
    let m: Manifest = serde_json::from_str(&body).map_err(|e| format!("latest.json không đọc được: {e}"))?;
    if !newer(&m.version, APP_VERSION) || m.version.trim() == skipped() {
        return Ok(false);
    }
    if !verify(&signed_message(&m.version, &m.sha256), &m.sig) {
        return Err(format!("bản {} có chữ ký không hợp lệ — bỏ qua", m.version));
    }
    let file_url = if source().contains("github.com") { m.url.clone() } else { format!("{}/MinhlandChat.exe", source()) };
    let (code, data) = https::request_bytes("GET", &file_url, &[], &[], Duration::from_secs(300))?;
    if code != 200 {
        return Err(format!("tải bản {} lỗi HTTP {code}", m.version));
    }
    if hex(&https::sha256(&data)) != m.sha256.trim().to_lowercase() {
        return Err(format!("file tải về của bản {} không khớp mã kiểm tra — bỏ qua", m.version));
    }
    std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    let path = dir().join(format!("MinhlandChat-{}.exe", m.version.trim()));
    std::fs::write(&path, &data).map_err(|e| format!("lưu bản mới: {e}"))?;
    log(&format!(
        "Tự cập nhật: đã tải và kiểm tra bản {} ({} KB) — sẽ thay khi bạn bấm \"Cập nhật\" hoặc khi máy rảnh (không thao tác {} giây, không có tin đang gửi)",
        m.version,
        data.len() / 1024,
        AUTO_IDLE_SECS
    ));
    if let Ok(mut r) = READY.lock() {
        *r = Some((m, path));
    }
    Ok(true)
}

/// Luồng kiểm tra bản mới: ngay khi mở app, rồi cứ CHECK_EVERY giây một lần, hoặc ngay khi bạn bấm "Cập nhật ngay".
pub fn start(hwnd: isize) {
    if REPO.is_empty() || PUBKEY.is_empty() {
        return;
    }
    // vừa tự cập nhật xong thì khỏi kiểm tra lại ngay
    let fresh = updated_from().is_some();
    if !fresh {
        set_opening(Some(OPENING_CHECK_SECS));
    }
    std::thread::spawn(move || {
        if fresh {
            pause();
        }
        let mut last_err = String::new();
        loop {
            let r = check();
            let asked = updating_now();
            match r {
                Ok(true) => {
                    // còn trong lúc mở app: thay luôn, chưa có tài khoản nào mở
                    let at_open = opening();
                    if at_open {
                        set_opening(Some(OPENING_APPLY_SECS));
                    } else {
                        let v = ready_version().unwrap_or_default();
                        let text = if asked { "Đang cập nhật, app sẽ tự mở lại.".to_string() } else { "Bấm \"Cập nhật\" ở cuối cột trái để lên ngay, hoặc app tự lên khi máy rảnh.".into() };
                        crate::bot::push_event(hwnd, format!("Có bản mới {v}"), text);
                    }
                    wait_and_apply(hwnd, at_open);
                    set_opening(None);
                }
                Ok(false) => {
                    set_opening(None);
                    last_err.clear();
                    if asked {
                        crate::bot::push_event(hwnd, "Đang dùng bản mới nhất".into(), format!("Minhland Chat {APP_VERSION}"));
                    }
                }
                Err(e) => {
                    set_opening(None);
                    if asked {
                        crate::bot::push_event(hwnd, "Chưa cập nhật được".into(), e.clone());
                    }
                    if e != last_err {
                        log(&format!("Tự cập nhật: {e}"));
                        last_err = e;
                    }
                }
            }
            if asked {
                NOW.store(false, Ordering::SeqCst);
            }
            pause();
        }
    });
}

/// Nghỉ giữa hai lần kiểm tra; bạn bấm "Cập nhật ngay" thì dậy luôn.
fn pause() {
    let until = Instant::now() + Duration::from_secs(CHECK_EVERY);
    while Instant::now() < until && !updating_now() {
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Đủ điều kiện thay bản mới chưa; Err = lý do phải chờ. `now`: bạn bấm cập nhật ngay / vừa mở app — chỉ chờ lượt đang dở.
fn quiet(now: bool) -> Result<(), String> {
    if crate::power::work() != crate::power::Work::Idle {
        return Err("đang tắt / bật AI".into());
    }
    if now {
        return if crate::bot::step_running() { Err("đang chạy một lượt nhắn tin".into()) } else { Ok(()) };
    }
    let idle = crate::bot::user_idle_secs();
    if idle < AUTO_IDLE_SECS {
        return Err(format!("máy đang có người dùng (thao tác cách đây {idle} giây)"));
    }
    crate::bot::busy_for_update().map_err(String::from)
}

/// Chờ đủ điều kiện, dừng các vòng nhắn tin ở giữa hai lượt rồi nhờ luồng giao diện thay bản mới. Trả về khi đã nhờ
/// thay (app sắp tắt) mà sau 10 phút vẫn chạy (thay lỗi) — lần kiểm tra sau thử lại.
fn wait_and_apply(hwnd: isize, at_open: bool) {
    let mut last_why = String::new();
    loop {
        let now = at_open || updating_now();
        if now {
            crate::bot::hold_for_update(true); // không bắt đầu thêm lượt nào, chỉ chờ lượt đang dở
        }
        if let Err(why) = quiet(now) {
            // ghi lý do khi đổi kiểu (không ghi liên tục)
            let kind = why.split(" (").next().unwrap_or("").to_string();
            if kind != last_why {
                log(&format!("Tự cập nhật: chờ — {why}"));
                last_why = kind;
            }
            std::thread::sleep(Duration::from_secs(1));
            continue;
        }
        // dừng các vòng nhắn tin, chờ lượt đang dở (nếu có) xong
        crate::bot::hold_for_update(true);
        let until = Instant::now() + Duration::from_secs(HOLD_WAIT_SECS);
        while quiet(now).is_err() && Instant::now() < until && (now || crate::bot::user_idle_secs() >= AUTO_IDLE_SECS) {
            std::thread::sleep(Duration::from_millis(500));
        }
        if quiet(now).is_err() {
            if !now {
                crate::bot::hold_for_update(false);
            }
            std::thread::sleep(Duration::from_secs(5));
            continue;
        }
        DECLINED.store(false, Ordering::SeqCst);
        unsafe { PostMessageW(hwnd as HWND, WM_UPDATE_READY, now as usize, 0) };
        let until = Instant::now() + Duration::from_secs(600);
        while Instant::now() < until && !DECLINED.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(500));
        }
        crate::bot::hold_for_update(false);
        if DECLINED.load(Ordering::SeqCst) {
            // đang mở trang cấu hình / hộp hỏi: lát nữa thử lại
            for _ in 0..10 {
                if updating_now() && !now {
                    break;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            continue;
        }
        // vẫn còn chạy: thay bản mới lỗi (đã ghi log) — lần kiểm tra sau thử tiếp
        return;
    }
}

/// (Luồng giao diện) Thay bản mới đã tải và mở lại app. Lỗi thì ghi log, các vòng nhắn tin chạy tiếp như cũ.
/// `in_use`: đang mở trang cấu hình hoặc hộp hỏi — chưa thay, để không mất nội dung đang nhập.
pub fn apply_ready(in_use: bool) {
    if in_use {
        DECLINED.store(true, Ordering::SeqCst);
        return;
    }
    let ready = READY.lock().ok().and_then(|r| r.clone());
    let Some((m, path)) = ready else {
        crate::bot::hold_for_update(false);
        return;
    };
    if let Err(e) = apply(&path, &m.version) {
        log(&format!("Tự cập nhật: lỗi — {e}"));
        crate::bot::hold_for_update(false);
    }
}

/// Bản vừa tự cập nhật lên (mở bằng `--updated-from <bản cũ>`): trả về bản cũ để báo cho bạn biết.
pub fn updated_from() -> Option<String> {
    arg_after("--updated-from")
}

fn apply(new_exe: &Path, version: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let old = with_suffix(&exe, ".old");
    let _ = std::fs::remove_file(&old);
    // Windows cho đổi tên file exe đang chạy (không cho ghi đè), nên đổi tên rồi chép bản mới vào chỗ cũ
    std::fs::rename(&exe, &old).map_err(|e| format!("không đổi tên được bản đang chạy: {e}"))?;
    if let Err(e) = std::fs::copy(new_exe, &exe) {
        let _ = std::fs::rename(&old, &exe);
        return Err(format!("không chép được bản mới: {e}"));
    }
    let pid = std::process::id().to_string();
    let mut args = vec!["--after-pid", &pid, "--updated-from", APP_VERSION];
    if crate::actions::in_tray() {
        args.push("--tray"); // đang chạy ẩn dưới khay thì bản mới cũng chạy ẩn
    }
    if let Err(e) = std::process::Command::new(&exe).args(&args).spawn() {
        let _ = std::fs::remove_file(&exe);
        let _ = std::fs::rename(&old, &exe);
        return Err(format!("không mở được bản mới: {e}"));
    }
    log(&format!("Tự cập nhật: {APP_VERSION} -> {version}, tắt bản cũ để bản mới chạy"));
    crate::actions::close_all_and_quit();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_order() {
        assert!(newer("0.4.1", "0.4.0"));
        assert!(newer("0.4.10", "0.4.9"));
        assert!(newer("v0.5", "0.4.99"));
        assert!(!newer("0.4.0", "0.4.0"));
        assert!(!newer("0.3.9", "0.4.0"));
    }

    #[test]
    fn sign_and_verify_roundtrip() {
        let dir = std::env::temp_dir().join(format!("mlc-key-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let key = dir.join("k.txt");
        let public = keygen(&key).unwrap();
        let msg = signed_message("9.9.9", "abc");
        let sig = sign(&key, &msg).unwrap();
        let pk = https::unb64(&public).unwrap();
        let k = import(&pk, BCRYPT_ECCPUBLIC_BLOB).unwrap();
        let hash = https::sha256(&msg);
        let raw = https::unb64(&sig).unwrap();
        assert_eq!(unsafe { BCryptVerifySignature(k.0, null(), hash.as_ptr(), 32, raw.as_ptr(), 64, 0) }, 0);
        let bad = https::sha256(&signed_message("9.9.9", "abd"));
        assert_ne!(unsafe { BCryptVerifySignature(k.0, null(), bad.as_ptr(), 32, raw.as_ptr(), 64, 0) }, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! Tự cập nhật qua GitHub Releases.
//!
//! Máy làm app: `phat-hanh.ps1` tăng phiên bản, build, ký rồi đưa `MinhlandChat.exe` + `latest.json` lên một bản
//! phát hành trên GitHub (kho `REPO`, chỉ chứa file exe, không có mã nguồn).
//! Máy dùng app: 2 phút sau khi mở rồi cứ 6 giờ một lần, đọc `latest.json` của bản phát hành mới nhất. Có bản mới hơn
//! thì tải về, kiểm tra chữ ký (ECDSA P-256; khóa bí mật chỉ nằm ở máy làm app, nên không ai tráo được file giả) và
//! mã SHA-256, rồi hỏi người dùng. Đồng ý -> đổi tên exe đang chạy thành `.old`, chép bản mới vào đúng chỗ cũ, mở bản
//! mới và tắt bản cũ. Bản mới gặp lỗi nghiêm trọng trong 3 phút đầu -> tự quay lại bản cũ và không mời bản đó nữa.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use windows_sys::core::PCWSTR;
use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::Security::Cryptography::*;
use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE};
use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, PostMessageW, IDYES, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_YESNO};

use crate::https;
use crate::util::{data_root, log, w};
use crate::{APP_NAME, APP_VERSION};

/// Kho GitHub chứa các bản phát hành, dạng "tên-tài-khoản/tên-kho". Để trống = tắt tự cập nhật.
pub const REPO: &str = "lamvu-ha/minhland-chat-releases";
/// Khóa công khai để kiểm tra chữ ký (BCRYPT_ECCPUBLIC_BLOB, base64), tạo bằng `--release-keygen`.
const PUBKEY: &str = "RUNTMSAAAADu27WfWjB8xQfqCuoDZYq1mzTs70rxgZpDcQZXkuZYwGZ0iiIHvafENNogaS8k46akSlhwdJXmI5vVxF/Exo8N";

/// Báo giao diện: đã tải và kiểm tra xong bản mới, hỏi người dùng.
pub const WM_UPDATE_READY: u32 = 0x8000 + 70;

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

/// Bản mới đã tải và kiểm tra xong, chờ người dùng đồng ý.
static READY: Mutex<Option<(Manifest, PathBuf)>> = Mutex::new(None);
static PROBATION: AtomicBool = AtomicBool::new(false);
static ASKING: AtomicBool = AtomicBool::new(false);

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
    let url = format!("https://github.com/{REPO}/releases/latest/download/latest.json");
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
    let (code, data) = https::request_bytes("GET", &m.url, &[], &[], Duration::from_secs(300))?;
    if code != 200 {
        return Err(format!("tải bản {} lỗi HTTP {code}", m.version));
    }
    if hex(&https::sha256(&data)) != m.sha256.trim().to_lowercase() {
        return Err(format!("file tải về của bản {} không khớp mã kiểm tra — bỏ qua", m.version));
    }
    std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    let path = dir().join(format!("MinhlandChat-{}.exe", m.version.trim()));
    std::fs::write(&path, &data).map_err(|e| format!("lưu bản mới: {e}"))?;
    log(&format!("Tự cập nhật: đã tải và kiểm tra bản {} ({} KB), chờ bạn đồng ý cập nhật", m.version, data.len() / 1024));
    if let Ok(mut r) = READY.lock() {
        *r = Some((m, path));
    }
    Ok(true)
}

/// Luồng kiểm tra bản mới: 2 phút sau khi mở, rồi cứ 6 giờ một lần.
pub fn start(hwnd: isize) {
    if REPO.is_empty() || PUBKEY.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(120));
        let mut last_err = String::new();
        loop {
            match check() {
                Ok(true) => unsafe {
                    PostMessageW(hwnd as HWND, WM_UPDATE_READY, 0, 0);
                },
                Ok(false) => {}
                Err(e) => {
                    if e != last_err {
                        log(&format!("Tự cập nhật: {e}"));
                        last_err = e;
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(6 * 3600));
        }
    });
}

fn msgbox(hwnd: HWND, text: &str, flags: u32) -> i32 {
    let (t, c) = (w(text), w(APP_NAME));
    unsafe { MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), flags | MB_SETFOREGROUND) }
}

/// (Luồng giao diện) Hỏi người dùng có cập nhật không; đồng ý thì thay file và mở lại app.
pub fn prompt(hwnd: HWND) {
    if ASKING.swap(true, Ordering::SeqCst) {
        return;
    }
    let ready = READY.lock().ok().and_then(|r| r.clone());
    if let Some((m, path)) = ready {
        let notes = if m.notes.trim().is_empty() { String::new() } else { format!("\n\nCó gì mới:\n{}", m.notes.trim()) };
        let q = format!(
            "Có bản {APP_NAME} mới: {} (đang dùng {APP_VERSION}).{notes}\n\n\
             Cập nhật ngay? App sẽ tắt rồi tự mở lại sau vài giây. Tài khoản Zalo / WhatsApp và dữ liệu giữ nguyên.\n\n\
             Chọn \"No\" để nhắc lại sau.",
            m.version
        );
        if msgbox(hwnd, &q, MB_YESNO | MB_ICONINFORMATION) == IDYES {
            if let Err(e) = apply(&path, &m.version) {
                log(&format!("Tự cập nhật: lỗi — {e}"));
                msgbox(hwnd, &format!("Chưa cập nhật được: {e}"), MB_OK | MB_ICONWARNING);
            }
        }
    }
    ASKING.store(false, Ordering::SeqCst);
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
    if let Err(e) = std::process::Command::new(&exe).args(["--after-pid", &pid, "--updated-from", APP_VERSION]).spawn() {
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

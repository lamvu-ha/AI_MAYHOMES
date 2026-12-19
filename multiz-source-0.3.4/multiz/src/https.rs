//! HTTPS qua WinHTTP của Windows (không cần thêm thư viện TLS) — dùng cho API Zalo OA.
//! Kèm vài tiện ích nhỏ: mã hoá URL, base64url, SHA-256, số ngẫu nhiên, DPAPI.

use std::ptr::{null, null_mut};
use std::time::Duration;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::Security::Cryptography::*;

use crate::util::w;

struct H(*mut core::ffi::c_void);
impl Drop for H {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

/// Tách "https://host[:port]/path?query" -> (https?, host, port, "/path?query")
fn split(url: &str) -> Result<(bool, String, u16, String), String> {
    let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("Địa chỉ không hợp lệ: {url}"));
    };
    let (hostport, path) = match rest.find(['/', '?']) {
        Some(i) if rest.as_bytes()[i] == b'/' => (&rest[..i], rest[i..].to_string()),
        Some(i) => (&rest[..i], format!("/{}", &rest[i..])),
        None => (rest, "/".to_string()),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().map_err(|_| "cổng không hợp lệ")?),
        None => (hostport.to_string(), if secure { 443 } else { 80 }),
    };
    if host.is_empty() {
        return Err("Thiếu tên máy chủ".into());
    }
    Ok((secure, host, port, path))
}

/// Gửi yêu cầu; trả về (mã HTTP, thân phản hồi dạng chữ).
pub fn request(method: &str, url: &str, headers: &[(&str, String)], body: &[u8], timeout: Duration) -> Result<(u16, String), String> {
    request_bytes(method, url, headers, body, timeout).map(|(c, b)| (c, String::from_utf8_lossy(&b).to_string()))
}

/// Như `request` nhưng trả thân phản hồi dạng byte (tải file). Tự đi theo chuyển hướng HTTPS (vd link tải GitHub).
pub fn request_bytes(method: &str, url: &str, headers: &[(&str, String)], body: &[u8], timeout: Duration) -> Result<(u16, Vec<u8>), String> {
    let (secure, host, port, path) = split(url)?;
    let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
    unsafe {
        let agent = w("MinhlandChat/1.0");
        let ses = H(WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0));
        if ses.0.is_null() {
            return Err(format!("WinHttpOpen lỗi {}", std::io::Error::last_os_error()));
        }
        WinHttpSetTimeouts(ses.0, 10_000, 10_000, ms, ms);
        let hw = w(&host);
        let con = H(WinHttpConnect(ses.0, hw.as_ptr(), port, 0));
        if con.0.is_null() {
            return Err(format!("Không kết nối được {host}: {}", std::io::Error::last_os_error()));
        }
        let mw = w(method);
        let pw = w(&path);
        let req = H(WinHttpOpenRequest(con.0, mw.as_ptr(), pw.as_ptr(), null(), null(), null(), if secure { WINHTTP_FLAG_SECURE } else { 0 }));
        if req.0.is_null() {
            return Err(format!("WinHttpOpenRequest lỗi {}", std::io::Error::last_os_error()));
        }
        let mut hdr = String::new();
        for (k, v) in headers {
            hdr.push_str(&format!("{k}: {v}\r\n"));
        }
        let hdr_w = w(&hdr);
        let ok = WinHttpSendRequest(
            req.0,
            if hdr.is_empty() { null() } else { hdr_w.as_ptr() },
            if hdr.is_empty() { 0 } else { u32::MAX },
            if body.is_empty() { null() } else { body.as_ptr() as *const _ },
            body.len() as u32,
            body.len() as u32,
            0,
        );
        if ok == 0 {
            return Err(format!("Gửi tới {host} lỗi: {}", std::io::Error::last_os_error()));
        }
        if WinHttpReceiveResponse(req.0, null_mut()) == 0 {
            return Err(format!("{host} không trả lời: {}", std::io::Error::last_os_error()));
        }
        let mut status: u32 = 0;
        let mut sz = 4u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            &mut status as *mut u32 as *mut _,
            &mut sz,
            null_mut(),
        );
        let mut out: Vec<u8> = Vec::new();
        loop {
            let mut avail = 0u32;
            if WinHttpQueryDataAvailable(req.0, &mut avail) == 0 {
                return Err(format!("Đọc phản hồi lỗi: {}", std::io::Error::last_os_error()));
            }
            if avail == 0 {
                break;
            }
            let start = out.len();
            out.resize(start + avail as usize, 0);
            let mut read = 0u32;
            if WinHttpReadData(req.0, out[start..].as_mut_ptr() as *mut _, avail, &mut read) == 0 {
                return Err(format!("Đọc phản hồi lỗi: {}", std::io::Error::last_os_error()));
            }
            out.truncate(start + read as usize);
            if read == 0 {
                break;
            }
            if out.len() > 32 * 1024 * 1024 {
                return Err("Phản hồi quá lớn".into());
            }
        }
        Ok((status as u16, out))
    }
}

/// Mã hoá một giá trị cho URL / form (RFC 3986).
pub fn enc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

/// Giải mã %XX và '+' trong chuỗi truy vấn.
pub fn dec(s: &str) -> String {
    let b = s.as_bytes();
    let mut o: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(v) => {
                        o.push(v);
                        i += 3;
                        continue;
                    }
                    Err(_) => o.push(b'%'),
                }
            }
            b'+' => o.push(b' '),
            c => o.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&o).to_string()
}

/// Lấy tham số `key` trong chuỗi truy vấn của URL.
pub fn query_param(url: &str, key: &str) -> Option<String> {
    let q = url.split_once('?')?.1;
    let q = q.split('#').next().unwrap_or("");
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (k == key).then(|| dec(v))
    })
}

/// Thân form "a=1&b=2".
pub fn form(pairs: &[(&str, &str)]) -> String {
    pairs.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect::<Vec<_>>().join("&")
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64(data: &[u8]) -> String {
    let mut o = String::new();
    for ch in data.chunks(3) {
        let n = (ch[0] as u32) << 16 | (*ch.get(1).unwrap_or(&0) as u32) << 8 | *ch.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= ch.len() {
                o.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                o.push('=');
            }
        }
    }
    o
}

pub fn unb64(s: &str) -> Option<Vec<u8>> {
    let mut o = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b'\r' | b'\n' | b' ' => continue,
            _ => return None,
        } as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            o.push((acc >> bits & 0xFF) as u8);
        }
    }
    Some(o)
}

/// base64url không có dấu '=' (PKCE).
pub fn b64url(data: &[u8]) -> String {
    b64(data).trim_end_matches('=').replace('+', "-").replace('/', "_")
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    unsafe {
        BCryptHash(BCRYPT_SHA256_ALG_HANDLE, null(), 0, data.as_ptr(), data.len() as u32, out.as_mut_ptr(), 32);
    }
    out
}

pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut v = vec![0u8; n];
    unsafe { BCryptGenRandom(null_mut(), v.as_mut_ptr(), n as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    v
}

/// Mã hoá bằng DPAPI (chỉ tài khoản Windows này giải được) rồi base64.
pub fn protect(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    unsafe {
        let inp = CRYPT_INTEGER_BLOB { cbData: s.len() as u32, pbData: s.as_ptr() as *mut u8 };
        let mut out: CRYPT_INTEGER_BLOB = std::mem::zeroed();
        if CryptProtectData(&inp, null(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out) == 0 {
            return String::new();
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        format!("dpapi:{}", b64(&v))
    }
}

pub fn unprotect(s: &str) -> String {
    let Some(rest) = s.strip_prefix("dpapi:") else { return s.to_string() };
    let Some(data) = unb64(rest) else { return String::new() };
    unsafe {
        let inp = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out: CRYPT_INTEGER_BLOB = std::mem::zeroed();
        if CryptUnprotectData(&inp, null_mut(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out) == 0 {
            return String::new();
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        String::from_utf8_lossy(&v).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codecs() {
        assert_eq!(b64(b"hello"), "aGVsbG8=");
        assert_eq!(unb64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(enc("a b/ư"), "a%20b%2F%C6%B0");
        assert_eq!(dec("a%20b%2F%C6%B0+c"), "a b/ư c");
        assert_eq!(query_param("https://x.vn/cb?code=ab%2Fc&state=s1#f", "code").as_deref(), Some("ab/c"));
        assert_eq!(query_param("https://x.vn/cb?code=ab&state=s1", "state").as_deref(), Some("s1"));
        // RFC 7636 phụ lục B
        let v = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(b64url(&sha256(v.as_bytes())), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        let p = protect("bí mật");
        assert!(p.starts_with("dpapi:"));
        assert_eq!(unprotect(&p), "bí mật");
        assert_eq!(split("https://openapi.zalo.me/v2.0/oa/getoa?x=1").unwrap(), (true, "openapi.zalo.me".into(), 443, "/v2.0/oa/getoa?x=1".into()));
    }

    #[test]
    #[ignore]
    fn live_https() {
        let (st, body) = request("GET", "https://openapi.zalo.me/v2.0/oa/getoa", &[("access_token", "x".into())], b"", Duration::from_secs(20)).unwrap();
        println!("{st} {body}");
        assert!(body.contains("error"));
    }
}

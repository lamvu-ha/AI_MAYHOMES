//! HTTP/1.1 tối giản (không TLS, Connection: close) để nói chuyện với Ollama và Chrome DevTools
//! trên máy / mạng nội bộ. Lưu ý: Chrome DevTools không trả lời yêu cầu HTTP/1.0.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

/// Tách "http://host:port/path" -> ("host:port", "/path")
fn split_url(url: &str) -> Result<(String, String), String> {
    let rest = url.trim().strip_prefix("http://").ok_or("Địa chỉ phải bắt đầu bằng http://")?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if hostport.is_empty() {
        return Err("Thiếu địa chỉ máy".into());
    }
    let hp = if hostport.contains(':') { hostport.to_string() } else { format!("{hostport}:80") };
    Ok((hp, path.to_string()))
}

fn request(method: &str, url: &str, body: Option<&str>, timeout: Duration) -> Result<(u16, String), String> {
    request_with(method, url, body, timeout, |_| Ok(()))
}

/// `on_connect` chạy ngay sau khi nối được, trước khi gửi yêu cầu; giá trị nó trả về được giữ tới khi xong lượt.
fn request_with<G>(
    method: &str,
    url: &str,
    body: Option<&str>,
    timeout: Duration,
    on_connect: impl FnOnce(&TcpStream) -> Result<G, String>,
) -> Result<(u16, String), String> {
    let (hostport, path) = split_url(url)?;
    let addr = hostport
        .to_socket_addrs()
        .map_err(|e| format!("Không phân giải được {hostport}: {e}"))?
        .next()
        .ok_or("Không có địa chỉ IP")?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .map_err(|e| format!("Không kết nối được {hostport}: {e}"))?;
    let _guard = on_connect(&s)?;
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(Duration::from_secs(10)));
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {hostport}\r\nConnection: close\r\n");
    if let Some(b) = body {
        req.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}", b.len()));
    } else {
        req.push_str("\r\n");
    }
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;

    // Đọc tới khi đủ phản hồi. Không chờ máy chủ đóng kết nối (Chrome DevTools giữ kết nối mở).
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let mut head_end: Option<usize> = None;
    let mut content_len: Option<usize> = None;
    let mut chunked = false;
    loop {
        if let Some(he) = head_end {
            let body = &buf[he..];
            if let Some(n) = content_len {
                if body.len() >= n {
                    break;
                }
            } else if chunked && body.ends_with(b"0\r\n\r\n") && dechunk(body).is_ok() {
                break;
            }
        }
        let n = match s.read(&mut chunk) {
            Ok(0) => break, // máy chủ đóng kết nối
            Ok(n) => n,
            Err(e) => return Err(format!("Đọc phản hồi lỗi (quá thời gian?): {e}")),
        };
        buf.extend_from_slice(&chunk[..n]);
        if head_end.is_none() {
            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                head_end = Some(p + 4);
                let head = String::from_utf8_lossy(&buf[..p]).to_ascii_lowercase();
                for l in head.lines() {
                    if let Some(v) = l.strip_prefix("content-length:") {
                        content_len = v.trim().parse().ok();
                    }
                    if l.starts_with("transfer-encoding:") && l.contains("chunked") {
                        chunked = true;
                    }
                }
            }
        }
    }
    let he = head_end.ok_or("Phản hồi không hợp lệ (rỗng)")?;
    let head = String::from_utf8_lossy(&buf[..he]).to_string();
    let status = head.lines().next().unwrap_or("").split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let raw = &buf[he..];
    let body = if chunked {
        dechunk(raw)?
    } else if let Some(n) = content_len {
        raw[..n.min(raw.len())].to_vec()
    } else {
        raw.to_vec()
    };
    Ok((status, String::from_utf8_lossy(&body).to_string()))
}

/// Ghép thân phản hồi "Transfer-Encoding: chunked".
fn dechunk(mut raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let eol = raw.windows(2).position(|w| w == b"\r\n").ok_or("chunked lỗi")?;
        let size_txt = String::from_utf8_lossy(&raw[..eol]);
        let size = usize::from_str_radix(size_txt.split(';').next().unwrap_or("").trim(), 16).map_err(|_| "chunked lỗi")?;
        raw = &raw[eol + 2..];
        if size == 0 {
            return Ok(out);
        }
        if raw.len() < size {
            return Err("chunked bị cắt".into());
        }
        out.extend_from_slice(&raw[..size]);
        raw = raw.get(size + 2..).unwrap_or(&[]);
    }
}

pub fn get(url: &str, timeout: Duration) -> Result<(u16, String), String> {
    request("GET", url, None, timeout)
}

pub fn post_json(url: &str, body: &str, timeout: Duration) -> Result<(u16, String), String> {
    request("POST", url, Some(body), timeout)
}

/// Như `post_json`, cho lượt gọi AI: bị ngắt giữa chừng / từ chối khi tắt hẳn AI (power.rs).
pub fn post_json_ai(url: &str, body: &str, timeout: Duration) -> Result<(u16, String), String> {
    request_with("POST", url, Some(body), timeout, crate::power::register)
}

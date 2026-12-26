//! Chrome DevTools Protocol: điều khiển trang chat.zalo.me của một phiên (chỉ qua 127.0.0.1).

use std::net::TcpStream;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tungstenite::{Message, WebSocket};

use crate::http;

pub struct Cdp {
    ws: WebSocket<TcpStream>,
    next_id: u64,
    /// giữ lại sự kiện (thay vì bỏ qua) trong lúc chờ một sự kiện cụ thể
    capture: bool,
    events: Vec<Value>,
    /// trang là WhatsApp Web (web.whatsapp.com) chứ không phải Zalo Web
    pub wa: bool,
    /// đang đặt khung nhìn ảo (set_big_viewport)
    big_viewport: bool,
}

impl Cdp {
    /// Bảo cả trình duyệt ở cổng `port` tự đóng êm (ghi hết cookie, localStorage, IndexedDB xuống đĩa rồi mới thoát).
    pub fn close_browser(port: u16) -> Result<(), String> {
        let (st, body) = http::get(&format!("http://127.0.0.1:{port}/json/version"), Duration::from_secs(2))?;
        if st != 200 {
            return Err(format!("DevTools trả về {st}"));
        }
        let v: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        let url = v["webSocketDebuggerUrl"].as_str().ok_or("không có địa chỉ DevTools của trình duyệt")?;
        let stream = TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let (mut ws, _) = tungstenite::client(url, stream).map_err(|e| format!("WebSocket: {e}"))?;
        ws.send(Message::text(json!({ "id": 1, "method": "Browser.close" }).to_string())).map_err(|e| e.to_string())?;
        let _ = ws.read(); // chờ trình duyệt nhận lệnh rồi mới ngắt kết nối
        Ok(())
    }

    /// Kết nối tới tab chat.zalo.me (hoặc web.whatsapp.com) của Chrome đang nghe ở `port`.
    pub fn connect(port: u16) -> Result<Cdp, String> {
        Self::connect_where(
            port,
            |u| u.contains("chat.zalo.me") || u.contains("web.whatsapp.com"),
            "Không thấy trang chat.zalo.me / web.whatsapp.com",
        )
    }

    /// Kết nối tới trang (tab) đầu tiên có địa chỉ thỏa `pred`.
    pub fn connect_where(port: u16, pred: impl Fn(&str) -> bool, not_found: &str) -> Result<Cdp, String> {
        let (st, body) = http::get(&format!("http://127.0.0.1:{port}/json"), Duration::from_secs(3))?;
        if st != 200 {
            return Err(format!("DevTools trả về {st}"));
        }
        let targets: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        let page = targets
            .as_array()
            .and_then(|a| a.iter().find(|t| t["type"] == "page" && t["url"].as_str().map(&pred).unwrap_or(false)))
            .ok_or(not_found)?;
        let wa = page["url"].as_str().unwrap_or("").contains("web.whatsapp.com");
        let ws_url = page["webSocketDebuggerUrl"].as_str().ok_or(not_found)?.to_string();
        let stream = TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let (ws, _) = tungstenite::client(ws_url.as_str(), stream).map_err(|e| format!("WebSocket: {e}"))?;
        let mut c = Cdp { ws, next_id: 1, capture: false, events: vec![], wa, big_viewport: false };
        // coi như trang luôn đang được focus, để nhập chữ được khi cửa sổ không ở phía trước
        let _ = c.call("Emulation.setFocusEmulationEnabled", json!({ "enabled": true }));
        Ok(c)
    }

    /// Trang không trả lời trong `d` thì coi như lỗi (mặc định 30 giây). Sau lỗi phải kết nối lại.
    pub fn set_read_timeout(&mut self, d: Duration) {
        let _ = self.ws.get_mut().set_read_timeout(Some(d));
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let msg = json!({ "id": id, "method": method, "params": params }).to_string();
        self.ws.send(Message::text(msg)).map_err(|e| format!("gửi CDP lỗi: {e}"))?;
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if Instant::now() > deadline {
                return Err(format!("{method}: quá thời gian"));
            }
            let m = self.ws.read().map_err(|e| format!("đọc CDP lỗi: {e}"))?;
            if !m.is_text() {
                continue;
            }
            let txt = m.into_text().map_err(|e| e.to_string())?;
            let v: Value = serde_json::from_str(&txt).map_err(|e| e.to_string())?;
            if v["id"].as_u64() == Some(id) {
                if let Some(err) = v.get("error") {
                    return Err(format!("{method}: {err}"));
                }
                return Ok(v["result"].clone());
            }
            // sự kiện: chỉ giữ khi đang chờ (còn lại bỏ qua)
            if self.capture && v.get("method").is_some() && self.events.len() < 200 {
                self.events.push(v);
            }
        }
    }

    /// Chờ sự kiện `method` (đã nhận trước đó hoặc trong `timeout`).
    fn wait_event(&mut self, method: &str, timeout: Duration) -> Result<Value, String> {
        if let Some(i) = self.events.iter().position(|e| e["method"] == method) {
            return Ok(self.events.remove(i));
        }
        let deadline = Instant::now() + timeout;
        let _ = self.ws.get_mut().set_read_timeout(Some(Duration::from_millis(400)));
        let r = loop {
            if Instant::now() > deadline {
                break Err(format!("không thấy {method}"));
            }
            match self.ws.read() {
                Ok(m) if m.is_text() => {
                    if let Ok(v) = serde_json::from_str::<Value>(m.to_text().unwrap_or("")) {
                        if v["method"] == method {
                            break Ok(v);
                        }
                    }
                }
                Ok(_) => {}
                Err(tungstenite::Error::Io(e))
                    if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                Err(e) => break Err(format!("đọc CDP lỗi: {e}")),
            }
        };
        let _ = self.ws.get_mut().set_read_timeout(Some(Duration::from_secs(30)));
        r
    }

    /// Bấm chuột thật (có "user gesture") vào nút mở hộp chọn file tại (x, y) của trang, chặn hộp thoại
    /// của Windows và đưa thẳng `files` vào ô chọn file mà trang vừa mở.
    pub fn choose_files(&mut self, x: f64, y: f64, files: &[String]) -> Result<(), String> {
        self.call("Page.enable", json!({}))?;
        self.events.clear();
        self.capture = true;
        let r = self.choose_files_inner(x, y, files);
        self.capture = false;
        self.events.clear();
        let _ = self.call("Page.setInterceptFileChooserDialog", json!({ "enabled": false }));
        let _ = self.call("Page.disable", json!({}));
        r
    }

    fn choose_files_inner(&mut self, x: f64, y: f64, files: &[String]) -> Result<(), String> {
        self.call("Page.setInterceptFileChooserDialog", json!({ "enabled": true }))?;
        for t in ["mousePressed", "mouseReleased"] {
            self.call(
                "Input.dispatchMouseEvent",
                json!({ "type": t, "x": x, "y": y, "button": "left", "buttons": 1, "clickCount": 1 }),
            )?;
        }
        let ev = self.wait_event("Page.fileChooserOpened", Duration::from_secs(6)).map_err(|_| "trang không mở ô chọn ảnh")?;
        let node = ev["params"]["backendNodeId"].as_i64().ok_or("ô chọn ảnh không có backendNodeId")?;
        self.call("DOM.setFileInputFiles", json!({ "files": files, "backendNodeId": node })).map(|_| ())
    }

    /// Mở `start_url` trong trang này và chờ trình duyệt chuyển tới địa chỉ bắt đầu bằng `prefix`
    /// (địa chỉ Callback OAuth). Yêu cầu đó bị chặn lại và trả lời bằng trang `html`, nên địa chỉ
    /// Callback không cần tồn tại thật. Trả về địa chỉ đầy đủ (có `code`).
    pub fn catch_redirect(
        &mut self,
        start_url: &str,
        prefix: &str,
        html: &str,
        timeout: Duration,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<String, String> {
        // trong mẫu của Fetch: '*' và '?' là ký tự đại diện, '\' để thoát
        let pat: String = prefix.chars().flat_map(|c| if matches!(c, '*' | '?' | '\\') { vec!['\\', c] } else { vec![c] }).collect();
        self.call("Fetch.enable", json!({ "patterns": [{ "urlPattern": format!("{pat}*"), "requestStage": "Request" }] }))?;
        let r = (|| {
            self.call("Page.navigate", json!({ "url": start_url }))?;
            let deadline = Instant::now() + timeout;
            loop {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err("đã hủy".to_string());
                }
                if Instant::now() > deadline {
                    return Err("quá thời gian chờ bạn bấm \"Cho phép\" trên trang Zalo".to_string());
                }
                let ev = match self.wait_event("Fetch.requestPaused", Duration::from_secs(1)) {
                    Ok(ev) => ev,
                    Err(e) if e.starts_with("không thấy") => continue,
                    Err(e) => return Err(e),
                };
                let id = ev["params"]["requestId"].as_str().unwrap_or("").to_string();
                let url = ev["params"]["request"]["url"].as_str().unwrap_or("").to_string();
                if url.starts_with(prefix) {
                    let _ = self.call(
                        "Fetch.fulfillRequest",
                        json!({
                            "requestId": id, "responseCode": 200,
                            "responseHeaders": [{ "name": "Content-Type", "value": "text/html; charset=utf-8" }],
                            "body": crate::https::b64(html.as_bytes())
                        }),
                    );
                    return Ok(url);
                }
                let _ = self.call("Fetch.continueRequest", json!({ "requestId": id }));
            }
        })();
        let _ = self.call("Fetch.disable", json!({}));
        r
    }

    /// Khung nhìn ảo lớn cho trang (chỉ trong phiên DevTools này; mất kết nối là tự bỏ). WhatsApp Web chỉ vẽ các tin /
    /// hội thoại đang nằm trong khung nhìn — cửa sổ của tài khoản không được chọn rất nhỏ nên phải "mở rộng" ảo mới đọc đủ.
    /// `on = false`: trả về kích thước thật của cửa sổ (người dùng đang xem tài khoản này).
    pub fn set_big_viewport(&mut self, on: bool) -> Result<(), String> {
        if on == self.big_viewport {
            return Ok(());
        }
        if on {
            self.call(
                "Emulation.setDeviceMetricsOverride",
                json!({ "width": 1100, "height": 2400, "deviceScaleFactor": 1, "mobile": false }),
            )?;
        } else {
            self.call("Emulation.clearDeviceMetricsOverride", json!({}))?;
        }
        self.big_viewport = on;
        Ok(())
    }

    pub fn navigate(&mut self, url: &str) -> Result<(), String> {
        self.call("Page.navigate", json!({ "url": url })).map(|_| ())
    }

    /// Chạy JavaScript trong trang; biểu thức phải trả về chuỗi JSON (hoặc Promise chuỗi JSON).
    pub fn eval_json(&mut self, js: &str) -> Result<Value, String> {
        let r = self.call(
            "Runtime.evaluate",
            json!({ "expression": js, "returnByValue": true, "awaitPromise": true }),
        )?;
        if let Some(ex) = r.get("exceptionDetails") {
            return Err(format!("JS lỗi: {}", ex["exception"]["description"].as_str().unwrap_or("?")));
        }
        let s = r["result"]["value"].as_str().ok_or("JS không trả về chuỗi")?;
        serde_json::from_str(s).map_err(|e| e.to_string())
    }

    /// Nhập chữ vào phần tử đang focus (như người dùng gõ).
    pub fn insert_text(&mut self, text: &str) -> Result<(), String> {
        self.call("Input.insertText", json!({ "text": text })).map(|_| ())
    }

    /// Shift+Enter: xuống dòng trong ô nhập (không gửi).
    pub fn shift_enter(&mut self) -> Result<(), String> {
        for t in ["keyDown", "keyUp"] {
            let mut p = json!({
                "type": t, "key": "Enter", "code": "Enter", "modifiers": 8,
                "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13
            });
            if t == "keyDown" {
                p["text"] = json!("\r");
            }
            self.call("Input.dispatchKeyEvent", p)?;
        }
        Ok(())
    }

    /// Bấm chuột trái THẬT tại (x, y) của trang (sự kiện tin cậy, như người dùng bấm). Zalo bỏ qua cú bấm giả lập
    /// (dispatchEvent) ở một số thao tác như "Kết bạn".
    pub fn click(&mut self, x: f64, y: f64) -> Result<(), String> {
        self.call("Input.dispatchMouseEvent", json!({ "type": "mouseMoved", "x": x, "y": y }))?;
        for t in ["mousePressed", "mouseReleased"] {
            self.call(
                "Input.dispatchMouseEvent",
                json!({ "type": t, "x": x, "y": y, "button": "left", "buttons": 1, "clickCount": 1 }),
            )?;
        }
        Ok(())
    }

    /// Xóa hết chữ trong ô đang focus (Ctrl+A rồi Backspace — như người dùng).
    pub fn clear_focused(&mut self) -> Result<(), String> {
        for t in ["rawKeyDown", "keyUp"] {
            let mut p = json!({ "type": t, "key": "a", "code": "KeyA", "modifiers": 2, "windowsVirtualKeyCode": 65, "nativeVirtualKeyCode": 65 });
            if t == "rawKeyDown" {
                p["commands"] = json!(["selectAll"]);
            }
            self.call("Input.dispatchKeyEvent", p)?;
        }
        for t in ["rawKeyDown", "keyUp"] {
            self.call(
                "Input.dispatchKeyEvent",
                json!({ "type": t, "key": "Backspace", "code": "Backspace", "windowsVirtualKeyCode": 8, "nativeVirtualKeyCode": 8 }),
            )?;
        }
        Ok(())
    }

    /// Nhấn Enter (Zalo Web: Enter = gửi tin).
    pub fn press_enter(&mut self) -> Result<(), String> {
        for t in ["keyDown", "keyUp"] {
            let mut p = json!({
                "type": t, "key": "Enter", "code": "Enter",
                "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13
            });
            if t == "keyDown" {
                p["text"] = json!("\r");
            }
            self.call("Input.dispatchKeyEvent", p)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    /// Chạy một đoạn JS chỉ-đọc trên trang Zalo Web (để dò cấu trúc trang).
    /// `$env:MLC_PORT="…"; $env:MLC_JS="file.js"; cargo test live_probe -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_probe() {
        let port: u16 = std::env::var("MLC_PORT").unwrap().parse().unwrap();
        let js = std::fs::read_to_string(std::env::var("MLC_JS").unwrap()).unwrap();
        let mut c = super::Cdp::connect(port).unwrap();
        let v = c.eval_json(&js).unwrap();
        println!("{}", serde_json::to_string_pretty(&v).unwrap());
    }
}

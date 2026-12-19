//! API chính thức của Zalo Official Account (OA): cấp quyền OAuth v4 (PKCE), tự làm mới mã truy cập,
//! đọc tin gần đây / hội thoại, gửi tin tư vấn (chữ, ảnh), thông tin người quan tâm, gắn nhãn.
//!
//! Khóa bí mật và mã truy cập lưu trong profiles\<id tài khoản>\oa-api.json, mã hoá bằng DPAPI
//! (chỉ tài khoản Windows này đọc được).

use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::https::{self, enc};
use crate::util::{log, profiles_dir, valid_id};

pub const OA_MANAGER_URL: &str = "https://oa.zalo.me/manage/oa";
const PERMISSION_URL: &str = "https://oauth.zaloapp.com/v4/oa/permission";
const TOKEN_URL: &str = "https://oauth.zaloapp.com/v4/oa/access_token";
const API: &str = "https://openapi.zalo.me";
/// làm mới mã truy cập khi còn ít hơn chừng này giây
const REFRESH_BEFORE: i64 = 30 * 60;

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct OaAuth {
    pub app_id: String,
    /// Secret Key của ứng dụng (DPAPI)
    pub secret_key: String,
    /// địa chỉ Callback đã khai báo trong ứng dụng ở developers.zalo.me
    pub callback_url: String,
    pub oa_id: String,
    pub oa_name: String,
    pub package: String,
    pub access_token: String,
    pub refresh_token: String,
    /// thời điểm hết hạn mã truy cập (giây Unix)
    pub expires_at: i64,
    pub connected_at: String,
    pub last_error: String,
}

impl OaAuth {
    pub fn connected(&self) -> bool {
        !self.refresh_token.is_empty() && !self.app_id.is_empty()
    }
}

pub fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn path(acc: &str) -> Option<std::path::PathBuf> {
    valid_id(acc).then(|| profiles_dir().join(acc).join("oa-api.json"))
}

/// Khóa ghi/đọc file + làm mới mã (refresh token chỉ dùng được một lần: không cho hai luồng làm mới cùng lúc).
static LOCK: Mutex<()> = Mutex::new(());

pub fn load(acc: &str) -> OaAuth {
    let Some(p) = path(acc) else { return OaAuth::default() };
    let mut a: OaAuth = std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    a.secret_key = https::unprotect(&a.secret_key);
    a.access_token = https::unprotect(&a.access_token);
    a.refresh_token = https::unprotect(&a.refresh_token);
    a
}

pub fn save(acc: &str, a: &OaAuth) -> Result<(), String> {
    let p = path(acc).ok_or("id tài khoản không hợp lệ")?;
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let mut x = a.clone();
    x.secret_key = https::protect(&a.secret_key);
    x.access_token = https::protect(&a.access_token);
    x.refresh_token = https::protect(&a.refresh_token);
    let s = serde_json::to_string_pretty(&x).map_err(|e| e.to_string())?;
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, s).map_err(|e| format!("Không lưu được {}: {e}", p.display()))?;
    std::fs::rename(&tmp, &p).map_err(|e| format!("Không lưu được {}: {e}", p.display()))
}

/// Có tài khoản OA nào đã kết nối API.
pub fn is_connected(acc: &str) -> bool {
    load(acc).connected()
}

// ---------------- cấp quyền ----------------

pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
    pub state: String,
}

pub fn new_pkce() -> Pkce {
    let verifier = https::b64url(&https::random_bytes(32));
    let challenge = https::b64url(&https::sha256(verifier.as_bytes()));
    let state = https::b64url(&https::random_bytes(12));
    Pkce { verifier, challenge, state }
}

pub fn permission_url(app_id: &str, callback: &str, p: &Pkce) -> String {
    format!(
        "{PERMISSION_URL}?app_id={}&redirect_uri={}&code_challenge={}&state={}",
        enc(app_id),
        enc(callback),
        enc(&p.challenge),
        enc(&p.state)
    )
}

fn num_or_str(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).unwrap_or(0)
}

fn token_call(a: &OaAuth, pairs: &[(&str, &str)]) -> Result<(String, String, i64), String> {
    let body = https::form(pairs);
    let (st, txt) = https::request(
        "POST",
        TOKEN_URL,
        &[("Content-Type", "application/x-www-form-urlencoded".into()), ("secret_key", a.secret_key.clone())],
        body.as_bytes(),
        Duration::from_secs(30),
    )?;
    let v: Value = serde_json::from_str(&txt).map_err(|_| format!("Zalo trả về không đúng định dạng (HTTP {st}): {}", short(&txt)))?;
    let at = v["access_token"].as_str().unwrap_or("");
    if at.is_empty() {
        let why = [&v["error_description"], &v["error_reason"], &v["error_name"], &v["message"]]
            .iter()
            .filter_map(|x| x.as_str())
            .find(|s| !s.is_empty())
            .unwrap_or("không rõ lý do")
            .to_string();
        return Err(format!("Zalo từ chối cấp mã (lỗi {}): {why}", num_or_str(&v["error"])));
    }
    let rt = v["refresh_token"].as_str().unwrap_or("").to_string();
    let exp = num_or_str(&v["expires_in"]).max(600);
    Ok((at.to_string(), rt, exp))
}

/// Đổi mã cấp quyền (`code` trên địa chỉ Callback) lấy mã truy cập, rồi đọc thông tin OA.
pub fn exchange_code(acc: &str, mut a: OaAuth, code: &str, verifier: &str) -> Result<OaAuth, String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (at, rt, exp) = token_call(
        &a,
        &[("code", code), ("app_id", &a.app_id), ("grant_type", "authorization_code"), ("code_verifier", verifier)],
    )?;
    a.access_token = at;
    a.refresh_token = rt;
    a.expires_at = now_secs() + exp;
    a.connected_at = crate::memory::now_str();
    a.last_error.clear();
    save(acc, &a)?;
    drop(_g);
    refresh_info(acc, &mut a);
    log(&format!("Zalo OA [{acc}]: đã kết nối API ({})", a.oa_name));
    Ok(a)
}

/// Dùng refresh token người dùng dán vào (lấy từ công cụ API Explorer của Zalo).
pub fn use_refresh_token(acc: &str, mut a: OaAuth, refresh: &str) -> Result<OaAuth, String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (at, rt, exp) = token_call(&a, &[("refresh_token", refresh.trim()), ("app_id", &a.app_id), ("grant_type", "refresh_token")])?;
    a.access_token = at;
    a.refresh_token = if rt.is_empty() { refresh.trim().to_string() } else { rt };
    a.expires_at = now_secs() + exp;
    a.connected_at = crate::memory::now_str();
    a.last_error.clear();
    save(acc, &a)?;
    drop(_g);
    refresh_info(acc, &mut a);
    Ok(a)
}

/// Đọc tên OA / gói dịch vụ và lưu lại (không coi là lỗi nếu không đọc được).
fn refresh_info(acc: &str, a: &mut OaAuth) {
    match get_oa(acc) {
        Ok(d) => {
            a.oa_id = d["oa_id"].as_str().map(String::from).unwrap_or_else(|| d["oa_id"].to_string());
            a.oa_name = d["name"].as_str().unwrap_or("").to_string();
            a.package = d["package_name"].as_str().unwrap_or("").to_string();
            let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut cur = load(acc);
            cur.oa_id = a.oa_id.clone();
            cur.oa_name = a.oa_name.clone();
            cur.package = a.package.clone();
            let _ = save(acc, &cur);
        }
        Err(e) => log(&format!("Zalo OA [{acc}]: chưa đọc được thông tin OA: {e}")),
    }
}

pub fn disconnect(acc: &str) {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut a = load(acc);
    a.access_token.clear();
    a.refresh_token.clear();
    a.expires_at = 0;
    a.oa_name.clear();
    a.package.clear();
    let _ = save(acc, &a);
    log(&format!("Zalo OA [{acc}]: đã ngắt kết nối API"));
}

/// Mã truy cập còn hạn (tự làm mới khi sắp hết hạn hoặc khi `force`).
fn token(acc: &str, force: bool) -> Result<String, String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut a = load(acc);
    if !a.connected() {
        return Err("chưa kết nối API Zalo OA".into());
    }
    if !force && !a.access_token.is_empty() && a.expires_at - now_secs() > REFRESH_BEFORE {
        return Ok(a.access_token);
    }
    let old = a.refresh_token.clone();
    match token_call(&a, &[("refresh_token", &old), ("app_id", &a.app_id), ("grant_type", "refresh_token")]) {
        Ok((at, rt, exp)) => {
            a.access_token = at.clone();
            if !rt.is_empty() {
                a.refresh_token = rt;
            }
            a.expires_at = now_secs() + exp;
            a.last_error.clear();
            save(acc, &a)?;
            log(&format!("Zalo OA [{}]: đã làm mới mã truy cập (còn {} giờ)", a.oa_name, exp / 3600));
            Ok(at)
        }
        Err(e) => {
            a.last_error = e.clone();
            // mã cũ còn hạn thì vẫn dùng tạm
            let usable = !a.access_token.is_empty() && a.expires_at > now_secs() + 60;
            let _ = save(acc, &a);
            if usable {
                Ok(a.access_token)
            } else {
                Err(format!("{e}. Hãy bấm \"Kết nối\" lại trong Zalo OA API."))
            }
        }
    }
}

fn short(s: &str) -> String {
    s.chars().take(200).collect()
}

/// Lỗi API Zalo (mã lỗi âm).
#[derive(Debug)]
pub struct ApiErr {
    pub code: i64,
    pub msg: String,
}

impl std::fmt::Display for ApiErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.code != 0 {
            write!(f, "{} (mã lỗi {})", self.msg, self.code)
        } else {
            write!(f, "{}", self.msg)
        }
    }
}

fn call_raw(acc: &str, method: &str, url: &str, ctype: &str, body: &[u8]) -> Result<Value, ApiErr> {
    let mut force = false;
    for attempt in 0..2 {
        let tok = token(acc, force).map_err(|msg| ApiErr { code: 0, msg })?;
        let mut h = vec![("access_token", tok)];
        if !ctype.is_empty() {
            h.push(("Content-Type", ctype.to_string()));
        }
        let (st, txt) = https::request(method, url, &h, body, Duration::from_secs(40)).map_err(|msg| ApiErr { code: 0, msg })?;
        let v: Value = serde_json::from_str(&txt)
            .map_err(|_| ApiErr { code: 0, msg: format!("Zalo trả về không đúng định dạng (HTTP {st}): {}", short(&txt)) })?;
        let code = num_or_str(&v["error"]);
        if code == 0 {
            return Ok(v);
        }
        // -216: mã truy cập không hợp lệ / hết hạn -> làm mới và thử lại một lần
        if code == -216 && attempt == 0 {
            force = true;
            continue;
        }
        return Err(ApiErr { code, msg: v["message"].as_str().unwrap_or("lỗi không rõ").to_string() });
    }
    Err(ApiErr { code: -216, msg: "mã truy cập không hợp lệ".into() })
}

fn get(acc: &str, path_q: &str) -> Result<Value, ApiErr> {
    call_raw(acc, "GET", &format!("{API}{path_q}"), "", b"")
}

fn post(acc: &str, path: &str, body: &Value) -> Result<Value, ApiErr> {
    call_raw(acc, "POST", &format!("{API}{path}"), "application/json", body.to_string().as_bytes())
}

fn data_q(v: &Value) -> String {
    format!("data={}", enc(&v.to_string()))
}

pub fn get_oa(acc: &str) -> Result<Value, String> {
    get(acc, "/v2.0/oa/getoa").map(|v| v["data"].clone()).map_err(|e| e.to_string())
}

/// Một tin nhắn giữa OA và người dùng (listrecentchat / conversation).
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct OaMsg {
    /// 0 = OA gửi, 1 = người dùng gửi
    pub src: i64,
    /// thời điểm gửi (ms)
    pub time: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub message: String,
    pub message_id: String,
    pub from_id: Value,
    pub from_display_name: String,
    pub to_id: Value,
    pub to_display_name: String,
    pub url: String,
    pub thumb: String,
    pub description: String,
}

fn id_str(v: &Value) -> String {
    v.as_str().map(String::from).unwrap_or_else(|| if v.is_null() { String::new() } else { v.to_string() })
}

impl OaMsg {
    pub fn from_user(&self) -> bool {
        self.src == 1
    }
    /// id người dùng của hội thoại
    pub fn user_id(&self) -> String {
        id_str(if self.from_user() { &self.from_id } else { &self.to_id })
    }
    pub fn user_name(&self) -> String {
        if self.from_user() { self.from_display_name.clone() } else { self.to_display_name.clone() }
    }
    /// Nội dung dạng chữ cho AI.
    pub fn text(&self) -> String {
        let m = self.message.trim();
        match self.kind.as_str() {
            "text" | "" if !m.is_empty() => m.to_string(),
            "photo" | "image" => {
                let d = if !self.description.trim().is_empty() { self.description.trim() } else { m };
                if d.is_empty() { "[Hình ảnh]".into() } else { format!("[Hình ảnh] {d}") }
            }
            "sticker" => "[Sticker]".into(),
            "GIF" | "gif" => "[Ảnh GIF]".into(),
            "voice" => "[Tin nhắn thoại]".into(),
            "link" | "links" => format!("[Liên kết] {m}"),
            "location" => "[Vị trí]".into(),
            _ if !m.is_empty() => m.to_string(),
            _ => "[Tin nhắn không phải chữ]".into(),
        }
    }
}

fn msgs(v: &Value) -> Vec<OaMsg> {
    v["data"].as_array().map(|a| a.iter().filter_map(|x| serde_json::from_value(x.clone()).ok()).collect()).unwrap_or_default()
}

/// Tối đa 10 tin gần nhất của OA (mọi người dùng), mới nhất trước.
pub fn recent_chats(acc: &str, offset: u32, count: u32) -> Result<Vec<OaMsg>, ApiErr> {
    let q = data_q(&json!({ "offset": offset, "count": count.clamp(1, 10) }));
    get(acc, &format!("/v2.0/oa/listrecentchat?{q}")).map(|v| msgs(&v))
}

/// Tin trong hội thoại với một người dùng, mới nhất trước (tối đa 10 tin mỗi lần gọi).
pub fn conversation(acc: &str, user_id: &str, offset: u32, count: u32) -> Result<Vec<OaMsg>, ApiErr> {
    let uid: Value = user_id.parse::<u64>().map(Value::from).unwrap_or_else(|_| Value::from(user_id));
    let q = data_q(&json!({ "user_id": uid, "offset": offset, "count": count.clamp(1, 10) }));
    get(acc, &format!("/v2.0/oa/conversation?{q}")).map(|v| msgs(&v))
}

/// `n` tin gần nhất với người dùng, cũ nhất trước.
pub fn history(acc: &str, user_id: &str, n: u32) -> Result<Vec<OaMsg>, ApiErr> {
    let mut out: Vec<OaMsg> = vec![];
    let mut off = 0;
    while off < n {
        let page = conversation(acc, user_id, off, (n - off).min(10))?;
        let len = page.len() as u32;
        out.extend(page);
        if len < 10 {
            break;
        }
        off += len;
    }
    out.reverse();
    Ok(out)
}

/// Thông tin người dùng (tên, giới tính, nhãn…). `data` của Zalo.
pub fn user_detail(acc: &str, user_id: &str) -> Result<Value, ApiErr> {
    let q = data_q(&json!({ "user_id": user_id }));
    get(acc, &format!("/v3.0/oa/user/detail?{q}")).map(|v| v["data"].clone())
}

/// Gửi tin tư vấn dạng chữ (tối đa 2000 ký tự). Trả về message_id.
pub fn send_text(acc: &str, user_id: &str, text: &str) -> Result<String, ApiErr> {
    let text: String = text.chars().take(2000).collect();
    let v = post(acc, "/v3.0/oa/message/cs", &json!({ "recipient": { "user_id": user_id }, "message": { "text": text } }))?;
    Ok(v["data"]["message_id"].as_str().unwrap_or("").to_string())
}

/// Tải ảnh JPG/PNG (≤ 1 MB) lên Zalo; trả về attachment_id.
pub fn upload_image(acc: &str, file: &std::path::Path) -> Result<String, ApiErr> {
    let bytes = std::fs::read(file).map_err(|e| ApiErr { code: 0, msg: format!("không đọc được {}: {e}", file.display()) })?;
    if bytes.len() > 1024 * 1024 {
        return Err(ApiErr { code: 0, msg: format!("ảnh {} lớn hơn 1 MB", file.display()) });
    }
    let name = file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "image.jpg".into());
    let mime = if name.to_lowercase().ends_with(".png") { "image/png" } else { "image/jpeg" };
    let boundary = format!("----mlc{}", https::b64url(&https::random_bytes(9)));
    let mut body: Vec<u8> = Vec::with_capacity(bytes.len() + 300);
    body.extend_from_slice(
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n")
            .as_bytes(),
    );
    body.extend_from_slice(&bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let v = call_raw(acc, "POST", &format!("{API}/v2.0/oa/upload/image"), &format!("multipart/form-data; boundary={boundary}"), &body)?;
    let id = v["data"]["attachment_id"].as_str().unwrap_or("").to_string();
    if id.is_empty() {
        return Err(ApiErr { code: 0, msg: "Zalo không trả về attachment_id".into() });
    }
    Ok(id)
}

/// Gửi tin tư vấn dạng ảnh (đã tải lên bằng `upload_image`).
pub fn send_image(acc: &str, user_id: &str, attachment_id: &str) -> Result<String, ApiErr> {
    let v = post(
        acc,
        "/v3.0/oa/message/cs",
        &json!({
            "recipient": { "user_id": user_id },
            "message": { "attachment": { "type": "template", "payload": {
                "template_type": "media",
                "elements": [{ "media_type": "image", "attachment_id": attachment_id }]
            } } }
        }),
    )?;
    Ok(v["data"]["message_id"].as_str().unwrap_or("").to_string())
}

/// Gắn nhãn cho người quan tâm (nhãn chưa có thì Zalo tự tạo).
pub fn tag_user(acc: &str, user_id: &str, tag: &str) -> Result<(), ApiErr> {
    post(acc, "/v2.0/oa/tag/tagfollower", &json!({ "user_id": user_id, "tag_name": tag })).map(|_| ())
}

#[allow(dead_code)]
pub fn untag_user(acc: &str, user_id: &str, tag: &str) -> Result<(), ApiErr> {
    post(acc, "/v2.0/oa/tag/rmfollowerfromtag", &json!({ "user_id": user_id, "tag_name": tag })).map(|_| ())
}

// ---------------- tin AI soạn sẵn (chế độ "Chỉ gợi ý") ----------------

#[derive(Clone, Debug)]
pub struct Draft {
    pub acc: String,
    pub user_id: String,
    pub name: String,
    pub text: String,
    /// id ảnh trong Kho ảnh AI gợi ý gửi kèm
    pub images: Vec<String>,
    pub created: String,
}

static DRAFTS: Mutex<Vec<Draft>> = Mutex::new(Vec::new());

/// Thay bản nháp cũ của cùng khách bằng bản mới.
pub fn put_draft(d: Draft) {
    if let Ok(mut v) = DRAFTS.lock() {
        v.retain(|x| !(x.acc == d.acc && x.user_id == d.user_id));
        v.push(d);
        if v.len() > 200 {
            v.remove(0);
        }
    }
}

pub fn drafts(acc: &str) -> Vec<Draft> {
    DRAFTS.lock().map(|v| v.iter().filter(|d| d.acc == acc).cloned().collect()).unwrap_or_default()
}

pub fn remove_draft(acc: &str, user_id: &str) {
    if let Ok(mut v) = DRAFTS.lock() {
        v.retain(|x| !(x.acc == acc && x.user_id == user_id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msg_mapping() {
        let m: OaMsg = serde_json::from_value(json!({
            "src": 1, "time": 1700000000000i64, "type": "text", "message": "Cho em xin giá",
            "message_id": "abc", "from_id": 123456789012345678u64, "from_display_name": "Lan",
            "to_id": "999", "to_display_name": "OA"
        }))
        .unwrap();
        assert!(m.from_user());
        assert_eq!(m.user_id(), "123456789012345678");
        assert_eq!(m.user_name(), "Lan");
        assert_eq!(m.text(), "Cho em xin giá");
        let o: OaMsg = serde_json::from_value(json!({ "src": 0, "type": "photo", "from_id": "999", "to_id": "42", "to_display_name": "Lan" })).unwrap();
        assert_eq!(o.user_id(), "42");
        assert_eq!(o.text(), "[Hình ảnh]");
        let p = new_pkce();
        assert_eq!(p.challenge, https::b64url(&https::sha256(p.verifier.as_bytes())));
        assert!(permission_url("12", "https://a.vn/cb?x=1", &p).contains("redirect_uri=https%3A%2F%2Fa.vn%2Fcb%3Fx%3D1"));
    }

    /// Kiểm tra kết nối thật: `MLC_ACC=<id tài khoản OA> cargo test live_oa -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_oa() {
        let acc = std::env::var("MLC_ACC").expect("MLC_ACC");
        println!("OA: {:?}", get_oa(&acc));
        match recent_chats(&acc, 0, 10) {
            Ok(v) => {
                for m in &v {
                    println!("{} {} [{}] {} {}", m.time, if m.from_user() { "<-" } else { "->" }, m.user_name(), m.kind, m.text());
                }
                if let Some(m) = v.first() {
                    println!("hội thoại {}: {:?}", m.user_id(), history(&acc, &m.user_id(), 5).map(|h| h.len()));
                    println!("người dùng: {:?}", user_detail(&acc, &m.user_id()));
                }
            }
            Err(e) => println!("lỗi: {e}"),
        }
    }
}

//! Tài khoản nào đang đăng nhập, tài khoản nào đã bị văng / đăng xuất — cho trang "Bật / tắt AI" và cột trái.
//!
//! Đã đăng nhập = trang có danh sách hội thoại (bot::watch_list báo qua `page_seen`). Chỉ nhìn địa chỉ thì không đủ: vừa mở,
//! tài khoản đã bị văng vẫn ghé qua chat.zalo.me rồi mới bị chuyển sang trang đăng nhập.
//! Bị văng: Zalo thì trang chuyển hẳn sang id.zalo.me; WhatsApp thì địa chỉ giữ nguyên nhưng hiện mã QR.
//! Lưu lúc bị văng ở %LOCALAPPDATA%\MinhlandChat\login.json để mở lại app vẫn biết.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::util::{data_root, log};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Login {
    /// chưa mở Zalo / WhatsApp của tài khoản này
    Closed,
    /// đang mở, chưa rõ
    Loading,
    In,
    Out,
}

/// Phải thấy giống nhau liên tiếp chừng này lần đọc mới kết luận (lúc mở, trang có thể ghé qua nơi khác rồi mới ở yên).
const SURE_READS: u32 = 3;
const EVERY: Duration = Duration::from_secs(4);

#[derive(Clone, Debug)]
pub struct Target {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub port: u16,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
struct Saved {
    out: bool,
    /// lúc app thấy bị văng (rỗng = đã đăng xuất từ trước khi app theo dõi)
    at: String,
}

struct State {
    targets: Vec<Target>,
    /// lần đọc trang gần nhất (true = thấy danh sách hội thoại, false = màn hình mã QR của WhatsApp)
    page: Option<HashMap<String, bool>>,
    now: Option<HashMap<String, Login>>,
    /// số lần liên tiếp đọc thấy (đăng nhập?, lần)
    reads: Option<HashMap<String, (bool, u32)>>,
    saved: Option<HashMap<String, Saved>>,
}

static STATE: Mutex<State> = Mutex::new(State { targets: Vec::new(), page: None, now: None, reads: None, saved: None });

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(&mut STATE.lock().unwrap_or_else(|e| e.into_inner()))
}

fn read(p: &Path) -> HashMap<String, Saved> {
    std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn write(p: &Path, d: &HashMap<String, Saved>) -> std::io::Result<()> {
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(d)?)?;
    std::fs::rename(&tmp, p)
}

pub fn set_targets(t: Vec<Target>) {
    with(|s| s.targets = t);
}

/// Trang vừa đọc: thấy danh sách hội thoại (true) hay đang ở màn hình mã QR (false).
pub fn page_seen(id: &str, logged: bool) {
    with(|s| s.page.get_or_insert_with(HashMap::new).insert(id.to_string(), logged));
}

pub fn state(id: &str) -> Login {
    with(|s| {
        if !s.targets.iter().any(|t| t.id == id) {
            return Login::Closed;
        }
        s.now.as_ref().and_then(|m| m.get(id).copied()).unwrap_or(Login::Loading)
    })
}

/// (trạng thái, chữ hiện ở danh sách): "Đã đăng xuất · 26/12 18:05"
pub fn describe(id: &str) -> (Login, String) {
    let st = state(id);
    let text = match st {
        Login::Closed => "Chưa mở".to_string(),
        Login::Loading => "Đang tải…".into(),
        Login::In => "Đang đăng nhập".into(),
        Login::Out => match with(|s| s.saved.as_ref().and_then(|m| m.get(id).map(|x| x.at.clone()))).as_deref().and_then(short_time) {
            Some(t) => format!("Bị văng · {t}"),
            None => "Đã đăng xuất".into(),
        },
    };
    (st, text)
}

/// "2026-12-26 18:05" -> "26/12 18:05"
fn short_time(s: &str) -> Option<String> {
    Some(format!("{}/{} {}", s.get(8..10)?, s.get(5..7)?, s.get(11..16)?))
}

/// Kết luận từ địa chỉ trang và lần đọc trang gần nhất. None = chưa rõ (trang trống, đang tải, đang chuyển).
fn from_urls(kind: &str, urls: &[String], page: Option<bool>) -> Option<bool> {
    let host = |h: &str| urls.iter().any(|u| u.split("://").nth(1).unwrap_or("").split(['/', '?']).next() == Some(h));
    if kind == "wa" {
        return if host("web.whatsapp.com") { page } else { None };
    }
    if host("chat.zalo.me") {
        return page.filter(|p| *p);
    }
    if host("oa.zalo.me") {
        return Some(true); // trang quản lý OA không có danh sách để đọc: `note` chờ vài lần đọc rồi mới tin
    }
    if host("id.zalo.me") {
        return Some(false);
    }
    None
}

fn urls(port: u16) -> Option<Vec<String>> {
    let (st, body) = crate::http::get(&format!("http://127.0.0.1:{port}/json"), Duration::from_secs(2)).ok()?;
    if st != 200 {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(&body).ok()?;
    Some(v.as_array()?.iter().filter(|t| t["type"] == "page").filter_map(|t| t["url"].as_str().map(String::from)).collect())
}

/// Ghi nhận một lần đọc; trả về true nếu tài khoản đang đăng nhập vừa bị văng.
fn note(s: &mut State, id: &str, seen: Option<bool>, at: &str) -> bool {
    let now = s.now.get_or_insert_with(HashMap::new);
    let saved = s.saved.get_or_insert_with(HashMap::new);
    let reads = s.reads.get_or_insert_with(HashMap::new);
    let n = match seen {
        None => 0,
        Some(v) => {
            let r = reads.entry(id.to_string()).or_insert((v, 0));
            *r = if r.0 == v { (v, r.1 + 1) } else { (v, 1) };
            r.1
        }
    };
    match seen {
        None => {
            now.entry(id.to_string()).or_insert(Login::Loading);
            false
        }
        Some(true) if n < SURE_READS => {
            now.entry(id.to_string()).or_insert(Login::Loading);
            false
        }
        Some(true) => {
            now.insert(id.to_string(), Login::In);
            saved.insert(id.to_string(), Saved::default());
            false
        }
        Some(false) => {
            // trang đăng nhập rồi thì lần đọc danh sách hội thoại trước đó hết giá trị
            if let Some(p) = s.page.as_mut().filter(|p| p.get(id) == Some(&true)) {
                p.remove(id);
            }
            let known = saved.get(id).cloned();
            if n < SURE_READS && !known.as_ref().map(|k| k.out).unwrap_or(false) {
                return false;
            }
            now.insert(id.to_string(), Login::Out);
            match known {
                Some(k) if k.out => false,
                Some(_) => {
                    saved.insert(id.to_string(), Saved { out: true, at: at.to_string() });
                    true
                }
                None => {
                    // app chưa từng thấy tài khoản này đăng nhập: không rõ đăng xuất từ lúc nào
                    saved.insert(id.to_string(), Saved { out: true, at: String::new() });
                    false
                }
            }
        }
    }
}

pub fn start(hwnd: isize) {
    let p = data_root().join("login.json");
    with(|s| s.saved = Some(read(&p)));
    std::thread::spawn(move || loop {
        std::thread::sleep(EVERY);
        let (targets, page) = with(|s| {
            // tài khoản vừa đóng: quên trạng thái đang hiện, mở lại thì đọc lại từ đầu
            let ids: Vec<String> = s.targets.iter().map(|t| t.id.clone()).collect();
            let keep = |k: &String| ids.contains(k);
            if let Some(m) = s.now.as_mut() {
                m.retain(|k, _| keep(k));
            }
            if let Some(m) = s.page.as_mut() {
                m.retain(|k, _| keep(k));
            }
            if let Some(m) = s.reads.as_mut() {
                m.retain(|k, _| keep(k));
            }
            (s.targets.clone(), s.page.clone().unwrap_or_default())
        });
        let before = with(|s| s.saved.clone().unwrap_or_default());
        let mut changed = false;
        for t in &targets {
            let Some(u) = urls(t.port) else { continue };
            let seen = from_urls(&t.kind, &u, page.get(&t.id).copied());
            let (kicked, was, is) = with(|s| {
                let was = s.now.as_ref().and_then(|m| m.get(&t.id).copied());
                let k = note(s, &t.id, seen, &crate::memory::now_str());
                (k, was, s.now.as_ref().and_then(|m| m.get(&t.id).copied()))
            });
            changed |= was != is;
            if kicked {
                log(&format!("[{}] bị đăng xuất", t.name));
                crate::bot::push_event(hwnd, format!("{} bị đăng xuất", t.name), "Mở tài khoản này và quét lại mã QR để tiếp tục nhận tin.".into());
            }
        }
        let after = with(|s| s.saved.clone().unwrap_or_default());
        if after != before {
            if let Err(e) = write(&p, &after) {
                log(&format!("Không lưu được trạng thái đăng nhập: {e}"));
            }
        }
        if changed {
            crate::bot::repaint(hwnd);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<String> {
        vec![s.to_string()]
    }

    #[test]
    fn login_from_page_address() {
        assert_eq!(from_urls("", &u("https://chat.zalo.me/"), Some(true)), Some(true));
        assert_eq!(from_urls("", &u("https://chat.zalo.me/"), None), None, "vừa mở, chưa thấy danh sách hội thoại");
        assert_eq!(from_urls("", &u("https://id.zalo.me/account?continue=https%3A%2F%2Fchat.zalo.me%2F"), None), Some(false));
        assert_eq!(from_urls("oa", &u("https://oa.zalo.me/manage/oa"), None), Some(true));
        assert_eq!(from_urls("wa", &u("https://web.whatsapp.com/"), Some(false)), Some(false));
        assert_eq!(from_urls("wa", &u("https://web.whatsapp.com/"), None), None, "WhatsApp chưa đọc trang thì chưa kết luận");
        assert_eq!(from_urls("", &u("about:blank"), None), None);
    }

    #[test]
    fn kicked_only_after_being_logged_in() {
        let mut s = State { targets: vec![], page: None, now: None, reads: None, saved: None };
        // chưa từng thấy đăng nhập: chỉ là "đã đăng xuất", không báo
        assert!(!(0..5).any(|_| note(&mut s, "a", Some(false), "t")));
        assert_eq!(s.now.as_ref().unwrap()["a"], Login::Out);
        assert_eq!(s.saved.as_ref().unwrap()["a"].at, "");
        // đang đăng nhập, ghé qua trang đăng nhập thoáng chốc: không tính
        for _ in 0..3 {
            note(&mut s, "a", Some(true), "t");
        }
        assert!(!note(&mut s, "a", Some(false), "t"));
        assert_eq!(s.now.as_ref().unwrap()["a"], Login::In);
        // ở hẳn đó: bị văng, báo đúng một lần
        let n = (0..6).filter(|_| note(&mut s, "a", Some(false), "2026-12-26 18:05")).count();
        assert_eq!(n, 1);
        assert_eq!(short_time(&s.saved.as_ref().unwrap()["a"].at).unwrap(), "26/12 18:05");
        // mở lại app: trang OA ghé qua trang quản lý rồi về trang đăng nhập -> giữ nguyên giờ bị văng, không báo lại
        s.now = None;
        s.reads = None;
        let again = [Some(true), None, Some(false), Some(false), Some(false), Some(false)];
        assert!(!again.into_iter().any(|x| note(&mut s, "a", x, "2026-12-27 08:00")));
        assert_eq!(s.saved.as_ref().unwrap()["a"].at, "2026-12-26 18:05");
    }
}

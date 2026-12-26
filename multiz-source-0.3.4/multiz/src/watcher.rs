//! Theo dõi tin nhắn mới của từng phiên.
//!
//! Zalo Web và WhatsApp Web: bot::start_page_watcher đọc danh sách hội thoại qua DevTools, `ListState` so với lần trước.
//! Phiên không đọc được qua DevTools (trang Zalo OA, không mở được cổng): đọc cửa sổ bằng UI Automation ở luồng riêng.
//! UI Automation bắt Chrome dựng cây trợ năng cho cả trang (chậm), nên chỉ dùng khi không còn cách nào khác.
//!
//! Cách làm: đọc các dòng chữ trong cột danh sách hội thoại (bên trái cửa sổ Zalo),
//! chuẩn hóa (bỏ giờ, số) rồi so với lần đọc trước. Dòng mới xuất hiện = có tin mới.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::VARIANT;
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::Com::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsWindow, PostMessageW};

use crate::util::log;

pub const WM_WATCH_EVENT: u32 = 0x8000 + 11; // WM_APP + 11

#[derive(Clone)]
pub struct Target {
    pub id: String,
    pub hwnd: isize,
    /// người dùng đang xem tài khoản này (không cần báo)
    pub active: bool,
}

#[derive(Clone, Debug)]
pub struct Event {
    pub id: String,
    pub title: String,
    pub text: String,
}

#[derive(Default)]
struct Shared {
    targets: Vec<Target>,
    events: Vec<Event>,
}

fn shared() -> &'static Mutex<Shared> {
    static S: OnceLock<Mutex<Shared>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Shared::default()))
}

pub fn set_targets(t: Vec<Target>) {
    if let Ok(mut s) = shared().lock() {
        s.targets = t;
    }
}

pub fn take_events() -> Vec<Event> {
    shared().lock().map(|mut s| std::mem::take(&mut s.events)).unwrap_or_default()
}

/// Đưa tin mới vào hàng chờ và báo cửa sổ chính (dùng chung cho cả hai cách theo dõi).
pub fn push(notify_hwnd: isize, events: Vec<Event>) {
    if let Ok(mut s) = shared().lock() {
        s.events.extend(events);
    }
    unsafe {
        let _ = PostMessageW(HWND(notify_hwnd as *mut _), WM_WATCH_EVENT, WPARAM(0), LPARAM(0));
    }
}

// ---------------- so danh sách hội thoại đọc qua DevTools (bot::start_page_watcher) ----------------

/// Một dòng trong danh sách hội thoại.
pub struct Row<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub unread: u32,
    pub preview: &'a str,
}

/// Những gì đã thấy trong danh sách hội thoại của một tài khoản.
#[derive(Default)]
pub struct ListState {
    /// id hội thoại -> (số tin chưa đọc, dòng xem trước)
    seen: HashMap<String, (u32, String)>,
    reads: u32,
}

impl ListState {
    /// ~60 giây đầu (24 lần × 2,5 s) Zalo còn tải và sắp xếp lại danh sách: chỉ ghi nhớ.
    const WARM_UP: u32 = 24;

    /// Trả về (tên hội thoại, nội dung) của các tin mới. `active` = người dùng đang xem, không cần báo.
    pub fn update(&mut self, rows: &[Row], active: bool) -> Vec<(String, String)> {
        if rows.is_empty() {
            return vec![];
        }
        self.reads = self.reads.saturating_add(1);
        // danh sách ảo: cuộn xuống thì hiện toàn hội thoại lạ, không phải tin mới
        let known = rows.iter().filter(|r| self.seen.contains_key(r.id)).count();
        let scrolled = rows.len() > 4 && known * 2 < rows.len();
        let quiet = active || scrolled || self.reads <= Self::WARM_UP;
        // hội thoại có tin mới nhảy lên trên các hội thoại đã biết. Hội thoại lạ nằm DƯỚI cùng chỉ là dòng cũ vừa lộ ra
        // (phóng to cửa sổ, cuộn một chút), không phải tin mới
        let last_known = rows.iter().rposition(|r| self.seen.contains_key(r.id)).unwrap_or(0);
        let mut out = vec![];
        for (i, r) in rows.iter().enumerate() {
            let new = match self.seen.get(r.id) {
                None => i <= last_known,
                // cùng nội dung thì phải tăng số chưa đọc mới là tin mới (dấu chưa đọc của Zalo có lúc chớp tắt)
                Some((u, p)) => !same_preview(p, r.preview) || (*u > 0 && r.unread > *u),
            };
            if !quiet && new && r.unread > 0 && !is_mine(r.preview) {
                out.push((r.name.to_string(), r.preview.to_string()));
            }
            self.seen.insert(r.id.to_string(), (r.unread, r.preview.to_string()));
        }
        out
    }
}

/// Hai dòng xem trước là cùng một tin: Zalo cắt ngắn ("Cho em hỏi…") theo bề rộng cửa sổ, đổi cỡ cửa sổ là chữ đổi.
fn same_preview(a: &str, b: &str) -> bool {
    fn cut(s: &str) -> Option<&str> {
        let s = s.trim();
        s.strip_suffix("...").or_else(|| s.strip_suffix('…')).map(|x| x.trim_end())
    }
    if a.trim() == b.trim() {
        return true;
    }
    match (cut(a), cut(b)) {
        (Some(x), Some(y)) => x.starts_with(y) || y.starts_with(x),
        (Some(x), None) => b.trim().starts_with(x),
        (None, Some(y)) => a.trim().starts_with(y),
        (None, None) => false,
    }
}

/// Dòng xem trước là tin do chính mình gửi.
fn is_mine(preview: &str) -> bool {
    let t = preview.trim_start();
    t.starts_with("Bạn:") || t.starts_with("Bạn :") || t.starts_with("You:")
}

struct Line {
    top: i32,
    left: i32,
    text: String,
    norm: String,
}

fn normalize(s: &str) -> String {
    let lower = s.to_lowercase();
    let mut t = lower.clone();
    for wd in ["vừa xong", "hôm qua", "giây", "phút", "giờ", "ngày", "tuần", "tháng", "năm", "trước", "just now"]
    {
        t = t.replace(wd, " ");
    }
    let t: String =
        t.chars().map(|c| if c.is_ascii_digit() || c == '/' || c == ':' || c == '+' { ' ' } else { c }).collect();
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

unsafe fn read_lines(uia: &IUIAutomation, hwnd: isize) -> windows::core::Result<Vec<Line>> {
    let h = HWND(hwnd as *mut _);
    let el = uia.ElementFromHandle(h)?;
    let mut wr = RECT::default();
    let _ = GetWindowRect(h, &mut wr);
    let dpi = GetDpiForWindow(h).max(96) as f32 / 96.0;
    let width = (wr.right - wr.left) as f32;
    let x_min = (56.0 * dpi) as i32;
    let x_max = ((480.0 * dpi).min(width * 0.55)) as i32;
    let y_min = (56.0 * dpi) as i32;

    let cond = uia.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_TextControlTypeId.0))?;
    let cache = uia.CreateCacheRequest()?;
    cache.AddProperty(UIA_NamePropertyId)?;
    cache.AddProperty(UIA_BoundingRectanglePropertyId)?;
    // ưu tiên lấy kèm bộ đệm (nhanh); nếu hệ thống không hỗ trợ thì đọc từng phần tử
    let (arr, cached) = match el.FindAllBuildCache(TreeScope_Descendants, &cond, &cache) {
        Ok(a) => (a, true),
        Err(_) => (el.FindAll(TreeScope_Descendants, &cond)?, false),
    };
    let n = arr.Length()?;
    let mut out = vec![];
    for i in 0..n {
        let e = arr.GetElement(i)?;
        let name = if cached { e.CachedName() } else { e.CurrentName() };
        let name = name.map(|b| b.to_string()).unwrap_or_default();
        let name = name.trim().to_string();
        if name.is_empty() {
            continue;
        }
        let r = if cached { e.CachedBoundingRectangle() } else { e.CurrentBoundingRectangle() };
        let r = r.unwrap_or_default();
        if r.right <= r.left || r.bottom <= r.top {
            continue; // phần tử ẩn / ngoài màn hình
        }
        let cx = (r.left + r.right) / 2 - wr.left;
        let top = r.top - wr.top;
        if cx < x_min || cx > x_max || top < y_min || r.bottom > wr.bottom {
            continue;
        }
        let norm = normalize(&name);
        if norm.chars().count() < 2 {
            continue;
        }
        out.push(Line { top, left: r.left - wr.left, text: name, norm });
    }
    out.sort_by_key(|l| (l.top, l.left));
    Ok(out)
}

/// Dòng đã thấy gần đây được coi là cũ. Zalo vẽ lại danh sách hội thoại chập chờn
/// (lúc có, lúc mất vài dòng); nếu chỉ so với lần đọc ngay trước thì một dòng cũ
/// hiện lại sẽ bị tưởng là tin mới và báo liên tục vài giây một lần.
const SEEN_TTL: Duration = Duration::from_secs(20 * 60);

struct AccState {
    seen: HashMap<String, Instant>,
    /// số lần đã đọc; vài lần đầu chỉ ghi nhớ (Zalo còn đang tải danh sách)
    reads: u32,
}

impl AccState {
    fn remember(&mut self, lines: &[Line]) {
        let now = Instant::now();
        for l in lines {
            self.seen.insert(l.norm.clone(), now);
        }
        self.seen.retain(|_, t| now.duration_since(*t) < SEEN_TTL);
    }
}

pub fn start(notify_hwnd: isize) {
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uia: IUIAutomation = match CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) {
            Ok(u) => u,
            Err(e) => {
                log(&format!("Không khởi tạo được UI Automation: {e}"));
                return;
            }
        };
        log("Bắt đầu theo dõi tin nhắn mới (UI Automation)");
        let mut states: HashMap<String, AccState> = HashMap::new();
        let mut logged_empty: HashSet<String> = HashSet::new();
        let mut logged_err: HashSet<String> = HashSet::new();
        loop {
            std::thread::sleep(Duration::from_millis(2500));
            let targets = match shared().lock() {
                Ok(s) => s.targets.clone(),
                Err(_) => continue,
            };
            states.retain(|id, _| targets.iter().any(|t| &t.id == id));
            let mut new_events = vec![];
            for t in &targets {
                if !IsWindow(HWND(t.hwnd as *mut _)).as_bool() {
                    continue;
                }
                let started = Instant::now();
                let lines = match read_lines(&uia, t.hwnd) {
                    Ok(l) => l,
                    Err(e) => {
                        let msg = format!("{}: đọc giao diện lỗi {e}", t.id);
                        if logged_err.insert(msg.clone()) {
                            log(&msg);
                        }
                        continue;
                    }
                };
                if lines.is_empty() {
                    if logged_empty.insert(t.id.clone()) {
                        log(&format!("{}: chưa đọc được dòng chữ nào trong danh sách hội thoại (có thể đang ở màn hình đăng nhập)", t.id));
                    }
                    continue;
                }
                if logged_empty.remove(&t.id) || !states.contains_key(&t.id) {
                    log(&format!(
                        "{}: đọc được {} dòng trong danh sách hội thoại ({} ms)",
                        t.id,
                        lines.len(),
                        started.elapsed().as_millis()
                    ));
                }
                let st = states.entry(t.id.clone()).or_insert(AccState { seen: HashMap::new(), reads: 0 });
                st.reads += 1;
                // ~60 giây đầu (24 lần × 2,5 s) Zalo còn tải và sắp xếp lại danh sách: chỉ ghi nhớ
                if st.reads <= 24 || t.active {
                    st.remember(&lines);
                    continue;
                }
                let new_idx: Vec<usize> =
                    lines.iter().enumerate().filter(|(_, l)| !st.seen.contains_key(&l.norm)).map(|(i, _)| i).collect();
                // bỏ tin do chính mình gửi
                let real: Vec<usize> = new_idx
                    .iter()
                    .copied()
                    .filter(|&i| !is_mine(&lines[i].text))
                    .collect();
                if !new_idx.is_empty() && new_idx.len() <= 4 && !real.is_empty() {
                    let i = real[0];
                    // tiêu đề = dòng ngay phía trên (tên hội thoại), nếu gần
                    let mut title = String::new();
                    let mut text = lines[i].text.clone();
                    if i > 0 && lines[i].top - lines[i - 1].top < 40 && lines[i].top - lines[i - 1].top > 4 {
                        title = lines[i - 1].text.clone();
                    } else if i + 1 < lines.len()
                        && lines[i + 1].top - lines[i].top < 40
                        && lines[i + 1].top - lines[i].top > 4
                    {
                        title = lines[i].text.clone();
                        text = lines[i + 1].text.clone();
                    }
                    new_events.push(Event { id: t.id.clone(), title, text });
                } else if new_idx.len() > 4 {
                    log(&format!("{}: {} dòng thay đổi cùng lúc, coi như tải lại danh sách", t.id, new_idx.len()));
                }
                st.remember(&lines);
            }
            if !new_events.is_empty() {
                push(notify_hwnd, new_events);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row<'a>(id: &'a str, unread: u32, preview: &'a str) -> Row<'a> {
        Row { id, name: id, unread, preview }
    }

    fn warmed(rows: &[Row]) -> ListState {
        let mut l = ListState::default();
        for _ in 0..=ListState::WARM_UP {
            assert!(l.update(rows, false).is_empty(), "lúc mới mở không được báo tin cũ");
        }
        l
    }

    #[test]
    fn reports_only_new_incoming() {
        let base = || vec![row("a", 0, "chào em"), row("b", 2, "ok"), row("c", 0, "Bạn: dạ"), row("d", 0, "x"), row("e", 0, "y")];
        let mut l = warmed(&base());
        let mut r = base();
        r[0] = row("a", 1, "căn này giá sao");
        assert_eq!(l.update(&r, false), vec![("a".to_string(), "căn này giá sao".to_string())]);
        assert!(l.update(&r, false).is_empty(), "không báo lại tin đã báo");
        r[0] = row("a", 0, "căn này giá sao"); // đã đọc trên điện thoại
        assert!(l.update(&r, false).is_empty());
        r[2] = row("c", 0, "Bạn: em gửi anh"); // tin mình gửi
        assert!(l.update(&r, false).is_empty());
        r[1] = row("b", 2, "còn không em"); // số chưa đọc giữ nguyên ("5+") nhưng nội dung đổi
        assert_eq!(l.update(&r, false).len(), 1);
        r.insert(0, row("khách mới", 1, "alo")); // hội thoại chưa từng thấy
        assert_eq!(l.update(&r, false), vec![("khách mới".to_string(), "alo".to_string())]);
    }

    #[test]
    fn resizing_shortens_previews_but_is_not_new_mail() {
        let wide = || vec![row("a", 1, "Nam: Cho em hỏi căn hai phòng ngủ còn không ạ"), row("b", 2, "Hoa: Anh ơi gửi em bảng giá mới nh..."), row("c", 0, "ok")];
        let narrow = [row("a", 1, "Nam: Cho em hỏi..."), row("b", 2, "Hoa: Anh ơi…"), row("c", 0, "ok")];
        let mut l = warmed(&wide());
        assert!(l.update(&narrow, false).is_empty(), "thu hẹp");
        assert!(l.update(&wide(), false).is_empty(), "mở rộng lại");
        let mut r = wide();
        r[2] = row("c", 1, "ok"); // dấu chưa đọc chớp lên, nội dung y nguyên
        assert!(l.update(&r, false).is_empty());
        r[1] = row("b", 3, "Hoa: Anh ơi còn đó không..."); // tin mới thật
        assert_eq!(l.update(&r, false).len(), 1);
        r[0] = row("a", 2, "Nam: Cho em hỏi căn hai phòng ngủ còn không ạ"); // nhắn lại y câu cũ
        assert_eq!(l.update(&r, false).len(), 1);
    }

    #[test]
    fn enlarging_the_window_is_not_new_mail() {
        let base = || vec![row("a", 0, "1"), row("b", 2, "2"), row("c", 0, "3"), row("d", 1, "4")];
        let mut l = warmed(&base());
        let mut r = base();
        r.extend([row("cũ 1", 3, "tin hôm qua"), row("cũ 2", 1, "tin tuần trước"), row("cũ 3", 0, "x")]);
        assert!(l.update(&r, false).is_empty(), "cửa sổ to ra, lộ thêm hội thoại cũ chưa đọc");
        // đúng lúc đó có khách mới nhắn: vẫn phải báo
        r.insert(0, row("khách mới", 1, "alo"));
        r.push(row("cũ 4", 5, "y"));
        assert_eq!(l.update(&r, false), vec![("khách mới".to_string(), "alo".to_string())]);
    }

    #[test]
    fn quiet_when_watching_or_scrolled() {
        let base = [row("a", 0, "1"), row("b", 0, "2"), row("c", 0, "3"), row("d", 0, "4"), row("e", 0, "5")];
        let mut l = warmed(&base);
        assert!(l.update(&[row("a", 1, "mới")], true).is_empty(), "đang xem thì không báo");
        assert!(l.update(&[row("a", 1, "mới")], false).is_empty(), "rời đi cũng không báo lại tin đã thấy");
        let far = [row("p", 1, "1"), row("q", 3, "2"), row("r", 0, "3"), row("s", 1, "4"), row("t", 0, "5")];
        assert!(l.update(&far, false).is_empty(), "cuộn danh sách không phải tin mới");
    }
}

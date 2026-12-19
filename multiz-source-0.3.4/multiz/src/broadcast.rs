//! "Gửi tin chủ động" cho khách đã kết bạn: người bán soạn nội dung + chọn ảnh, AI chỉ đổi cách diễn đạt
//! cho từng khách (tránh hàng loạt tin giống hệt nhau), thông tin trọng tâm giữ nguyên từng chữ:
//!   - mọi con số / ngày tháng / phần trăm (kèm đơn vị ngay sau: tỷ, triệu, m², %…), mã căn (SX2, VT41, 3PN…);
//!   - các cụm người bán ghi ở ô "Thông tin phải giữ nguyên".
//! Bản AI viết bị kiểm tra lại: thiếu cụm nào hoặc có con số lạ thì viết lại; vẫn sai thì gửi nguyên văn bản gốc.
//!
//! Mỗi tài khoản Zalo một đợt gửi, lưu ở %LOCALAPPDATA%\MinhlandChat\broadcast\<id tài khoản>.json.
//! Luồng trợ lý (bot.rs) gửi lần lượt từng người theo giới hạn / khung giờ của đợt.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::ai::Connection;
use crate::util::{data_root, valid_id};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Pending,
    Sent,
    Failed,
    Skipped,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Pending => "Chờ gửi",
            Status::Sent => "Đã gửi",
            Status::Failed => "Lỗi",
            Status::Skipped => "Bỏ qua",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Recipient {
    pub user_id: String,
    pub name: String,
    /// "nam" / "nữ" / "" (theo hồ sơ Zalo)
    pub gender: String,
    /// năm sinh (0 = không rõ)
    pub birth_year: u32,
    pub status: Status,
    /// lý do lỗi / ghi chú
    pub detail: String,
    pub at: String,
    /// nội dung đã gửi thật (để xem lại)
    pub text: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Job {
    /// nội dung người bán soạn
    pub message: String,
    /// cụm phải giữ nguyên từng chữ (ngoài số liệu tự nhận ra)
    pub keep: Vec<String>,
    /// đường dẫn ảnh gửi kèm (sau phần chữ)
    pub images: Vec<String>,
    /// cho AI đổi cách diễn đạt theo từng khách
    pub rewrite: bool,
    pub per_day: u32,
    /// nghỉ ngẫu nhiên giữa hai người (phút)
    pub delay_min: u32,
    pub delay_max: u32,
    pub hours_from: String,
    pub hours_to: String,
    /// đang chạy (false = tạm dừng / chưa bắt đầu / đã xong)
    pub running: bool,
    pub created_at: String,
    pub recipients: Vec<Recipient>,
    /// (ngày "YYYY-MM-DD", số người đã gửi trong ngày đó)
    pub today: (String, u32),
}

impl Default for Job {
    fn default() -> Self {
        Job {
            message: String::new(),
            keep: vec![],
            images: vec![],
            rewrite: true,
            per_day: 30,
            delay_min: 3,
            delay_max: 8,
            hours_from: "08:30".into(),
            hours_to: "20:30".into(),
            running: false,
            created_at: String::new(),
            recipients: vec![],
            today: (String::new(), 0),
        }
    }
}

impl Job {
    pub fn count(&self, s: Status) -> usize {
        self.recipients.iter().filter(|r| r.status == s).count()
    }
    pub fn sent_today(&self, day: &str) -> u32 {
        if self.today.0 == day {
            self.today.1
        } else {
            0
        }
    }
}

fn path(acc: &str) -> Option<PathBuf> {
    valid_id(acc).then(|| data_root().join("broadcast").join(format!("{acc}.json")))
}

pub fn load(acc: &str) -> Job {
    path(acc).and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save(acc: &str, job: &Job) -> Result<(), String> {
    let p = path(acc).ok_or("id tài khoản không hợp lệ")?;
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(job).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &p).map_err(|e| e.to_string())
}

/// Đọc - sửa - ghi (luồng gửi và hộp thoại cùng ghi file này).
pub fn update(acc: &str, f: impl FnOnce(&mut Job)) -> Result<Job, String> {
    let mut j = load(acc);
    f(&mut j);
    save(acc, &j)?;
    Ok(j)
}

/// Đợt gửi đang bật (kể cả khi vừa gửi hết: luồng gửi sẽ tắt cờ và báo "đã gửi xong" ở vòng kế tiếp).
pub fn is_running(acc: &str) -> bool {
    load(acc).running
}

// ---------------- thông tin trọng tâm ----------------

/// đơn vị đi ngay sau con số: giữ cùng con số
const UNITS: [&str; 16] = ["tỷ", "tỉ", "triệu", "tr", "nghìn", "ngàn", "m2", "m²", "ha", "%", "tháng", "năm", "ngày", "căn", "phòng", "pn"];

fn norm(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    s.nfc().collect::<String>().to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Các "từ" có chữ số trong câu, đã bỏ dấu câu bám ngoài: ("12,8", false), ("SX2", true)… (true = mã có chữ cái).
fn digit_words(s: &str) -> Vec<(String, bool, usize)> {
    let words: Vec<&str> = s.split_whitespace().collect();
    let mut out = vec![];
    for (i, w) in words.iter().enumerate() {
        let w = w.trim_matches(|c: char| !(c.is_alphanumeric() || c == '%' || c == '²'));
        if !w.chars().any(|c| c.is_ascii_digit()) {
            continue;
        }
        let code = w.chars().any(|c| c.is_alphabetic() && c != '²');
        out.push((w.to_string(), code, i));
    }
    out
}

/// Thông tin trọng tâm tự nhận ra trong bản gốc: số (kèm đơn vị liền sau), mã căn; cộng các cụm người bán ghi.
pub fn key_facts(message: &str, keep: &[String]) -> Vec<String> {
    let words: Vec<&str> = message.split_whitespace().collect();
    let mut out: Vec<String> = vec![];
    let mut used_as_unit: Vec<usize> = vec![];
    for (w, code, i) in digit_words(message) {
        if used_as_unit.contains(&i) {
            continue; // "m2" đã đi cùng con số đứng trước
        }
        let mut fact = w.clone();
        if !code {
            if let Some(next) = words.get(i + 1) {
                let n = next.trim_matches(|c: char| !(c.is_alphanumeric() || c == '%' || c == '²')).to_lowercase();
                if UNITS.contains(&n.as_str()) && !w.ends_with('%') {
                    fact = format!("{w} {}", next.trim_matches(|c: char| !(c.is_alphanumeric() || c == '%' || c == '²')));
                    used_as_unit.push(i + 1);
                }
            }
        }
        if !out.iter().any(|x| norm(x) == norm(&fact)) {
            out.push(fact);
        }
    }
    for k in keep {
        let k = k.trim();
        if !k.is_empty() && !out.iter().any(|x| norm(x) == norm(k)) {
            out.push(k.to_string());
        }
    }
    out
}

/// `hay` chứa `needle` (không phân biệt hoa thường, khoảng trắng) và không dính vào chữ / số khác hai bên.
fn contains_whole(hay: &str, needle: &str) -> bool {
    let (h, n) = (norm(hay), norm(needle));
    if n.is_empty() {
        return true;
    }
    let mut from = 0;
    while let Some(pos) = h[from..].find(&n) {
        let s = from + pos;
        let e = s + n.len();
        let before = h[..s].chars().next_back();
        // "12,8" không được khớp vào "112,8" hay "12,85"; dấu chấm / phẩy cuối câu thì được
        let before_ok = before.map(|c| !c.is_alphanumeric()).unwrap_or(true);
        let mut rest = h[e..].chars();
        let after_ok = match rest.next() {
            None => true,
            Some(c) if c.is_alphanumeric() => false,
            Some(',') | Some('.') => !rest.next().map(|d| d.is_ascii_digit()).unwrap_or(false),
            Some(_) => true,
        };
        if before_ok && after_ok {
            return true;
        }
        from = s + n.chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    false
}

/// Kiểm tra bản AI viết: đủ mọi thông tin trọng tâm, không có con số / mã lạ. Err = mô tả chỗ sai.
pub fn check_rewrite(original: &str, keep: &[String], rewritten: &str) -> Result<(), String> {
    let missing: Vec<String> = key_facts(original, keep).into_iter().filter(|f| !contains_whole(rewritten, f)).collect();
    if !missing.is_empty() {
        return Err(format!("thiếu: {}", missing.join(" | ")));
    }
    let orig: Vec<String> = digit_words(original).into_iter().map(|(w, _, _)| norm(&w)).collect();
    let extra: Vec<String> =
        digit_words(rewritten).into_iter().map(|(w, _, _)| w).filter(|w| !orig.contains(&norm(w))).collect();
    if !extra.is_empty() {
        return Err(format!("có số / mã không có trong bản gốc: {}", extra.join(", ")));
    }
    Ok(())
}

/// Nhờ AI viết lại `message` cho một khách. `who` = cách gọi khách ("anh", "chị", "cô"… hoặc None nếu chưa rõ),
/// `me` = xưng hô của người bán ("em"…). Trả về 1–3 tin.
pub fn rewrite(conn: &Connection, message: &str, keep: &[String], name: &str, who: Option<&str>, me: &str, variant: u32) -> Result<Vec<String>, String> {
    let facts = key_facts(message, keep);
    let call_as = match who {
        Some(w) => format!("gọi khách là \"{w}\" (có thể kèm tên gọi ngắn nếu tên Zalo là tên người, ví dụ \"{w} Lan\")"),
        None => "chưa rõ giới tính: gọi \"anh chị\" hoặc tránh đại từ, không viết \"anh/chị\"".into(),
    };
    let sys = format!(
        "Bạn giúp một chuyên viên tư vấn bất động sản gửi tin Zalo cho khách đã kết bạn. Viết lại TIN GỐC dưới đây thành tin \
         gửi riêng cho khách tên Zalo \"{name}\".\n\
         QUY TẮC BẮT BUỘC:\n\
         - Giữ NGUYÊN TỪNG CHỮ các thông tin trọng tâm sau (không làm tròn, không đổi đơn vị, không viết bằng chữ): {}\n\
         - Không thêm thông tin, con số, mốc thời gian, ưu đãi, lời hứa nào không có trong tin gốc; không bỏ ý nào của tin gốc.\n\
         - Chỉ đổi lời chào, cách diễn đạt, thứ tự câu cho tự nhiên như người thật nhắn riêng; đây là biến thể số {variant}, \
         hãy diễn đạt khác các biến thể thông thường.\n\
         - Xưng \"{me}\", {call_as}. Tên Zalo là họ tên đầy đủ thì chỉ gọi tên (chữ cuối), ví dụ \"Trần Minh Khoa\" -> \"anh Khoa\"; \
         tên Zalo không giống tên người (biệt danh, tên công ty, có số điện thoại) thì không gọi tên.\n\
         - Độ dài tương đương tin gốc; không markdown, không gạch đầu dòng, không ký tên.\n\
         - Chia 1–3 tin ngắn như chat Zalo.\n\
         Chỉ trả về JSON {{\"messages\": [\"tin 1\", \"tin 2\"]}}.",
        if facts.is_empty() { "(không có)".to_string() } else { facts.iter().map(|f| format!("«{f}»")).collect::<Vec<_>>().join(", ") }
    );
    let is_gpt_oss = conn.model.contains("gpt-oss");
    let think = if conn.think.is_empty() && is_gpt_oss { "low".to_string() } else { conn.think.clone() };
    let mut body = json!({
        "model": conn.model,
        "messages": [
            { "role": "system", "content": sys },
            { "role": "user", "content": format!("TIN GỐC:\n{}", message.trim()) }
        ],
        "stream": false,
        "format": {
            "type": "object",
            "properties": { "messages": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 3 } },
            "required": ["messages"]
        },
        "options": {
            "temperature": 0.8,
            "top_p": 0.95,
            "num_predict": 600 + if think.is_empty() { 0 } else { 1000 }
        }
    });
    if !think.is_empty() {
        body["think"] = crate::ai::think_value(&think);
    }
    let _slot = crate::ai::ai_slot(crate::ai::Prio::Low, "viết lại tin gửi chủ động");
    let (status, resp) = crate::ai::chat_call(conn, &body, crate::ai::call_timeout(conn).max(std::time::Duration::from_secs(600)))?;
    if status != 200 {
        return Err(format!("Ollama trả về {status}"));
    }
    let v: Value = serde_json::from_str(&resp).map_err(|e| e.to_string())?;
    let content = v["message"]["content"].as_str().unwrap_or("");
    let start = content.find('{').ok_or("AI không trả về JSON")?;
    let end = content.rfind('}').ok_or("AI không trả về JSON")?;
    let out: Value = serde_json::from_str(&content[start..=end]).map_err(|e| format!("JSON hỏng: {e}"))?;
    let msgs: Vec<String> = out["messages"]
        .as_array()
        .map(|a| a.iter().filter_map(|m| m.as_str()).map(|m| m.replace("**", "").trim().to_string()).filter(|m| !m.is_empty()).collect())
        .unwrap_or_default();
    if msgs.is_empty() {
        return Err("AI trả về rỗng".into());
    }
    Ok(msgs)
}

/// Bản gửi cho một khách: AI viết (tối đa 2 lần, qua kiểm tra) hoặc nguyên văn bản gốc.
/// Trả về (các tin, ghi chú: "AI viết lại" / lý do dùng bản gốc).
pub fn compose(conn: &Connection, job: &Job, name: &str, who: Option<&str>, me: &str, variant: u32) -> (Vec<String>, String) {
    let original = vec![job.message.trim().to_string()];
    if !job.rewrite {
        return (original, "gửi nguyên văn".into());
    }
    let mut why = String::new();
    for k in 0..2 {
        match rewrite(conn, &job.message, &job.keep, name, who, me, variant * 2 + k) {
            Ok(m) => match check_rewrite(&job.message, &job.keep, &m.join("\n")) {
                Ok(()) => return (m, "AI viết lại".into()),
                Err(e) => why = e,
            },
            Err(e) => why = e,
        }
    }
    (original, format!("dùng bản gốc vì AI viết sai ({why})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MSG: &str = "Chào anh, bên em vừa mở bán khu Vịnh Tiên: nhà liền kề SX2 80 m2 giá 13,3 – 14 tỷ, \
                       thanh toán 30% đến 07/2026, chiết khấu 7,5%. Anh xem ảnh nha.";

    #[test]
    fn facts_found() {
        let f = key_facts(MSG, &["Vinhomes Green Paradise".into()]);
        assert_eq!(f, vec!["SX2", "80 m2", "13,3", "14 tỷ", "30%", "07/2026", "7,5%", "Vinhomes Green Paradise"]);
    }

    #[test]
    fn rewrite_checked() {
        let keep = vec!["Vinhomes Green Paradise".to_string()];
        let msg = format!("{MSG} Dự án Vinhomes Green Paradise.");
        let good = "Dạ chị Lan ơi, Vinhomes Green Paradise khu Vịnh Tiên mới mở bán nè: liền kề SX2 80 m2, giá 13,3 – 14 tỷ. \
                    Chị chỉ cần thanh toán 30% đến 07/2026, lại được chiết khấu 7,5% nữa. Em gửi chị ảnh nha.";
        assert_eq!(check_rewrite(&msg, &keep, good), Ok(()));
        // đổi số / thêm số lạ / thiếu cụm giữ nguyên
        let bad1 = good.replace("13,3", "13");
        assert!(check_rewrite(&msg, &keep, &bad1).unwrap_err().contains("13,3"));
        let bad2 = format!("{good} Còn 5 căn thôi ạ.");
        assert!(check_rewrite(&msg, &keep, &bad2).unwrap_err().contains('5'));
        let bad3 = good.replace("Vinhomes Green Paradise ", "");
        assert!(check_rewrite(&msg, &keep, &bad3).unwrap_err().contains("Green Paradise"));
        // "14 tỷ" không khớp nhầm vào "114 tỷ"; "7,5%" không khớp vào "7,55%"
        assert!(!contains_whole("giá 114 tỷ", "14 tỷ"));
        assert!(!contains_whole("chiết khấu 7,55%", "7,5%"));
        assert!(contains_whole("chiết khấu 7,5%.", "7,5%"));
        assert!(contains_whole("tới 07/2026, anh", "07/2026"));
    }

    /// Gọi Ollama thật: `cargo test live_rewrite -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_rewrite() {
        let conn = crate::ai::AiConfig::load().connection;
        let job = Job {
            message: std::env::var("MLC_MSG").unwrap_or_else(|_| MSG.into()),
            keep: vec!["khu Vịnh Tiên".into()],
            ..Default::default()
        };
        println!("giữ nguyên: {:?}", key_facts(&job.message, &job.keep));
        for (i, (name, who)) in [("Nguyễn Thị Lan", Some("chị")), ("Trần Minh Khoa", Some("anh")), ("Bé Bông", None)].iter().enumerate() {
            let started = std::time::Instant::now();
            let (m, note) = compose(&conn, &job, name, *who, "em", i as u32);
            println!("\n=== {name} ({note}, {} giây) ===", started.elapsed().as_secs());
            for x in m {
                println!("  > {x}");
            }
        }
    }
}

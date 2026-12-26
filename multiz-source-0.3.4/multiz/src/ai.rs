//! Cấu hình trợ lý AI (Ollama chạy trên máy) cho từng tài khoản Zalo.
//!
//! Giai đoạn 1: chỉ lưu cấu hình (ai.json) và kiểm tra kết nối Ollama.
//! Việc đọc tin / soạn câu trả lời / gửi tin sẽ dùng các cấu hình này ở giai đoạn sau.

use std::collections::HashMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::util::{data_root, log};

/// Chế độ AI của một tài khoản.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Không làm gì
    #[default]
    Off,
    /// Soạn sẵn câu trả lời, người dùng tự bấm gửi
    Suggest,
    /// Tự động gửi (theo các giới hạn bên dưới)
    Auto,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Off, Mode::Suggest, Mode::Auto];
    pub fn label(self) -> &'static str {
        match self {
            Mode::Off => "Tắt",
            Mode::Suggest => "Chỉ gợi ý câu trả lời (bạn tự bấm gửi)",
            Mode::Auto => "Tự động gửi",
        }
    }
    pub fn short(self) -> &'static str {
        match self {
            Mode::Off => "Tắt",
            Mode::Suggest => "Chỉ gợi ý",
            Mode::Auto => "Tự động",
        }
    }
}

/// Khi nào AI được phép hoạt động.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum Schedule {
    #[default]
    Always,
    /// Ngoài khung giờ làm việc (trong giờ thì người thật trả lời)
    OutsideHours,
    /// Chỉ trong khung giờ đã đặt
    WithinHours,
}

impl Schedule {
    pub const ALL: [Schedule; 3] = [Schedule::Always, Schedule::OutsideHours, Schedule::WithinHours];
    pub fn label(self) -> &'static str {
        match self {
            Schedule::Always => "Luôn luôn",
            Schedule::OutsideHours => "Chỉ ngoài giờ làm việc",
            Schedule::WithinHours => "Chỉ trong khung giờ làm việc",
        }
    }
}

/// Kết nối tới Ollama — dùng chung cho mọi tài khoản.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Connection {
    pub ollama_url: String,
    pub model: String,
    /// "" = mặc định của model; "low" | "medium" | "high" cho gpt-oss
    pub think: String,
    pub temperature: f32,
    /// chỉ chọn trong nhóm từ có tổng xác suất này (top_p, 0–1)
    pub top_p: f32,
    /// phạt lặp lại từ / cụm từ (1 = tắt)
    pub repeat_penalty: f32,
    /// số token tối đa của câu trả lời (num_predict)
    pub max_tokens: u32,
    /// thời gian chờ AI tối đa
    pub timeout_secs: u32,
    /// model tạo vector cho Database dự án (RAG)
    pub embed_model: String,
    /// nơi chạy AI soạn tin: "" / PROVIDER_OLLAMA = Ollama trên máy; PROVIDER_OPENROUTER = OpenRouter (Internet)
    pub provider: String,
    /// API key OpenRouter, đã mã hóa bằng DPAPI (chỉ tài khoản Windows này giải được)
    pub openrouter_key: String,
    /// model trên OpenRouter, ví dụ "openai/gpt-4o-mini"
    pub openrouter_model: String,
    /// OpenRouter lỗi (mất mạng, hết tiền, quá tải) thì dùng tạm Ollama trên máy
    pub cloud_fallback: bool,
}

pub const PROVIDER_OLLAMA: &str = "ollama";
pub const PROVIDER_OPENROUTER: &str = "openrouter";
pub const OPENROUTER_URL: &str = "https://openrouter.ai/api/v1";

impl Default for Connection {
    fn default() -> Self {
        Connection {
            ollama_url: "http://127.0.0.1:11434".into(),
            model: "qwen3-vl:30b-a3b-instruct".into(),
            think: String::new(),
            temperature: 0.7,
            top_p: 0.9,
            repeat_penalty: 1.1,
            max_tokens: 400,
            timeout_secs: 120,
            embed_model: "bge-m3:latest".into(),
            provider: String::new(),
            openrouter_key: String::new(),
            openrouter_model: String::new(),
            cloud_fallback: true,
        }
    }
}

impl Connection {
    /// Đang dùng OpenRouter (đã chọn, có key và model).
    pub fn is_cloud(&self) -> bool {
        self.provider == PROVIDER_OPENROUTER && !self.openrouter_key.is_empty() && !self.openrouter_model.trim().is_empty()
    }
    /// Tên model đang soạn tin (để ghi nhật ký).
    pub fn active_model(&self) -> String {
        if self.is_cloud() {
            format!("OpenRouter {}", self.openrouter_model.trim())
        } else {
            self.model.clone()
        }
    }
}

/// Giá trị "think" gửi Ollama: "off" / "false" / "none" = tắt hẳn chế độ suy nghĩ (mô hình kiểu Qwen mặc định bật,
/// làm chậm); "low" / "medium" / "high" giữ nguyên (gpt-oss).
pub fn think_value(t: &str) -> serde_json::Value {
    if matches!(t.trim(), "off" | "false" | "none") {
        serde_json::json!(false)
    } else {
        serde_json::json!(t)
    }
}

/// Gọi AI soạn tin. `body` là yêu cầu kiểu Ollama /api/chat (model, messages, options, format, think);
/// trả về (mã HTTP, thân phản hồi kiểu Ollama {"message":{"content":…}}) dù chạy ở Ollama hay OpenRouter,
/// nên mọi chỗ gọi đọc kết quả như cũ.
///
/// Đang tắt hẳn AI (hoặc vừa tắt trong lúc AI viết) thì trả về lỗi `power::OFF_MSG`, bỏ câu vừa viết.
pub fn chat_call(conn: &Connection, body: &serde_json::Value, timeout: Duration) -> Result<(u16, String), String> {
    if crate::power::all_off() {
        return Err(crate::power::OFF_MSG.into());
    }
    let r = chat_call_inner(conn, body, timeout);
    if crate::power::all_off() {
        return Err(crate::power::OFF_MSG.into());
    }
    r
}

fn chat_call_inner(conn: &Connection, body: &serde_json::Value, timeout: Duration) -> Result<(u16, String), String> {
    if conn.is_cloud() {
        let started = std::time::Instant::now();
        match openrouter_chat(conn, body, timeout) {
            Ok((200, s)) => {
                log(&format!("AI: {} trả lời sau {} giây", conn.active_model(), started.elapsed().as_secs()));
                return Ok((200, s));
            }
            // 400 = yêu cầu không hợp lệ với model này (ví dụ không hỗ trợ ép JSON): để chỗ gọi tự thử lại cách khác
            Ok((st, s)) if st == 400 || !conn.cloud_fallback => {
                log(&format!("AI: OpenRouter trả về {st}: {}", s.chars().take(300).collect::<String>()));
                return Ok((st, s));
            }
            Ok((st, s)) => log(&format!("AI: OpenRouter lỗi {st} ({}) — dùng tạm Ollama trên máy", s.chars().take(200).collect::<String>())),
            Err(e) if !conn.cloud_fallback => return Err(format!("OpenRouter: {e}")),
            Err(e) => log(&format!("AI: OpenRouter lỗi ({e}) — dùng tạm Ollama trên máy")),
        }
    }
    let url = format!("{}/api/chat", conn.ollama_url.trim_end_matches('/'));
    crate::http::post_json_ai(&url, &body.to_string(), timeout)
}

fn openrouter_key(conn: &Connection) -> String {
    crate::https::unprotect(&conn.openrouter_key)
}

/// Đổi yêu cầu kiểu Ollama sang OpenRouter (chuẩn OpenAI chat completions) và đổi kết quả về kiểu Ollama.
fn openrouter_chat(conn: &Connection, body: &serde_json::Value, timeout: Duration) -> Result<(u16, String), String> {
    use serde_json::json;
    let key = openrouter_key(conn);
    if key.is_empty() {
        return Err("chưa có API key OpenRouter (hoặc key được lưu bởi tài khoản Windows khác)".into());
    }
    let o = &body["options"];
    let mut req = json!({
        "model": conn.openrouter_model.trim(),
        "messages": body["messages"],
        "stream": false,
    });
    if let Some(v) = o["temperature"].as_f64() {
        req["temperature"] = json!(v);
    }
    if let Some(v) = o["top_p"].as_f64() {
        req["top_p"] = json!(v);
    }
    if let Some(v) = o["repeat_penalty"].as_f64() {
        req["repetition_penalty"] = json!(v);
    }
    if let Some(v) = o["num_predict"].as_u64() {
        req["max_tokens"] = json!(v);
    }
    match &body["format"] {
        serde_json::Value::Object(_) => {
            req["response_format"] = json!({
                "type": "json_schema",
                "json_schema": { "name": "reply", "strict": false, "schema": body["format"] }
            });
        }
        serde_json::Value::String(s) if s == "json" => req["response_format"] = json!({ "type": "json_object" }),
        _ => {}
    }
    // mức suy nghĩ của gpt-oss -> "reasoning effort" chung của OpenRouter (model không hỗ trợ thì bỏ qua);
    // không trả phần suy nghĩ về
    if let Some(t) = body["think"].as_str().filter(|t| matches!(*t, "low" | "medium" | "high")) {
        req["reasoning"] = json!({ "effort": t, "exclude": true });
    }
    let headers = [
        ("Authorization", format!("Bearer {key}")),
        ("Content-Type", "application/json".to_string()),
        ("X-Title", "Minhland Chat".to_string()),
    ];
    let (st, resp) = crate::https::request("POST", &format!("{OPENROUTER_URL}/chat/completions"), &headers, req.to_string().as_bytes(), timeout)?;
    if st != 200 {
        return Ok((st, resp));
    }
    let v: serde_json::Value = serde_json::from_str(&resp).map_err(|e| format!("OpenRouter trả về không phải JSON: {e}"))?;
    if v.get("error").is_some() {
        // OpenRouter đôi khi trả 200 kèm lỗi của nhà cung cấp phía sau
        let code = v["error"]["code"].as_u64().unwrap_or(502) as u16;
        return Ok((if code == 200 { 502 } else { code }, resp));
    }
    let content = v["choices"][0]["message"]["content"].as_str().unwrap_or("").to_string();
    if content.trim().is_empty() {
        return Ok((502, format!("OpenRouter trả về rỗng (finish_reason {})", v["choices"][0]["finish_reason"])));
    }
    let out = json!({ "model": v["model"], "message": { "role": "assistant", "content": content }, "usage": v["usage"] });
    Ok((200, out.to_string()))
}

/// Kiểm tra key OpenRouter + lấy danh sách model. Trả về (mô tả key, danh sách id model).
pub fn openrouter_check(key_plain: &str) -> Result<(String, Vec<String>), String> {
    let headers = [("Authorization", format!("Bearer {}", key_plain.trim()))];
    let (st, body) = crate::https::request("GET", &format!("{OPENROUTER_URL}/key"), &headers, &[], Duration::from_secs(20))?;
    if st != 200 {
        return Err(format!("OpenRouter từ chối key (mã {st}): {}", body.chars().take(200).collect::<String>()));
    }
    let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
    let d = &v["data"];
    let usage = d["usage"].as_f64().unwrap_or(0.0);
    let info = match d["limit"].as_f64() {
        Some(l) => format!("đã dùng ${usage:.2} / giới hạn ${l:.2}"),
        None => format!("đã dùng ${usage:.2}, không đặt giới hạn"),
    };
    let info = if d["is_free_tier"] == serde_json::json!(true) { format!("{info} (tài khoản chưa nạp tiền — chỉ dùng được model :free)") } else { info };
    let (st, body) = crate::https::request("GET", &format!("{OPENROUTER_URL}/models"), &[], &[], Duration::from_secs(30))?;
    let mut models: Vec<String> = if st == 200 {
        serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v["data"].as_array().map(|a| a.iter().filter_map(|m| m["id"].as_str().map(String::from)).collect()))
            .unwrap_or_default()
    } else {
        vec![]
    };
    models.sort();
    Ok((info, models))
}

pub const DEFAULT_NURTURE_GOAL: &str = "Hỏi thăm khách như người quen, nhắc lại đúng nhu cầu khách từng chia sẻ, \
chia sẻ MỘT thông tin mới hữu ích về dự án (giá, tiến độ, ưu đãi, tiện ích) nếu có trong tài liệu, \
rồi mời khách trao đổi thêm hoặc hẹn đi xem nhà mẫu. Nhẹ nhàng, không ép mua.";

/// Kịch bản mặc định cho các lượt chủ động nhắn: mỗi dòng là chủ đề của một lượt (lượt 1 = dòng 1…).
pub const DEFAULT_NURTURE_SCRIPT: &str = "Hỏi thăm, giới thiệu ngắn dự án khách quan tâm, gửi ảnh phối cảnh tổng thể
Gửi giá bán / chính sách bán hàng đang áp dụng, kèm ảnh bảng giá hoặc chính sách nếu có
Gửi mặt bằng, mẫu nhà hợp với nhu cầu khách (diện tích, số phòng), kèm ảnh mặt bằng / nhà mẫu
Cập nhật tiến độ xây dựng thực tế, kèm ảnh công trường
Giới thiệu tiện ích nổi bật (công viên, trường học, trung tâm thương mại…), kèm ảnh tiện ích
Mời khách đi xem nhà mẫu / tham quan dự án cuối tuần";

/// Vai trò mặc định cũ (trước 26/11/2026): xưng là "trợ lý" nên giọng máy móc — tự đổi sang mặc định mới.
const OLD_DEFAULT_PERSONA: &str = "Bạn là trợ lý chăm sóc khách hàng, trả lời lịch sự, ngắn gọn bằng tiếng Việt. \
Câu hỏi chung thì tự trả lời; thông tin riêng của dự án (giá, pháp lý, ưu đãi) \
chưa có dữ liệu thì nói sẽ kiểm tra và gửi lại sau.";

pub const DEFAULT_PERSONA: &str = "Bạn là chuyên viên tư vấn bất động sản lâu năm, đang tự nhắn Zalo với khách của mình. \
Tính cách: thẳng vào trọng tâm, ấm áp, hơi hài hước, biết lắng nghe; không vòng vo, không giọng quảng cáo. \
Mỗi lượt nhắn đều có mục đích: hiểu thêm nhu cầu khách (ở hay đầu tư, khu vực, loại căn, tài chính, thời điểm) \
và đưa khách tới bước tiếp theo (xem căn, nhận bảng giá, gọi điện, đi xem nhà mẫu). \
Thông tin riêng của dự án (giá, pháp lý, ưu đãi) chưa có dữ liệu thì hỏi rõ khách cần căn nào rồi hẹn gửi lại, không đoán.";

/// Từ khóa bàn giao mặc định cũ (trước 02/12/2026) — tài khoản chưa sửa danh sách này được tự nâng lên danh sách mới.
const OLD_DEFAULT_HANDOFF: [&str; 3] = ["gặp người thật", "khiếu nại", "hủy hợp đồng"];

/// Từ khóa bàn giao mặc định: khách nhắn có các cụm này (so khớp một phần, không phân biệt hoa thường) thì AI không
/// trả lời mà tạm dừng ở hội thoại đó và báo người thật. Chỉ gồm các cụm rõ nghĩa về tiền / giao dịch / khiếu nại;
/// chữ mơ hồ như "chốt" thì để AI hiểu theo mạch (xem mục GIAO DỊCH & CAM KẾT trong bot.rs).
pub const DEFAULT_HANDOFF_KEYWORDS: [&str; 11] = [
    "gặp người thật",
    "khiếu nại",
    "hủy hợp đồng",
    "hủy cọc",
    "hoàn cọc",
    "đã chuyển khoản",
    "chuyển khoản rồi",
    "đã ck",
    "đã cọc",
    "cọc rồi",
    "lừa đảo",
];

/// Hội thoại mẫu mặc định (few-shot): dạy nhịp nhắn và cách phản xạ, không phải dữ kiện để chép.
pub const DEFAULT_EXAMPLES: &str = "Khách: Em kiếm được bao nhiêu tiền
Em: Haha nghề này khách vui thì em mới có thu nhập anh ạ 😄 Mà anh đang tính mua để ở hay để đầu tư vậy anh?

Khách: Tại sao anh phải mua nhà của em
Em: Dạ câu này hay nè anh 😄 Mua qua em thì anh có người theo sát từ lúc chọn căn, giấy tờ, vay ngân hàng tới khi nhận nhà, vướng gì anh gọi em là xong.
Em: Anh cho em xin tầm tài chính với mục đích mua, em lọc sẵn 2–3 căn hợp nhất gửi anh xem trước nhé.

Khách: Sao em trả lời chậm thế
Em: Dạ em xin lỗi anh, em nhắn chậm quá 🙏 Anh đang cần gì cứ hỏi, em trả lời liền ạ.

Khách: Giá bao nhiêu em
Em: Dạ anh đang nhắm căn mấy phòng ngủ để em báo đúng giá căn đó cho anh ạ?

Khách: Ok để anh suy nghĩ thêm
Em: Dạ vâng anh cứ thong thả ạ. Cần so sánh thêm căn nào anh nhắn em nhé.

Khách: Em là người thật hay máy vậy
Em: Dạ em có dùng trợ lý để trả lời anh nhanh hơn ạ, còn tư vấn với chọn căn thì vẫn là em trực tiếp lo cho anh nha.";

/// Cấu hình AI riêng của một tài khoản Zalo.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct AccountAi {
    /// (không lưu) khách chưa viết chữ nào thì nhắn tiếng Anh — tài khoản WhatsApp của chiến dịch tiếng Anh
    #[serde(skip)]
    pub default_en: bool,
    pub mode: Mode,

    // ---- khi nào trả lời ----
    /// tin nhắn cá nhân (1-1)
    pub reply_private: bool,
    /// trong nhóm, chỉ khi được @nhắc tên
    pub reply_group_mention: bool,
    pub schedule: Schedule,
    /// khung giờ làm việc "HH:MM"
    pub hours_from: String,
    pub hours_to: String,
    /// ngày áp dụng khung giờ: T2, T3, T4, T5, T6, T7, CN
    pub days: [bool; 7],
    /// chờ bao lâu trước khi trả lời (nếu người thật trả lời trước thì bỏ qua)
    pub delay_secs: u32,
    /// tối đa số tin AI gửi trong một hội thoại mỗi giờ (0 = không giới hạn)
    pub max_per_chat_hour: u32,
    /// tối đa số tin AI gửi mỗi ngày cho tài khoản này (0 = không giới hạn)
    pub max_per_day: u32,
    /// chỉ trả lời khi tin có một trong các từ khóa (trống = mọi tin)
    pub trigger_keywords: Vec<String>,
    /// tên hội thoại không bao giờ trả lời
    pub ignore_chats: Vec<String>,
    /// gặp các từ này thì AI dừng ở hội thoại đó và báo người thật
    pub handoff_keywords: Vec<String>,

    // ---- nội dung trả lời ----
    /// (cũ, chỉ một dự án) — giữ để đọc ai.json cũ; luôn = dự án đầu tiên của `project_ids`
    pub project_id: String,
    /// các Database dự án dùng làm RAG cho tài khoản này (rỗng = không dùng)
    pub project_ids: Vec<String>,
    /// vai trò và hướng dẫn (system prompt)
    pub persona: String,
    /// thông tin / FAQ AI được phép dùng
    pub knowledge: String,
    /// sự thật về người bán (giới tính, số năm làm nghề, công ty, khu vực chuyên…) — AI chỉ được dùng đúng các ý này
    pub seller_info: String,
    /// hội thoại mẫu (few-shot) để AI bắt chước giọng nhắn
    pub examples: String,
    pub address_style: String,
    /// độ dài tối đa (ký tự)
    pub max_chars: u32,
    /// số tin gần nhất đưa vào làm ngữ cảnh
    pub context_messages: u32,
    /// tin gửi khi ngoài giờ (trống = để AI tự soạn)
    pub away_message: String,
    /// chữ ký thêm cuối tin
    pub signature: String,
    /// cho AI gửi ảnh từ Kho ảnh của Database dự án (chỉ chat 1-1, chế độ Tự động / khách đang chăm)
    pub send_images: bool,
    /// tối đa số ảnh mỗi lượt trả lời
    pub images_per_turn: u32,
    /// tối đa số ảnh mỗi ngày cho tài khoản này
    pub images_per_day: u32,

    // ---- chăm khách (bật cho từng hội thoại bằng nút "Chăm khách") ----
    /// mục tiêu khi chủ động nhắn khách cũ
    pub nurture_goal: String,
    /// khung giờ được chủ động nhắn / trả lời khách đang chăm "HH:MM"
    pub nurture_from: String,
    pub nurture_to: String,
    /// tối đa số lần chủ động nhắn mỗi ngày (cả tài khoản)
    pub nurture_max_per_day: u32,
    /// trò chuyện xong, im lặng bao nhiêu ngày thì hỏi thăm lại
    pub nurture_gap_days: u32,
    /// khách chưa trả lời: nhắn lại sau các mốc (ngày); hết danh sách thì dừng
    pub nurture_followups: Vec<u32>,
    /// kịch bản nhắn chủ động: mỗi dòng là chủ đề của một lượt (hết dòng thì AI tự chọn chủ đề chưa gửi)
    pub nurture_script: String,
    /// lượt chủ động được chia sẻ thông tin cụ thể từ Database dự án (giá, chính sách, tiến độ…)
    pub nurture_share_info: bool,
    /// số ảnh tối đa gửi kèm mỗi lượt chủ động (0 = không gửi ảnh)
    pub nurture_images: u32,
    /// tự gắn thẻ phân loại trên Zalo (KH quan tâm / KH chưa trả lời / KH không quan tâm) cho khách đã nhắn chủ động
    pub classify_tags: bool,
}

/// Các nhóm cài đặt được chép khi "Sao chép sang tài khoản khác".
#[derive(Clone, Copy, Debug, Default)]
pub struct CopyParts {
    pub projects: bool,
    pub replies: bool,
    pub hours: bool,
    pub handoff: bool,
    pub nurture: bool,
    pub seller: bool,
    pub mode: bool,
}

impl AccountAi {
    /// Chép các nhóm cài đặt đã chọn từ `src`. Danh sách hội thoại tắt AI không bao giờ chép: đó là tên khách của riêng
    /// từng tài khoản.
    pub fn copy_from(&mut self, src: &AccountAi, parts: &CopyParts) {
        let s = src.clone();
        if parts.projects {
            self.project_id = s.project_id;
            self.project_ids = s.project_ids;
        }
        if parts.replies {
            // tài khoản đích đang bật AI thì không được để trống vai trò
            if !s.persona.trim().is_empty() {
                self.persona = s.persona;
            }
            self.knowledge = s.knowledge;
            self.examples = s.examples;
            self.address_style = s.address_style;
            self.max_chars = s.max_chars;
            self.context_messages = s.context_messages;
            self.away_message = s.away_message;
            self.signature = s.signature;
            self.send_images = s.send_images;
            self.images_per_turn = s.images_per_turn;
            self.images_per_day = s.images_per_day;
        }
        if parts.hours {
            self.reply_private = s.reply_private;
            self.reply_group_mention = s.reply_group_mention;
            self.schedule = s.schedule;
            self.hours_from = s.hours_from;
            self.hours_to = s.hours_to;
            self.days = s.days;
            self.delay_secs = s.delay_secs;
            self.max_per_chat_hour = s.max_per_chat_hour;
            self.max_per_day = s.max_per_day;
            self.trigger_keywords = s.trigger_keywords;
        }
        if parts.handoff {
            self.handoff_keywords = s.handoff_keywords;
        }
        if parts.nurture {
            self.nurture_goal = s.nurture_goal;
            self.nurture_from = s.nurture_from;
            self.nurture_to = s.nurture_to;
            self.nurture_max_per_day = s.nurture_max_per_day;
            self.nurture_gap_days = s.nurture_gap_days;
            self.nurture_followups = s.nurture_followups;
            self.nurture_script = s.nurture_script;
            self.nurture_share_info = s.nurture_share_info;
            self.nurture_images = s.nurture_images;
            self.classify_tags = s.classify_tags;
        }
        if parts.seller {
            self.seller_info = s.seller_info;
        }
        if parts.mode {
            self.mode = s.mode;
        }
    }

    /// Chủ đề cho lượt chủ động thứ `nth` (1, 2, …) theo kịch bản; hết kịch bản thì None.
    pub fn nurture_topic(&self, nth: u32) -> Option<String> {
        self.nurture_script
            .lines()
            .map(|l| l.trim().trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ')' | '-' | '•')).trim())
            .filter(|l| !l.is_empty())
            .nth(nth.saturating_sub(1) as usize)
            .map(|l| l.to_string())
    }

    /// Các dự án đang dùng (bỏ trùng, bỏ dự án đã bị xóa).
    pub fn projects(&self) -> Vec<String> {
        let existing: Vec<String> = crate::database_du_an::project_names().into_iter().map(|(id, _)| id).collect();
        let mut out: Vec<String> = vec![];
        for id in &self.project_ids {
            if existing.contains(id) && !out.contains(id) {
                out.push(id.clone());
            }
        }
        out
    }
}

impl Default for AccountAi {
    fn default() -> Self {
        AccountAi {
            default_en: false,
            mode: Mode::Off,
            reply_private: true,
            reply_group_mention: false,
            schedule: Schedule::Always,
            hours_from: "08:00".into(),
            hours_to: "17:30".into(),
            days: [true, true, true, true, true, true, false],
            delay_secs: 60,
            max_per_chat_hour: 5,
            max_per_day: 100,
            trigger_keywords: vec![],
            ignore_chats: vec![],
            handoff_keywords: DEFAULT_HANDOFF_KEYWORDS.iter().map(|s| s.to_string()).collect(),
            project_id: String::new(),
            project_ids: vec![],
            persona: DEFAULT_PERSONA.into(),
            knowledge: String::new(),
            seller_info: String::new(),
            examples: DEFAULT_EXAMPLES.into(),
            address_style: "em - anh/chị".into(),
            max_chars: 500,
            context_messages: 20,
            away_message: String::new(),
            signature: String::new(),
            send_images: true,
            images_per_turn: 3,
            images_per_day: 20,
            nurture_goal: DEFAULT_NURTURE_GOAL.into(),
            nurture_from: "08:30".into(),
            nurture_to: "20:00".into(),
            nurture_max_per_day: 15,
            nurture_gap_days: 5,
            nurture_followups: vec![3, 7],
            nurture_script: DEFAULT_NURTURE_SCRIPT.into(),
            nurture_share_info: true,
            nurture_images: 2,
            classify_tags: true,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct AiConfig {
    pub connection: Connection,
    /// theo id tài khoản
    pub accounts: HashMap<String, AccountAi>,
}

impl AiConfig {
    pub fn path() -> std::path::PathBuf {
        data_root().join("ai.json")
    }

    /// Thời điểm sửa ai.json gần nhất (để giao diện tự cập nhật khi file đổi).
    pub fn modified() -> Option<std::time::SystemTime> {
        std::fs::metadata(Self::path()).and_then(|m| m.modified()).ok()
    }

    pub fn load() -> AiConfig {
        let p = Self::path();
        match std::fs::read_to_string(&p) {
            Ok(s) => {
                let mut cfg: AiConfig = serde_json::from_str(&s).unwrap_or_else(|e| {
                    log(&format!("ai.json lỗi, dùng mặc định: {e}"));
                    let _ = std::fs::copy(&p, data_root().join("ai.broken.json"));
                    AiConfig::default()
                });
                // tài khoản chưa từng sửa vai trò mặc định cũ -> dùng vai trò mặc định mới
                for a in cfg.accounts.values_mut() {
                    if a.persona.trim() == OLD_DEFAULT_PERSONA {
                        a.persona = DEFAULT_PERSONA.into();
                    }
                    // chưa từng sửa danh sách từ khóa bàn giao mặc định cũ -> dùng danh sách mới
                    if a.handoff_keywords.iter().map(|k| k.trim()).eq(OLD_DEFAULT_HANDOFF.iter().copied()) {
                        a.handoff_keywords = DEFAULT_HANDOFF_KEYWORDS.iter().map(|s| s.to_string()).collect();
                    }
                    // ai.json cũ chỉ có một dự án
                    if a.project_ids.is_empty() && !a.project_id.is_empty() {
                        a.project_ids.push(a.project_id.clone());
                    }
                }
                cfg
            }
            Err(_) => AiConfig::default(),
        }
    }

    pub fn save(&self) {
        let mut cfg = self.clone();
        for a in cfg.accounts.values_mut() {
            a.project_id = a.project_ids.first().cloned().unwrap_or_default();
        }
        let p = Self::path();
        let tmp = data_root().join("ai.json.tmp");
        if let Ok(s) = serde_json::to_string_pretty(&cfg) {
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
    }

    /// Cài đặt AI của tài khoản. Tài khoản chưa có cài đặt riêng (ví dụ vừa thêm trên máy mới cài từ gói) thì lấy theo
    /// cài đặt mẫu `_mau` — mọi tinh chỉnh (dự án, kịch bản, giới hạn…) trừ chế độ: luôn Tắt tới khi bạn tự bật,
    /// và không mang danh sách hội thoại tắt AI của tài khoản khác.
    pub fn account(&self, id: &str) -> AccountAi {
        self.accounts.get(id).cloned().unwrap_or_else(|| {
            self.accounts
                .get(TEMPLATE_ACCOUNT)
                .cloned()
                .map(|mut a| {
                    a.mode = Mode::Off;
                    a.ignore_chats.clear();
                    a
                })
                .unwrap_or_default()
        })
    }

    pub fn mode_of(&self, id: &str) -> Mode {
        self.accounts.get(id).map(|a| a.mode).unwrap_or_default()
    }
}

/// Khóa của cài đặt AI mẫu trong ai.json (gói cài sang máy khác).
pub const TEMPLATE_ACCOUNT: &str = "_mau";

#[cfg(test)]
mod template_tests {
    use super::*;

    #[test]
    fn new_account_uses_template_but_off() {
        let mut cfg = AiConfig::default();
        let mut t = AccountAi::default();
        t.mode = Mode::Auto;
        t.max_chars = 777;
        t.ignore_chats = vec!["Vợ".into()];
        cfg.accounts.insert(TEMPLATE_ACCOUNT.into(), t);
        let a = cfg.account("acc_moi");
        assert_eq!(a.mode, Mode::Off);
        assert_eq!(a.max_chars, 777);
        assert!(a.ignore_chats.is_empty());
        let mut own = AccountAi::default();
        own.max_chars = 5;
        cfg.accounts.insert("acc_cu".into(), own);
        assert_eq!(cfg.account("acc_cu").max_chars, 5);
    }
}

/// "a, b\nc" -> ["a", "b", "c"]
pub fn split_list(s: &str) -> Vec<String> {
    s.split([',', '\n', ';']).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

/// "HH:MM" hợp lệ?
pub fn valid_hhmm(s: &str) -> bool {
    let mut it = s.trim().split(':');
    match (it.next(), it.next(), it.next()) {
        (Some(h), Some(m), None) => {
            matches!(h.parse::<u32>(), Ok(h) if h < 24) && m.len() == 2 && matches!(m.parse::<u32>(), Ok(m) if m < 60)
        }
        _ => false,
    }
}

// ---------------- hàng đợi gọi AI ----------------
//
// Ollama chỉ chạy một yêu cầu gpt-oss mỗi lúc; trước đây mọi luồng (trả lời khách của nhiều tài khoản,
// chiến dịch, gửi tin chủ động, phân loại khách) cùng gửi thẳng tới Ollama: xếp hàng lộn xộn bên trong
// Ollama và thời gian xếp hàng bị tính vào thời gian chờ -> "quá thời gian". Giờ mọi lượt gọi đi qua
// hàng đợi này: mỗi lúc chỉ một lượt, khách đang chờ được ưu tiên, cùng mức thì ai đến trước làm trước;
// thời gian chờ của lượt gọi chỉ bắt đầu tính khi tới lượt.

/// Mức ưu tiên trong hàng đợi AI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prio {
    /// trả lời tin khách vừa nhắn (khách đang chờ)
    High = 0,
    /// phân loại khách, chăm khách chủ động
    Normal = 1,
    /// chạy nền: viết tin chiến dịch, viết lại tin gửi chủ động
    Low = 2,
}

struct QueueState {
    busy: Option<(String, std::time::Instant)>,
    waiting: [std::collections::VecDeque<u64>; 3],
    next: u64,
}

static QUEUE: std::sync::Mutex<QueueState> = std::sync::Mutex::new(QueueState {
    busy: None,
    waiting: [std::collections::VecDeque::new(), std::collections::VecDeque::new(), std::collections::VecDeque::new()],
    next: 0,
});
static QUEUE_CV: std::sync::Condvar = std::sync::Condvar::new();

/// Việc AI đang làm (None = rảnh).
pub fn busy() -> Option<String> {
    QUEUE.lock().ok().and_then(|q| q.busy.as_ref().map(|(w, _)| w.clone()))
}

/// Giữ lượt dùng AI; nhả lượt khi biến này bị hủy.
pub struct AiSlot(());

impl Drop for AiSlot {
    fn drop(&mut self) {
        let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        q.busy = None;
        QUEUE_CV.notify_all();
    }
}

/// AI đang rảnh: không có lượt nào đang chạy hay đang chờ (tự cập nhật chỉ thay bản mới lúc này).
pub fn ai_idle() -> bool {
    let q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    q.busy.is_none() && q.waiting.iter().all(|w| w.is_empty())
}

/// Chờ tới lượt dùng AI. `what` = mô tả ngắn cho nhật ký ("trả lời Lâm Tuấn Vũ", "chiến dịch Aa Duy").
pub fn ai_slot(prio: Prio, what: &str) -> AiSlot {
    let started = std::time::Instant::now();
    let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    let ticket = q.next;
    q.next += 1;
    q.waiting[prio as usize].push_back(ticket);
    let ahead = q.waiting[..=prio as usize].iter().map(|w| w.len()).sum::<usize>() - 1 + q.busy.is_some() as usize;
    if ahead > 0 {
        let doing = q.busy.as_ref().map(|(w, _)| w.clone()).unwrap_or_default();
        log(&format!("Hàng đợi AI: {what} chờ sau {ahead} lượt (đang chạy: {doing})"));
    }
    loop {
        // tới lượt khi AI rảnh và vé này đứng đầu hàng ưu tiên cao nhất còn người chờ
        let front = q.waiting.iter().find_map(|w| w.front().copied());
        if q.busy.is_none() && front == Some(ticket) {
            break;
        }
        q = QUEUE_CV.wait_timeout(q, Duration::from_secs(5)).map(|(g, _)| g).unwrap_or_else(|e| e.into_inner().0);
        // lượt đang chạy bị treo quá lâu (luồng chết mà chưa nhả): bỏ qua để hàng không kẹt mãi
        if let Some((w, since)) = q.busy.clone() {
            if since.elapsed() > Duration::from_secs(1800) {
                log(&format!("Hàng đợi AI: lượt \"{w}\" giữ AI quá 30 phút, bỏ qua"));
                q.busy = None;
            }
        }
    }
    q.waiting[prio as usize].pop_front();
    q.busy = Some((what.to_string(), std::time::Instant::now()));
    let waited = started.elapsed().as_secs();
    if waited >= 5 {
        log(&format!("Hàng đợi AI: tới lượt {what} sau {waited} giây"));
    }
    AiSlot(())
}

/// Thời gian chờ cho một lượt gọi AI. Nếu model chưa nằm trong bộ nhớ (bị Ollama gỡ ra khi model khác
/// được dùng), lượt này phải chờ Ollama nạp lại — gpt-oss 120B mất 3–10 phút; ngắt sớm thì Ollama hủy nạp.
pub fn call_timeout(conn: &Connection) -> Duration {
    let base = Duration::from_secs(conn.timeout_secs.max(10) as u64);
    if conn.is_cloud() && !conn.cloud_fallback {
        return base;
    }
    let url = format!("{}/api/ps", conn.ollama_url.trim().trim_end_matches('/'));
    let loaded = crate::http::get(&url, Duration::from_secs(5))
        .ok()
        .filter(|(st, _)| *st == 200)
        .and_then(|(_, body)| serde_json::from_str::<serde_json::Value>(&body).ok())
        .map(|v| {
            v["models"]
                .as_array()
                .map(|a| a.iter().any(|m| m["name"].as_str() == Some(conn.model.as_str()) || m["model"].as_str() == Some(conn.model.as_str())))
                .unwrap_or(false)
        })
        .unwrap_or(true); // không hỏi được thì giữ thời gian thường
    if loaded {
        base
    } else {
        crate::util::log(&format!("Trợ lý AI: model {} chưa được nạp, chờ Ollama nạp (tối đa 15 phút)", conn.model));
        base.max(Duration::from_secs(900))
    }
}

#[cfg(test)]
mod openrouter_tests {
    use super::*;

    /// `OPENROUTER_API_KEY=… MLC_OR_MODEL=… cargo test live_openrouter -- --ignored --nocapture`
    /// Không có key: dùng key giả — kiểm tra OpenRouter từ chối và app tự quay về Ollama.
    #[test]
    #[ignore]
    fn live_openrouter() {
        let key = std::env::var("OPENROUTER_API_KEY").unwrap_or_else(|_| "sk-or-v1-khong-hop-le".into());
        match openrouter_check(&key) {
            Ok((info, models)) => println!("key OK: {info}; {} model, ví dụ {:?}", models.len(), models.iter().take(5).collect::<Vec<_>>()),
            Err(e) => println!("key lỗi (đúng nếu dùng key giả): {e}"),
        }
        let conn = Connection {
            model: "gpt-oss:120b-fast".into(),
            provider: PROVIDER_OPENROUTER.into(),
            openrouter_key: crate::https::protect(&key),
            openrouter_model: std::env::var("MLC_OR_MODEL").unwrap_or_else(|_| "openai/gpt-4o-mini".into()),
            cloud_fallback: true,
            ..Default::default()
        };
        let body = serde_json::json!({
            "model": conn.model,
            "messages": [{ "role": "system", "content": "Trả lời bằng JSON." }, { "role": "user", "content": "Chào em, 2+2 bằng mấy?" }],
            "stream": false,
            "format": { "type": "object", "properties": { "reply": { "type": "string" } }, "required": ["reply"] },
            "think": "low",
            "options": { "temperature": 0.3, "num_predict": 1500 }
        });
        let (st, resp) = chat_call(&conn, &body, Duration::from_secs(300)).expect("chat_call");
        let v: serde_json::Value = serde_json::from_str(&resp).unwrap_or_default();
        println!("HTTP {st} — model {} — {}", v["model"], v["message"]["content"]);
        assert_eq!(st, 200);
        assert!(v["message"]["content"].as_str().unwrap_or("").contains('4'));
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn high_priority_first_then_fifo() {
        let order = Arc::new(Mutex::new(Vec::new()));
        let hold = ai_slot(Prio::Normal, "đang chạy");
        let mut hs = vec![];
        for (i, p) in [(1, Prio::Low), (2, Prio::Low), (3, Prio::High), (4, Prio::Normal), (5, Prio::High)] {
            let o = order.clone();
            hs.push(std::thread::spawn(move || {
                let _s = ai_slot(p, &format!("lượt {i}"));
                o.lock().unwrap().push(i);
                std::thread::sleep(Duration::from_millis(20));
            }));
            std::thread::sleep(Duration::from_millis(50));
        }
        drop(hold);
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(*order.lock().unwrap(), vec![3, 5, 4, 1, 2]);
    }
}

/// Hỏi Ollama danh sách model (GET /api/tags). Chỉ hỗ trợ http:// (Ollama trên máy / mạng nội bộ).
pub fn list_models(url: &str) -> Result<Vec<String>, String> {
    let base = url.trim().trim_end_matches('/');
    let (status, body) = crate::http::get(&format!("{base}/api/tags"), Duration::from_secs(5))?;
    if status != 200 {
        return Err(format!("Ollama trả về mã {status}"));
    }
    #[derive(Deserialize)]
    struct Tags {
        models: Vec<Tag>,
    }
    #[derive(Deserialize)]
    struct Tag {
        name: String,
    }
    let tags: Tags = serde_json::from_str(&body).map_err(|e| format!("Không đọc được danh sách model: {e}"))?;
    Ok(tags.models.into_iter().map(|t| t.name).collect())
}

#[cfg(test)]
mod copy_tests {
    use super::*;

    /// Cấu hình mà MỌI trường đều khác mặc định.
    fn changed() -> AccountAi {
        let mut v = serde_json::to_value(AccountAi::default()).unwrap();
        for (k, x) in v.as_object_mut().unwrap() {
            *x = match (k.as_str(), &*x) {
                ("mode", _) => serde_json::to_value(Mode::Auto).unwrap(),
                ("schedule", _) => serde_json::to_value(Schedule::ALL[1]).unwrap(),
                ("days", _) => serde_json::json!([false, false, false, false, false, false, true]),
                ("nurture_followups", _) => serde_json::json!([9]),
                (_, serde_json::Value::Bool(b)) => (!*b).into(),
                (_, serde_json::Value::Number(n)) => (n.as_u64().unwrap() + 1).into(),
                (_, serde_json::Value::Array(_)) => serde_json::json!(["khác"]),
                _ => "khác".into(),
            };
        }
        serde_json::from_value(v).unwrap()
    }

    fn diff(a: &AccountAi, b: &AccountAi) -> Vec<String> {
        let (a, b) = (serde_json::to_value(a).unwrap(), serde_json::to_value(b).unwrap());
        a.as_object().unwrap().iter().filter(|(k, v)| b[k.as_str()] != **v).map(|(k, _)| k.clone()).collect()
    }

    /// Thêm trường mới vào AccountAi mà quên chép thì bài này báo.
    #[test]
    fn copies_everything_except_the_ignore_list() {
        let all = CopyParts { projects: true, replies: true, hours: true, handoff: true, nurture: true, seller: true, mode: true };
        let mut a = AccountAi::default();
        a.copy_from(&changed(), &all);
        assert_eq!(diff(&a, &changed()), vec!["ignore_chats".to_string()]);
    }

    #[test]
    fn copies_only_what_was_ticked() {
        let mut a = AccountAi::default();
        a.copy_from(&changed(), &CopyParts { projects: true, ..Default::default() });
        assert_eq!(diff(&a, &AccountAi::default()), vec!["project_id".to_string(), "project_ids".to_string()]);
        assert_eq!(a.mode, Mode::Off, "không tích thì không được tự bật AI");
        let mut empty = changed();
        empty.persona = " ".into();
        a.copy_from(&empty, &CopyParts { replies: true, ..Default::default() });
        assert_eq!(a.persona, AccountAi::default().persona);
    }
}

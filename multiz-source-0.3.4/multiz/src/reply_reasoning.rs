use serde_json::{json, Value};

pub(super) const RULES: &str = r#"
# CHỌN CÁCH ĐÁP TRƯỚC KHI VIẾT TIN
1. Xác định câu hỏi chính và đối tượng khách đang nhắc tới từ lượt chat gần nhất. Tin trích dẫn chỉ để hiểu phần khách đang trả lời. Nếu có nhiều câu hỏi, trả lời phần đã rõ trước.
2. Phân biệt điều khách đã nói rõ với điều mình suy ra. “Giá hơi căng” có thể là tổng giá, tiền đóng trước hoặc khoản trả hàng tháng. Nếu khách đã nói rõ phần nào, giải đáp phần đó. “Để anh bàn thêm” là cần thời gian, không phải đã từ chối hay đồng ý.
3. Đối chiếu đúng dự án, căn, đơn vị và điều kiện. Khi khách nói chỗ khác rẻ hơn, chỉ so sánh khi có thông tin cùng loại. Dùng số thứ tự trong RAG_CONTEXT cho source_ids nếu có dùng đoạn đó. Hồ sơ và ví dụ tư vấn không phải tài liệu xác nhận giá hoặc chính sách. Khi thiếu nguồn, cũng không khẳng định chung chung rằng bên mình có nhiều phương án thanh toán, có hỗ trợ vay hay có ưu đãi. Có thể hỏi mã căn để kiểm tra.
4. Chọn answer nếu đã đủ thông tin. Chọn clarify nếu thiếu một chi tiết có thể đổi câu trả lời, như mã căn hoặc loại ngân sách. Trả lời phần biết được rồi hỏi đúng một câu. Chọn handoff khi cần người dùng xác nhận theo quy tắc bàn giao. Chọn skip chỉ cho chat riêng tư. Tôn trọng lời hẹn xem sau, không tự đặt lịch hay thúc khách chốt.
5. Viết như đang nhắn Zalo. Mở đầu bằng điều khách cần biết. Xưng hô theo lịch sử, tránh lời quảng cáo hoặc câu chào lặp lại. Nếu khách cần thời gian, có thể ghi nhận và kết thúc ở đó, không nhất thiết đặt câu hỏi.
6. Đọc lại để bỏ câu hỏi khách đã trả lời, lời hứa thiếu căn cứ và số liệu lẫn giữa hai căn. Nếu khách hỏi mơ hồ mà có hai đối tượng thực sự có thể khớp, xác nhận đối tượng thay vì đoán. Giữ các quy tắc kiểm tra giao dịch ở trên.
Trả thêm decision chứa action và source_ids. source_ids là mảng số thứ tự nguồn đã dùng, để trống khi không dùng đoạn RAG. Chỉ đưa vào reply_messages nội dung muốn gửi khách.
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Answer,
    Clarify,
    Handoff,
    Skip,
}

impl Action {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Answer => "answer",
            Self::Clarify => "clarify",
            Self::Handoff => "handoff",
            Self::Skip => "skip",
        }
    }
}

#[derive(Default)]
pub(super) struct Decision {
    pub(super) action: Option<Action>,
    pub(super) source_ids: Vec<u64>,
}

impl Decision {
    pub(super) fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["answer", "clarify", "handoff", "skip"] },
                "source_ids": { "type": "array", "items": { "type": "integer", "minimum": 1 }, "maxItems": 8 }
            },
            "required": ["action", "source_ids"]
        })
    }

    pub(super) fn parse(value: &Value) -> Self {
        let action = match value["action"].as_str() {
            Some("answer") => Some(Action::Answer),
            Some("clarify") => Some(Action::Clarify),
            Some("handoff") => Some(Action::Handoff),
            Some("skip") => Some(Action::Skip),
            _ => None,
        };
        let mut source_ids = value["source_ids"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect::<Vec<_>>();
        source_ids.sort_unstable();
        source_ids.dedup();
        Self { action, source_ids }
    }
}

pub(super) fn keep_one_question(replies: &mut Vec<String>) {
    let mut questions = replies.iter().enumerate().flat_map(|(i, reply)| {
        reply.match_indices(['?', '？']).map(move |(offset, mark)| (i, offset + mark.len()))
    });
    let Some((first, end)) = questions.next() else { return };
    if questions.next().is_some() {
        replies[first].truncate(end);
        replies.truncate(first + 1);
    }
}

pub(super) fn remove_unsupported_payment_claims(replies: &mut Vec<String>) {
    fn promises_payment_terms(sentence: &str) -> bool {
        let text = super::unaccent(sentence);
        ["co nhieu phuong an thanh toan", "co phuong an thanh toan theo tien do", "co nhieu chinh sach thanh toan", "co ho tro vay", "duoc ho tro vay"]
            .iter()
            .any(|claim| text.contains(claim))
    }

    for reply in replies.iter_mut().filter(|reply| promises_payment_terms(reply)) {
        *reply = super::sentences(reply).into_iter().filter(|sentence| !promises_payment_terms(sentence)).collect::<Vec<_>>().join(" ");
    }
    replies.retain(|reply| !reply.trim().is_empty());
}

pub(super) fn upfront_concern_confirmed(recent_customer: &[&str], latest: &[String]) -> bool {
    fn specifies_upfront(text: &str) -> bool {
        let text = super::unaccent(super::own_text(text));
        ["chi lo khoan dong ban dau", "chi lo tien dong ban dau", "chi lo khoan dong truoc", "chi thay cang khoan dong ban dau"]
            .iter()
            .any(|phrase| text.contains(phrase))
    }

    latest.iter().any(|s| specifies_upfront(s))
        || (latest.last().is_some_and(|s| {
            let text = super::unaccent(super::own_text(s));
            text.contains("phan do") || text.contains("khoan do")
        }) && recent_customer.iter().take(2).any(|s| specifies_upfront(s)))
}

pub(super) fn remove_repeated_payment_question(replies: &mut Vec<String>) {
    for reply in replies.iter_mut() {
        *reply = super::sentences(reply)
            .into_iter()
            .filter(|sentence| {
                let text = super::unaccent(sentence);
                let asks_again = (text.contains("dong ban dau") || text.contains("dong truoc"))
                    && (text.contains("hang thang") || text.contains("tong gia"))
                    && text.contains(" hay ")
                    && (text.contains('?') || text.contains(" vay anh") || text.contains(" vay chi"));
                !asks_again
            })
            .collect::<Vec<_>>()
            .join(" ");
    }
    replies.retain(|reply| !reply.trim().is_empty());
}

/// Chỉ nhận yêu cầu ngừng liên hệ trực tiếp. Sự do dự hoặc từ chối một căn không thuộc trường hợp này.
pub(super) fn asks_to_stop(text: &str) -> bool {
    let folded = super::unaccent(super::own_text(text));
    let normalized = folded.split(|c: char| !c.is_alphanumeric()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
    let mut rest = normalized.as_str();
    for prefix in ["thoi ", "anh ", "chi ", "toi ", "xin ", "em ", "ban ", "vui long "] {
        if let Some(next) = rest.strip_prefix(prefix) {
            rest = next;
        }
    }
    ["dung nhan nua", "dung nhan tin nua", "dung nhan cho anh nua", "dung nhan cho chi nua", "dung lien he nua", "ngung nhan tin", "ngung lien he"]
        .iter()
        .any(|phrase| rest == *phrase || rest.strip_prefix(phrase).is_some_and(|end| end.starts_with(' ')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_opt_out_from_hesitation_and_quoted_text() {
        assert!(asks_to_stop("Em đừng nhắn nữa nhé!"));
        assert!(asks_to_stop("Vui lòng ngừng liên hệ."));
        assert!(asks_to_stop("[trả lời tin của A: \"Anh quan tâm không?\"] Đừng nhắn nữa."));
        assert!(!asks_to_stop("[trả lời tin của A: \"Đừng nhắn nữa\"] Em gửi anh bảng giá nha."));
        assert!(!asks_to_stop("Giá hơi căng, để anh bàn thêm."));
        assert!(!asks_to_stop("Đừng nhắn bảng giá cũ nha."));
    }

    #[test]
    fn decision_accepts_old_payload_and_deduplicates_source_ids() {
        assert_eq!(Decision::parse(&Value::Null).action, None);
        let decision = Decision::parse(&json!({"action": "clarify", "source_ids": [2, 1, 2, "3"]}));
        assert_eq!(decision.action, Some(Action::Clarify));
        assert_eq!(decision.source_ids, [1, 2]);
    }

    #[test]
    fn keeps_answer_and_first_clarification() {
        let mut replies = vec!["Dạ bank đang áp dụng theo từng phương án vay ạ.".into(), "Anh đang tính vay cho căn nào? Anh muốn vay bao lâu?".into()];
        keep_one_question(&mut replies);
        assert_eq!(replies, ["Dạ bank đang áp dụng theo từng phương án vay ạ.", "Anh đang tính vay cho căn nào?"]);
    }

    #[test]
    fn drops_unsupported_policy_but_keeps_the_question() {
        let mut replies = vec!["Dạ em hiểu ạ. Bên em có nhiều phương án thanh toán theo tiến độ anh nhé.".into(), "Anh đang xem căn nào để em kiểm tra chính sách ạ?".into()];
        remove_unsupported_payment_claims(&mut replies);
        assert_eq!(replies, ["Dạ em hiểu ạ.", "Anh đang xem căn nào để em kiểm tra chính sách ạ?"]);
    }

    #[test]
    fn preserves_the_known_payment_concern_across_turns() {
        let earlier = ["Tổng giá thì ổn, anh chỉ lo khoản đóng ban đầu."];
        assert!(upfront_concern_confirmed(&earlier, &["Ừ, giá hơi căng ở phần đó.".into()]));
        assert!(!upfront_concern_confirmed(&earlier, &["Anh muốn xem dự án khác.".into()]));
        let mut replies = vec!["Dạ em hiểu ạ. Anh thấy căng ở khoản đóng ban đầu hay phần trả hàng tháng?".into(), "Anh đang xem mã căn nào ạ?".into()];
        remove_repeated_payment_question(&mut replies);
        assert_eq!(replies, ["Dạ em hiểu ạ.", "Anh đang xem mã căn nào ạ?"]);
    }
}

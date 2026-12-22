//! Chiến dịch kết bạn & nhắn tin đầu tiên cho danh sách trong Kho dữ liệu.
//! Cấu hình lưu ở %LOCALAPPDATA%\MinhlandChat\outreach.json (mỗi tài khoản Zalo một chiến dịch).
//! AI (Ollama) viết lời mời kết bạn + câu nhắn đầu tiên riêng cho từng người.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::ai::Connection;
use crate::util::{data_root, log};

/// Zalo giới hạn độ dài lời nhắn kèm lời mời kết bạn.
pub const FRIEND_REQUEST_MAX: usize = 150;
/// số ảnh gửi kèm tối đa mỗi người
pub const MAX_IMAGES: usize = 6;

/// kiểu câu nhắn đầu tiên
pub const STYLE_FULL: &str = "day_du";
pub const STYLE_SHORT: &str = "ngan";
/// nhắn như người thật: vài tin ngắn, gửi ảnh, rồi một câu hỏi (mặc định)
pub const STYLE_CHAT: &str = "tu_nhien";
/// gửi NGUYÊN bài mẫu ở ô "Mục tiêu", chỉ thêm lời chào có tên + đổi anh/chị theo giới tính
pub const STYLE_TEMPLATE: &str = "mau_co_dinh";
const TEMPLATE_MAX: usize = 4000;
/// chào mời chuyên nghiệp, cá nhân hóa: AI học cách viết từ kho bài mẫu chào bán (trainingAI), nội dung từ thông tin người gửi dán + dữ liệu dự án
pub const STYLE_CONSULT: &str = "tu_van_mau";
const CONSULT_MAX: usize = 1500;
/// Tin đầu trên WhatsApp (kiểu tư vấn): ngắn vừa phải, đọc hết trong một màn hình điện thoại.
const WA_FIRST_MAX_VI: usize = 550;
const WA_FIRST_MAX_EN: usize = 650;

/// Ngôn ngữ AI viết tin chào mời (chiến dịch WhatsApp có thể nhắn khách nước ngoài bằng tiếng Anh).
pub const LANG_VI: &str = "vi";
pub const LANG_EN: &str = "en";

/// Kho bài mẫu chào bán: (tên, nội dung). Có file `mau-chao-ban.jsonl` trong thư mục dữ liệu thì dùng file đó
/// (sửa / thêm mẫu không cần cài lại), không thì dùng bộ 10 mẫu có sẵn.
pub fn sale_templates() -> Vec<(String, String)> {
    let user = std::fs::read_to_string(data_root().join("mau-chao-ban.jsonl")).ok();
    let text = user.as_deref().unwrap_or(include_str!("../res/mau-chao-ban.jsonl"));
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| {
            let body = v["noi_dung"].as_str()?.trim().to_string();
            (!body.is_empty()).then(|| (v["ten"].as_str().unwrap_or("").to_string(), body))
        })
        .collect()
}

/// Lời khẳng định / cam kết AI hay tự thêm (bài mẫu nói "pháp lý đã xác minh" nhưng dữ liệu dự án ghi "cần kiểm tra
/// theo từng căn"): câu có cụm này mà dữ liệu không có đúng cụm đó thì bỏ câu.
const UNSOURCED_CLAIMS: [&str; 29] = [
    "tăng giá mạnh",
    "sinh lời cao",
    "sinh lời mạnh",
    "pháp lý đã được",
    "em được chỉ định",
    "theo nhu cầu anh",
    "nhu cầu của anh/chị",
    "pháp lý rõ ràng",
    "pháp lý minh bạch",
    "pháp lý hoàn chỉnh",
    "pháp lý đầy đủ",
    "an toàn pháp lý",
    "sẵn sàng giao dịch",
    "sẵn sổ",
    "đã có sổ",
    "cam kết lợi nhuận",
    "chắc chắn tăng",
    "chắc chắn sinh lời",
    "sinh lời chắc chắn",
    "lợi nhuận cao",
    "không rủi ro",
    // tin tiếng Anh (chiến dịch WhatsApp)
    "guaranteed return",
    "guaranteed profit",
    "guaranteed rental",
    "risk-free",
    "risk free",
    "no risk",
    "clear legal status",
    "fully legal",
];

pub fn drop_unsourced_claims(text: &str, sources: &str) -> String {
    let src = sources.to_lowercase();
    let bad: Vec<&str> = UNSOURCED_CLAIMS.iter().copied().filter(|p| !src.contains(p)).collect();
    if bad.is_empty() {
        return text.to_string();
    }
    let hit = |s: &str| {
        let l = s.to_lowercase();
        bad.iter().any(|p| l.contains(p))
    };
    text.split('\n')
        .filter_map(|line| {
            if !hit(line) {
                return Some(line.to_string());
            }
            let kept: Vec<&str> = line.split_inclusive(['.', '!', '?']).filter(|s| !hit(s)).collect();
            let k = kept.concat().trim().to_string();
            // dòng gạch đầu dòng chỉ có lời khẳng định -> bỏ cả dòng
            (!k.is_empty() && k.chars().any(|c| c.is_alphabetic())).then_some(k)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Viết hoa chữ đầu dòng (sau "• ", biểu tượng) và đầu câu sau ". ", "? ", "! " — AI có lúc trả về toàn chữ thường.
pub fn cap_sentences(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (li, line) in text.split('\n').enumerate() {
        if li > 0 {
            out.push('\n');
        }
        let mut up = true;
        let mut prev_end = false;
        for ch in line.chars() {
            if up && ch.is_alphabetic() {
                out.extend(ch.to_uppercase());
                up = false;
            } else {
                out.push(ch);
                if ch.is_alphanumeric() {
                    up = false;
                }
            }
            if matches!(ch, '.' | '?' | '!') {
                prev_end = true;
            } else if ch == ' ' && prev_end {
                up = true;
                prev_end = false;
            } else {
                prev_end = false;
            }
        }
    }
    out
}

/// Bỏ dòng còn ô trống kiểu "[Giá bán]" AI chưa điền; ô nằm giữa câu thì bỏ cả câu đó.
pub fn drop_bracket_slots(text: &str) -> String {
    let has_slot = |s: &str| s.find('[').map_or(false, |a| s[a..].contains(']'));
    text.split('\n')
        .filter_map(|line| {
            if !has_slot(line) {
                return Some(line.to_string());
            }
            // giữ các câu không có ô
            let kept: Vec<&str> = line.split_inclusive(['.', '!', '?']).filter(|s| !has_slot(s)).collect();
            let k = kept.concat().trim().to_string();
            (!k.is_empty() && k.chars().any(|c| c.is_alphabetic()) && !k.starts_with('•')).then_some(k)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Họ phổ biến của người Việt (bỏ dấu) — để biết tên viết theo thứ tự nào.
/// Thứ tự ~ độ phổ biến (10 họ đầu rất phổ biến).
const SURNAMES: [&str; 36] = [
    "nguyen", "tran", "le", "pham", "hoang", "huynh", "phan", "vu", "vo", "dang", "bui", "do", "ho", "ngo", "duong", "ly",
    "truong", "dinh", "doan", "lam", "mai", "trinh", "luong", "cao", "trieu", "ta", "chau", "quach", "dao", "tong", "kieu",
    "tang", "vuong", "tieu", "luu", "to",
];
/// Cùng thứ tự, viết có dấu: chữ CÓ dấu chỉ là họ khi đúng dấu ("Nguyên" là tên, "Nguyễn" là họ; "Trưởng" ≠ "Trương").
const SURNAMES_VN: [&str; 36] = [
    "nguyễn", "trần", "lê", "phạm", "hoàng", "huỳnh", "phan", "vũ", "võ", "đặng", "bùi", "đỗ", "hồ", "ngô", "dương", "lý",
    "trương", "đinh", "đoàn", "lâm", "mai", "trịnh", "lương", "cao", "triệu", "tạ", "châu", "quách", "đào", "tống", "kiều",
    "tăng", "vương", "tiêu", "lưu", "tô",
];

/// Vị trí của họ trong SURNAMES (~ độ phổ biến), None nếu không phải họ.
fn surname_rank(w: &str) -> Option<usize> {
    let pos = SURNAMES.iter().position(|s| *s == unaccent(w))?;
    if w.is_ascii() || w.to_lowercase() == SURNAMES_VN[pos] {
        Some(pos)
    } else {
        None
    }
}

/// Các chữ của tên đã bỏ chữ số / chữ kiểu cửa hàng / danh xưng đứng đầu (xem `given_name`).
fn name_words(name: &str) -> Vec<&str> {
    let mut n: Vec<&str> = name
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty() && !w.chars().any(|c| c.is_ascii_digit()) && !BIZ_WORDS.contains(&unaccent(w).as_str()))
        .collect();
    // danh xưng / chữ đệm đứng đầu ("Mr Giap", "Anh Khang", "Van Tung") — chỉ bỏ khi sau đó vẫn còn tên
    // có dấu: so đúng dấu ("Chú" là danh xưng, "Chu" có thể là họ); không dấu: so bản không dấu
    let lead = |w: &str| {
        let l = w.to_lowercase();
        if w.is_ascii() {
            ["mr", "ms", "mrs", "miss", "a", "c", "chi", "anh", "em", "van", "thi"].contains(&l.as_str())
        } else {
            ["chị", "cô", "chú", "bác", "anh", "em", "văn", "thị"].contains(&l.as_str())
        }
    };
    while n.len() > 1 && lead(n[0]) {
        n.remove(0);
    }
    n
}

/// Chữ trong tên cửa hàng / doanh nghiệp — không phải tên người.
const BIZ_WORDS: [&str; 24] = [
    "shop", "store", "garden", "land", "realty", "group", "cty", "company", "spa", "salon", "studio", "official", "homes",
    "home", "house", "office", "center", "centre", "mart", "plus", "nhadat", "offset", "agency", "bds",
];

/// Tên gọi của khách:
/// - họ đứng đầu ("Nguyễn Hồng Sử") -> chữ cuối "Sử";
/// - họ đứng cuối, kiểu viết nước ngoài ("Trinh Nguyễn", "Thao Nguyen", "Hồng Đào Nguyễn") -> chữ ngay trước họ;
/// - không nhận ra họ: tên có dấu -> chữ cuối, không dấu -> chữ đầu;
/// - bỏ danh xưng đứng đầu ("Mr Giap" -> "Giap"), tên VIẾT HOA HẾT -> viết hoa chữ đầu ("TRINH" -> "Trinh");
/// - tên chung chung ("Khách hàng") -> rỗng.
pub fn given_name(name: &str) -> String {
    let low = name.to_lowercase();
    if low.starts_with("khách") || low.starts_with("khach") || low.trim() == "kh" {
        return String::new();
    }
    // tên doanh nghiệp ("Xây dựng Phi Trưởng", "Điện Máy Minh Đức", "Cty …") -> không gọi tên
    let un = unaccent(name);
    if ["xay dung", "nha dat", "cong ty", "dien may", "noi that", "thoi trang", "bat dong san", "van phong", "cua hang", "dai ly", "vat lieu"]
        .iter()
        .any(|p| un.contains(p))
    {
        return String::new();
    }
    // bỏ chữ có chữ số ("2HaYeOn"), chữ kiểu cửa hàng ("Garden", "Shop", "Cty"), danh xưng / chữ đệm đứng đầu
    let n = name_words(name);
    if n.is_empty() {
        return String::new();
    }
    // vị trí trong SURNAMES ~ độ phổ biến của họ; hai đầu đều là họ ("Trinh Nguyễn") thì họ phổ biến hơn mới là họ
    let rank = |w: &str| surname_rank(w).unwrap_or(usize::MAX);
    let sur = |w: &str| surname_rank(w).is_some();
    let last = n.len() - 1;
    // 3 chữ trở lên mà chữ đầu là họ -> họ trước ("Trương Minh Hoàng"); 2 chữ đều là họ -> theo độ phổ biến
    let vn_order = n.len() >= 2 && sur(n[0]) && (!sur(n[last]) || n.len() >= 3 || rank(n[0]) <= rank(n[last]));
    let pick = if vn_order {
        n[last]
    } else if n.len() >= 2 && sur(n[last]) {
        // lùi qua họ đứng cuối, và thêm các họ RẤT phổ biến đứng ngay trước ("Thao Nguyen Nguyen" -> "Thao");
        // không lùi qua chữ vừa là họ vừa là tên ("Hồng Đào Nguyễn" -> "Đào")
        let mut k = last - 1;
        while k > 0 && rank(n[k]) < 10 {
            k -= 1;
        }
        n[k]
    } else if n.len() >= 3 && !sur(n[0]) && n[1..n.len() - 1].iter().any(|w| rank(w) < 10) {
        // họ phổ biến nằm giữa, kiểu viết đảo ("Tám Lê Văn" = Lê Văn Tám) -> chữ đầu
        n[0]
    } else if name.chars().any(|c| !c.is_ascii()) {
        n[last]
    } else {
        n[0]
    };
    title_word(pick)
}

/// "TRINH" / "trinh" -> "Trinh"; chữ đã viết hoa đầu giữ nguyên.
fn title_word(w: &str) -> String {
    let all_up = !w.chars().any(|c| c.is_lowercase());
    let all_low = !w.chars().any(|c| c.is_uppercase());
    if (all_up && w.chars().filter(|c| c.is_alphabetic()).count() > 1) || all_low {
        let lower = w.to_lowercase();
        let mut cs = lower.chars();
        return cs.next().map(|f| f.to_uppercase().collect::<String>() + cs.as_str()).unwrap_or_default();
    }
    w.to_string()
}

/// Tên gọi khi chào, sau khi biết tên Zalo:
/// - tên trong danh sách lệch hẳn tên Zalo -> rỗng (chào không kèm tên);
/// - tên gọi trong danh sách có trong tên Zalo -> lấy đúng chữ đó trong tên Zalo (đủ dấu: "TRINH NGUYEN" + "Trinh Nguyễn" -> "Trinh");
/// - tên trong danh sách chung chung -> tên gọi theo tên Zalo nếu là họ tên người;
/// - còn lại -> tên gọi theo tên trong danh sách.
pub fn call_name(list_name: &str, zalo_name: &str) -> String {
    if name_conflict(list_name, zalo_name) {
        return String::new();
    }
    let z = zalo_clean_name(zalo_name);
    let zperson = person_name(&z).is_some();
    let lg = given_name(list_name);
    if lg.is_empty() || generic_name(list_name) {
        return if zperson { given_name(&z) } else { String::new() };
    }
    // chữ của tên Zalo cùng chữ (bỏ dấu) với tên gọi trong danh sách -> lấy chữ đủ dấu đó ("Luan" + "Đức Luận" -> "Luận")
    let with_marks = |g: &str| -> String {
        let gu = unaccent(g);
        z.split_whitespace()
            .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
            .find(|w| unaccent(w) == gu && !w.is_ascii())
            .map(title_word)
            .unwrap_or_else(|| g.to_string())
    };
    // 1) tên trong danh sách CÓ DẤU và họ đứng đầu (rõ là tên Việt, đúng thứ tự): tin danh sách
    //    ("Phạm Ngọc Nguyên" + "Nguyên Ngọc Phạm" -> "Nguyên"; "Nguyễn Quốc Tín" + "Tin Nguyễn" -> "Tín")
    let lw = name_words(list_name);
    if !list_name.is_ascii() && lw.len() >= 2 && surname_rank(lw[0]).is_some() {
        return with_marks(&lg);
    }
    // 2) tên Zalo có dấu (hoặc chỉ một chữ) mà tên gọi của nó nằm trong tên danh sách — kể cả tên viết liền
    //    ("Loi Quyen" + "Út Quyền" -> "Quyền"; "HuỳnhĐức Lê" + "Lê Huỳnh Đức" -> "Đức"; "Hưng Quốc" + "Hưng" -> "Hưng")
    let zsingle = z.split_whitespace().count() == 1 && z.chars().all(|c| c.is_alphabetic()) && z.chars().next().map_or(false, |c| c.is_uppercase());
    if (zperson && !z.is_ascii()) || zsingle {
        let zg = if zsingle { title_word(&z) } else { given_name(&z) };
        let zu = unaccent(&zg);
        let lt: Vec<String> = list_name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(unaccent).collect();
        if !zg.is_empty() && lt.iter().any(|w| *w == zu || (w.chars().count() >= 6 && zu.chars().count() >= 3 && w.ends_with(zu.as_str()))) {
            // tên Zalo không dấu mà danh sách có đúng chữ đó có dấu -> giữ chữ có dấu ("Cường" + "Cuong" -> "Cường")
            if zg.is_ascii() {
                if let Some(w) = list_name
                    .split(|c: char| !c.is_alphanumeric())
                    .find(|w| !w.is_ascii() && unaccent(w) == zu)
                {
                    return title_word(w);
                }
            }
            return zg;
        }
    }
    if zperson {
        let lu = unaccent(&lg);
        if let Some(t) = z.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric())).find(|w| unaccent(w) == lu) {
            if t.chars().any(|c| !c.is_ascii()) || lg.chars().all(|c| c.is_ascii()) {
                return title_word(t);
            }
        }
    }
    lg
}

/// Sửa tên gọi trong lời AI viết: AI viết lúc chỉ có tên trong danh sách và hay gọi nhầm bằng họ / chữ khác của tên
/// ("TRINH NGUYEN" -> "chị Nguyễn"). Mọi chỗ "<cách gọi> <một chữ của tên trong danh sách hoặc tên Zalo>" mà chữ đó
/// không phải tên gọi `call` -> "<cách gọi> <call>".
pub fn fix_call_name(text: &str, names: &[&str], call: &str) -> String {
    if call.is_empty() {
        return text.to_string();
    }
    let toks: Vec<String> = names
        .iter()
        .flat_map(|n| n.split_whitespace())
        .map(|w| unaccent(w.trim_matches(|c: char| !c.is_alphanumeric())))
        .filter(|w| !w.is_empty())
        .collect();
    let callu = unaccent(call);
    const ADDR: [&str; 9] = ["anh", "chị", "anh/chị", "em", "cô", "chú", "bác", "bạn", "quý"];
    let mut out = String::with_capacity(text.len());
    let mut prev_addr = false;
    // tách theo khoảng trắng nhưng giữ nguyên khoảng trắng / xuống dòng gốc
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String, prev_addr: &mut bool| {
        if word.is_empty() {
            return;
        }
        let core: String = word.trim_matches(|c: char| !c.is_alphanumeric()).to_string();
        let cu = unaccent(&core);
        if *prev_addr && !core.is_empty() && core != call && (cu == callu || toks.contains(&cu)) {
            out.push_str(&word.replacen(&core, call, 1));
        } else {
            out.push_str(word);
        }
        *prev_addr = ADDR.contains(&word.to_lowercase().as_str());
        word.clear();
    };
    for ch in text.chars() {
        if ch.is_whitespace() {
            flush(&mut word, &mut out, &mut prev_addr);
            if ch == '\n' {
                prev_addr = false;
            }
            out.push(ch);
        } else {
            word.push(ch);
        }
    }
    flush(&mut word, &mut out, &mut prev_addr);
    out
}

/// Tên trong danh sách chỉ là tên chung ("Khách hàng", "KH", trống, chỉ có số) — không phải tên người.
pub fn generic_name(name: &str) -> bool {
    given_name(name).is_empty() || !name.chars().any(|c| c.is_alphabetic())
}

/// Tên Zalo bỏ số điện thoại ở cuối (tên gợi nhớ cũ "Giang Pham 0391110003" -> "Giang Pham").
pub fn zalo_clean_name(zname: &str) -> String {
    zname.trim().trim_end_matches(|c: char| c.is_ascii_digit() || c == '+' || c == ' ' || c == '.').trim().to_string()
}

/// Tên Zalo trông như họ tên người thật (2–5 chữ, mỗi chữ toàn chữ cái, viết hoa đầu) -> dùng để gọi tên.
/// Biệt danh ("Sunrise", "Mayzpa", "Chin Chin 🌸") -> None.
pub fn person_name(zname: &str) -> Option<String> {
    let n = zalo_clean_name(zname);
    let w: Vec<&str> = n.split_whitespace().collect();
    let ok = (2..=5).contains(&w.len())
        && w.iter().all(|x| x.chars().all(|c| c.is_alphabetic()) && x.chars().next().map_or(false, |c| c.is_uppercase()));
    ok.then_some(n)
}

/// Thêm tên gọi vào lời chào ở dòng đầu khi AI viết lúc chưa biết tên: "Dạ em chào anh/chị," -> "Dạ em chào anh/chị Thao,".
pub fn add_greeting_name(text: &str, g: &str) -> String {
    if g.is_empty() {
        return text.to_string();
    }
    let (first, rest) = match text.split_once('\n') {
        Some((a, b)) => (a, Some(b)),
        None => (text, None),
    };
    let low = first.to_lowercase();
    let Some(i) = low.find("chào ") else { return text.to_string() };
    let after = i + "chào ".len();
    let tail = &low[after..];
    let Some(p) = ["anh/chị", "anh / chị", "quý khách", "anh", "chị", "bạn", "cô", "chú"].iter().find(|p| tail.starts_with(**p)) else {
        return text.to_string();
    };
    let at = after + p.len();
    // đã có tên / chữ khác dính liền sau cách gọi ("chào anh Thao", "chào anhh") thì thôi
    let next = first[at..].chars().next();
    if next.map_or(false, |c| c.is_alphanumeric()) || first[at..].trim_start().to_lowercase().starts_with(&g.to_lowercase()) {
        return text.to_string();
    }
    let line = format!("{} {g}{}", &first[..at], &first[at..]);
    match rest {
        Some(r) => format!("{line}\n{r}"),
        None => line,
    }
}

/// Cập nhật tên khách trong danh sách (tên trong file dán vào chỉ là "Khách hàng" -> tên Zalo thật).
/// Bỏ dấu tiếng Việt, chữ thường ("Đức Hiền" -> "duc hien").
fn unaccent(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    s.to_lowercase()
        .nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .map(|c| if c == 'đ' { 'd' } else { c })
        .collect()
}

/// Họ, chữ đệm, danh xưng phổ biến: trùng những chữ này không đủ để coi là cùng một người.
const NAME_STOP: [&str; 30] = [
    "nguyen", "tran", "le", "pham", "hoang", "huynh", "phan", "vu", "vo", "dang", "bui", "do", "ho", "ngo", "duong", "ly",
    "van", "thi", "duc", "mr", "ms", "mrs", "anh", "chi", "co", "chu", "be", "a", "c", "em",
];

/// Tên trong danh sách và tên Zalo (trông như họ tên người) KHÔNG có chữ nào chung (bỏ dấu, bỏ họ / chữ đệm phổ biến):
/// số này nhiều khả năng không phải của người có tên trong danh sách (đổi chủ, nhập nhầm) — không chào bằng tên trong
/// danh sách. Ví dụ "Yến" ↔ "Nguyễn Đức Hiền" = lệch; "Hồng Đào Nguyễn" ↔ "Hong Dao", "Thaivuong Vuong" ↔ "Thái Vượng" = khớp.
pub fn name_conflict(list_name: &str, zalo_name: &str) -> bool {
    if generic_name(list_name) || person_name(zalo_name).is_none() {
        return false;
    }
    let toks = |s: &str| -> Vec<String> {
        unaccent(s)
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 2 && !NAME_STOP.contains(w) && !w.chars().all(|c| c.is_ascii_digit()))
            .map(|w| w.to_string())
            .collect()
    };
    // chứa nhau chỉ tính khi chữ ngắn hơn đủ dài ("thaivuong" ⊃ "vuong"; không tính "nguyen" ⊃ "yen")
    let same = |x: &str, y: &str| x == y || (x.chars().count().min(y.chars().count()) >= 4 && (x.contains(y) || y.contains(x)));
    // quyết định theo TÊN GỌI trong danh sách: có trong tên Zalo (kể cả trùng họ phổ biến: "Trương Minh Hoàng" ↔ "Hoàng Tm",
    // dính liền: "Thaivuong" ↔ "Vượng") = cùng người; không có = lệch, dù trùng chữ đệm ("Thanh chiến" ↔ "Nguyễn Thanh Tâm")
    let g = unaccent(&given_name(list_name));
    if !g.is_empty() {
        let zt: Vec<String> = unaccent(&zalo_clean_name(zalo_name))
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| w.to_string())
            .collect();
        let lt: Vec<String> = unaccent(list_name).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w.to_string()).collect();
        // tên gọi trong danh sách có trong tên Zalo, hoặc tên gọi theo Zalo có trong tên danh sách ("Mr Giap" ↔ "Le Dang Giap")
        let zg = unaccent(&given_name(&zalo_clean_name(zalo_name)));
        return !(zt.iter().any(|w| same(w, &g)) || (!zg.is_empty() && lt.iter().any(|w| same(w, &zg))));
    }
    let (a, b) = (toks(list_name), toks(&zalo_clean_name(zalo_name)));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    !a.iter().any(|x| b.iter().any(|y| same(x, y)))
}

/// Thay mọi lần xuất hiện `pat` đứng thành từ riêng (trước / sau không dính chữ cái, chữ số) bằng `rep`.
fn replace_word(text: &str, pat: &str, rep: &str) -> String {
    if pat.is_empty() {
        return text.to_string();
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find(pat) {
        let before_ok = rest[..i].chars().next_back().map_or(out.chars().next_back().map_or(true, |c| !c.is_alphanumeric()), |c| !c.is_alphanumeric());
        let after_ok = rest[i + pat.len()..].chars().next().map_or(true, |c| !c.is_alphanumeric());
        out.push_str(&rest[..i]);
        out.push_str(if before_ok && after_ok { rep } else { pat });
        rest = &rest[i + pat.len()..];
    }
    out.push_str(rest);
    out
}

/// Bỏ tên trong danh sách khỏi tin AI đã viết (khi tên đó lệch với tên Zalo): "chào anh Yến," -> "chào anh,".
/// Chỗ còn sót tên đứng riêng thì thay bằng cách gọi `you`.
pub fn drop_name(text: &str, list_name: &str, you: &str) -> String {
    let full = list_name.trim();
    let og = given_name(full);
    if og.is_empty() {
        return text.to_string();
    }
    let cap = |s: &str| {
        let mut cs = s.chars();
        cs.next().map(|f| f.to_uppercase().collect::<String>() + cs.as_str()).unwrap_or_default()
    };
    let mut t = text.to_string();
    for name in [full.to_string(), cap(full), og.clone(), cap(&og)] {
        if name.is_empty() {
            continue;
        }
        for w in ["anh/chị", "Anh/Chị", "anh / chị", "anh", "Anh", "chị", "Chị", "em", "cô", "Cô", "chú", "Chú", "bác", "Bác", "bạn", "Bạn"] {
            t = replace_word(&t, &format!("{w} {name}"), w);
        }
    }
    for name in [full.to_string(), cap(full), og.clone(), cap(&og)] {
        if name.chars().count() >= 2 {
            t = replace_word(&t, &name, you);
        }
    }
    t
}

pub fn set_name(acc: &str, phone: &str, name: &str) {
    let _g = RUN_LOCK.lock();
    let mut s = crate::contacts::Store::load();
    if let Some(c) = s.entry_mut(acc, phone) {
        c.name = name.to_string();
        s.save();
    }
}

/// Biểu tượng người gửi dùng ở đầu dòng trong bài mẫu (✅ 👉 ❓ 🔥 …), theo thứ tự xuất hiện, tối đa 5.
pub fn line_icons(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for l in text.lines() {
        let mut cs = l.trim_start().chars();
        let Some(c) = cs.next() else { continue };
        let u = c as u32;
        // biểu tượng: khối ký hiệu / emoji (không phải chữ, số, dấu câu thường, "•", gạch ngang)
        let is_icon = !c.is_alphanumeric() && (u >= 0x2190 && !matches!(c, '•' | '–' | '—' | '·')) && u != 0xFE0F;
        if !is_icon {
            continue;
        }
        let mut icon = c.to_string();
        if cs.next() == Some('\u{FE0F}') {
            icon.push('\u{FE0F}');
        }
        if !out.contains(&icon) {
            out.push(icon);
        }
        if out.len() >= 5 {
            break;
        }
    }
    out
}

/// Bỏ chỗ trống giá AI để lại ("từ … tỷ", "X tỷ", "…tỷ") và tách icon dính dòng ("GIÁ:👉 Boutique" -> 2 dòng).
pub fn clean_placeholders(text: &str, icons: &[String]) -> String {
    let mut out: Vec<String> = vec![];
    for line in text.split('\n') {
        let mut l = line.to_string();
        for pat in [": từ … tỷ", ": từ ... tỷ", ", từ … tỷ", ", từ ... tỷ", " từ … tỷ", " từ ... tỷ", ": … tỷ", ": ... tỷ", " … tỷ", " ... tỷ", ": từ X tỷ", " từ X tỷ", ": X tỷ", ": từ xx tỷ", ": từ XX tỷ"] {
            l = l.replace(pat, "");
        }
        // icon đứng giữa dòng ngay sau dấu ":" -> xuống dòng
        let mut pieces = vec![l.clone()];
        for ic in icons {
            let joined = pieces.join("\n");
            pieces = joined.replace(&format!(":{ic}"), &format!(":\n{ic}")).replace(&format!(": {ic}"), &format!(":\n{ic}")).split('\n').map(String::from).collect();
        }
        out.extend(pieces);
    }
    out.join("\n")
}

/// Bỏ các dòng chính sách đã hết hạn: có ngày dd/mm/yyyy trước hôm nay, hoặc "năm YYYY" trước năm nay
/// (tài liệu dự án còn lưu chính sách các đợt cũ, AI hay chép lẫn vào). `today` = (năm, tháng, ngày).
pub fn drop_expired_lines(text: &str, today: (u32, u32, u32)) -> String {
    let expired = |line: &str| -> bool {
        let c: Vec<char> = line.chars().collect();
        let num = |i: usize, n: usize| -> Option<u32> {
            if i + n > c.len() || !c[i..i + n].iter().all(|x| x.is_ascii_digit()) {
                return None;
            }
            c[i..i + n].iter().collect::<String>().parse().ok()
        };
        let low = line.to_lowercase();
        // "năm 2025"
        let lc: Vec<char> = low.chars().collect();
        for i in 0..lc.len() {
            // tin tiếng Anh: "by 2025" (mốc bàn giao / hạn chót đã qua)
            let en_by = lc[i..].starts_with(&['b', 'y', ' ']) && (i == 0 || !lc[i - 1].is_alphanumeric());
            if en_by {
                let y: String = lc[i + 3..].iter().take(4).collect();
                if y.len() == 4 && y.chars().all(|x| x.is_ascii_digit()) && y.parse::<u32>().map_or(false, |y| y >= 2000 && y < today.0) {
                    return true;
                }
            }
            if lc[i..].starts_with(&['n', 'ă', 'm', ' ']) {
                let y: String = lc[i + 4..].iter().take(4).collect();
                if y.len() == 4 && y.chars().all(|x| x.is_ascii_digit()) {
                    if let Ok(y) = y.parse::<u32>() {
                        if y >= 2000 && y < today.0 {
                            return true;
                        }
                    }
                }
            }
        }
        // dd/mm/yyyy
        for i in 0..c.len() {
            if i > 0 && c[i - 1].is_ascii_digit() {
                continue;
            }
            for dl in [2usize, 1] {
                let Some(d) = num(i, dl) else { continue };
                if c.get(i + dl) != Some(&'/') {
                    continue;
                }
                for ml in [2usize, 1] {
                    let Some(m) = num(i + dl + 1, ml) else { continue };
                    if c.get(i + dl + 1 + ml) != Some(&'/') {
                        continue;
                    }
                    if let Some(y) = num(i + dl + ml + 2, 4) {
                        if (1..=31).contains(&d) && (1..=12).contains(&m) && (y, m, d) < today {
                            return true;
                        }
                    }
                }
            }
        }
        false
    };
    text.split('\n').filter(|l| !expired(l)).collect::<Vec<_>>().join("\n")
}

fn today_ymd() -> (u32, u32, u32) {
    // now_str(): "YYYY-MM-DD HH:MM"
    let n = crate::memory::now_str();
    let p = |a: usize, b: usize| n.get(a..b).and_then(|x| x.parse::<u32>().ok()).unwrap_or(0);
    (p(0, 4), p(5, 7), p(8, 10))
}

/// AI hay tự đoán giới tính ở câu chào ("Chào anh Giang Pham" cho khách nữ). Khi xưng hô còn để "anh/chị"
/// (hệ thống tự đổi theo hồ sơ Zalo lúc gửi), đưa "anh" / "chị" đứng một mình ở dòng đầu về lại "anh/chị".
pub fn neutral_greeting(text: &str, you: &str) -> String {
    if !you.contains('/') {
        return text.to_string();
    }
    let (first, rest) = match text.split_once('\n') {
        Some((a, b)) => (a.to_string(), Some(b)),
        None => (text.to_string(), None),
    };
    if first.to_lowercase().contains("anh/chị") {
        return text.to_string();
    }
    let words: Vec<String> = first
        .split(' ')
        .map(|w| {
            let core = w.trim_end_matches(|c: char| !c.is_alphanumeric());
            let tail = &w[core.len()..];
            match core {
                "anh" | "chị" => format!("{you}{tail}"),
                "Anh" | "Chị" => {
                    let mut cs = you.chars();
                    let up = cs.next().map(|f| f.to_uppercase().collect::<String>() + cs.as_str()).unwrap_or_default();
                    format!("{up}{tail}")
                }
                _ => w.to_string(),
            }
        })
        .collect();
    let first = words.join(" ");
    match rest {
        Some(r) => format!("{first}\n{r}"),
        None => first,
    }
}

/// Đã biết giới tính người nhận (`who` = "anh" / "chị"): mọi chữ "anh" / "chị" đứng riêng gọi người nhận đổi thành `who`
/// (AI hay tự đoán sai theo tên rồi trộn "chị Giang … Anh Giang"). Giữ nguyên cụm "anh chị" / "anh/chị" (gọi chung).
pub fn unify_address(text: &str, who: &str) -> String {
    let lw = who.to_lowercase();
    if lw != "anh" && lw != "chị" && lw != "anh/chị" {
        return text.to_string();
    }
    // tách thành các đoạn chữ / không phải chữ
    let mut toks: Vec<(bool, String)> = Vec::new();
    for ch in text.chars() {
        let w = ch.is_alphanumeric();
        match toks.last_mut() {
            Some((k, s)) if *k == w => s.push(ch),
            _ => toks.push((w, ch.to_string())),
        }
    }
    let is_pr = |s: &str| matches!(s.to_lowercase().as_str(), "anh" | "chị");
    let n = toks.len();
    let mut out = String::with_capacity(text.len());
    for i in 0..n {
        let (w, s) = &toks[i];
        if !*w || !is_pr(s) || s.to_lowercase() == lw {
            out.push_str(s);
            continue;
        }
        // "anh chị", "anh/chị", "chị, anh": nói chung cả hai — giữ
        let sep_ok = |j: usize| matches!(toks[j].1.trim(), "" | "/" | "," | "&");
        let pair = (i + 2 < n && sep_ok(i + 1) && toks[i + 2].0 && is_pr(&toks[i + 2].1))
            || (i >= 2 && sep_ok(i - 1) && toks[i - 2].0 && is_pr(&toks[i - 2].1));
        // "chị nhà", "anh ấy", "anh trai", "chị em"…: nói về người khác, không phải gọi người nhận
        let other = i + 2 < n
            && toks[i + 1].1 == " "
            && matches!(
                toks[i + 2].1.to_lowercase().as_str(),
                "nhà" | "ấy" | "kia" | "trai" | "gái" | "em" | "ta" | "họ" | "rể" | "dâu" | "cả" | "hai" | "ba" | "út" | "xã"
            );
        if pair || other {
            out.push_str(s);
            continue;
        }
        let upper = s.chars().next().map_or(false, |c| c.is_uppercase());
        if upper {
            let mut cs = lw.chars();
            out.push_str(&cs.next().map(|f| f.to_uppercase().collect::<String>() + cs.as_str()).unwrap_or_default());
        } else {
            out.push_str(&lw);
        }
    }
    out
}

/// Chưa rõ giới tính (hồ sơ ẩn): AI tự đoán thì ít ra phải nhất quán — lấy cách gọi xuất hiện đầu tiên
/// (thường ở lời chào) làm chuẩn cho cả bài.
pub fn unify_address_guess(text: &str) -> String {
    let first = text
        .split(|c: char| !c.is_alphanumeric())
        .map(|w| w.to_lowercase())
        .find(|w| w == "anh" || w == "chị");
    match first {
        Some(w) => unify_address(text, &w),
        None => text.to_string(),
    }
}

/// Chỗ đặt tên người nhận trong bài mẫu (bản đầy đủ có dấu đóng đứng trước bản thiếu, vd "<HOTEN>" trước "<HOTEN").
const NAME_SLOTS: [&str; 18] = [
    "{ten}", "{TEN}", "{Tên}", "{tên}", "{name}", "{Name}", "[tên]", "[Tên]", "[name]", "[Name]", "[NAME]", "[ten]", "<HOTEN>", "<hoten>",
    "<TEN>", "<name>", "<HOTEN", "<hoten",
];

/// Bài mẫu cố định cho WhatsApp -> các tin gửi cho một người. Giữ NGUYÊN bài (không thêm lời chào, không đổi
/// xưng hô — bài có thể viết bằng tiếng Anh), chỉ thay chỗ đặt tên ([name], {ten}…) bằng tên gọi của khách;
/// không rõ tên thì bỏ chỗ đặt tên ("Hi [name]," -> "Hi,"). Dòng chỉ có "---" tách bài thành nhiều tin gửi lần lượt.
pub fn wa_template_messages(template: &str, name: &str) -> Vec<String> {
    let g = if generic_name(name) { String::new() } else { given_name(name) };
    let mut s = template.replace('\r', "");
    for ph in NAME_SLOTS {
        if g.is_empty() {
            s = s.replace(&format!(" {ph}"), "");
        }
        s = s.replace(ph, &g);
    }
    let mut out = vec![];
    let mut cur: Vec<&str> = vec![];
    for l in s.split('\n').chain(std::iter::once("---")) {
        if l.trim() == "---" {
            let m = cur.iter().map(|x| x.trim_end()).collect::<Vec<_>>().join("\n").trim().to_string();
            if !m.is_empty() {
                out.push(cut_chars(&m, TEMPLATE_MAX));
            }
            cur.clear();
        } else {
            cur.push(l);
        }
    }
    out
}

/// Câu chốt cuối tin chào hàng WhatsApp: bài mẫu giữ nguyên, chỉ câu cuối đổi giữa các lần nhắn (tin gửi hàng loạt
/// giống hệt nhau dễ bị WhatsApp coi là spam). Câu chung cho mọi dự án, không nêu số liệu.
pub const WA_CLOSINGS: [&str; 12] = [
    "Anh/chị đang quan tâm loại căn nào để em gửi mặt bằng và bảng giá chi tiết ạ?",
    "Anh/chị cần em gửi thêm mặt bằng hay chính sách chi tiết không ạ?",
    "Nếu anh/chị quan tâm, em gửi ngay bảng giá và mặt bằng chi tiết ạ.",
    "Anh/chị tìm hiểu để ở hay đầu tư ạ? Em tư vấn căn phù hợp cho mình nhé.",
    "Anh/chị cần thông tin chi tiết loại căn nào cứ nhắn em, em gửi ngay ạ.",
    "Anh/chị tiện trao đổi lúc nào để em tư vấn kỹ hơn ạ?",
    "Anh/chị xem qua, cần thêm thông tin gì cứ nhắn em nhé.",
    "Anh/chị đang cân nhắc căn mấy phòng ngủ ạ? Em gửi mặt bằng và giá phù hợp nhé.",
    "Em gửi anh/chị bảng giá và tiến độ thanh toán chi tiết nhé?",
    "Anh/chị muốn em gọi tư vấn nhanh hay gửi thông tin qua đây ạ?",
    "Anh/chị thấy căn nào phù hợp, em gửi giá và vị trí cụ thể ngay ạ.",
    "Anh/chị có cần em gửi thêm hình ảnh thực tế và mặt bằng dự án không ạ?",
];

/// Câu chốt tiếng Anh (chiến dịch chọn "AI nhắn bằng: English").
pub const WA_CLOSINGS_EN: [&str; 12] = [
    "Which unit type are you interested in? I can send you the floor plans and price list right away.",
    "Would you like me to send you the floor plans or the detailed sales policy?",
    "If you're interested, I'll send you the price list and floor plans straight away.",
    "Are you looking to live there or to invest? I can suggest the units that suit you best.",
    "Just let me know which unit type you'd like details on and I'll send them over.",
    "When would be a good time for a quick chat so I can advise you in more detail?",
    "Feel free to take a look, and message me if you need any more information.",
    "How many bedrooms are you considering? I'll send you the matching floor plans and prices.",
    "Shall I send you the price list and the payment schedule?",
    "Would you prefer a quick call, or should I send the details here?",
    "If any unit catches your eye, I'll send you its exact price and location right away.",
    "Would you like me to send some real photos and the master plan of the project?",
];

/// Câu chốt cho tin thứ `n` (đếm số người đã nhắn) của tài khoản `acc`: xoay vòng hết danh sách, hai tin liền nhau
/// luôn khác câu; mỗi tài khoản bắt đầu ở một câu khác nhau (nhiều tài khoản cùng chạy không nhắn giống nhau).
/// `lang` = LANG_EN thì lấy câu tiếng Anh.
pub fn wa_closing(acc: &str, n: u32, lang: &str) -> &'static str {
    let offset = acc.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    let list: &[&'static str] = if lang == LANG_EN { &WA_CLOSINGS_EN } else { &WA_CLOSINGS };
    list[(offset.wrapping_add(n) as usize) % list.len()]
}

/// Kiểu "gửi nguyên bài mẫu", đã chọn nhắn tiếng Anh nhưng bài mẫu (hay một tin trong bài) viết tiếng Việt.
pub fn template_vietnamese(c: &Campaign) -> bool {
    c.english() && c.message_style == STYLE_TEMPLATE && wa_template_messages(&c.goal, "").iter().any(|m| mostly_vietnamese(m))
}

/// Tin chủ yếu là tiếng Việt (nhiều chữ có dấu): dùng để kiểm tra AI có viết đúng tiếng Anh không.
/// Tên dự án / địa danh có dấu lẫn trong tin tiếng Anh chỉ chiếm vài phần trăm số chữ cái.
pub fn mostly_vietnamese(text: &str) -> bool {
    let letters: Vec<char> = text.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() < 20 {
        return false;
    }
    let vn = letters.iter().filter(|c| !c.is_ascii()).count();
    vn * 100 / letters.len() >= 8
}

/// Thêm câu chốt vào cuối tin cuối cùng (cách một dòng trống).
pub fn wa_with_closing(mut msgs: Vec<String>, closing: &str) -> Vec<String> {
    let closing = closing.trim();
    if closing.is_empty() {
        return msgs;
    }
    match msgs.last_mut() {
        Some(last) => {
            last.push_str("\n\n");
            last.push_str(closing);
        }
        None => msgs.push(closing.to_string()),
    }
    msgs
}

/// WhatsApp khóa số rất nhanh khi một số nhắn hàng loạt cho người lạ: nghỉ TỐI THIỂU giữa 2 người (phút).
pub const WA_DELAY_MIN: u32 = 30;
/// Mặc định cho tài khoản WhatsApp chưa thiết lập chiến dịch.
pub const WA_DELAY_MAX: u32 = 40;
pub const WA_DAILY_LIMIT: u32 = 20;

/// Tài khoản `acc` là tài khoản WhatsApp.
pub fn is_wa_account(acc: &str) -> bool {
    crate::config::Config::load().accounts.iter().any(|a| a.id == acc && a.is_wa())
}

impl Campaign {
    /// Cấu hình mặc định cho tài khoản WhatsApp: gửi nguyên bài mẫu, nhắn tiếng Anh, 1 người / 30–40 phút, tối đa 20
    /// người/ngày.
    pub fn wa_default() -> Campaign {
        Campaign {
            message_style: STYLE_TEMPLATE.into(),
            language: LANG_EN.into(),
            daily_limit: WA_DAILY_LIMIT,
            delay_min: WA_DELAY_MIN,
            delay_max: WA_DELAY_MAX,
            ..Campaign::default()
        }
    }

    /// Áp mức nghỉ tối thiểu của WhatsApp (cấu hình cũ lưu theo kiểu Zalo 3–8 phút -> 30–40 phút).
    pub fn wa_floor(mut self) -> Campaign {
        if self.delay_min < WA_DELAY_MIN {
            self.delay_min = WA_DELAY_MIN;
        }
        if self.delay_max < self.delay_min {
            self.delay_max = self.delay_min + (WA_DELAY_MAX - WA_DELAY_MIN);
        }
        self
    }
}

/// Bài mẫu cố định -> tin cho một người: lời chào có tên ở đầu, thay chỗ đặt tên ({ten}, <HOTEN>…),
/// giữ nguyên nội dung còn lại (anh/chị được đổi theo giới tính lúc gửi).
pub fn personalize_template(template: &str, name: &str, you: &str) -> String {
    let g = given_name(name);
    let mut s = template.replace('\r', "");
    for ph in NAME_SLOTS {
        s = s.replace(ph, &g);
    }
    let body = s
        .split('\n')
        .map(|l| l.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join("\n");
    let body = body.trim().to_string();
    let opener = if g.is_empty() { format!("Dạ em chào {you} ạ") } else { format!("Dạ em chào {you} {g} ạ") };
    cut_chars(&format!("{opener}\n{body}"), TEMPLATE_MAX)
}
const FIRST_MAX_CHAT: usize = 700;
/// độ dài tối đa câu nhắn đầu tiên theo kiểu
const FIRST_MAX_FULL: usize = 2200;
const FIRST_MAX_SHORT: usize = 400;

/// Thông tin dự án cho AI. Kiểu "đầy đủ": hỏi riêng từng mảng (tổng quan, hạ tầng, giá, chính sách, tiến độ)
/// để đủ dữ kiện viết tin chào mời; kiểu "ngắn": vài đoạn tổng quan.
fn project_brief(conn: &Connection, project_id: &str, focus: &str, full: bool) -> Option<(String, String)> {
    if project_id.is_empty() {
        return None;
    }
    let name = crate::database_du_an::store::load_meta(project_id)?.name;
    // chỉ lấy phần đầu của mục tiêu: dán cả bài mẫu dài vào câu tìm thì câu tìm bị bài mẫu lấn át,
    // không ra đúng đoạn giá / chính sách (AI mất số giá, bộ kiểm tra số lại xóa giá đúng)
    let focus: String = focus.trim().chars().take(150).collect();
    let queries: Vec<(String, usize)> = if full {
        vec![
            (format!("giá bán dự kiến nhà phố liền kề biệt thự song lập đơn lập diện tích từ tỷ {focus}"), 3),
            (format!("chính sách bán hàng hiện hành áp dụng từ ngày chiết khấu thanh toán sớm {focus}"), 3),
            (format!("ngân hàng hỗ trợ vay tối đa % lãi suất cố định ân hạn nợ gốc vốn tự có {focus}"), 2),
            (format!("hạ tầng kết nối giao thông đường sắt cao tốc cầu cảng thời gian di chuyển {focus}"), 2),
            (format!("tổng quan dự án quy mô chủ đầu tư vị trí pháp lý {focus}"), 2),
            (format!("tiến độ thi công bàn giao tiện ích hoàn thành {focus}"), 2),
        ]
    } else {
        vec![(format!("tổng quan dự án vị trí chủ đầu tư quy mô loại hình sản phẩm giá bán tiện ích {focus}"), 4)]
    };
    let mut found: Vec<crate::database_du_an::Found> = vec![];
    for (q, k) in queries {
        for f in crate::database_du_an::retrieve(project_id, &q, &conn.ollama_url, &conn.embed_model, k).unwrap_or_default() {
            if !found.iter().any(|x| x.text == f.text) {
                let mut f = f;
                if full && f.text.chars().count() > 1100 {
                    f.text = f.text.chars().take(1100).collect::<String>() + "…";
                }
                found.push(f);
            }
        }
    }
    let cap = if full { 14000 } else { 3500 };
    let mut ctx = crate::database_du_an::format_context(&found);
    if ctx.chars().count() > cap {
        ctx = ctx.chars().take(cap).collect();
    }
    Some((name, ctx))
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Campaign {
    /// người gửi giới thiệu là ai (ví dụ "Vũ - chuyên viên tư vấn Mayhomes")
    pub sender: String,
    /// mục tiêu chiến dịch + thông tin giới thiệu để AI dựa vào
    pub goal: String,
    /// dự án tư vấn (id trong Database dự án) — AI lấy thông tin dự án từ đây; trống = chỉ dùng `goal`
    pub project_id: String,
    pub address_style: String,
    /// kiểu câu nhắn đầu tiên: STYLE_FULL (chào mời đầy đủ: hạ tầng, giỏ hàng, giá, chính sách) | STYLE_SHORT (làm quen ngắn)
    pub message_style: String,
    /// đường dẫn ảnh gửi kèm sau câu nhắn đầu tiên
    pub images: Vec<String>,
    /// số người tối đa mỗi ngày (lời mời kết bạn)
    pub daily_limit: u32,
    /// nghỉ ngẫu nhiên giữa hai người (phút)
    pub delay_min: u32,
    pub delay_max: u32,
    pub hours_from: String,
    pub hours_to: String,
    /// ngôn ngữ AI viết tin chào mời: LANG_VI (mặc định) | LANG_EN — chọn được cho tài khoản WhatsApp
    pub language: String,
    /// tài khoản WhatsApp (không lưu; đặt khi đọc cấu hình): tin đầu ngắn, tự giới thiệu vì không có lời mời kết bạn
    #[serde(skip)]
    pub wa: bool,
}

impl Campaign {
    /// Cấu hình dùng lúc gửi / xem thử: đã chọn tiếng Anh thì tin LUÔN là tiếng Anh — bài mẫu tiếng Việt không gửi
    /// nguyên mà để AI viết tin tiếng Anh ngắn từ nội dung bài mẫu.
    pub fn for_send(mut self) -> Campaign {
        if template_vietnamese(&self) {
            self.message_style = STYLE_CONSULT.into();
        }
        self
    }

    /// AI viết tin chào mời bằng tiếng Anh.
    pub fn english(&self) -> bool {
        self.language == LANG_EN
    }
}

impl Default for Campaign {
    fn default() -> Self {
        Campaign {
            sender: String::new(),
            goal: String::new(),
            project_id: String::new(),
            address_style: "em - anh/chị".into(),
            message_style: STYLE_CONSULT.into(),
            images: vec![],
            daily_limit: 50,
            delay_min: 3,
            delay_max: 8,
            hours_from: "08:30".into(),
            hours_to: "20:00".into(),
            language: LANG_VI.into(),
            wa: false,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Outreach {
    /// theo id tài khoản Zalo
    pub campaigns: HashMap<String, Campaign>,
    /// đã chuyển các chiến dịch WhatsApp có sẵn sang nhắn tiếng Anh (làm một lần; sau đó theo lựa chọn của bạn)
    pub wa_english_done: bool,
}

impl Outreach {
    fn path() -> std::path::PathBuf {
        data_root().join("outreach.json")
    }
    pub fn load() -> Outreach {
        let mut o: Outreach = std::fs::read_to_string(Self::path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        // khách WhatsApp mặc định nhắn tiếng Anh: chuyển một lần các chiến dịch WhatsApp đã lưu (kể cả đang chạy)
        if !o.wa_english_done {
            o.wa_english_done = true;
            let mut n = 0;
            for (acc, c) in o.campaigns.iter_mut() {
                if is_wa_account(acc) && c.language != LANG_EN {
                    c.language = LANG_EN.into();
                    n += 1;
                }
            }
            o.save();
            if n > 0 {
                log(&format!("Chiến dịch: chuyển {n} chiến dịch WhatsApp sang nhắn tiếng Anh (mặc định cho khách WhatsApp)"));
            }
        }
        o
    }
    pub fn save(&self) {
        let p = Self::path();
        let tmp = data_root().join("outreach.json.tmp");
        if let Ok(s) = serde_json::to_string_pretty(self) {
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
    }
    /// Cấu hình chiến dịch của tài khoản. Tài khoản WhatsApp: chưa thiết lập thì lấy mặc định WhatsApp, và luôn nghỉ
    /// tối thiểu WA_DELAY_MIN phút giữa 2 người.
    pub fn campaign(&self, acc: &str) -> Campaign {
        if is_wa_account(acc) {
            let c = self.campaigns.get(acc).cloned().unwrap_or_else(Campaign::wa_default).wa_floor();
            return Campaign { wa: true, ..c };
        }
        self.campaigns.get(acc).cloned().unwrap_or_default()
    }

    /// Tài khoản mẫu cho một dự án: tài khoản đã chạy dự án này, ưu tiên có lời giới thiệu, rồi có ảnh.
    pub fn template_for(&self, project_id: &str) -> Option<&Campaign> {
        let mut v: Vec<(&String, &Campaign)> = self.campaigns.iter().filter(|(_, c)| c.project_id == project_id).collect();
        v.sort_by_key(|(id, c)| (c.goal.trim().is_empty(), c.images.is_empty(), (*id).clone()));
        v.first().map(|(_, c)| *c)
    }

    /// Áp cấu hình chung (cửa sổ "Chia số cho nhiều tài khoản") cho các tài khoản `accs`: cùng dự án, cùng lời giới
    /// thiệu, kiểu tin chuyên nghiệp. Giữ riêng của từng tài khoản: người gửi, xưng hô, giới hạn/ngày. Ảnh: giữ ảnh
    /// riêng nếu tài khoản vốn chạy dự án này và đã có ảnh, không thì lấy ảnh của tài khoản mẫu cùng dự án.
    /// Tài khoản chưa thiết lập lấy khung giờ, thời gian nghỉ của tài khoản mẫu. Trả về các tài khoản đã đổi cấu hình.
    /// `images`: Some = ảnh gửi kèm chọn chung trong cửa sổ chia số (đặt cho mọi tài khoản được chia); None = như cũ
    /// (giữ ảnh riêng nếu cùng dự án, không thì lấy ảnh của tài khoản mẫu).
    pub fn apply_shared(&mut self, accs: &[String], project_id: &str, goal: &str, images: Option<&[String]>) -> Vec<String> {
        let tpl = self.template_for(project_id).cloned();
        let mut changed = Vec::new();
        for acc in accs {
            let existed = self.campaigns.contains_key(acc);
            let mut c = self.campaign(acc);
            let before = serde_json::to_string(&c).unwrap_or_default();
            let same_project = c.project_id == project_id;
            c.project_id = project_id.to_string();
            c.goal = goal.trim().to_string();
            c.message_style = STYLE_CONSULT.to_string();
            if let Some(t) = &tpl {
                if !same_project || c.images.is_empty() {
                    c.images = t.images.iter().filter(|p| std::path::Path::new(p).is_file()).cloned().collect();
                }
                if !existed {
                    c.delay_min = t.delay_min;
                    c.delay_max = t.delay_max;
                    c.hours_from = t.hours_from.clone();
                    c.hours_to = t.hours_to.clone();
                }
            } else if !same_project {
                c.images.clear();
            }
            if let Some(imgs) = images {
                c.images = imgs.iter().filter(|p| std::path::Path::new(p).is_file()).take(MAX_IMAGES).cloned().collect();
            }
            if serde_json::to_string(&c).unwrap_or_default() != before || !existed {
                changed.push(acc.clone());
            }
            self.campaigns.insert(acc.clone(), c);
        }
        changed
    }
}

/// Trạng thái chạy chiến dịch của một tài khoản — lưu riêng (outreach-run.json) để hộp thoại cấu hình
/// lưu lại không ghi đè tiến độ.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct RunState {
    pub running: bool,
    /// ngày (yyyy-mm-dd) và số người đã liên hệ trong ngày đó
    pub day: String,
    pub done_today: u32,
    /// Zalo báo tìm số quá nhiều lần: tạm nghỉ hết ngày này
    pub limited_day: String,
    /// dòng trạng thái gần nhất (hiện trong hộp thoại)
    pub last: String,
    /// tổng số người đã xử lý (chọn góc tiếp cận xoay vòng cho từng người)
    pub total: u32,
    /// vài tin chào mời gửi gần nhất — AI viết khác đi, không lặp
    pub recent: Vec<String>,
    /// chiến dịch (lô) đang chạy — đổi lô thì báo
    pub batch: String,
    /// Zalo không nhận lời mời kết bạn của tài khoản (chặn tạm vì gửi nhiều): nghỉ cả chiến dịch tới lúc này (giây unix)
    pub fr_pause_until: u64,
    /// số khách LIÊN TIẾP mà Zalo im lặng khi gửi lời mời (không báo thành công, không báo lỗi): 1 lần = lỗi riêng của
    /// khách (bỏ qua lời mời, đi tiếp); FR_UNKNOWN_MAX lần liên tiếp = tài khoản đang bị Zalo hạn chế (tạm nghỉ)
    pub fr_unknown: u32,
    /// người kế tiếp sớm nhất (giây unix): giữ thời gian nghỉ giữa 2 người khi app khởi động lại (tự cập nhật)
    pub next_at: u64,
}

impl RunState {
    pub fn today_count(&self, day: &str) -> u32 {
        if self.day == day {
            self.done_today
        } else {
            0
        }
    }

    /// Còn đang tạm nghỉ vì Zalo không nhận lời mời kết bạn.
    pub fn fr_paused(&self) -> bool {
        self.fr_pause_until > unix_now()
    }
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Zalo không nhận lời mời kết bạn: nghỉ bấy nhiêu giờ rồi thử lại (một người), vẫn không được thì nghỉ tiếp.
pub const FR_PAUSE_HOURS: u64 = 4;
/// Zalo im lặng với lời mời của bấy nhiêu khách liên tiếp thì coi là tài khoản bị hạn chế.
pub const FR_UNKNOWN_MAX: u32 = 2;

/// Lời mời kết bạn không gửi được vì lý do của RIÊNG người nhận (quyền riêng tư, chặn nhau, danh sách bạn của họ đầy…):
/// bỏ qua lời mời và vẫn nhắn tin. Mọi lý do khác (vượt số lời mời cho phép, danh sách lời mời đầy, "không thành công"
/// chung chung, không thấy Zalo xác nhận) là do TÀI KHOẢN đang bị Zalo hạn chế: dừng chiến dịch tạm thời.
pub fn friend_fail_is_customer(note: &str) -> bool {
    let n = note.to_lowercase();
    ["quyền riêng tư", "chặn nhau", "không hợp lệ", "người dùng này đã vượt quá số bạn", "đang là bạn bè", "danh sách bạn bè của"]
        .iter()
        .any(|k| n.contains(k))
}

/// Ghi chú cho khách mà lời mời kết bạn trước đây CHƯA chắc đã tới (Zalo không xác nhận): chiến dịch tự gửi bù.
pub const RESEND_TAG: &str = "lời mời kết bạn chưa tới — chờ gửi bù";

/// Khách đã nhắn tin / ghi "đã gửi kết bạn" nhưng lời mời chưa tới (gắn RESEND_TAG): gửi bù lời mời, không nhắn lại.
pub fn resends(acc: &str) -> Vec<crate::contacts::Contact> {
    use crate::contacts::Stage;
    crate::contacts::Store::load()
        .contacts
        .into_iter()
        .filter(|c| c.owner == acc)
        .filter(|c| {
            c.progress
                .get(acc)
                .map_or(false, |p| matches!(p.stage, Stage::Messaged | Stage::Requested) && p.detail.contains(RESEND_TAG))
        })
        .collect()
}

/// Tên dự án của chiến dịch (trống nếu chưa chọn dự án).
pub fn project_title(project_id: &str) -> String {
    if project_id.is_empty() {
        return String::new();
    }
    crate::database_du_an::project_names().into_iter().find(|(id, _)| id == project_id).map(|(_, n)| n).unwrap_or_default()
}

/// Lời nhắn kèm lời mời kết bạn không cần AI (gửi bù cho khách đã nhận tin chào mời).
pub fn plain_request(c: &Campaign, you: &str, given: &str) -> String {
    let project = project_title(&c.project_id);
    let me = if c.sender.trim().is_empty() {
        if project.is_empty() { "chuyên viên tư vấn".to_string() } else { format!("chuyên viên trực dự án {project}") }
    } else if project.is_empty() || c.sender.to_lowercase().contains(&project.to_lowercase()) {
        c.sender.trim().to_string()
    } else {
        format!("{} – chuyên viên trực dự án {project}", c.sender.trim())
    };
    let you_named = if given.trim().is_empty() { you.to_string() } else { format!("{you} {}", given.trim()) };
    let s = format!("Dạ em chào {you_named}, em là {me}, em xin phép kết bạn để tiện gửi thông tin và hỗ trợ {you} khi cần ạ.");
    if s.chars().count() <= FRIEND_REQUEST_MAX {
        return s;
    }
    let s = format!("Dạ em chào {you_named}, em là {me}, em xin phép kết bạn để tiện hỗ trợ {you} ạ.");
    if s.chars().count() <= FRIEND_REQUEST_MAX {
        return s;
    }
    let me = if c.sender.trim().is_empty() { me } else { c.sender.trim().to_string() };
    cut_chars(&format!("Dạ em chào {you}, em là {me}, em xin phép kết bạn ạ."), FRIEND_REQUEST_MAX)
}

fn runs_path() -> std::path::PathBuf {
    data_root().join("outreach-run.json")
}

static RUN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn runs() -> HashMap<String, RunState> {
    std::fs::read_to_string(runs_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn run(acc: &str) -> RunState {
    runs().remove(acc).unwrap_or_default()
}

pub fn is_running(acc: &str) -> bool {
    run(acc).running
}

/// Đọc - sửa - ghi trạng thái chạy của một tài khoản.
pub fn update_run(acc: &str, f: impl FnOnce(&mut RunState)) -> RunState {
    let _g = RUN_LOCK.lock();
    let mut all = runs();
    let r = all.entry(acc.to_string()).or_default();
    f(r);
    let out = r.clone();
    let tmp = data_root().join("outreach-run.json.tmp");
    if let Ok(s) = serde_json::to_string_pretty(&all) {
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, runs_path());
        }
    }
    out
}

/// Số trong danh sách RIÊNG của tài khoản này chưa được liên hệ (trạng thái "Mới"), theo thứ tự chạy:
/// hết chiến dịch (lô) cũ mới tới chiến dịch mới.
pub fn pending(acc: &str) -> Vec<crate::contacts::Contact> {
    let store = crate::contacts::Store::load();
    let order: HashMap<String, usize> = store.batches(acc).into_iter().enumerate().map(|(i, b)| (b.name, i)).collect();
    let mut v: Vec<crate::contacts::Contact> = store
        .contacts
        .into_iter()
        .filter(|c| c.owner == acc)
        .filter(|c| c.progress.get(acc).map(|p| p.stage == crate::contacts::Stage::New).unwrap_or(true))
        .collect();
    v.sort_by_key(|c| order.get(&c.batch).copied().unwrap_or(usize::MAX));
    v
}

/// Mô tả hàng đợi chiến dịch của tài khoản: "Đang chạy: Lô 30/11 17:06 (còn 5/32) · chờ sau: 2/12 (29 số)".
pub fn queue_text(acc: &str) -> String {
    let bs = crate::contacts::Store::load().batches(acc);
    let open: Vec<_> = bs.iter().filter(|b| b.new > 0).collect();
    let Some(cur) = open.first() else {
        return if bs.is_empty() { "Chưa có chiến dịch (lô số) nào".into() } else { format!("Đã xong cả {} chiến dịch", bs.len()) };
    };
    let mut t = format!("Chiến dịch hiện tại: «{}» còn {}/{} số", cur.name, cur.new, cur.total);
    if open.len() > 1 {
        let next: Vec<String> = open[1..].iter().map(|b| format!("«{}» ({} số)", b.name, b.new)).collect();
        t.push_str(&format!(" · chờ sau: {}", next.join(", ")));
    }
    t
}

/// Ghi chú cho khách chặn tin nhắn từ người lạ (đã gửi kết bạn, chờ đồng ý) — chiến dịch kiểm tra lại mỗi ngày.
pub const BLOCK_TAG: &str = "chặn tin nhắn từ người lạ";
pub const RECHECK_MAX: u32 = 3;
/// Ghi chú khi khách (từng chặn tin người lạ) đã đồng ý kết bạn — chiến dịch không gửi lại tin chào mời,
/// trợ lý AI nhắn MỘT tin làm quen (xem followup.rs).
pub const ACCEPTED_NOTE: &str = "khách đã đồng ý kết bạn — tin chào mời trước bị chặn; AI nhắn một tin làm quen sau khoảng 1 tiếng";
/// Đầu ghi chú "đã đồng ý kết bạn" (cả bản cũ lẫn mới).
pub const ACCEPTED_PREFIX: &str = "khách đã đồng ý kết bạn";

/// Số lần đã kiểm tra lại, đọc từ ghi chú "(kiểm tra N/3)".
pub fn recheck_count(detail: &str) -> u32 {
    detail
        .rsplit("(kiểm tra ")
        .next()
        .filter(|_| detail.contains("(kiểm tra "))
        .and_then(|r| r.split('/').next())
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0)
}

/// Khách đã gửi kết bạn nhưng chặn tin người lạ, lần ghi gần nhất trước hôm nay, chưa quá số lần kiểm tra.
pub fn rechecks(acc: &str, today: &str) -> Vec<crate::contacts::Contact> {
    crate::contacts::Store::load()
        .contacts
        .into_iter()
        .filter(|c| c.owner == acc)
        .filter(|c| {
            c.progress.get(acc).map_or(false, |p| {
                p.stage == crate::contacts::Stage::Requested
                    && p.detail.contains(BLOCK_TAG)
                    && p.updated_at.get(..10).map_or(true, |d| d < today)
                    && recheck_count(&p.detail) < RECHECK_MAX
            })
        })
        .collect()
}

/// Ghi trạng thái của một số điện thoại cho tài khoản `acc`.
pub fn set_stage(acc: &str, phone: &str, stage: crate::contacts::Stage, detail: &str) {
    let _g = RUN_LOCK.lock();
    let mut s = crate::contacts::Store::load();
    if let Some(c) = s.entry_mut(acc, phone) {
        use crate::contacts::Stage::*;
        // nhớ dự án đã chào khách: giữ dự án cũ, lần đầu liên hệ thì lấy dự án chiến dịch hiện tại của tài khoản
        let mut project = c.progress.get(acc).map(|p| p.project.clone()).unwrap_or_default();
        if project.is_empty() && matches!(stage, Requested | Messaged | Friend) {
            project = Outreach::load().campaign(acc).project_id;
        }
        c.progress.insert(
            acc.to_string(),
            crate::contacts::Progress { stage, updated_at: crate::memory::now_str(), detail: detail.to_string(), project },
        );
        s.save();
    }
}

/// Dự án chiến dịch đã chào khách `phone` của tài khoản `acc` (None = không phải khách chiến dịch / chưa rõ / dự án đã xóa).
pub fn pitched_project(acc: &str, phone: &str) -> Option<String> {
    let s = crate::contacts::Store::load();
    let p = s.entry(acc, phone)?.progress.get(acc)?.project.clone();
    (!p.is_empty() && crate::database_du_an::project_names().iter().any(|(id, _)| *id == p)).then_some(p)
}

/// Số "Lỗi" trong danh sách của tài khoản.
pub fn failed_count(store: &crate::contacts::Store, acc: &str) -> usize {
    store
        .of(acc)
        .filter(|c| c.progress.get(acc).map_or(false, |p| p.stage == crate::contacts::Stage::Failed))
        .count()
}

/// Đặt lại về "Mới" để chiến dịch liên hệ lại. `only` = các số đang chọn (None = mọi số "Lỗi" của tài khoản).
/// "Lỗi" luôn được đặt lại; "Không có Zalo" / "Bỏ qua" chỉ khi bạn chọn đúng số đó. Số đã gửi kết bạn /
/// đã nhắn tin / đã là bạn KHÔNG đặt lại (tránh gửi trùng cho khách). Trả về (đã đặt lại, bỏ qua vì đã liên hệ).
pub fn rerun(acc: &str, only: Option<&std::collections::HashSet<String>>) -> (usize, usize) {
    use crate::contacts::Stage;
    let _g = RUN_LOCK.lock();
    let mut s = crate::contacts::Store::load();
    let (mut n, mut kept) = (0, 0);
    for c in s.contacts.iter_mut().filter(|c| c.owner == acc) {
        if only.map_or(false, |sel| !sel.contains(&c.phone)) {
            continue;
        }
        let Some(p) = c.progress.get_mut(acc) else { continue };
        let reset = match p.stage {
            Stage::Failed => true,
            Stage::NotFound | Stage::Skipped => only.is_some(),
            Stage::New => false,
            Stage::Requested | Stage::Messaged | Stage::Friend => {
                kept += 1;
                false
            }
        };
        if reset {
            let before = format!("{}: {}", p.stage.label(), p.detail);
            p.stage = Stage::New;
            p.updated_at = crate::memory::now_str();
            p.detail = format!("chạy lại (trước đó {})", cut_chars(&before, 140));
            n += 1;
        }
    }
    if n > 0 {
        s.save();
    }
    (n, kept)
}

/// Lời AI viết cho một người.
#[derive(Debug, Clone, Default)]
pub struct Draft {
    pub friend_request: String,
    pub first_message: String,
}

fn cut_chars(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= n {
        return s.to_string();
    }
    let t: String = s.chars().take(n.saturating_sub(1)).collect();
    if let Some(i) = t.rfind('\n').filter(|&i| i > t.len() * 2 / 3) {
        return t[..i].trim_end().to_string();
    }
    let t = match t.rfind(' ') {
        Some(i) if i > t.len() / 2 => t[..i].to_string(),
        _ => t,
    };
    format!("{}…", t.trim_end_matches([',', ';', ':', ' ']))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recheck_counter() {
        assert_eq!(recheck_count("khách chặn tin nhắn từ người lạ — chờ đồng ý kết bạn (kiểm tra 2/3)"), 2);
        assert_eq!(recheck_count("khách chặn tin nhắn từ người lạ"), 0);
    }

    #[test]
    fn tidy_and_drop() {
        let t = tidy_multiline("Chào anh,\\nTIÊU ĐỀ\n1. Hạ tầng:\n- **Đường sắt** 13\u{2011}15 phút\n\n\n2. Giá:\n* Liền kề: từ 9 tỷ");
        assert_eq!(t, "Chào anh,\nTIÊU ĐỀ\n\n1. Hạ tầng:\n• Đường sắt 13-15 phút\n\n2. Giá:\n• Liền kề: từ 9 tỷ");
        let d = drop_lines_with("• Vay tối đa 70%. Lãi suất từ 3%/năm.\n• Chiết khấu 7,5%", &["70".to_string()]);
        assert_eq!(d, "• Lãi suất từ 3%/năm.\n• Chiết khấu 7,5%");
    }

    #[test]
    fn expired_check() {
        let t = "✅ CHÍNH SÁCH:\n👉 Chiết khấu 8% khi thanh toán 100% trong năm 2025.\n👉 Vay 75%, ân hạn nợ gốc đến 31/03/2026.\n👉 Ưu đãi đến 30/06/2027.\n👉 Bàn giao Q1/2027";
        assert_eq!(drop_expired_lines(t, (2026, 12, 1)), "✅ CHÍNH SÁCH:\n👉 Ưu đãi đến 30/06/2027.\n👉 Bàn giao Q1/2027");
        // tin tiếng Anh: "by 2025" đã qua thì bỏ dòng, "by 2028" giữ; "nearby 2025…" không phải mốc
        let e = "• Handover by 2025.\n• Handover by 2028.\n• Nearby 2025 units";
        assert_eq!(drop_expired_lines(e, (2026, 12, 1)), "• Handover by 2028.\n• Nearby 2025 units");
        assert!(today_ymd().0 >= 2026);
    }

    #[test]
    fn placeholder_check() {
        let ic = vec!["✅".to_string(), "👉".to_string()];
        let t = "✅ GIỎ HÀNG & GIÁ:👉 Boutique Shop (120-160 m², 4 tầng): từ … tỷ\n👉 Nhà phố (114 m²): từ ... tỷ\n👉 Biệt thự: từ 59 tỷ";
        assert_eq!(clean_placeholders(t, &ic), "✅ GIỎ HÀNG & GIÁ:\n👉 Boutique Shop (120-160 m², 4 tầng)\n👉 Nhà phố (114 m²)\n👉 Biệt thự: từ 59 tỷ");
    }

    #[test]
    fn icons_check() {
        let t = "Anh/Chị TÌM BIỆT THỰ\n✅ Vị trí:\n👉 Phong thủy\n👉 Lõi 117ha\n- Số lượng giới hạn\n❓❓❓ Đó là tài sản\n• x\n1. y";
        assert_eq!(line_icons(t), vec!["✅", "👉", "❓"]);
        assert!(line_icons("CHÀO ANH\n1. Hạ tầng\n• Đường sắt").is_empty());
    }

    #[test]
    fn zalo_names() {
        assert!(generic_name("Khách hàng") && generic_name("") && generic_name("KH") && generic_name("0931110004"));
        assert!(!generic_name("Nguyen Minh Thao"));
        assert_eq!(person_name("Nguyễn Minh Thao").as_deref(), Some("Nguyễn Minh Thao"));
        assert_eq!(person_name("Giang Pham 0391110003").as_deref(), Some("Giang Pham"));
        assert_eq!(person_name("Sunrise"), None);
        assert_eq!(person_name("Chin Chin 🌸"), None);
        assert_eq!(add_greeting_name("Dạ em chào anh/chị, em là Vân", "Thao"), "Dạ em chào anh/chị Thao, em là Vân");
        assert_eq!(add_greeting_name("Dạ em chào anh/chị ạ\nDòng 2", "Thao"), "Dạ em chào anh/chị Thao ạ\nDòng 2");
        assert_eq!(add_greeting_name("Dạ em chào anh/chị Thao,", "Thao"), "Dạ em chào anh/chị Thao,");
        assert_eq!(add_greeting_name("Xin chào, em là Vân", "Thao"), "Xin chào, em là Vân");
    }

    #[test]
    fn caps_check() {
        assert_eq!(
            cap_sentences("dạ em chào anh/chị Sử,\n• khu vịnh ngọc đang mở bán. giá từ 9 tỷ\n✅ vị trí đẹp"),
            "Dạ em chào anh/chị Sử,\n• Khu vịnh ngọc đang mở bán. Giá từ 9 tỷ\n✅ Vị trí đẹp"
        );
        assert_eq!(cap_sentences("Diện tích 152 m² và 3,5 tỷ"), "Diện tích 152 m² và 3,5 tỷ");
    }

    #[test]
    fn list_vs_zalo_name() {
        // số đổi chủ / nhập nhầm tên
        assert!(name_conflict("Yến", "Nguyễn Đức Hiền"));
        assert!(name_conflict("Nguyễn Văn Ba", "Phước Lộc"));
        assert!(name_conflict("Hùng Ngô Minh", "Phạm Thị Lộc"));
        // cùng một người, viết khác
        assert!(!name_conflict("Hồng Đào Nguyễn", "Hong Dao"));
        assert!(!name_conflict("Le Dang Giap", "Mr Giap"));
        assert!(!name_conflict("Thaivuong Vuong", "Thái Vượng"));
        assert!(!name_conflict("Tran Dang Khoi", "Dang Khoi"));
        assert!(!name_conflict("Nguyen huu tai", "Huu Tai"));
        assert!(!name_conflict("Võ Tuấn Kiệt", "Tuấn Kiệt"));
        assert!(!name_conflict("Trương Minh Hoàng", "Hoàng Tm"));
        // chỉ trùng chữ đệm phổ biến: vẫn là lệch
        assert!(name_conflict("Thanh chiến", "Nguyễn Thanh Tâm"));
        assert!(!name_conflict("Hâu Công", "Chu Van Cong"));
        assert!(!name_conflict("C Anh", "Trâm Anh"));
        assert!(name_conflict("HÀNG QUANG ANH TUẤN", "Kẽm In Offset Pmc"));
        // tên trong danh sách chung chung / tên Zalo là biệt danh: không coi là lệch
        assert!(!name_conflict("Khách hàng", "Nguyễn Đức Hiền"));
        assert!(!name_conflict("Yến", "sunrise"));

        let t = "Dạ em chào anh Yến,\n\nEm liên hệ vì anh Yến có thể quan tâm… Anh Yến có muốn em gửi tài liệu không ạ?";
        assert_eq!(
            drop_name(t, "Yến", "anh"),
            "Dạ em chào anh,\n\nEm liên hệ vì anh có thể quan tâm… Anh có muốn em gửi tài liệu không ạ?"
        );
        assert_eq!(drop_name("Dạ em chào anh Lộc ạ, Lộc ơi", "Phước Lộc", "anh"), "Dạ em chào anh ạ, anh ơi");
        // không đụng chữ khác có chứa tên ("Yến" trong "Yếnn" / "Lan" trong "Lanh")
        assert_eq!(drop_name("Lanh lợi, chào chị Lan", "Lan", "chị"), "Lanh lợi, chào chị");
    }

    /// In tên gọi cho các khách thật (tên danh sách + tên Zalo đã dò): `cargo test live_call_names -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_call_names() {
        let s = crate::contacts::Store::load();
        for c in s.contacts.iter() {
            let Some(p) = c.progress.get(&c.owner) else { continue };
            let Some(z) = p.detail.split("Zalo: ").nth(1).and_then(|r| r.split(';').next()) else { continue };
            if p.updated_at.as_str() < "2026-12-03" {
                continue;
            }
            let call = call_name(&c.name, z);
            println!("{:<28} | {:<28} | {}{}", c.name, z, if call.is_empty() { "(không tên)" } else { &call }, if name_conflict(&c.name, z) { "  [lệch]" } else { "" });
        }
    }

    #[test]
    fn friend_fail_scope() {
        // lỗi riêng của người nhận: vẫn nhắn tin
        assert!(friend_fail_is_customer("Gửi yêu cầu kết bạn không thành công do người nhận đang bật thiết lập quyền riêng tư khi nhận lời mời kết bạn từ số điện thoại."));
        assert!(friend_fail_is_customer("Yêu cầu thực hiện không thành công vì bạn hoặc người này đã chặn nhau."));
        assert!(friend_fail_is_customer("Không thể thêm bạn: Do người dùng này đã vượt quá số bạn cho phép. Vui lòng thông báo với người dùng và thử lại."));
        // danh sách bạn bè của KHÁCH đã đầy (khác "Danh sách lời mời kết bạn đã đầy" của tài khoản mình)
        assert!(friend_fail_is_customer("Kết bạn không thành công do danh sách bạn bè của Lan anh 0988888828 đã đầy. Vui lòng thử lại sau"));
        // tài khoản bị hạn chế: dừng chiến dịch
        assert!(!friend_fail_is_customer("Bạn đã vượt quá số yêu cầu kết bạn cho phép. Liên hệ hỗ trợ Zalo để hiểu rõ chính sách."));
        assert!(!friend_fail_is_customer("Danh sách lời mời kết bạn đã đầy. Vui lòng kiểm tra lại ở Danh bạ."));
        assert!(!friend_fail_is_customer("Yêu cầu kết bạn không thành công"));
        assert!(!friend_fail_is_customer("Zalo không xác nhận đã gửi lời mời"));
    }

    #[test]
    fn plain_request_text() {
        let mut c = Campaign::default();
        let s = plain_request(&c, "anh", "Kiệt");
        assert_eq!(s, "Dạ em chào anh Kiệt, em là chuyên viên tư vấn, em xin phép kết bạn để tiện gửi thông tin và hỗ trợ anh khi cần ạ.");
        c.sender = "Vũ - chuyên viên tư vấn Mayhomes rất rất rất dài tên công ty bất động sản số một Việt Nam".into();
        let s = plain_request(&c, "anh/chị", "");
        assert!(s.chars().count() <= FRIEND_REQUEST_MAX, "{s}");
        assert!(s.starts_with("Dạ em chào anh/chị, em là Vũ"), "{s}");
    }

    #[test]
    fn shared_config() {
        let img = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml").to_string();
        let mut o = Outreach::default();
        o.campaigns.insert(
            "nam".into(),
            Campaign { sender: "Nhật Nam".into(), project_id: "P1".into(), goal: "giới thiệu P1".into(), images: vec![img.clone()], daily_limit: 200, delay_min: 15, delay_max: 20, hours_from: "00:00".into(), ..Default::default() },
        );
        o.campaigns.insert(
            "duy".into(),
            Campaign { sender: "Duy".into(), project_id: "P2".into(), goal: "giới thiệu P2".into(), images: vec!["x.jpg".into()], daily_limit: 150, ..Default::default() },
        );
        assert_eq!(o.template_for("P1").map(|c| c.sender.as_str()), Some("Nhật Nam"));
        let ch = o.apply_shared(&["duy".into(), "moi".into(), "nam".into()], "P1", " lời chung ", None);
        assert_eq!(ch.len(), 3);
        let duy = o.campaign("duy");
        // giữ riêng người gửi, giới hạn; đổi dự án, lời giới thiệu, ảnh theo dự án mới
        assert_eq!((duy.sender.as_str(), duy.daily_limit, duy.project_id.as_str(), duy.goal.as_str()), ("Duy", 150, "P1", "lời chung"));
        assert_eq!(duy.images, vec![img.clone()]);
        assert_eq!(duy.message_style, STYLE_CONSULT);
        // tài khoản mới: lấy giờ chạy, thời gian nghỉ của mẫu, giới hạn mặc định an toàn
        let moi = o.campaign("moi");
        assert_eq!((moi.delay_min, moi.delay_max, moi.hours_from.as_str(), moi.daily_limit, moi.sender.as_str()), (15, 20, "00:00", 50, ""));
        // áp lại y hệt: không đổi gì
        assert!(o.apply_shared(&["duy".into(), "nam".into()], "P1", "lời chung", None).is_empty());
        // chọn ảnh chung: đặt cho mọi tài khoản, bỏ đường dẫn không còn file
        let lib = concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs").to_string();
        let ch = o.apply_shared(&["duy".into(), "nam".into()], "P1", "lời chung", Some(&[lib.clone(), "khong-co.jpg".into()]));
        assert_eq!(ch.len(), 2);
        assert_eq!(o.campaign("nam").images, vec![lib.clone()]);
        assert_eq!(o.campaign("duy").images, vec![lib]);
    }

    #[test]
    fn slots_check() {
        let t = "Thông tin sản phẩm:\n• Diện tích: 152 m²\n• [Giá thuê có căn cứ]\nĐiểm đáng chú ý là [lợi thế]. Em gửi anh hình ạ.";
        assert_eq!(drop_bracket_slots(t), "Thông tin sản phẩm:\n• Diện tích: 152 m²\nEm gửi anh hình ạ.");
        assert_eq!(sale_templates().len(), 10);
        let src = "Pháp lý theo căn: sổ hồng cần kiểm tra theo từng căn.";
        assert_eq!(
            drop_unsourced_claims("• Giá dự kiến từ 59 tỷ\n• Pháp lý rõ ràng, sẵn sàng giao dịch\nDự án đẹp. Pháp lý minh bạch. Mời anh xem.", src),
            "• Giá dự kiến từ 59 tỷ\nDự án đẹp. Mời anh xem."
        );
        assert_eq!(
            unify_address("Dạ em chào anh/chị Khoa,\nDự án mà em nghĩ anh nên xem, anh bàn với chị nhà nhé.", "anh/chị"),
            "Dạ em chào anh/chị Khoa,\nDự án mà em nghĩ anh/chị nên xem, anh/chị bàn với chị nhà nhé."
        );
    }

    #[test]
    fn unify_check() {
        let t = "Dạ em chào chị Giang,\nAnh Giang quan tâm loại nào để em gửi anh bảng giá ạ? Mời anh chị và anh/chị em ghé xem.";
        assert_eq!(
            unify_address(t, "chị"),
            "Dạ em chào chị Giang,\nChị Giang quan tâm loại nào để em gửi chị bảng giá ạ? Mời anh chị và anh/chị em ghé xem."
        );
        assert_eq!(unify_address("Chào chị Lan, chị cần gì ạ", "anh"), "Chào anh Lan, anh cần gì ạ");
        assert_eq!(unify_address("Khánh chào anh", "cô"), "Khánh chào anh");
        assert_eq!(unify_address("thanh toán nhanh", "chị"), "thanh toán nhanh");
        // tin thật gửi chị Elsa 02/12 (hồ sơ: nữ)
        let elsa = "Dạ em chào chị Elsa, 🌟 CƠ HỘI ĐẦU TƯ\n❓ Anh Elsa quan tâm loại sản phẩm nào (song lập, đơn lập, view sông) để em gửi mặt bằng ạ?";
        let fixed = unify_address(elsa, "chị");
        assert!(fixed.contains("❓ Chị Elsa quan tâm") && !fixed.contains("Anh"), "{fixed}");
        // hồ sơ ẩn giới tính: theo lời chào
        assert_eq!(unify_address_guess("Chào anh Minh,\nChị quan tâm căn nào ạ?"), "Chào anh Minh,\nAnh quan tâm căn nào ạ?");
        assert_eq!(unify_address_guess("Chào Minh ạ"), "Chào Minh ạ");
        // nói về vợ / chồng / người khác: giữ
        assert_eq!(
            unify_address("Dạ anh cứ bàn thêm với chị nhà, chị ấy thích căn nào thì anh báo em nha", "anh"),
            "Dạ anh cứ bàn thêm với chị nhà, chị ấy thích căn nào thì anh báo em nha"
        );
        assert_eq!(unify_address("Chị bàn với anh xã rồi chị báo em nha", "chị"), "Chị bàn với anh xã rồi chị báo em nha");
    }

    #[test]
    fn greeting_check() {
        assert_eq!(neutral_greeting("Chào anh Giang Pham,\nSOLA", "anh/chị"), "Chào anh/chị Giang Pham,\nSOLA");
        assert_eq!(neutral_greeting("Chị Mai ơi, em là Vân", "anh/chị"), "Anh/chị Mai ơi, em là Vân");
        assert_eq!(neutral_greeting("Chào anh/chị Sử,\nx", "anh/chị"), "Chào anh/chị Sử,\nx");
        assert_eq!(neutral_greeting("Chào anh Sử", "anh"), "Chào anh Sử");
    }

    #[test]
    fn template_check() {
        assert_eq!(given_name("Nguyễn Hồng Sử"), "Sử");
        assert_eq!(given_name("Thao Nguyen Nguyen"), "Thao");
        assert_eq!(given_name("TRINH NGUYEN"), "Trinh");
        assert_eq!(given_name("Trinh Nguyễn"), "Trinh");
        assert_eq!(given_name("Hồng Đào Nguyễn"), "Đào");
        assert_eq!(given_name("2HaYeOn"), "");
        assert_eq!(given_name("Anh Khang Garden"), "Khang");
        assert_eq!(given_name("Trieu Anh Ngoc"), "Ngoc");
        assert_eq!(given_name("Vũ Quốc Phòng"), "Phòng");
        assert_eq!(given_name("Anh"), "Anh");
        assert_eq!(given_name("Nguyễn Anh"), "Anh");
        assert_eq!(given_name("Minh Mai"), "Minh");
        assert_eq!(given_name("Xây dựng Phi Trưởng"), "");
        assert_eq!(given_name("Điện Máy Minh Đức"), "");
        assert_eq!(call_name("Anh Khang Garden", "Anh Khang"), "Khang");
        assert_eq!(call_name("2HaYeOn", "Hayeon"), "");
        assert_eq!(call_name("Hoa Viet", "Nguyễn Việt Hoà"), "Hoà");
        assert_eq!(call_name("nguyen dinh hien", "Hiến Hải"), "Hiến");
        assert_eq!(call_name("Tam Le Van", "Tám Lê Văn"), "Tám");
        assert_eq!(call_name("Phạm Ngọc Nguyên", "Nguyên Ngọc Phạm"), "Nguyên");
        assert_eq!(call_name("Van Tung Nguyendr", "Tungnguyendr"), "Tung");
        assert_eq!(call_name("HuỳnhĐức Lê", "Lê Huỳnh Đức"), "Đức");
        assert_eq!(call_name("Nguyễn Hoài Dương", "Nguyen Hoài Duong"), "Dương");
        assert_eq!(call_name("Nguyễn Quốc Tín", "Tin Nguyễn"), "Tín");
        assert_eq!(call_name("Hưng Quốc", "Hưng"), "Hưng");
        assert_eq!(call_name("Cường", "Cuong"), "Cường");
        assert_eq!(call_name("Chú Vũ", "Vũ Bùi Đăng"), "Vũ");
        assert!(!name_conflict("Chú Vũ", "Vũ Bùi Đăng"));
        assert_eq!(call_name("Hâu Công", "Chu Van Cong"), "Công");
        assert_eq!(call_name("Nguyễn Duc Luan", "Đức Luận"), "Luận");
        assert_eq!(call_name("Thu Hang Nguyen", "Thu Hằng"), "Hằng");
        assert_eq!(call_name("Le Duy Bac", "Lê Bắc"), "Bắc");
        assert_eq!(call_name("Trương Minh Hoàng", "Hoàng Tm"), "Hoàng");
        assert_eq!(call_name("Thaivuong Vuong", "Thái Vượng"), "Vượng");
        assert_eq!(given_name("Mr Giap"), "Giap");
        assert_eq!(given_name("Nguyễn Đức Hiền"), "Hiền");
        assert_eq!(given_name("Yến"), "Yến");
        assert_eq!(given_name("Võ Tuấn Kiệt"), "Kiệt");
        assert_eq!(
            fix_call_name("Dạ em chào chị Nguyễn, em nhắn chị vì… Chị Nguyễn có muốn không? Chị có", &["TRINH NGUYEN", "Trinh Nguyễn"], "Trinh"),
            "Dạ em chào chị Trinh, em nhắn chị vì… Chị Trinh có muốn không? Chị có"
        );
        assert_eq!(fix_call_name("chào chị TRINH, Nguyễn Kim", &["TRINH NGUYEN"], "Trinh"), "chào chị Trinh, Nguyễn Kim");
        assert_eq!(call_name("TRINH NGUYEN", "Trinh Nguyễn"), "Trinh");
        assert_eq!(call_name("Loi Quyen", "Út Quyền"), "Quyền");
        assert_eq!(call_name("Thao Nguyen", "Thảo Nguyễn"), "Thảo");
        assert_eq!(call_name("Trương Minh Hoàng", "Hoàng Tm"), "Hoàng");
        assert_eq!(call_name("Nguyen huu tai", "Huu Tai"), "Tai");
        assert_eq!(call_name("Yến", "Nguyễn Đức Hiền"), "");
        assert_eq!(call_name("Khách hàng", "Nguyễn Đức Hiền"), "Hiền");
        assert_eq!(call_name("Võ Tuấn Kiệt", "Sunrise"), "Kiệt");
        assert_eq!(given_name("Khách hàng"), "");
        let t = "Anh/Chị  TÌM BIỆT THỰ!\n✅ Vị trí:\n👉 3 mặt sông\nAnh/Chị <HOTEN Contact - 079";
        let m = personalize_template(t, "Nguyễn Hồng Sử", "anh/chị");
        assert!(m.starts_with("Dạ em chào anh/chị Sử ạ\nAnh/Chị TÌM BIỆT THỰ!"), "{m}");
        assert!(m.contains("👉 3 mặt sông") && m.contains("Anh/Chị Sử Contact - 079"), "{m}");
        let m2 = personalize_template(t, "Khách hàng", "anh/chị");
        assert!(m2.starts_with("Dạ em chào anh/chị ạ\n") && m2.contains("Anh/Chị Contact"), "{m2}");
    }

    #[test]
    fn wa_template() {
        let t = "🏙️ METRONAS THỦ THIÊM\r\n❗️1PN (46–63m²)\r\n\r\n---\r\nHi [name],\r\nSonKim Land has officially introduced…  \r\n";
        let m = wa_template_messages(t, "Nguyễn Văn An");
        assert_eq!(m.len(), 2, "{m:?}");
        assert_eq!(m[0], "🏙️ METRONAS THỦ THIÊM\n❗️1PN (46–63m²)");
        assert_eq!(m[1], "Hi An,\nSonKim Land has officially introduced…");
        // không rõ tên: bỏ chỗ đặt tên, không để lại "[name]"
        let m = wa_template_messages(t, "Khách hàng");
        assert!(m[1].starts_with("Hi,\n"), "{m:?}");
        let m = wa_template_messages("Chào anh {ten} ạ", "");
        assert_eq!(m, vec!["Chào anh ạ".to_string()]);
        // không có dòng --- -> một tin, giữ nguyên dòng trống bên trong
        assert_eq!(wa_template_messages("a\n\nb", "X").len(), 1);
        assert!(wa_template_messages("  \n---\n ", "X").is_empty());
    }

    #[test]
    fn wa_closing_varies() {
        // hai người liền nhau luôn khác câu chốt; đi hết vòng mới lặp lại
        for acc in ["acc1a24ad71c5b", "x"] {
            let seen: Vec<&str> = (0..WA_CLOSINGS.len() as u32).map(|n| wa_closing(acc, n, LANG_VI)).collect();
            assert_eq!(seen.iter().collect::<std::collections::HashSet<_>>().len(), WA_CLOSINGS.len());
            assert_eq!(wa_closing(acc, 0, LANG_VI), wa_closing(acc, WA_CLOSINGS.len() as u32, LANG_VI));
            // tiếng Anh: cùng vị trí trong danh sách tiếng Anh, không lẫn câu tiếng Việt
            let en: Vec<&str> = (0..WA_CLOSINGS_EN.len() as u32).map(|n| wa_closing(acc, n, LANG_EN)).collect();
            assert_eq!(en.iter().collect::<std::collections::HashSet<_>>().len(), WA_CLOSINGS_EN.len());
            assert!(en.iter().all(|x| x.is_ascii()), "{en:?}");
        }
        let tpl = "🏙️ METRONAS THỦ THIÊM\n❗️CK gói VIP 3%, lãi suất gói VIP 7%.\n";
        let m = wa_with_closing(wa_template_messages(tpl, "An"), "Anh/chị cần thêm thông tin gì ạ?");
        assert_eq!(m, vec!["🏙️ METRONAS THỦ THIÊM\n❗️CK gói VIP 3%, lãi suất gói VIP 7%.\n\nAnh/chị cần thêm thông tin gì ạ?".to_string()]);
        // nhiều tin: câu chốt vào tin cuối
        let m = wa_with_closing(wa_template_messages("a\n---\nb", ""), "C");
        assert_eq!(m, vec!["a".to_string(), "b\n\nC".to_string()]);
    }

    #[test]
    fn vietnamese_detect() {
        assert!(mostly_vietnamese("Dạ em chào anh Khoa, em gửi anh thông tin dự án Vinhomes Cần Giờ mới nhất ạ."));
        assert!(!mostly_vietnamese("Hi Khoa, I'd like to share the latest update on Vinhomes Cần Giờ — townhouses from 9 billion VND."));
        assert!(!mostly_vietnamese("Hi An"));
        let c = Campaign::default();
        assert!(!c.english() && c.language == LANG_VI);
        // cấu hình cũ (chưa có trường language) đọc ra tiếng Việt
        let old: Campaign = serde_json::from_str(r#"{"sender":"Vũ","daily_limit":20}"#).unwrap();
        assert_eq!(old.language, LANG_VI);
    }

    #[test]
    fn wa_delay_floor() {
        let old = Campaign { delay_min: 3, delay_max: 8, ..Campaign::default() }.wa_floor();
        assert_eq!((old.delay_min, old.delay_max), (WA_DELAY_MIN, WA_DELAY_MAX));
        let slow = Campaign { delay_min: 45, delay_max: 60, ..Campaign::default() }.wa_floor();
        assert_eq!((slow.delay_min, slow.delay_max), (45, 60));
        let d = Campaign::wa_default();
        assert_eq!((d.delay_min, d.delay_max, d.daily_limit, d.message_style.as_str()), (30, 40, 20, STYLE_TEMPLATE));
        assert!(d.english(), "khách WhatsApp mặc định nhắn tiếng Anh");
        // bài mẫu tiếng Anh (tiêu đề có tên dự án tiếng Việt) -> câu chốt tiếng Anh; bài mẫu tiếng Việt -> giữ tiếng Việt
        let en_tpl = Campaign { goal: "🏙️ METRONAS THỦ THIÊM\n❗️1PN (46–63m²)\n---\nHi [name],\nSonKim Land has officially introduced METRONAS today.".into(), ..Campaign::wa_default() };
        assert!(!template_vietnamese(&en_tpl));
        assert_eq!(en_tpl.clone().for_send().message_style, STYLE_TEMPLATE);
        let vi_tpl = Campaign { goal: "Dạ em chào anh [name], em gửi anh thông tin căn hộ Metronas Thủ Thiêm mới nhất ạ.".into(), ..Campaign::wa_default() };
        assert!(template_vietnamese(&vi_tpl));
        // đã chọn tiếng Anh: bài mẫu tiếng Việt để AI viết lại bằng tiếng Anh; chọn tiếng Việt thì gửi nguyên
        assert_eq!(vi_tpl.clone().for_send().message_style, STYLE_CONSULT);
        assert_eq!(Campaign { language: LANG_VI.into(), ..vi_tpl }.for_send().message_style, STYLE_TEMPLATE);
        // rút ngắn: bỏ dòng giữa, giữ lời chào + câu hỏi
        let long = format!("Hi An,\n\nI'm Vu.\n\n• {}\n• {}\n• {}\n\nMay I send the plans?", "a".repeat(80), "b".repeat(80), "c".repeat(80));
        let s = shorten(&long, 220);
        assert!(s.chars().count() <= 220 && s.starts_with("Hi An,\n\nI'm Vu.") && s.ends_with("May I send the plans?"), "{s}");
        assert!(s.contains("aaa") && !s.contains("ccc"), "{s}");
        assert_eq!(shorten("Hi An,\n\nOk?", 220), "Hi An,\n\nOk?");
    }

    #[test]
    fn tidy_chat_check() {
        let raw = "CHÀO ANH/CHỊ – CẬP NHẬT CƠ HỘI ĐẦU TƯ\n\n• Nhà phố từ 9 tỷ.\n• Song lập từ 18,5 tỷ.\n\n1. Anh/chị quan tâm loại nào ạ?";
        let t = tidy_chat(raw);
        assert!(!t.contains('•'), "{t}");
        assert!(!t.contains("1."), "{t}");
        assert!(t.starts_with("Chào anh/chị"), "{t}");
        assert_eq!(chat_parts(&t).len(), 3, "{t}");
        // chỉ xuống 1 dòng giữa các tin
        assert_eq!(chat_parts(&tidy_chat("Dạ chào anh\nEm là Duy\nAnh cần gì ạ?")).len(), 3);
    }

    /// Chiến dịch đã lưu của một tài khoản, viết ở kiểu "nhắn tự nhiên":
    /// `MLC_ACC=acc… MLC_N=3 cargo test live_write_chat -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_write_chat() {
        let cfg = crate::ai::AiConfig::load().connection;
        let acc = std::env::var("MLC_ACC").expect("MLC_ACC");
        let mut c = Outreach::load().campaigns.get(&acc).cloned().expect("chiến dịch");
        c.message_style = std::env::var("MLC_STYLE").unwrap_or_else(|_| STYLE_CHAT.into());
        let n: u32 = std::env::var("MLC_N").ok().and_then(|x| x.parse().ok()).unwrap_or(2);
        let mut recent: Vec<String> = vec![];
        for (i, who) in ["Nguyễn Hồng Sử", "Trần Minh Khoa", "Lê Thị Mai", "Phạm Quốc Huy"].iter().enumerate().take(n as usize) {
            let note = std::env::var("MLC_NOTE").unwrap_or_default();
            let d = write_varied(&cfg, &c, who, &note, i as u32, &recent).unwrap();
            println!("===== {who} (góc {i}, {} ảnh)\nKẾT BẠN: {}", c.images.len(), d.friend_request);
            for (k, m) in chat_parts(&d.first_message).iter().enumerate() {
                println!("  [tin {}] {m}", k + 1);
            }
            recent.push(d.first_message.clone());
        }
    }

    /// Gọi Ollama thật: `cargo test live_write -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_write() {
        let conn = Connection {
            model: std::env::var("MLC_MODEL").unwrap_or_else(|_| "gpt-oss:120b-fast".into()),
            think: std::env::var("MLC_THINK").unwrap_or_default(),
            timeout_secs: 180,
            ..Default::default()
        };
        let c = Campaign {
            sender: "Vũ - chuyên viên tư vấn Mayhomes".into(),
            goal: "Giới thiệu dự án căn hộ Vinhomes Grand Park (TP Thủ Đức), mời khách tham quan nhà mẫu cuối tuần. \
                   Chưa công bố giá chính thức."
                .into(),
            project_id: std::env::var("MLC_PROJECT").unwrap_or_default(),
            language: std::env::var("MLC_LANG").unwrap_or_else(|_| LANG_VI.into()),
            wa: std::env::var("MLC_WA").is_ok(),
            ..Default::default()
        };
        let c = if c.project_id.is_empty() {
            c
        } else {
            Campaign {
                goal: std::env::var("MLC_GOAL").unwrap_or_default(),
                message_style: std::env::var("MLC_STYLE").unwrap_or_else(|_| STYLE_FULL.into()),
                ..c
            }
        };
        let note = std::env::var("MLC_NOTE").unwrap_or_else(|_| "Khách đăng ký tại sự kiện 30/11".into());
        let d = write_for(&conn, &c.for_send(), "Trần Minh Khoa", &note).unwrap();
        println!("FRIEND_REQUEST ({}): {}", d.friend_request.chars().count(), d.friend_request);
        println!("FIRST_MESSAGE ({}):\n{}", d.first_message.chars().count(), d.first_message);
        assert!(d.friend_request.chars().count() <= FRIEND_REQUEST_MAX);
        assert!(!d.first_message.is_empty());
    }
}

/// Gạch nối / gạch ngang đặc biệt của model -> "-" hoặc "–" thường; bỏ ký tự vô hình.
fn dashes(s: &str) -> String {
    s.replace(['\u{2010}', '\u{2011}', '\u{2012}'], "-").replace(['\u{200B}', '\u{00AD}', '\u{FEFF}'], "").replace('\u{202F}', " ")
}

/// Làm sạch câu nhắn nhiều dòng: bỏ markdown, giữ xuống dòng và gạch đầu dòng "•", gộp dòng trống thừa.
fn tidy_multiline(s: &str) -> String {
    let t = dashes(&s.replace("\\n", "\n")).replace("**", "").replace("__", "").replace('\r', "");
    let mut out: Vec<String> = vec![];
    for l in t.split('\n') {
        let l = l.trim();
        let l = l.trim_start_matches('#').trim();
        let l = match l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
            Some(r) => format!("• {}", r.trim()),
            None => l.split_whitespace().collect::<Vec<_>>().join(" "),
        };
        if l.is_empty() && out.last().map(|x| x.is_empty()).unwrap_or(true) {
            continue;
        }
        // dòng trống trước mỗi mục "1." "2." … cho dễ đọc
        let numbered = l.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)
            && l.chars().skip_while(|c| c.is_ascii_digit()).next() == Some('.');
        if numbered && out.last().map(|x| !x.is_empty()).unwrap_or(false) {
            out.push(String::new());
        }
        out.push(l);
    }
    while out.last().map(|x| x.is_empty()).unwrap_or(false) {
        out.pop();
    }
    out.join("\n")
}

/// Các tin của kiểu "nhắn tự nhiên" (mỗi đoạn cách nhau bằng dòng trống = một tin Zalo).
pub fn chat_parts(text: &str) -> Vec<String> {
    text.split("\n\n").map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
}

/// Làm sạch kiểu "nhắn tự nhiên": bỏ gạch đầu dòng / đánh số / markdown / chữ HOA cả câu,
/// mỗi tin một đoạn (gộp các dòng trong đoạn), tối đa 5 tin.
fn tidy_chat(s: &str) -> String {
    let t = dashes(&s.replace("\\n", "\n")).replace("**", "").replace("__", "").replace('\r', "");
    // model đôi khi chỉ xuống 1 dòng giữa các tin: khi không có dòng trống nào thì coi mỗi dòng là một tin
    let paras: Vec<String> = if t.contains("\n\n") {
        t.split("\n\n").map(|p| p.to_string()).collect()
    } else {
        t.split('\n').map(|p| p.to_string()).collect()
    };
    let clean_line = |l: &str| -> String {
        let mut l = l.trim().trim_start_matches('#').trim().to_string();
        loop {
            let before = l.clone();
            for b in ["•", "- ", "* ", "+ ", "–", "—", "·"] {
                if let Some(r) = l.strip_prefix(b) {
                    l = r.trim().to_string();
                }
            }
            // "1." "2)" ở đầu dòng
            let digits: String = l.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() && digits.len() <= 2 {
                let rest = &l[digits.len()..];
                if let Some(r) = rest.strip_prefix('.').or_else(|| rest.strip_prefix(')')) {
                    l = r.trim().to_string();
                }
            }
            if l == before {
                break;
            }
        }
        l
    };
    let mut out: Vec<String> = vec![];
    for p in paras {
        let joined = p.split('\n').map(clean_line).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
        let joined = joined.split_whitespace().collect::<Vec<_>>().join(" ");
        if joined.is_empty() {
            continue;
        }
        // cả đoạn VIẾT HOA -> viết thường, hoa chữ đầu
        let letters: Vec<char> = joined.chars().filter(|c| c.is_alphabetic()).collect();
        let joined = if letters.len() >= 12 && letters.iter().all(|c| !c.is_lowercase()) {
            let low = joined.to_lowercase();
            let mut cs = low.chars();
            cs.next().map(|f| f.to_uppercase().collect::<String>() + cs.as_str()).unwrap_or_default()
        } else {
            joined
        };
        out.push(joined);
    }
    if out.len() > 5 {
        let tail = out.split_off(4).join(" ");
        out.push(tail);
    }
    out.join("\n\n")
}

/// Bỏ những câu / gạch đầu dòng chứa con số bịa (không có trong nguồn), giữ phần còn lại.
fn drop_lines_with(text: &str, bad: &[String]) -> String {
    let has_bad = |part: &str| crate::bot::invented_numbers(&part.to_lowercase(), "").iter().any(|n| bad.contains(n));
    let mut out: Vec<String> = vec![];
    for line in text.split('\n') {
        if !has_bad(line) {
            out.push(line.to_string());
            continue;
        }
        // tách câu theo ". " / "; " rồi bỏ câu có số bịa
        let (bullet, body) = match line.strip_prefix("• ") {
            Some(b) => ("• ", b),
            None => ("", line),
        };
        let mut kept: Vec<&str> = vec![bullet];
        let mut rest = body;
        while !rest.is_empty() {
            let cut = rest.find(". ").or_else(|| rest.find("; ")).map(|i| i + 2).unwrap_or(rest.len());
            let (sent, r) = rest.split_at(cut);
            if !has_bad(sent) {
                kept.push(sent);
            }
            rest = r;
        }
        let l = kept.concat().trim().to_string();
        if !l.is_empty() && l != "•" {
            out.push(l);
        }
    }
    out.join("\n")
}

/// Thêm vào cuối lời dặn AI khi chiến dịch chọn "AI nhắn bằng: English".
const EN_RULE: &str = "\n\nNGÔN NGỮ (ưu tiên hơn MỌI quy định khác ở trên): người nhận là khách dùng TIẾNG ANH. Viết friend_request và \
first_message HOÀN TOÀN bằng tiếng Anh tự nhiên, lịch sự, như chuyên viên tư vấn bất động sản chuyên nghiệp nhắn WhatsApp. \
Mục tiêu, dữ liệu dự án và bài mẫu ở trên viết tiếng Việt chỉ là NGUỒN để hiểu: diễn đạt lại bằng tiếng Anh, không để sót câu tiếng Việt nào.\n\
- Xưng \"I\", gọi người nhận là \"you\"; KHÔNG dùng dạ / ạ / nha / anh / chị / em / quý khách. Lời chào: \"Hi <tên gọi>,\" hoặc \
\"Dear <tên gọi>,\" (không rõ tên thì \"Hello,\").\n\
- Tên dự án, phân khu, địa danh, chủ đầu tư: giữ nguyên như trong dữ liệu.\n\
- Con số giữ ĐÚNG như dữ liệu, chỉ đổi đơn vị sang tiếng Anh: \"tỷ\" = \"billion VND\", \"triệu\" = \"million VND\", \"m2\" = \"m²\", \
\"phút\" = \"minutes\", \"năm\" = \"years\", \"tầng\" = \"floors\", \"phòng ngủ\" = \"bedrooms\"; số thập phân dùng dấu chấm \
(\"5,9 tỷ\" = \"5.9 billion VND\"). KHÔNG quy đổi sang USD hay tiền khác.\n\
- Giữ ĐỦ các phần như yêu cầu ở trên — tiếng Anh dài hơn nên viết gọn từng ý, KHÔNG bỏ phần kết: tin luôn kết thúc bằng \
một lời mời cụ thể + MỘT câu hỏi mở để khách trả lời (ví dụ \"Are you looking to live there or to invest?\"). Kiểu nhắn nhiều \
tin ngắn: đủ số tin như yêu cầu (lời chào, một điểm đáng chú ý của dự án, tin cuối là câu hỏi).\n\
- Các yêu cầu khác (bố cục, góc tiếp cận, không bịa số, không hứa lợi nhuận) giữ nguyên.";

/// Góc tiếp cận xoay vòng theo từng người — để mỗi khách nhận một tin khác hẳn nhau (không phải chỉ thay tên).
const ANGLES: [&str; 5] = [
    "ĐẦU TƯ — tiềm năng tăng giá nhờ hạ tầng, quy mô, thanh khoản; mở đầu bằng cơ hội đầu tư",
    "AN CƯ & NGHỈ DƯỠNG CHO GIA ĐÌNH — không gian sống, tiện ích, môi trường biển/cây xanh; mở đầu bằng chất lượng sống",
    "DÒNG TIỀN — khai thác cho thuê, kinh doanh lưu trú/du lịch (chỉ nêu điều dữ liệu có); mở đầu bằng khả năng khai thác",
    "TÀI CHÍNH NHẸ VỐN — chính sách thanh toán, vay ngân hàng, chiết khấu; mở đầu bằng bài toán tài chính",
    "THỜI ĐIỂM — tiến độ hạ tầng/công trường, mốc mở bán, giá theo đợt (chỉ khi dữ liệu có); mở đầu bằng mốc thời gian đáng chú ý",
];

/// Mức giống nhau của hai tin (cụm 3 từ trùng / tổng cụm), 0..1.
pub fn similarity(a: &str, b: &str) -> f32 {
    let grams = |s: &str| -> std::collections::HashSet<String> {
        let w: Vec<String> = s.to_lowercase().split_whitespace().map(|x| x.trim_matches(|c: char| !c.is_alphanumeric()).to_string()).filter(|x| !x.is_empty()).collect();
        w.windows(3).map(|x| x.join(" ")).collect()
    };
    let (x, y) = (grams(a), grams(b));
    if x.is_empty() || y.is_empty() {
        return 0.0;
    }
    x.intersection(&y).count() as f32 / x.union(&y).count() as f32
}

/// Tin còn dài quá `max` ký tự: bỏ bớt dòng ở giữa (từ dưới lên), luôn giữ lời chào đầu tin và câu hỏi cuối tin.
fn shorten(text: &str, max: usize) -> String {
    let mut l: Vec<&str> = text.split('\n').collect();
    let len = |l: &[&str]| l.iter().map(|x| x.chars().count() + 1).sum::<usize>().saturating_sub(1);
    while len(&l) > max {
        let filled: Vec<usize> = (0..l.len()).filter(|&i| !l[i].trim().is_empty()).collect();
        // dòng đầu có thể chỉ là "Hi An,": giữ cả câu giới thiệu ngay sau đó
        let head = if filled.first().map_or(false, |&i| l[i].chars().count() < 40) { 2 } else { 1 };
        if filled.len() <= head + 1 {
            break;
        }
        l.remove(filled[filled.len() - 2]);
    }
    let mut out: Vec<&str> = vec![];
    for x in l {
        if !(x.trim().is_empty() && out.last().map_or(true, |y| y.trim().is_empty())) {
            out.push(x);
        }
    }
    out.join("\n").trim().to_string()
}

/// Nhờ Ollama viết lời mời kết bạn + câu nhắn đầu tiên cho một người (bản xem thử: góc tiếp cận đầu tiên).
pub fn write_for(conn: &Connection, c: &Campaign, name: &str, note: &str) -> Result<Draft, String> {
    write_varied(conn, c, name, note, 0, &[])
}

/// Như `write_for` nhưng mỗi người một góc tiếp cận (`variant` xoay vòng) và tránh giống các tin `recent` vừa gửi.
pub fn write_varied(conn: &Connection, c: &Campaign, name: &str, note: &str, variant: u32, recent: &[String]) -> Result<Draft, String> {
    let chat = c.message_style == STYLE_CHAT;
    let mau = if c.message_style == STYLE_CONSULT { sale_templates() } else { vec![] };
    // kiểu chào mời chuyên nghiệp: 10 bài mẫu là TÀI LIỆU HỌC giọng văn / cách tư vấn (mỗi người 2 bài ví dụ, xoay vòng),
    // nội dung lấy từ thông tin người gửi dán vào + dữ liệu dự án, viết riêng cho từng khách
    let consult: Option<Vec<(String, String)>> = (!mau.is_empty()).then(|| {
        let k = variant as usize;
        vec![mau[k % mau.len()].clone(), mau[(k + 3) % mau.len()].clone()]
    });
    let full = !chat && consult.is_none() && c.message_style != STYLE_SHORT && c.message_style != STYLE_TEMPLATE;
    if c.message_style == STYLE_TEMPLATE && c.goal.trim().is_empty() {
        return Err("Kiểu \"gửi nguyên bài mẫu\": hãy dán bài mẫu vào ô \"Mục tiêu & lời giới thiệu thêm\".".into());
    }
    let wa_short = c.wa && consult.is_some();
    let long = full || chat || consult.is_some();
    let brief = project_brief(conn, &c.project_id, &format!("{} {note}", c.goal), long);
    let avoid = if recent.is_empty() {
        String::new()
    } else {
        format!(
            "\n- Các tin đã gửi cho người KHÁC gần đây mở đầu như sau — tin này phải có lời chào, ý mở đầu, cách diễn đạt KHÁC hẳn, \
             không chép lại câu nào:\n{}",
            recent
                .iter()
                .rev()
                .take(3)
                .map(|m| format!("  « {} »", m.lines().filter(|l| !l.trim().is_empty()).take(2).collect::<Vec<_>>().join(" / ")))
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    let en = c.english();
    let style_s0 = if c.address_style.trim().is_empty() { "em - anh/chị" } else { c.address_style.trim() };
    let you0 = if en { "you".to_string() } else { style_s0.split_once(" - ").map(|(_, b)| b.trim()).unwrap_or("anh/chị").to_string() };
    // tiếng Anh dài hơn tiếng Việt khoảng 30% cho cùng nội dung: nới giới hạn để không mất phần kết (lời mời + câu hỏi)
    let consult_max = if en { CONSULT_MAX * 13 / 10 } else { CONSULT_MAX };
    let wa_max = if en { WA_FIRST_MAX_EN } else { WA_FIRST_MAX_VI };
    let chat_max = if en { FIRST_MAX_CHAT * 13 / 10 } else { FIRST_MAX_CHAT };
    // lời chào mở đầu tin (tiếng Anh: "Hi <tên>,")
    let greet = if en {
        "\"Hi <tên gọi>,\" (hoặc \"Dear <tên gọi>,\")".to_string()
    } else {
        format!("\"Dạ em chào {you0} <tên gọi>,\"")
    };
    let n_img = c.images.iter().filter(|p| std::path::Path::new(p).is_file()).count();
    let project = match &brief {
        Some((pname, ctx)) if !ctx.trim().is_empty() => {
            format!("\nDỰ ÁN ĐANG TƯ VẤN: {pname}\nDữ liệu dự án (trích Database dự án — nguồn dữ kiện được phép dùng):\n{ctx}\n")
        }
        Some((pname, _)) => format!("\nDự án đang tư vấn: {pname} (chưa có dữ liệu chi tiết — chỉ nhắc tên dự án).\n"),
        None => String::new(),
    };
    let goal = if !c.goal.trim().is_empty() {
        c.goal.trim().to_string()
    } else if brief.is_some() {
        "(không ghi thêm — giới thiệu dự án theo dữ liệu bên dưới)".into()
    } else {
        "(chưa có — chỉ chào hỏi làm quen, không giới thiệu sản phẩm cụ thể)".into()
    };
    let template = c.message_style == STYLE_TEMPLATE;
    let icons = line_icons(&c.goal);
    let layout = if icons.is_empty() {
        "Đánh số mục \"1.\", \"2.\", \"3.\"; gạch đầu dòng bằng \"•\"; mỗi ý một dòng; để 1 dòng trống giữa các mục cho dễ đọc.".to_string()
    } else {
        format!(
            "TRÌNH BÀY GIỐNG BÀI MẪU của người gửi: dùng các biểu tượng {all} ở đầu dòng như bài mẫu — tiêu đề mỗi mục bắt đầu bằng {h}, \
             mỗi ý bắt đầu bằng {b}{q}; KHÔNG đánh số \"1.\", KHÔNG dùng \"•\"; mỗi ý một dòng; 1 dòng trống giữa các mục.",
            all = icons.join(" "),
            h = icons[0],
            b = icons.get(1).unwrap_or(&icons[0]),
            q = icons.get(2).map(|q| format!(", câu hỏi / điểm nhấn cuối bài có thể mở đầu bằng {q}")).unwrap_or_default(),
        )
    };
    let emoji_rule = if icons.is_empty() {
        "không spam biểu tượng cảm xúc".to_string()
    } else {
        format!("biểu tượng chỉ dùng các icon của bài mẫu ({})", icons.join(" "))
    };
    let first_rule = if template {
        "- first_message: trả về chuỗi rỗng \"\" (tin chính đã có sẵn, hệ thống tự gửi).".to_string()
    } else if wa_short {
        format!(
            "- first_message: tin WhatsApp ĐẦU TIÊN gửi cho người chưa quen, NGẮN GỌN: khoảng {min}–{target} ký tự, TUYỆT ĐỐI không quá {wa_max} \
             ký tự. Đúng 3 phần, cách nhau MỘT dòng trống:\n\
             \x20 1. {greet} + 1 câu ngắn: tên người gửi và đang tư vấn dự án nào.\n\
             \x20 2. 2–3 dòng, mỗi dòng bắt đầu bằng \"• \" và dài tối đa 90 ký tự: chỉ những thông tin ĐẮT GIÁ NHẤT hợp với góc tiếp cận \
             (vị trí, giá, chính sách…).\n\
             \x20 3. MỘT câu hỏi ngắn, dễ trả lời.\n\
             - KHÔNG thêm đoạn phân tích, không liệt kê cả bảng giá, không tiêu đề, không viết HOA cả dòng. Nội dung \"Mục tiêu\" ở trên dù \
             dài cũng chỉ chọn vài ý chính. Chi tiết để dành khi khách trả lời.\n\
             - KHÔNG bịa quan hệ hay nhu cầu của người nhận. Pháp lý, lợi nhuận: chỉ ghi đúng như dữ liệu.\n\
             - {img}\n\
             - Dữ liệu có nhiều mốc giá/chính sách: dùng mốc MỚI NHẤT, giữ ý \"dự kiến\" nếu dữ liệu ghi dự kiến.\n\
             - GÓC TIẾP CẬN cho người này: {angle}.{avoid}",
            min = wa_max / 2,
            target = wa_max - 150,
            angle = ANGLES[variant as usize % ANGLES.len()],
            img = if n_img > 0 { format!("Có {n_img} ảnh tự gửi ngay sau tin này.") } else { "Không có ảnh gửi kèm: KHÔNG nói như đã gửi hình.".to_string() },
        )
    } else if let Some(examples) = &consult {
        let bullets = if icons.is_empty() {
            "\"• \"".to_string()
        } else {
            format!("biểu tượng đầu dòng người gửi hay dùng ({}) hoặc \"• \"", icons.join(" "))
        };
        let ex = examples
            .iter()
            .enumerate()
            .map(|(i, (ten, body))| format!("VÍ DỤ {} — «{ten}»:\n<<<\n{body}\n>>>", i + 1))
            .collect::<Vec<_>>()
            .join("\n\n");
        format!(
            "- first_message: tin chào mời CÁ NHÂN HÓA, chuyên nghiệp, giọng một chuyên viên tư vấn tận tâm (khoảng 600–{max} ký tự), nhiều dòng.\n\
             NỘI DUNG lấy từ \"Mục tiêu & thông tin thêm\" người gửi dán ở trên (ƯU TIÊN — đó là trọng tâm đợt này: phân khu, chính sách, \
             ưu đãi đang chạy) và dữ liệu dự án. CÁCH VIẾT học từ các bài chào bán mẫu của sale giỏi (ví dụ ở cuối) — học tinh thần, \
             cách dẫn dắt, câu chữ tư vấn; KHÔNG chép nguyên bài, KHÔNG giữ khuôn hay các ô [..] của bài mẫu.\n\
             Những điều bài mẫu làm tốt, tin này phải có:\n\
             \x20 1. Mở đầu riêng cho người nhận: {greet} + MỘT câu lý do em nhắn {you0} theo góc tiếp cận \
             (viết theo góc tiếp cận, mỗi người một kiểu, KHÔNG dùng câu sáo \"em có thông tin mới\") — KHÔNG mở bằng tiêu đề quảng cáo / chữ HOA. Tên gọi = CHỮ CUỐI \
             của tên người Việt (\"Nguyễn Hồng Sử\" → \"Sử\"); tên chung chung (\"Khách hàng\") thì bỏ tên. \
             Tin này gửi SAU lời mời kết bạn (đã giới thiệu em là ai): KHÔNG lặp lại \"em là … xin phép kết bạn\". \
             KHÔNG bịa quan hệ hay nhu cầu của người nhận (\"em được chỉ định\", \"theo nhu cầu {you0} đã chia sẻ\") — trừ khi ghi chú \
             về người nhận nói rõ.\n\
             \x20 2. Chọn lọc: 3–6 thông tin ĐẮT GIÁ NHẤT hợp với góc tiếp cận, mỗi ý một dòng bắt đầu bằng {bullets}. \
             Không liệt kê cả bảng giá / mọi loại sản phẩm.\n\
             \x20 3. Nói GIÁ TRỊ với người nhận chứ không chỉ thông số: điều em ấn tượng nhất và vì sao nó có ý nghĩa (sống, gia đình, \
             đầu tư, dòng tiền, tài chính).\n\
             \x20 4. Minh bạch, không ép: không hứa tăng giá; có điểm cần cân nhắc / cần kiểm tra (theo dữ liệu) thì nói thẳng và \
             đề nghị em kiểm tra giúp (pháp lý, tiến độ, chi phí theo từng căn).\n\
             \x20 5. Đồng hành: đề nghị một việc cụ thể em làm giúp (bảng tính dòng tiền, so sánh căn, mặt bằng, lịch xem thực tế).\n\
             \x20 6. Kết bằng MỘT câu hỏi mở nhẹ nhàng về nhu cầu / tài chính để {you0} dễ trả lời.\n\
             - Bố cục: đoạn mở đầu → các dòng thông tin → 1–2 đoạn tư vấn ngắn → lời mời + câu hỏi; MỘT dòng trống giữa các phần. \
             Không đánh số mục, không tiêu đề, không viết HOA cả dòng, tối đa 1 biểu tượng cảm xúc ngoài biểu tượng đầu dòng.\n\
             - Bài mẫu gọi khách là \"anh\" / \"anh chị\": khi viết dùng \"{you0}\". Viết hoa đúng chính tả: đầu câu, tên riêng, tên dự án.\n\
             - Pháp lý, sổ hồng, lợi nhuận, cho thuê: CHỈ ghi đúng như dữ liệu. KHÔNG tự khẳng định \"pháp lý rõ ràng\", \
             \"pháp lý đã được chuẩn bị\", \"sẵn sàng giao dịch\", \"tăng giá mạnh\", \"lợi nhuận cao\".\n\
             - {img}\n\
             - Dữ liệu có nhiều mốc giá/chính sách: dùng mốc MỚI NHẤT, giữ chữ \"dự kiến\" nếu dữ liệu ghi dự kiến; chỉ nêu tính cấp bách khi dữ liệu có ghi.\n\
             - GÓC TIẾP CẬN cho người này: {angle}.{avoid}\n\n\
             CÁC BÀI CHÀO BÁN MẪU ĐỂ HỌC CÁCH VIẾT (không phải dữ kiện dự án):\n{ex}",
            max = consult_max,
            angle = ANGLES[variant as usize % ANGLES.len()],
            img = if n_img > 0 {
                format!("Có {n_img} ảnh hệ thống tự gửi ngay sau tin này: lời mời có thể nói \"em gửi {you0} vài hình ảnh thực tế…\".")
            } else {
                format!("Không có ảnh gửi kèm: hỏi {you0} có muốn em gửi hình ảnh, mặt bằng không — KHÔNG nói như đã gửi hình.")
            },
        )
    } else if chat {
        format!(
            "- first_message: nhắn như NGƯỜI THẬT đang chat Zalo, KHÔNG phải tin quảng cáo: TỔNG CỘNG 3–4 tin ngắn (kể cả tin báo gửi ảnh), các tin cách nhau bằng \
             MỘT DÒNG TRỐNG (\\n\\n) — mỗi đoạn sẽ được gửi thành một tin riêng. Mỗi tin 1–2 câu (tối đa khoảng 160 ký tự), \
             tổng tối đa {max} ký tự.\n\
             \x20 • Tin 1: {greet} + em là ai — ngắn, tự nhiên. Tên gọi = CHỮ CUỐI của tên người Việt \
             (\"Nguyễn Hồng Sử\" → \"Sử\"); tên không dấu kiểu nước ngoài / tên chung chung (\"Khách hàng\") thì bỏ tên, chỉ gọi {you}.\n\
             \x20 • Tin 2: MỘT điểm đáng chú ý NHẤT theo góc tiếp cận bên dưới, kể như nói chuyện, tối đa 1–2 con số \
             (ví dụ \"nhà phố bên em đang từ 9 tỷ\" hoặc một mốc hạ tầng). KHÔNG liệt kê bảng giá, không kể nhiều loại sản phẩm.\n\
             {img}\
             \x20 • Tin cuối: MỘT câu hỏi nhẹ nhàng để {you} trả lời (để ở hay đầu tư, tầm tài chính, muốn xem thêm gì).\n\
             - TUYỆT ĐỐI KHÔNG: gạch đầu dòng (•, -, *), đánh số 1. 2. 3., tiêu đề, chữ VIẾT HOA cả câu, dấu hai chấm mở danh sách, \
             văn phong thông cáo / quảng cáo.\n\
             - Giọng nói chuyện thân thiện, lễ phép (\"dạ\", \"ạ\", \"nha\" vừa phải); tối đa 1 biểu tượng cảm xúc cho cả đoạn.\n\
             - Phần \"Mục tiêu\" ở trên chỉ là NGUỒN DỮ KIỆN: lấy ý, KHÔNG chép câu chữ, bố cục hay tiêu đề của nó.\n\
             - Dữ liệu có nhiều mốc giá/chính sách: dùng mốc MỚI NHẤT; chỉ nêu tính cấp bách khi dữ liệu / mục tiêu có ghi.\n\
             - GÓC TIẾP CẬN cho người này: {angle}.{avoid}",
            max = chat_max,
            you = you0,
            angle = ANGLES[variant as usize % ANGLES.len()],
            img = if n_img > 0 {
                format!(
                    "\x20 • Tin kế cuối: 1 câu ngắn báo em gửi {you0} vài hình (ví dụ \"Em gửi {you0} mấy hình phối cảnh dự án nha\") — \
                     hệ thống tự gửi {n_img} ảnh ngay sau tin này, trước tin cuối.\n"
                )
            } else {
                String::new()
            },
        )
    } else if full {
        format!(
            "- first_message: TIN CHÀO MỜI ĐẦY ĐỦ gửi ngay sau khi kết bạn (900–{max} ký tự), nhiều dòng, như mẫu tin của sale bất động sản chuyên nghiệp:\n\
             \x20 • Dòng 1: lời chào có tên người nhận + tiêu đề cơ hội (tên dự án, quy mô/điểm nổi bật nhất). Có thể viết HOA dòng tiêu đề này.\n\
             \x20 • Mục 1 – Vị trí & hạ tầng: 2–3 gạch đầu dòng (tuyến giao thông, thời gian di chuyển, tiến độ công trường/bàn giao).\n\
             \x20 • Mục 2 – Giỏ hàng & giá: mỗi loại sản phẩm 1 dòng \"Loại (diện tích): từ X tỷ\" — chỉ các loại có trong dữ liệu. \
             Loại nào dữ liệu KHÔNG có giá riêng thì chỉ ghi loại + diện tích, TUYỆT ĐỐI không ghi chỗ trống kiểu \"từ … tỷ\" / \"X tỷ\" / \"...\". \
             Dữ liệu chỉ có MỘT mức giá chung (ví dụ \"giá dự kiến từ 59 tỷ/căn\") thì thêm một dòng riêng nêu đúng mức giá đó \
             (giữ chữ \"dự kiến\") ngay dưới danh sách loại sản phẩm — mục này luôn phải có ít nhất một con số giá nếu dữ liệu có giá.\n\
             \x20 • Mục 3 – Chính sách tài chính: chiết khấu KÈM ĐÚNG điều kiện hưởng (ví dụ \"chiết khấu X% khi thanh toán sớm 100% trong N ngày\"), ngân hàng cho vay tối đa bao nhiêu %, lãi suất/ân hạn, vốn tự có — chỉ của đợt chính sách hiện hành; bỏ qua đoạn dữ liệu ghi là chính sách đợt trước / cần xác nhận.\n\
             \x20 • Kết: lời mời cụ thể — xin phép gửi mặt bằng phân khu, bảng giá/bảng tính dòng tiền, ảnh thực tế — và 1 câu hỏi để khách trả lời (quan tâm loại nào / tầm tài chính).\n\
             \x20 Mỗi gạch đầu dòng tối đa khoảng 160 ký tự, chỉ ý chính (ví dụ \"lãi suất cố định từ X%/năm\" thay vì liệt kê cả bảng).\n\
             \x20 {layout}\n\
             - Nếu mục tiêu chiến dịch nêu phân khu/sản phẩm cụ thể (ví dụ tên phân khu) thì tập trung vào đó và nhắc ĐỦ từng phân khu được nêu.\n\
             - Dữ liệu có nhiều mốc giá/chính sách: dùng mốc MỚI NHẤT (tháng gần nhất), giữ chữ \"dự kiến\" nếu dữ liệu ghi dự kiến.\n\
             - Chỉ nêu tính cấp bách (tăng giá, hạn chót, số lượng có hạn) khi dữ liệu hoặc mục tiêu có ghi; không tự bịa.\n\
             - GÓC TIẾP CẬN cho người này: {angle}. Sắp xếp thứ tự mục, chọn ý và viết dòng tiêu đề theo góc này.{avoid}",
            max = FIRST_MAX_FULL,
            angle = ANGLES[variant as usize % ANGLES.len()],
        )
    } else {
        format!("- first_message: câu nhắn đầu tiên sau khi kết bạn, tối đa {FIRST_MAX_SHORT} ký tự, có đúng 1 câu hỏi mở nhẹ nhàng.")
    };
    let style_s = if c.address_style.trim().is_empty() { "em - anh/chị" } else { c.address_style.trim() };
    let (me, you) = if en { ("I", "you") } else { style_s.split_once(" - ").map(|(a, b)| (a.trim(), b.trim())).unwrap_or(("em", "anh/chị")) };
    // chưa biết giới tính lúc viết: viết nguyên "anh/chị", mở hội thoại đọc hồ sơ Zalo rồi mới đổi thành anh / chị
    let you_rule = if you.contains('/') {
        format!("— viết NGUYÊN chữ \"{you}\" mỗi khi gọi người nhận, KHÔNG tự đoán anh hay chị theo tên (hệ thống tự đổi theo giới tính trên hồ sơ Zalo)")
    } else {
        String::new()
    };
    let who = if name.trim().is_empty() {
        "(chưa biết tên — xưng hô chung, không bịa tên)".to_string()
    } else {
        match given_name(name) {
            g if g.is_empty() => name.trim().to_string(),
            g => format!("{} — tên gọi: \"{g}\" (chào và gọi người nhận đúng bằng tên gọi này, KHÔNG gọi bằng họ hay chữ khác trong tên)", name.trim()),
        }
    };
    let lang_rule = if en { EN_RULE } else { "" };
    let sys = format!(
        "Bạn viết tin nhắn chủ động trên {app} thay cho người gửi: {sender}.\n\
         Mục tiêu chiến dịch & thông tin thêm của người gửi (được phép dùng):\n{goal}\n{project}\n\
         Xưng hô: người gửi LUÔN tự xưng \"{me}\" (không bao giờ \"tôi\"/\"mình\" nếu không phải \"{me}\"), gọi người nhận là \"{you}\" \
         {you_rule} — ở cả hai đoạn.\n\
         Yêu cầu:\n\
         - Viết RIÊNG cho người nhận dựa vào tên và ghi chú (nếu có); giọng sale chuyên nghiệp, tự tin, lịch sự, không sáo rỗng.\n\
         - friend_request: lời nhắn kèm lời mời kết bạn, MỘT dòng, khoảng 110–{fr} ký tự, CHỈ giới thiệu bản thân: \
         lời chào + tên người gửi + \"chuyên viên trực dự án <tên dự án>\" + xin phép kết bạn để tiện hỗ trợ / gửi thông tin khi \
         {you0} cần. KHÔNG nói về dự án (không giá, quy mô, hạ tầng, tiện ích, công viên, ưu đãi, không con số). \
         Ví dụ: \"Dạ em chào {you0}, em là <tên> – chuyên viên trực dự án <tên dự án>, em xin phép kết bạn để tiện hỗ trợ {you0} khi cần ạ.\"\n\
         {first_rule}\n\
         - MỌI con số (giá, diện tích, %, ha, km, phút, ngày tháng, lãi suất) phải lấy ĐÚNG từ dữ liệu dự án hoặc mục tiêu ở trên; \
         không có số thì viết bằng lời, tuyệt đối không bịa số, ưu đãi hay cam kết.\n\
         - Không dùng markdown (không **, không #), {emoji_rule}.\n\
         - Chỉ trả về JSON: {{\"friend_request\": \"...\", \"first_message\": \"...\"}} (xuống dòng trong first_message viết bằng \\n).{lang_rule}",
        // (chat: các tin cách nhau bằng \n\n)
        app = if c.wa { "WhatsApp" } else { "Zalo" },
        sender = if c.sender.trim().is_empty() { "chuyên viên tư vấn" } else { c.sender.trim() },
        fr = FRIEND_REQUEST_MAX,
    );
    let mut user = format!("Người nhận: {who}\nGhi chú về người nhận: {}", if note.trim().is_empty() { "(không có)" } else { note.trim() });
    if en {
        user.push_str("\n\nNhắc lại: viết friend_request và first_message HOÀN TOÀN bằng TIẾNG ANH.");
    }
    // câu tư vấn của bài mẫu có số ("5–10 năm", "70–80%") là lời khuyên chung, không phải dữ kiện dự án — cho phép
    let sources = format!("{goal}\n{project}\n{name}\n{note}\n{}\n{}", c.sender, consult.as_ref().filter(|_| !wa_short).map(|m| m.iter().map(|x| x.1.as_str()).collect::<Vec<_>>().join("\n")).unwrap_or_default());

    let mut feedback = String::new();
    let mut draft = Draft::default();
    for attempt in 0..2 {
        let u = if feedback.is_empty() { user.clone() } else { format!("{user}\n\n{feedback}") };
        let j = ask(conn, &sys, &u, long)?;
        let one_line = |s: &str| dashes(s).replace(['\r', '\n'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
        // tên đầy đủ làm lời mời dài quá 150 ký tự (bị cắt "…"): chỉ giữ tên gọi
        let fr_raw = one_line(j["friend_request"].as_str().unwrap_or("")).replace("**", "");
        let fr_raw = if name.trim().is_empty() { fr_raw } else { fr_raw.replace(name.trim(), &given_name(name)).replace("  ", " ") };
        let fr = neutral_greeting(&cut_chars(&fr_raw, FRIEND_REQUEST_MAX), &you0);
        let fr = {
            let mut cs = fr.chars();
            cs.next().map(|f| f.to_uppercase().collect::<String>() + cs.as_str()).unwrap_or_default()
        };
        let first = j["first_message"].as_str().unwrap_or("");
        let first = if chat {
            neutral_greeting(&cut_chars(&tidy_chat(first), chat_max), &you0)
        } else if consult.is_some() {
            let g = given_name(name);
            let t = drop_bracket_slots(&clean_placeholders(&tidy_multiline(first), &icons));
            let t = drop_unsourced_claims(&drop_expired_lines(&t, today_ymd()), &sources);
            let t = if g.is_empty() || name.trim().is_empty() { t } else { t.replacen(name.trim(), &g, 1) };
            // chưa biết giới tính lúc viết: "anh" / "chị" AI tự đoán ở BẤT KỲ dòng nào -> "anh/chị" (lúc gửi đổi theo hồ sơ Zalo)
            let t = if you0.contains('/') { unify_address(&t, &you0) } else { t };
            neutral_greeting(&cut_chars(&cap_sentences(&t), consult_max + 300), &you0)
        } else if full {
            // lời chào gọi tên gọi ("anh Sử") thay vì cả họ tên
            let g = given_name(name);
            let t = clean_placeholders(&tidy_multiline(first), &icons);
            let t = drop_expired_lines(&t, today_ymd());
            let t = if g.is_empty() || name.trim().is_empty() { t } else { t.replacen(name.trim(), &g, 1) };
            neutral_greeting(&cut_chars(&t, FIRST_MAX_FULL), &you0)
        } else {
            cut_chars(&one_line(first).replace("**", ""), FIRST_MAX_SHORT)
        };
        draft = Draft { friend_request: fr, first_message: first };
        // đã chọn tiếng Anh mà AI vẫn viết tiếng Việt: viết lại một lần, vẫn sai thì báo lỗi (không gửi tiếng Việt cho khách nước ngoài)
        if en && !template && mostly_vietnamese(&draft.first_message) {
            log(&format!("Chiến dịch: tin cho \"{name}\" viết tiếng Việt dù đã chọn tiếng Anh — lần {}", attempt + 1));
            if attempt == 0 {
                feedback = "LƯU Ý: bản trước viết bằng tiếng Việt. Viết lại TOÀN BỘ friend_request và first_message bằng TIẾNG ANH.".into();
                continue;
            }
            return Err("AI vẫn viết tiếng Việt dù đã chọn tiếng Anh".into());
        }
        if wa_short {
            let n = draft.first_message.chars().count();
            if n > wa_max && attempt == 0 {
                log(&format!("Chiến dịch: tin WhatsApp cho \"{name}\" dài {n} ký tự (tối đa {wa_max}) — viết ngắn lại"));
                feedback = format!(
                    "LƯU Ý: bản trước dài {n} ký tự, quá dài. Viết lại NGẮN hơn, tối đa {} ký tự: lời chào, 2–3 dòng thông tin ngắn, một câu hỏi. \
                     Chỉ dùng số có trong dữ liệu.",
                    wa_max - 150
                );
                continue;
            }
            draft.first_message = shorten(&draft.first_message, wa_max);
        }
        let bad = crate::bot::invented_numbers(&format!("{}\n{}", draft.friend_request, draft.first_message), &sources);
        if template {
            draft.first_message = personalize_template(&c.goal, name, &you0);
        }
        // bài mẫu cố định thì giống nhau là đương nhiên
        let same = if template { 0.0 } else { recent.iter().map(|r| similarity(r, &draft.first_message)).fold(0.0f32, f32::max) };
        if bad.is_empty() && (same < 0.45 || attempt == 1) {
            if same >= 0.45 {
                log(&format!("Chiến dịch: tin cho \"{name}\" vẫn giống tin trước {:.0}% sau khi viết lại", same * 100.0));
            }
            break;
        }
        if bad.is_empty() {
            log(&format!("Chiến dịch: tin cho \"{name}\" giống tin đã gửi {:.0}% — viết lại", same * 100.0));
            feedback = "LƯU Ý: bản trước quá giống tin đã gửi cho người khác. Viết lại với lời chào, tiêu đề, thứ tự ý và câu chữ khác hẳn.".into();
            continue;
        }
        log(&format!("Chiến dịch: AI dùng số không có trong dữ liệu ({}) — lần {}", bad.join(", "), attempt + 1));
        if attempt == 0 {
            feedback = format!(
                "LƯU Ý: bản trước có các con số KHÔNG có trong dữ liệu: {}. Viết lại, chỉ dùng số có trong dữ liệu dự án / mục tiêu.",
                bad.join(", ")
            );
        } else {
            draft.first_message = drop_lines_with(&draft.first_message, &bad);
            if !crate::bot::invented_numbers(&draft.friend_request, &sources).is_empty() {
                draft.friend_request.clear();
            }
        }
    }
    if draft.friend_request.is_empty() && draft.first_message.is_empty() {
        return Err("AI trả về rỗng".into());
    }
    log(&format!("Chiến dịch: AI viết thử cho \"{}\"", if name.is_empty() { "?" } else { name }));
    Ok(draft)
}

fn ask(conn: &Connection, sys: &str, user: &str, full: bool) -> Result<Value, String> {
    let schema = json!({
        "type": "object",
        "properties": { "friend_request": { "type": "string" }, "first_message": { "type": "string" } },
        "required": ["friend_request", "first_message"]
    });
    let is_gpt_oss = conn.model.contains("gpt-oss");
    let think = if conn.think.is_empty() && is_gpt_oss { "low".to_string() } else { conn.think.clone() };
    let base = if full { 1800 } else { 400 };
    let mut body = json!({
        "model": conn.model,
        "messages": [ { "role": "system", "content": sys }, { "role": "user", "content": user } ],
        "stream": false,
        "format": schema,
        "options": { "temperature": (conn.temperature + 0.1).min(1.0), "num_predict": base + if think.is_empty() { 0 } else { 1200 } }
    });
    if !think.is_empty() {
        body["think"] = crate::ai::think_value(&think);
    }
    // chạy nền, không ai chờ: Ollama làm từng yêu cầu một, lượt này có thể phải xếp hàng sau
    // các lượt trả lời khách (nghĩ kỹ tới 5 phút) -> cho chờ tới 15 phút
    let timeout = crate::ai::call_timeout(conn).max(std::time::Duration::from_secs(900));
    let _slot = crate::ai::ai_slot(crate::ai::Prio::Low, "viết tin chiến dịch");
    let (status, resp) = crate::ai::chat_call(conn, &body, timeout)?;
    if status != 200 {
        return Err(format!("Ollama trả về {status}"));
    }
    let v: Value = serde_json::from_str(&resp).map_err(|e| e.to_string())?;
    let content = v["message"]["content"].as_str().unwrap_or("");
    let (a, b) = (content.find('{'), content.rfind('}'));
    match (a, b) {
        (Some(a), Some(b)) if b > a => serde_json::from_str(&content[a..=b]).map_err(|e| format!("AI trả về sai JSON: {e}")),
        _ => Err("AI không trả về nội dung (thử tăng 'Chờ AI tối đa' hoặc đổi model)".into()),
    }
}

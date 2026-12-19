//! Chuẩn hóa văn bản trước khi chia chunk / tìm kiếm.
//!
//! - Unicode NFC: văn bản dán từ macOS / PDF hay ở dạng tách dấu (NFD) — "ộ" thành "o" + 2 dấu,
//!   làm tìm kiếm từ khóa trượt. Đưa hết về dạng dựng sẵn (NFC).
//! - Bỏ ký tự điều khiển, khoảng trắng lạ (NBSP, zero-width), gộp khoảng trắng thừa.
//! - Thống nhất ký hiệu gạch đầu dòng.

use unicode_normalization::UnicodeNormalization;

/// Chuẩn hóa toàn bộ văn bản, giữ nguyên xuống dòng (cấu trúc dùng để chia chunk).
pub fn clean_text(s: &str) -> String {
    let nfc: String = s.nfc().collect();
    let mut out = String::with_capacity(nfc.len());
    for raw in nfc.replace("\r\n", "\n").replace('\r', "\n").lines() {
        let line: String = raw
            .chars()
            .map(|c| match c {
                '\u{00A0}' | '\u{2007}' | '\u{202F}' => ' ', // khoảng trắng không ngắt
                '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' => '\u{0}', // ký tự rỗng -> bỏ
                // gạch đầu dòng các kiểu (U+F0B7 là ký hiệu bullet của Word / font Symbol)
                '•' | '●' | '▪' | '◦' | '‣' | '∙' | '\u{F0B7}' => '-',
                c if c.is_control() && c != '\t' => '\u{0}',
                c => c,
            })
            .filter(|&c| c != '\u{0}')
            .collect();
        // gộp khoảng trắng liên tiếp (giữ tab vì bảng dán từ Excel dùng tab)
        let mut prev_space = false;
        let mut l = String::with_capacity(line.len());
        for c in line.trim_end().chars() {
            if c == ' ' {
                if !prev_space {
                    l.push(' ');
                }
                prev_space = true;
            } else {
                prev_space = false;
                l.push(c);
            }
        }
        out.push_str(&l);
        out.push('\n');
    }
    // tối đa 1 dòng trống liên tiếp
    let mut res = String::with_capacity(out.len());
    let mut blank = 0;
    for l in out.lines() {
        if l.trim().is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        res.push_str(l);
        res.push('\n');
    }
    res.trim().to_string()
}

/// Chuẩn hóa để so khớp từ khóa: NFC + chữ thường.
pub fn fold(s: &str) -> String {
    s.nfc().collect::<String>().to_lowercase()
}

/// Tách token cho BM25: âm tiết (từ đơn) + cặp âm tiết liền nhau ("căn hộ", "nhà mẫu"),
/// vì từ tiếng Việt thường gồm 2 âm tiết.
pub fn tokens(s: &str) -> Vec<String> {
    let f = fold(s);
    let words: Vec<&str> = f
        .split(|c: char| !(c.is_alphanumeric()))
        .filter(|w| !w.is_empty() && !(w.len() == 1 && !w.chars().all(|c| c.is_ascii_digit())))
        .collect();
    let mut out: Vec<String> = words.iter().map(|w| w.to_string()).collect();
    for p in words.windows(2) {
        out.push(format!("{} {}", p[0], p[1]));
    }
    out
}

/// Số từ (để ước lượng độ dài chunk; ~1,3–1,5 token / từ tiếng Việt với bge-m3).
pub fn word_count(s: &str) -> usize {
    s.split_whitespace().count()
}

//! Chia văn bản thành chunk theo cấu trúc (structural chunking).
//!
//! 1. Nhận diện khối: tiêu đề / đoạn văn / bảng.
//!    - Tiêu đề: "# …" (markdown), "1.", "1.2.", "I.", "a)", "Điều 3", "Chương II", "Mục 2", "Phần 1",
//!      dòng ngắn VIẾT HOA, dòng ngắn kết thúc bằng ":".
//!    - Bảng: các dòng liền nhau có '|' hoặc tab (dán từ Excel/Word) — giữ nguyên, không cắt giữa bảng
//!      (bảng quá dài thì cắt theo hàng và lặp lại dòng tiêu đề bảng).
//! 2. Gom khối trong cùng một mục thành chunk ~`target_words` từ; khối quá dài thì cắt theo câu.
//! 3. Chồng lấn ~15% giữa hai chunk liền nhau trong cùng mục để không mất ý ở ranh giới.
//! 4. Mỗi chunk ghi lại đường dẫn mục ("Chương II > Điều 3") để AI biết thông tin nằm ở đâu.

use super::normalize::word_count;

#[derive(Debug, Clone)]
pub struct Chunk {
    /// "Chương II > Điều 3" (rỗng nếu không có tiêu đề)
    pub section: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub target_words: usize,
    pub overlap_words: usize,
}

impl Default for Options {
    fn default() -> Self {
        // ~350 từ ≈ 450–550 token bge-m3; chồng lấn ~15%
        Options { target_words: 350, overlap_words: 50 }
    }
}

enum Block {
    Heading { level: usize, text: String },
    Para(String),
    Table(Vec<String>),
}

fn is_table_line(l: &str) -> bool {
    l.contains('\t') || l.matches('|').count() >= 2
}

/// Cấp tiêu đề nếu dòng là tiêu đề, None nếu không.
fn heading_level(l: &str) -> Option<usize> {
    let t = l.trim();
    if t.is_empty() || t.chars().count() > 120 {
        return None;
    }
    if let Some(rest) = t.strip_prefix('#') {
        let extra = rest.chars().take_while(|&c| c == '#').count();
        return Some(1 + extra);
    }
    let lower = t.to_lowercase();
    for (kw, lv) in [("phần ", 1), ("chương ", 1), ("mục ", 2), ("điều ", 3)] {
        if let Some(rest) = lower.strip_prefix(kw) {
            if rest.chars().next().map(|c| c.is_ascii_digit() || "ivxlc".contains(c)).unwrap_or(false) {
                return Some(lv);
            }
        }
    }
    // "1." "1.2." "1)" — đánh số kèm chữ, dòng ngắn
    let num: String = t.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    if !num.is_empty() && num.chars().any(|c| c.is_ascii_digit()) {
        let after = &t[num.len()..];
        if (num.ends_with('.') || after.starts_with(')')) && t.chars().count() <= 90 && !t.ends_with('.') {
            // "1." nằm dưới "I." / "Chương"; "1.2." sâu hơn một cấp
            return Some(2 + num.trim_end_matches('.').matches('.').count().min(3));
        }
    }
    // "I." "II." "IV." (số La Mã)
    let roman: String = t.chars().take_while(|c| "IVXLC".contains(*c)).collect();
    if !roman.is_empty() && t[roman.len()..].starts_with(['.', ')']) && t.chars().count() <= 90 {
        return Some(1);
    }
    // dòng ngắn VIẾT HOA (≥ 2 từ)
    let letters: Vec<char> = t.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() >= 4 && t.split_whitespace().count() >= 2 && t.chars().count() <= 80 && letters.iter().all(|c| !c.is_lowercase()) {
        return Some(1);
    }
    // dòng ngắn kết thúc bằng ":" (tiêu đề nhỏ)
    if t.ends_with(':') && t.split_whitespace().count() <= 10 {
        return Some(4);
    }
    None
}

fn to_blocks(text: &str) -> Vec<Block> {
    let mut blocks = vec![];
    let mut para: Vec<String> = vec![];
    let mut table: Vec<String> = vec![];
    let flush_para = |para: &mut Vec<String>, blocks: &mut Vec<Block>| {
        if !para.is_empty() {
            blocks.push(Block::Para(para.join("\n")));
            para.clear();
        }
    };
    for line in text.lines() {
        let l = line.trim_end();
        if is_table_line(l) {
            flush_para(&mut para, &mut blocks);
            table.push(l.trim().to_string());
            continue;
        }
        if !table.is_empty() {
            blocks.push(Block::Table(std::mem::take(&mut table)));
        }
        if l.trim().is_empty() {
            flush_para(&mut para, &mut blocks);
            continue;
        }
        if let Some(level) = heading_level(l) {
            flush_para(&mut para, &mut blocks);
            let t = l.trim().trim_start_matches('#').trim().trim_end_matches(':').to_string();
            blocks.push(Block::Heading { level, text: t });
            continue;
        }
        para.push(l.trim().to_string());
    }
    if !table.is_empty() {
        blocks.push(Block::Table(table));
    }
    flush_para(&mut para, &mut blocks);
    blocks
}

/// Cắt đoạn dài theo câu thành các mảnh ≤ max_words.
fn split_sentences(p: &str, max_words: usize) -> Vec<String> {
    let mut sentences = vec![];
    let mut cur = String::new();
    let chars: Vec<char> = p.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        cur.push(c);
        let end = matches!(c, '.' | '!' | '?' | ';' | '\n')
            && chars.get(i + 1).map(|n| n.is_whitespace()).unwrap_or(true);
        if end {
            sentences.push(std::mem::take(&mut cur).trim().to_string());
        }
    }
    if !cur.trim().is_empty() {
        sentences.push(cur.trim().to_string());
    }
    let mut out = vec![];
    let mut buf = String::new();
    for s in sentences.into_iter().filter(|s| !s.is_empty()) {
        // câu đơn quá dài: cắt cứng theo từ
        if word_count(&s) > max_words {
            if !buf.is_empty() {
                out.push(std::mem::take(&mut buf));
            }
            let words: Vec<&str> = s.split_whitespace().collect();
            for part in words.chunks(max_words) {
                out.push(part.join(" "));
            }
            continue;
        }
        if word_count(&buf) + word_count(&s) > max_words && !buf.is_empty() {
            out.push(std::mem::take(&mut buf));
        }
        if !buf.is_empty() {
            buf.push(' ');
        }
        buf.push_str(&s);
    }
    if !buf.is_empty() {
        out.push(buf);
    }
    out
}

/// Bảng dài: cắt theo hàng, lặp lại dòng tiêu đề bảng ở mỗi phần.
fn split_table(rows: &[String], max_words: usize) -> Vec<String> {
    if word_count(&rows.join(" ")) <= max_words || rows.len() < 3 {
        return vec![rows.join("\n")];
    }
    let header = &rows[0];
    let mut out = vec![];
    let mut cur: Vec<String> = vec![header.clone()];
    for r in &rows[1..] {
        if word_count(&cur.join(" ")) + word_count(r) > max_words && cur.len() > 1 {
            out.push(cur.join("\n"));
            cur = vec![header.clone()];
        }
        cur.push(r.clone());
    }
    if cur.len() > 1 {
        out.push(cur.join("\n"));
    }
    out
}

fn tail_words(s: &str, n: usize) -> String {
    let w: Vec<&str> = s.split_whitespace().collect();
    w[w.len().saturating_sub(n)..].join(" ")
}

pub fn chunk(text: &str, opt: Options) -> Vec<Chunk> {
    let mut out: Vec<Chunk> = vec![];
    let mut path: Vec<(usize, String)> = vec![];
    let mut pieces: Vec<String> = vec![]; // các mảnh của mục hiện tại
    let section_of = |path: &Vec<(usize, String)>| path.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join(" > ");

    let emit = |pieces: &mut Vec<String>, section: String, out: &mut Vec<Chunk>| {
        if pieces.is_empty() {
            return;
        }
        let mut cur = String::new();
        for p in pieces.drain(..) {
            if word_count(&cur) + word_count(&p) > opt.target_words && !cur.is_empty() {
                out.push(Chunk { section: section.clone(), text: cur.clone() });
                cur = tail_words(&cur, opt.overlap_words); // chồng lấn
            }
            if !cur.is_empty() {
                cur.push_str("\n\n");
            }
            cur.push_str(&p);
        }
        if !cur.trim().is_empty() {
            out.push(Chunk { section, text: cur });
        }
    };

    for b in to_blocks(text) {
        match b {
            Block::Heading { level, text } => {
                emit(&mut pieces, section_of(&path), &mut out);
                while path.last().map(|(l, _)| *l >= level).unwrap_or(false) {
                    path.pop();
                }
                path.push((level, text));
            }
            Block::Para(p) => {
                if word_count(&p) > opt.target_words {
                    pieces.extend(split_sentences(&p, opt.target_words));
                } else {
                    pieces.push(p);
                }
            }
            Block::Table(rows) => pieces.extend(split_table(&rows, opt.target_words)),
        }
    }
    emit(&mut pieces, section_of(&path), &mut out);
    out
}

/// Ghép các chunk (đúng thứ tự) của một tài liệu về lại văn bản để sửa: bỏ phần chồng lấn, đặt lại tiêu đề mục dạng "# …".
/// Chia lại văn bản này ra đúng các chunk cũ.
pub fn rebuild<'a>(chunks: impl Iterator<Item = (&'a str, &'a str)>, opt: Options) -> String {
    let mut out: Vec<String> = vec![];
    let mut prev: Option<(&str, &str)> = None;
    for (section, text) in chunks {
        let mut body = text;
        match prev {
            Some((s, t)) if s == section => {
                let tail = tail_words(t, opt.overlap_words);
                body = text.strip_prefix(tail.as_str()).and_then(|r| r.strip_prefix("\n\n")).unwrap_or(text);
            }
            _ => {
                let old: Vec<&str> = prev.map(|(s, _)| s.split(" > ").collect()).unwrap_or_default();
                let new: Vec<&str> = section.split(" > ").collect();
                let same = old.iter().zip(&new).take_while(|(a, b)| a == b).count().min(new.len() - 1);
                for (i, h) in new.iter().enumerate().skip(same).filter(|(_, h)| !h.is_empty()) {
                    out.push(format!("{} {h}", "#".repeat(i + 1)));
                }
            }
        }
        out.push(body.to_string());
        prev = Some((section, text));
    }
    out.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(c: &[Chunk]) -> Vec<(&str, &str)> {
        c.iter().map(|c| (c.section.as_str(), c.text.as_str())).collect()
    }

    #[test]
    fn rebuild_gives_same_chunks() {
        let long = "Căn hộ có ban công rộng, nhìn ra công viên. ".repeat(120);
        let rows: String = (0..200).map(|i| format!("A-{i}\t65m2\t{i} tỷ\n")).collect();
        let t = format!(
            "Mở đầu.\n\nDỰ ÁN A\nGiới thiệu.\n\n1. Vị trí\n{long}\n\nII. GIÁ BÁN\nGhi chú:\nMã\tDiện tích\tGiá\n{rows}\n1. Vay\nVay 70%."
        );
        let opt = Options::default();
        let a = chunk(&t, opt);
        assert!(a.len() > 6);
        let text = rebuild(pairs(&a).into_iter(), opt);
        assert_eq!(pairs(&chunk(&text, opt)), pairs(&a));
    }

    #[test]
    fn short_last_paragraph_is_kept() {
        let t = format!("{}\n\nHotline 0900000000", "Căn hộ đẹp. ".repeat(116));
        let c = chunk(&t, Options::default());
        assert!(c.last().unwrap().text.ends_with("Hotline 0900000000"));
    }

    #[test]
    fn headings_and_sections() {
        let t = "DỰ ÁN VINHOMES GRAND PARK\nGiới thiệu chung về dự án.\n\nI. Vị trí\nNằm tại TP Thủ Đức.\n\n1. Tiện ích\nCông viên 36ha.\n\nII. Giá bán\nLiên hệ.";
        let c = chunk(t, Options::default());
        let secs: Vec<&str> = c.iter().map(|x| x.section.as_str()).collect();
        assert_eq!(secs, vec!["DỰ ÁN VINHOMES GRAND PARK", "I. Vị trí", "I. Vị trí > 1. Tiện ích", "II. Giá bán"]);
    }

    #[test]
    fn long_text_overlap() {
        let sent = "Căn hộ có ban công rộng và view công viên. ";
        let t = sent.repeat(200); // ~1800 từ
        let c = chunk(&t, Options { target_words: 300, overlap_words: 40 });
        assert!(c.len() >= 6, "{} chunks", c.len());
        assert!(c.iter().all(|x| word_count(&x.text) <= 300 + 40 + 20));
        // chunk thứ 2 bắt đầu bằng phần cuối chunk 1
        let tail = tail_words(&c[0].text, 10);
        assert!(c[1].text.contains(&tail));
    }

    #[test]
    fn table_kept_together() {
        let t = "Bảng giá:\nLoại\tDiện tích\tGiá\n1PN\t45m2\t2 tỷ\n2PN\t65m2\t3 tỷ\n\nGhi chú cuối.";
        let c = chunk(t, Options::default());
        assert_eq!(c.len(), 1);
        assert!(c[0].text.contains("1PN\t45m2\t2 tỷ\n2PN\t65m2\t3 tỷ"));
        assert_eq!(c[0].section, "Bảng giá");
    }
}

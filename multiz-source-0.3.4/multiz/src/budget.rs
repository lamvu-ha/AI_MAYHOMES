//! Hiểu tài chính của khách từ tin nhắn ("anh có 5 tỷ", "tầm 3 tỷ rưỡi", "căn tầm 6 tỷ", "lương 80 triệu/tháng")
//! và tính sẵn tầm giá căn mua được, để AI tư vấn đúng tầm — không chào căn quá rẻ / nhầm vốn tự có với giá căn.

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// số tiền khách đang có / tài chính / ngân sách
    Cash,
    /// giá một căn khách muốn ("căn tầm 5 tỷ")
    Price,
    /// thu nhập mỗi tháng
    Income,
}

#[derive(Clone, Debug)]
pub struct Money {
    pub kind: Kind,
    /// tỷ đồng (khoảng: lo..=hi; một số thì lo = hi)
    pub lo: f64,
    pub hi: f64,
    /// đoạn tin gốc (để AI thấy khách nói gì)
    pub quote: String,
}

/// Một số tiền tìm thấy trong câu: (vị trí ký tự đầu, vị trí sau đơn vị, lo, hi) theo tỷ.
fn amounts(text: &str) -> Vec<(usize, usize, f64, f64)> {
    let c: Vec<char> = crate::bot::norm_ws(text).to_lowercase().chars().collect();
    let num = |i: usize| -> Option<(f64, usize)> {
        let mut j = i;
        let mut s = String::new();
        while j < c.len() && (c[j].is_ascii_digit() || ((c[j] == ',' || c[j] == '.') && j + 1 < c.len() && c[j + 1].is_ascii_digit())) {
            s.push(if c[j] == ',' { '.' } else { c[j] });
            j += 1;
        }
        if s.is_empty() {
            return None;
        }
        // "1.500" (nghìn) hiếm trong chat tiền tỷ/triệu; coi "." và "," là dấu thập phân
        s.parse::<f64>().ok().map(|v| (v, j))
    };
    let skip_ws = |mut j: usize| -> usize {
        while j < c.len() && c[j] == ' ' {
            j += 1;
        }
        j
    };
    let word_at = |j: usize, w: &str| -> bool {
        let wc: Vec<char> = w.chars().collect();
        j + wc.len() <= c.len()
            && c[j..j + wc.len()] == wc[..]
            && !c.get(j + wc.len()).map(|x| x.is_alphanumeric()).unwrap_or(false)
    };
    // đơn vị: (chữ, hệ số theo tỷ)
    const UNITS: [(&str, f64); 8] =
        [("tỷ", 1.0), ("tỉ", 1.0), ("tỏi", 1.0), ("ty", 1.0), ("triệu", 0.001), ("trieu", 0.001), ("tr", 0.001), ("củ", 0.001)];
    let unit_at = |j: usize| -> Option<(f64, usize)> {
        UNITS.iter().find(|(u, _)| word_at(j, u)).map(|(u, f)| (*f, j + u.chars().count()))
    };
    let mut out = vec![];
    let mut i = 0;
    while i < c.len() {
        if !c[i].is_ascii_digit() || (i > 0 && (c[i - 1].is_alphanumeric() || c[i - 1] == ',' || c[i - 1] == '.')) {
            i += 1;
            continue;
        }
        let Some((a, j)) = num(i) else {
            i += 1;
            continue;
        };
        // khoảng "3-5 tỷ" / "3 đến 5 tỷ"
        let mut k = skip_ws(j);
        let mut second = None;
        let sep = if k < c.len() && "-–~‑".contains(c[k]) {
            Some(k + 1)
        } else if word_at(k, "đến") {
            Some(k + 3)
        } else if word_at(k, "tới") {
            Some(k + 3)
        } else {
            None
        };
        if let Some(s) = sep {
            let s2 = skip_ws(s);
            if let Some((b, j2)) = num(s2) {
                second = Some(b);
                k = skip_ws(j2);
            }
        }
        let Some((f, mut end)) = unit_at(k) else {
            i = j.max(i + 1);
            continue;
        };
        let (mut lo, mut hi) = match second {
            Some(b) => (a * f, b * f),
            None => (a * f, a * f),
        };
        // "3 tỷ rưỡi" / "3 tỷ 2" (= 3,2 tỷ) — chỉ khi sau đó hết câu, không phải "3 tỷ 2 phòng"
        if f == 1.0 {
            let e = skip_ws(end);
            if word_at(e, "rưỡi") {
                hi += 0.5;
                if second.is_none() {
                    lo = hi;
                }
                end = e + "rưỡi".chars().count();
            } else if e < c.len() && c[e].is_ascii_digit() {
                if let Some((d, e2)) = num(e) {
                    let after = skip_ws(e2);
                    let ends = after >= c.len() || !c[after].is_alphanumeric();
                    if ends && d < 10.0 && (e2 - e) == 1 {
                        hi += d / 10.0;
                        if second.is_none() {
                            lo = hi;
                        }
                        end = e2;
                    }
                }
            }
        }
        if lo > hi {
            std::mem::swap(&mut lo, &mut hi);
        }
        out.push((i, end, lo, hi));
        i = end.max(i + 1);
    }
    out
}

fn has_any(s: &str, words: &[&str]) -> bool {
    words.iter().any(|w| s.contains(w))
}

/// Phân loại một số tiền theo các chữ ngay trước / sau nó trong câu.
fn classify(lower: &[char], start: usize, end: usize) -> Option<Kind> {
    let before: String = lower[start.saturating_sub(40)..start].iter().collect();
    let after: String = lower[end..lower.len().min(end + 20)].iter().collect();
    let after_t = after.trim_start();
    if after_t.starts_with("/tháng")
        || after_t.starts_with("/th")
        || after_t.starts_with("một tháng")
        || after_t.starts_with("mỗi tháng")
        || after_t.starts_with("1 tháng")
        || has_any(&before, &["lương", "thu nhập", "kiếm được", "income"])
    {
        return Some(Kind::Income);
    }
    // tiền đặt chỗ / cọc / góp / vay: không phải tài chính tổng của khách
    if has_any(&before, &["booking", "cọc", "giữ chỗ", "góp", "vay", "nợ", "lãi", "phí"]) {
        return None;
    }
    let near: String = lower[start.saturating_sub(16)..start].iter().collect();
    if has_any(&near, &["căn", "giá", "nhà", "biệt thự", "liền kề", "nhà phố", "studio", "loại", "sản phẩm", "pn ", "phòng ngủ"])
        && !has_any(&near, &["có", "tài chính", "ngân sách", "vốn", "trong tay", "sẵn"])
    {
        return Some(Kind::Price);
    }
    Some(Kind::Cash)
}

/// Tài chính khách nói trong một tin (lấy số tiền cuối cùng có nghĩa; thu nhập để riêng).
pub fn parse(text: &str) -> (Option<Money>, Option<Money>) {
    let text = &crate::bot::norm_ws(text);
    let lower: Vec<char> = text.to_lowercase().chars().collect();
    let mut money: Option<Money> = None;
    let mut income: Option<Money> = None;
    for (s, e, lo, hi) in amounts(text) {
        let quote: String = {
            let a = s.saturating_sub(30);
            let b = (e + 10).min(lower.len());
            text.chars().skip(a).take(b - a).collect::<String>().trim().to_string()
        };
        match classify(&lower, s, e) {
            Some(Kind::Income) => income = Some(Money { kind: Kind::Income, lo, hi, quote }),
            Some(k) if hi >= 0.3 => money = Some(Money { kind: k, lo, hi, quote }),
            _ => {}
        }
    }
    (money, income)
}

/// Tài chính của khách theo các tin khách gửi (mới nhất trước), rồi tới hồ sơ đã ghi nhớ.
/// Trả về (tiền, thu nhập, tiền này có nằm trong các tin MỚI của lượt này không).
pub fn of_customer(latest: &[String], older: &[String], profile_budget: &str) -> (Option<Money>, Option<Money>, bool) {
    let mut money = None;
    let mut income = None;
    let mut fresh = false;
    for (i, t) in latest.iter().rev().chain(older.iter()).enumerate() {
        let (m, inc) = parse(t);
        if income.is_none() {
            income = inc;
        }
        if money.is_none() && m.is_some() {
            money = m;
            fresh = i < latest.len();
        }
        if money.is_some() && income.is_some() {
            break;
        }
    }
    if money.is_none() && !profile_budget.trim().is_empty() {
        money = parse(profile_budget).0;
    }
    (money, income, fresh)
}

/// Số tỷ viết kiểu Việt: 16,7 tỷ / 800 triệu.
pub fn fmt(ty: f64) -> String {
    if ty < 1.0 {
        format!("{} triệu", (ty * 1000.0).round() as i64)
    } else {
        let r = (ty * 10.0).round() / 10.0;
        if (r - r.trunc()).abs() < 1e-9 {
            format!("{} tỷ", r as i64)
        } else {
            format!("{r:.1} tỷ").replace('.', ",")
        }
    }
}

fn fmt_range(lo: f64, hi: f64) -> String {
    if (hi - lo).abs() < 1e-9 {
        fmt(hi)
    } else {
        let a = fmt(lo);
        let a = if lo >= 1.0 { a.trim_end_matches(" tỷ").to_string() } else { a };
        format!("{a} – {}", fmt(hi))
    }
}

/// Mục "TÀI CHÍNH KHÁCH" cho prompt: các con số tính sẵn (AI không phải tự tính, không bị chặn vì "bịa số").
pub fn brief(m: Option<&Money>, income: Option<&Money>) -> String {
    let mut s = String::new();
    if let Some(m) = m {
        match m.kind {
            Kind::Cash => {
                let cash = m.hi;
                s.push_str(&format!(
                    "- Khách nói: \"{}\" → hiểu là SỐ TIỀN KHÁCH ĐANG CÓ để mua (khoảng {}), KHÔNG phải giá một căn và KHÔNG phải \
                     \"vốn tự có\" của một căn rẻ.\n\
                     - Mua thẳng không cần vay: căn có TỔNG GIÁ tới khoảng {} — đúng tầm nhất là căn từ {} đến {}.\n\
                     - Có vay ngân hàng (khách tự trả phần còn lại; chỉ nêu khi dự án có chính sách vay đó trong RAG_CONTEXT): \
                     vay 50% → căn tới khoảng {}; vay 70% → căn tới khoảng {}. Vay nhiều thì trả góp hàng tháng lớn — \
                     đề xuất vay cao thì hỏi thu nhập / khả năng trả góp.\n\
                     - Căn có tổng giá dưới khoảng {} là QUÁ THẤP so với tài chính khách: không đưa làm lựa chọn chính \
                     (chỉ nhắc khi khách muốn mua nhiều căn hoặc muốn để dư tiền).\n",
                    m.quote,
                    fmt_range(m.lo, m.hi),
                    fmt(cash),
                    fmt(cash * 0.7),
                    fmt(cash),
                    fmt(cash / 0.5),
                    fmt(cash / 0.3),
                    fmt(cash * 0.5),
                ));
            }
            Kind::Price => {
                s.push_str(&format!(
                    "- Khách nói: \"{}\" → khách tìm căn có TỔNG GIÁ khoảng {}: chọn căn tổng giá từ {} đến {}.\n",
                    m.quote,
                    fmt_range(m.lo, m.hi),
                    fmt(m.lo * 0.8),
                    fmt(m.hi * 1.2),
                ));
            }
            Kind::Income => {}
        }
    }
    if let Some(i) = income {
        s.push_str(&format!("- Thu nhập khách nói: \"{}\" (khoảng {}/tháng) — dùng để xét khả năng vay / trả góp.\n", i.quote, fmt(i.hi)));
    }
    if s.is_empty() {
        return s;
    }
    let again = if m.map_or(false, |m| m.kind != Kind::Income) {
        "- Khách ĐÃ nói tài chính: KHÔNG hỏi lại ngân sách / tầm tiền nữa.\n"
    } else {
        ""
    };
    format!(
        "\n# TÀI CHÍNH KHÁCH (hệ thống tự đọc từ tin của khách và tính sẵn — dùng để chọn sản phẩm ĐÚNG TẦM)\n{s}{again}\
         - Nếu khách nói rõ con số là giá căn mong muốn (\"căn 5 tỷ\") thì hiểu theo giá căn; còn lại hiểu như trên.\n"
    )
}

/// Các số tiền (tỷ) AI nêu trong tin trả lời (bỏ thu nhập / trả góp hàng tháng).
pub fn mentioned(reply: &str) -> Vec<f64> {
    let reply = &crate::bot::norm_ws(reply);
    let lower: Vec<char> = reply.to_lowercase().chars().collect();
    amounts(reply)
        .into_iter()
        .filter(|(s, e, _, _)| {
            let after: String = lower[*e..lower.len().min(*e + 12)].iter().collect();
            !after.trim_start().starts_with("/tháng") && !after.contains("tháng") && classify(&lower, *s, *e) != Some(Kind::Income)
        })
        .map(|(_, _, _, hi)| hi)
        .collect()
}

/// Tin trả lời chỉ nêu những khoản tiền quá nhỏ so với số tiền khách có (dấu hiệu nhầm "vốn tự có" / booking với giá căn).
pub fn too_low(reply: &str, cash: f64) -> Option<f64> {
    // bỏ con số AI chỉ nhắc lại tài chính của khách ("với 5 tỷ thì…")
    let m: Vec<f64> = mentioned(reply).into_iter().filter(|x| (x - cash).abs() > 0.01).collect();
    let max = m.iter().cloned().fold(0f64, f64::max);
    if !m.is_empty() && cash >= 1.0 && max < cash * 0.4 {
        Some(max)
    } else {
        None
    }
}

/// Câu đổ lỗi cho khách ("có thể anh đã nhầm lẫn") — không bao giờ gửi.
pub fn blames_customer(sentence: &str) -> bool {
    let n = sentence.to_lowercase();
    if n.contains("em nhầm") || n.contains("em đã nhầm") || n.contains("bên em nhầm") {
        return false;
    }
    ["anh", "chị", "mình", "bạn", "cô", "chú"].iter().any(|w| {
        [" nhầm", " đã nhầm", " hiểu nhầm", " bị nhầm", " hiểu sai", " đã hiểu sai", " nhầm lẫn"]
            .iter()
            .any(|x| n.contains(&format!("{w}{x}")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_money() {
        let (m, _) = parse("Giờ anh có 5 tỷ ở HCM mua dự án nào được thế em");
        let m = m.unwrap();
        assert_eq!((m.kind, m.hi), (Kind::Cash, 5.0));
        let (m, _) = parse("tầm 3 tỷ rưỡi thôi em");
        assert_eq!(m.unwrap().hi, 3.5);
        let (m, _) = parse("anh có 3 tỷ 2");
        assert!((m.unwrap().hi - 3.2).abs() < 1e-9);
        let (m, _) = parse("tìm căn 3 tỷ 2 phòng ngủ");
        let m = m.unwrap();
        assert_eq!((m.kind, m.hi), (Kind::Price, 3.0));
        let (m, _) = parse("ngân sách 3-5 tỷ");
        let m = m.unwrap();
        assert_eq!((m.lo, m.hi), (3.0, 5.0));
        let (m, inc) = parse("anh có 800 triệu, lương 60tr/tháng");
        assert_eq!(m.unwrap().hi, 0.8);
        assert_eq!(inc.unwrap().hi, 0.06);
        let (m, _) = parse("booking 100 triệu hả em");
        assert!(m.is_none());
        let (m, _) = parse("căn 75 m2 giá sao");
        assert!(m.is_none());
        assert_eq!(fmt(16.6666), "16,7 tỷ");
        assert_eq!(fmt(0.9), "900 triệu");
        assert_eq!(fmt(10.0), "10 tỷ");
    }

    #[test]
    fn guards() {
        let bad = "Dạ anh Thuật, với ngân sách 5 tỷ em nghĩ The Global City hợp nhất – studio/1PN với mức vốn tự có khoảng 0,9-1,4 tỷ.";
        // "5 tỷ" chỉ là nhắc lại tài chính của khách: không tính
        assert_eq!(too_low(bad, 5.0), Some(1.4));
        assert_eq!(too_low("studio/1PN với mức vốn tự có khoảng 0,9-1,4 tỷ", 5.0), Some(1.4));
        assert!(too_low("1PN 4,4 - 4,7 tỷ, 2PN 6,6 - 7,1 tỷ", 5.0).is_none());
        assert!(blames_customer("chứ không phải 900 tr – có thể anh đã nhầm lẫn."));
        assert!(!blames_customer("Dạ em xin lỗi, em nhầm vốn tự có với giá căn."));
        let b = brief(parse("anh có 5 tỷ").0.as_ref(), None);
        assert!(b.contains("tới khoảng 5 tỷ") && b.contains("16,7 tỷ") && b.contains("2,5 tỷ"), "{b}");
    }
}

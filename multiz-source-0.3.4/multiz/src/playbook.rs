//! Kho kịch bản tư vấn (từ tài liệu huấn luyện sale trong trainingAI, đã tách bằng kho-kich-ban/tach_kich_ban.py):
//! mỗi lượt khách nhắn, tìm 2–3 tình huống giống nhất (khách chê giá, hỏi vợ, sợ pháp lý, chưa có nhu cầu…) và đưa cho
//! AI làm mẫu CÁCH XỬ LÝ. Tình huống nhiều kết cục được tách thành từng diễn biến riêng để lấy đúng nhánh khớp phản ứng
//! của khách.
//!
//! Số liệu trong kịch bản đã che ([SỐ TIỀN], [DIỆN TÍCH]…) và kịch bản KHÔNG được tính là nguồn dữ kiện
//! (`invented_numbers`), nên AI không thể lấy giá / diện tích giả định trong kịch bản để nói với khách.
//!
//! Dữ liệu: file `kich-ban.jsonl` trong thư mục dữ liệu (sửa / thêm kịch bản không cần cài lại), không có thì dùng bộ có sẵn.
//! Vector (bge-m3) tính một lần, lưu ở `kich-ban-index.json`; khi chưa có vector thì tìm bằng từ khóa (BM25).

use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::database_du_an::{embed, normalize, search};
use crate::util::{data_root, log};

/// Một diễn biến có thể đưa cho AI.
#[derive(Clone, Debug)]
pub struct Unit {
    /// id tình huống gốc (mỗi tình huống chỉ lấy một diễn biến)
    pub group: String,
    /// tên tình huống, để ghi log
    pub label: String,
    /// đoạn đưa cho AI
    pub text: String,
    /// đoạn dùng để so với tin của khách (tên tình huống + lời khách)
    pub query: String,
}

#[derive(Serialize, Deserialize, Default)]
struct Index {
    model: String,
    hash: u64,
    vectors: Vec<Vec<f32>>,
}

struct State {
    units: Vec<Unit>,
    tokens: Vec<Vec<String>>,
    vectors: Option<Vec<Vec<f32>>>,
    hash: u64,
    building: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

const BUILTIN: &str = include_str!("../res/kich-ban.jsonl");
/// tổng độ dài các kịch bản đưa vào prompt mỗi lượt
const MAX_CHARS: usize = 2600;

fn ket_cuc_label(k: &str) -> &str {
    match k {
        "dong_y_buoc_tiep" => "khách đồng ý bước tiếp",
        "tu_choi" => "khách từ chối",
        "chua_quyet_dinh" => "khách chưa quyết định",
        "can_bang_chung" => "khách cần thêm bằng chứng",
        "chot_co_dieu_kien" => "khách muốn chốt có điều kiện",
        other => other,
    }
}

/// Đọc kho kịch bản thành các diễn biến.
pub fn parse(text: &str) -> Vec<Unit> {
    let mut out = vec![];
    for line in text.lines() {
        let Ok(r) = serde_json::from_str::<Value>(line) else { continue };
        let id = r["id"].as_str().unwrap_or("").to_string();
        let title = [r["nhom"].as_str().unwrap_or(""), r["chu_de"].as_str().unwrap_or("")]
            .iter()
            .filter(|x| !x.trim().is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(" — ");
        match r["loai"].as_str().unwrap_or("") {
            "hoi_thoai_nhanh" => {
                for b in r["dien_bien"].as_array().into_iter().flatten() {
                    let (Some(t), Some(q)) = (b["van_ban"].as_str(), b["truy_van"].as_str()) else { continue };
                    out.push(Unit {
                        group: id.clone(),
                        label: format!("{title} ({})", ket_cuc_label(b["ket_cuc"].as_str().unwrap_or(""))),
                        text: t.to_string(),
                        query: q.to_string(),
                    });
                }
            }
            _ => {
                let (Some(t), Some(q)) = (r["van_ban"].as_str(), r["truy_van"].as_str()) else { continue };
                out.push(Unit { group: id.clone(), label: title.clone(), text: t.to_string(), query: q.to_string() });
            }
        }
    }
    out.retain(|u| !u.text.trim().is_empty() && !u.query.trim().is_empty());
    out
}

fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn index_path() -> std::path::PathBuf {
    data_root().join("kich-ban-index.json")
}

/// Nạp kho (một lần) và vector đã lưu nếu khớp.
fn ensure_loaded(model: &str) {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_some() {
        return;
    }
    let user = std::fs::read_to_string(data_root().join("kich-ban.jsonl")).ok();
    let units = parse(user.as_deref().unwrap_or(BUILTIN));
    let hash = fnv(&units.iter().map(|u| u.query.as_str()).collect::<Vec<_>>().join("\n"));
    let tokens = units.iter().map(|u| normalize::tokens(&u.query)).collect();
    let vectors = std::fs::read_to_string(index_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Index>(&s).ok())
        .filter(|ix| ix.hash == hash && ix.model == model && ix.vectors.len() == units.len())
        .map(|ix| ix.vectors);
    log(&format!(
        "Kho kịch bản: {} diễn biến{}",
        units.len(),
        if vectors.is_some() { " (đã có vector)" } else { " — chưa có vector, sẽ tính nền; trong lúc chờ tìm theo từ khóa" }
    ));
    *g = Some(State { units, tokens, vectors, hash, building: false });
}

/// Tính vector cho kho ở luồng nền (một lần; bge-m3 chạy CPU nên không đụng model chat).
fn build_in_background(url: &str, model: &str) {
    let (texts, hash) = {
        let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = g.as_mut() else { return };
        if s.vectors.is_some() || s.building || s.units.is_empty() {
            return;
        }
        s.building = true;
        (s.units.iter().map(|u| u.query.clone()).collect::<Vec<_>>(), s.hash)
    };
    let (url, model) = (url.to_string(), model.to_string());
    std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let r = embed::embed_many(&url, &model, &texts, |_, _| {});
        let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = g.as_mut() else { return };
        s.building = false;
        match r {
            Ok(v) if v.len() == s.units.len() && s.hash == hash => {
                let ix = Index { model: model.clone(), hash, vectors: v.clone() };
                if let Ok(j) = serde_json::to_string(&ix) {
                    let _ = std::fs::write(index_path(), j);
                }
                s.vectors = Some(v);
                log(&format!("Kho kịch bản: đã tính vector {} diễn biến ({} giây)", texts.len(), started.elapsed().as_secs()));
            }
            Ok(_) => log("Kho kịch bản: số vector không khớp, bỏ qua"),
            Err(e) => log(&format!("Kho kịch bản: chưa tính được vector ({e}) — tạm tìm theo từ khóa")),
        }
    });
}

/// Số chữ mang nội dung (bỏ xưng hô, chào, cảm ơn, từ đệm): "cảm ơn em nhé" = 0, "giá cao quá" = 3.
fn content_words(q: &str) -> usize {
    const FILLER: [&str; 30] = [
        "em", "anh", "chị", "ơi", "nhé", "nha", "nhá", "ạ", "dạ", "vâng", "ừ", "uh", "ok", "oke", "okay", "à", "ha", "hi",
        "chào", "xin", "cảm", "ơn", "cám", "thanks", "thank", "nhiều", "luôn", "bạn", "mình", "the",
    ];
    q.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty() && !FILLER.contains(&w.to_lowercase().as_str())).count()
}

/// Ngưỡng cosine bge-m3 (như Database dự án: câu đúng ~0,49–0,61, lạc đề ~0,36–0,39).
const MIN_COS: f32 = 0.47;

/// Tìm tối đa `k` diễn biến (mỗi tình huống một diễn biến) giống tin của khách nhất.
pub fn find(query: &str, url: &str, model: &str, k: usize) -> Vec<Unit> {
    // "ok em", "chào em", "dạ": không có tình huống gì để xử lý
    if query.trim().is_empty() || k == 0 || content_words(query) < 2 {
        return vec![];
    }
    ensure_loaded(model);
    build_in_background(url, model);
    let (units, tokens, vectors) = {
        let g = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = g.as_ref() else { return vec![] };
        (s.units.clone(), s.tokens.clone(), s.vectors.clone())
    };
    // tin quá ngắn ("chào em", "ok"): chỉ lấy kịch bản khi rất khớp
    let min_cos = if normalize::word_count(query) < 4 { 0.62 } else { MIN_COS };
    let hits: Vec<(usize, f32)> = match vectors.as_ref().and_then(|v| embed::embed_one(url, model, query).ok().map(|q| (v, q))) {
        Some((vecs, qv)) => search::hybrid(&qv, query, vecs, &tokens, k * 6, min_cos)
            .into_iter()
            // khớp từ khóa lẻ mà nghĩa xa (cosine thấp) thì bỏ — tránh đưa kịch bản lạc đề
            .filter(|h| h.cosine >= min_cos || (h.bm25 > 0.0 && h.cosine >= min_cos - 0.05))
            .map(|h| (h.index, h.cosine))
            .collect(),
        None => {
            // chưa có vector: chỉ BM25, đòi điểm đủ cao
            let bm = search::bm25_scores(query, &tokens);
            let mut idx: Vec<usize> = (0..bm.len()).filter(|&i| bm[i] >= 6.0).collect();
            idx.sort_by(|&a, &b| bm[b].partial_cmp(&bm[a]).unwrap_or(std::cmp::Ordering::Equal));
            idx.into_iter().map(|i| (i, 0.0)).collect()
        }
    };
    let mut out: Vec<Unit> = vec![];
    let mut used = 0usize;
    for (i, _) in hits {
        let u = &units[i];
        // mỗi tình huống một diễn biến; cùng một chủ đề tối đa 2 (để AI có thêm góc xử lý khác)
        let topic = |x: &Unit| x.label.split(" (").next().unwrap_or("").trim().to_lowercase();
        if out.iter().any(|x| x.group == u.group) || out.iter().filter(|x| topic(x) == topic(u)).count() >= 2 {
            continue;
        }
        if used + u.text.chars().count() > MAX_CHARS && !out.is_empty() {
            continue;
        }
        used += u.text.chars().count();
        out.push(u.clone());
        if out.len() >= k {
            break;
        }
    }
    out
}

/// Mục đưa vào prompt.
pub fn section(units: &[Unit]) -> String {
    let mut s = String::from(
        "\n# NGUYÊN TẮC TƯ VẤN (rút từ tài liệu huấn luyện sale)\n\
         - Xác định mục đích mua (ở / đầu tư / cho thuê) và điều khách đang lo TRƯỚC khi chào sản phẩm; khách chưa nói đủ thì hỏi, \
         không tự giả định đã hiểu.\n\
         - Khách phản đối (giá cao, chưa tin, để hỏi người nhà, so với chỗ khác): KHÔNG cãi, KHÔNG ép — hỏi lại đúng điểm khách \
         đang so / đang lo, rồi đưa căn cứ (bảng so sánh, tài liệu, số liệu từ RAG) và đề xuất MỘT bước nhỏ.\n\
         - Biến đặc điểm thành lợi ích cụ thể cho khách (căn góc → thoáng, riêng tư; thanh toán theo tiến độ → chủ động dòng vốn).\n\
         - Không hứa tăng giá, lợi nhuận, khan hiếm khi không có căn cứ; điều chưa xác minh thì nói em sẽ kiểm tra.\n\
         - Khách từ chối / không quan tâm: tôn trọng, chào nhẹ nhàng, để ngỏ — không nhắn dồn.\n\
         - Mỗi lượt hướng tới một hành động tiếp theo phù hợp: xem hình, mặt bằng, bảng tính tài chính, gọi điện, xem nhà.\n",
    );
    if units.is_empty() {
        return s;
    }
    s.push_str(
        "\n# KỊCH BẢN XỬ LÝ TÌNH HUỐNG TƯƠNG TỰ (sale giỏi đã xử lý thế này — học CÁCH xử lý: hỏi lại chỗ nào, đồng cảm ra sao, \
         đưa căn cứ gì, mời bước nhỏ nào. KHÔNG chép nguyên văn, viết lại theo giọng Zalo của bạn và đúng ngữ cảnh khách này. \
         Sản phẩm, con số, ô [SỐ TIỀN] / [DIỆN TÍCH] / [TỶ LỆ] trong kịch bản là GIẢ ĐỊNH — TUYỆT ĐỐI không dùng; dữ kiện chỉ lấy \
         từ RAG_CONTEXT / HỒ SƠ / LỊCH SỬ. Kịch bản không hợp với khách này thì bỏ qua.)\n",
    );
    for (i, u) in units.iter().enumerate() {
        s.push_str(&format!("--- Kịch bản {}:\n{}\n", i + 1, u.text.trim()));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_parses() {
        let u = parse(BUILTIN);
        assert!(u.len() > 200, "{}", u.len());
        // tình huống nhiều kết cục tách thành nhiều diễn biến cùng nhóm
        let g: Vec<&Unit> = u.iter().filter(|x| x.group == "s100-01").collect();
        assert!(g.len() >= 3);
        assert!(g.iter().all(|x| x.text.contains("Khách:") && x.text.contains("Em:")));
        // không còn số tiền thật trong kịch bản (đã che)
        assert!(!u.iter().any(|x| x.text.contains(" tỷ") && x.text.chars().any(|c| c.is_ascii_digit()) && x.text.contains("tỷ đồng")));
    }

    #[test]
    fn filler() {
        assert_eq!(content_words("em ơi cảm ơn em nhé"), 0);
        assert_eq!(content_words("Chào em"), 0);
        assert_eq!(content_words("giá cao quá"), 3);
        assert_eq!(content_words("thôi để sau đi"), 4);
    }

    #[test]
    fn keyword_fallback() {
        // chưa có vector: BM25 vẫn tìm ra tình huống "giá cao"
        let u = parse(BUILTIN);
        let tokens: Vec<Vec<String>> = u.iter().map(|x| normalize::tokens(&x.query)).collect();
        let bm = search::bm25_scores("giá cao quá em ơi", &tokens);
        let best = (0..bm.len()).max_by(|&a, &b| bm[a].partial_cmp(&bm[b]).unwrap()).unwrap();
        assert!(u[best].label.to_lowercase().contains("giá"), "{}", u[best].label);
    }

    /// Gọi Ollama thật (bge-m3): `MLC_Q="để anh hỏi vợ đã" cargo test live_playbook -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_playbook() {
        let conn = crate::ai::AiConfig::load().connection;
        for q in std::env::var("MLC_Q").unwrap_or_else(|_| "giá cao quá|để anh bàn với vợ đã|pháp lý sao em, có sổ chưa|chào em".into()).split('|') {
            let found = find(q, &conn.ollama_url, &conn.embed_model, 3);
            if STATE.lock().unwrap().as_ref().map_or(false, |s| s.vectors.is_none()) {
                // chờ tính vector xong rồi tìm lại
                for _ in 0..600 {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    if STATE.lock().unwrap().as_ref().map_or(true, |s| s.vectors.is_some() || !s.building) {
                        break;
                    }
                }
            }
            let found = if found.is_empty() { find(q, &conn.ollama_url, &conn.embed_model, 3) } else { find(q, &conn.ollama_url, &conn.embed_model, 3) };
            println!("=== \"{q}\": {}", found.iter().map(|u| u.label.as_str()).collect::<Vec<_>>().join(" | "));
        }
    }
}

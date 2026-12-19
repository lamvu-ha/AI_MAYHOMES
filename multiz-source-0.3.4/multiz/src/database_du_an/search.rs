//! Truy xuất lai (hybrid retrieval): ngữ nghĩa (cosine trên vector bge-m3) + từ khóa (BM25),
//! trộn thứ hạng bằng Reciprocal Rank Fusion (RRF).
//!
//! - Vector bắt được câu hỏi diễn đạt khác tài liệu ("bao nhiêu tiền" ~ "giá bán").
//! - BM25 bắt chính xác mã căn, tên riêng, số liệu ("S2.05", "2PN", "36ha") mà vector hay bỏ sót.

use std::collections::{HashMap, HashSet};

use super::embed::dot;
use super::normalize::tokens;

#[derive(Debug, Clone)]
pub struct Hit {
    /// vị trí chunk trong dự án
    pub index: usize,
    /// cosine với câu hỏi (−1…1)
    pub cosine: f32,
    pub bm25: f32,
    pub fused: f32,
}

const K1: f32 = 1.2;
const B: f32 = 0.75;
/// hằng số RRF chuẩn
const RRF_K: f32 = 60.0;

/// BM25 của mọi chunk với câu hỏi.
pub fn bm25_scores(query: &str, docs: &[Vec<String>]) -> Vec<f32> {
    let q: HashSet<String> = tokens(query).into_iter().collect();
    if q.is_empty() || docs.is_empty() {
        return vec![0.0; docs.len()];
    }
    let n = docs.len() as f32;
    let avgdl = docs.iter().map(|d| d.len()).sum::<usize>() as f32 / n.max(1.0);
    let mut df: HashMap<&str, usize> = HashMap::new();
    for d in docs {
        let uniq: HashSet<&str> = d.iter().map(|s| s.as_str()).collect();
        for t in uniq {
            if q.contains(t) {
                *df.entry(t).or_default() += 1;
            }
        }
    }
    docs.iter()
        .map(|d| {
            let mut tf: HashMap<&str, usize> = HashMap::new();
            for t in d {
                if q.contains(t.as_str()) {
                    *tf.entry(t.as_str()).or_default() += 1;
                }
            }
            let dl = d.len() as f32;
            tf.iter()
                .map(|(t, &f)| {
                    let n_t = *df.get(t).unwrap_or(&0) as f32;
                    let idf = ((n - n_t + 0.5) / (n_t + 0.5) + 1.0).ln();
                    let f = f as f32;
                    // cặp âm tiết khớp đáng giá hơn âm tiết lẻ
                    let w = if t.contains(' ') { 1.5 } else { 1.0 };
                    w * idf * f * (K1 + 1.0) / (f + K1 * (1.0 - B + B * dl / avgdl.max(1.0)))
                })
                .sum()
        })
        .collect()
}

/// Tìm top `k` chunk. `vectors[i]` ứng với `doc_tokens[i]`. `min_cosine`: dưới ngưỡng này và
/// không khớp từ khóa nào thì coi là không liên quan.
pub fn hybrid(query_vec: &[f32], query: &str, vectors: &[Vec<f32>], doc_tokens: &[Vec<String>], k: usize, min_cosine: f32) -> Vec<Hit> {
    let n = vectors.len().min(doc_tokens.len());
    if n == 0 {
        return vec![];
    }
    let cos: Vec<f32> = (0..n).map(|i| dot(query_vec, &vectors[i])).collect();
    let bm = bm25_scores(query, &doc_tokens[..n]);

    let rank = |scores: &[f32]| -> Vec<usize> {
        let mut idx: Vec<usize> = (0..scores.len()).collect();
        idx.sort_by(|&a, &b| scores[b].partial_cmp(&scores[a]).unwrap_or(std::cmp::Ordering::Equal));
        idx
    };
    let mut fused = vec![0f32; n];
    for (r, &i) in rank(&cos).iter().enumerate() {
        fused[i] += 1.0 / (RRF_K + r as f32 + 1.0);
    }
    for (r, &i) in rank(&bm).iter().enumerate() {
        if bm[i] > 0.0 {
            fused[i] += 1.0 / (RRF_K + r as f32 + 1.0);
        }
    }
    let mut hits: Vec<Hit> = (0..n)
        .filter(|&i| cos[i] >= min_cosine || bm[i] > 0.0)
        .map(|i| Hit { index: i, cosine: cos[i], bm25: bm[i], fused: fused[i] })
        .collect();
    hits.sort_by(|a, b| b.fused.partial_cmp(&a.fused).unwrap_or(std::cmp::Ordering::Equal));
    hits.truncate(k);
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bm25_prefers_exact_terms() {
        let docs: Vec<Vec<String>> = ["Căn hộ 2PN diện tích 65m2", "Tiện ích công viên 36ha", "Giá căn 2PN từ 3 tỷ"]
            .iter()
            .map(|d| tokens(d))
            .collect();
        let s = bm25_scores("giá căn 2PN", &docs);
        assert!(s[2] > s[0] && s[0] > s[1], "{s:?}");
    }
}

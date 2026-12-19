//! Tạo vector (embedding) bằng Ollama `/api/embed` — mặc định model bge-m3 (đa ngôn ngữ, tốt cho tiếng Việt).

use std::time::Duration;

use serde_json::{json, Value};

/// Số đoạn gửi mỗi lần gọi Ollama.
const BATCH: usize = 16;

/// Chuẩn hóa vector về độ dài 1 (khi đó cosine = tích vô hướng).
pub fn unit(mut v: Vec<f32>) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        for x in &mut v {
            *x /= n;
        }
    }
    v
}

pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Embed nhiều đoạn; `progress(đã xong, tổng)` được gọi sau mỗi lô.
pub fn embed_many(
    ollama_url: &str,
    model: &str,
    texts: &[String],
    mut progress: impl FnMut(usize, usize),
) -> Result<Vec<Vec<f32>>, String> {
    let url = format!("{}/api/embed", ollama_url.trim().trim_end_matches('/'));
    let mut out: Vec<Vec<f32>> = Vec::with_capacity(texts.len());
    for batch in texts.chunks(BATCH) {
        // num_gpu = 0: chạy model embedding bằng CPU (nhỏ, vẫn nhanh) để không chiếm VRAM —
        // nạp lên GPU sẽ khiến Ollama gỡ model chat lớn (gpt-oss) ra, mất ~5 phút nạp lại.
        let body = json!({ "model": model, "input": batch, "truncate": true, "options": { "num_gpu": 0 } });
        // lần đầu có thể phải nạp model embedding
        let (st, resp) = crate::http::post_json(&url, &body.to_string(), Duration::from_secs(600))?;
        if st != 200 {
            return Err(format!("Ollama embed trả về {st}: {}", resp.chars().take(200).collect::<String>()));
        }
        let v: Value = serde_json::from_str(&resp).map_err(|e| e.to_string())?;
        let arr = v["embeddings"].as_array().ok_or("Ollama không trả về embeddings")?;
        if arr.len() != batch.len() {
            return Err("Số vector trả về không khớp số đoạn".into());
        }
        for e in arr {
            let vec: Vec<f32> = e.as_array().ok_or("vector lỗi")?.iter().map(|x| x.as_f64().unwrap_or(0.0) as f32).collect();
            out.push(unit(vec));
        }
        progress(out.len(), texts.len());
    }
    Ok(out)
}

pub fn embed_one(ollama_url: &str, model: &str, text: &str) -> Result<Vec<f32>, String> {
    embed_many(ollama_url, model, &[text.to_string()], |_, _| {})?.pop().ok_or_else(|| "không có vector".into())
}

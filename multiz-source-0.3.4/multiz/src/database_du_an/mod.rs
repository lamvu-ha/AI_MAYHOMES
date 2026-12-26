//! Database dự án — kho tài liệu cho trợ lý AI (RAG).
//!
//! Luồng nạp (ingestion):  văn bản dán vào → `normalize` (NFC, dọn rác) → `chunker` (chia theo cấu trúc,
//!                          chồng lấn) → `embed` (bge-m3 qua Ollama) → `store` (project.json + vectors.bin)
//! Luồng truy xuất:        câu hỏi → embed → `search::hybrid` (cosine + BM25, trộn RRF) → top chunk
//!                          → định dạng thành RAG_CONTEXT cho prompt.

pub mod chunker;
pub mod embed;
pub mod normalize;
pub mod search;
pub mod store;

pub use store::Project;

use crate::util::log;

/// Văn bản dùng để tạo vector / tìm từ khóa cho một chunk: kèm tên tài liệu và mục.
fn index_text(title: &str, c: &store::StoredChunk) -> String {
    let mut s = String::new();
    if !title.is_empty() {
        s.push_str(&format!("Tài liệu: {title}\n"));
    }
    if !c.section.is_empty() {
        s.push_str(&format!("Mục: {}\n", c.section));
    }
    s.push_str(&c.text);
    s
}

/// Đọc dự án để thêm / sửa tài liệu; báo lỗi nếu vector hiện có không dùng chung được với `embed_model`.
fn load_for_write(project_id: &str, embed_model: &str) -> Result<Project, String> {
    let p = store::load(project_id).ok_or("Không đọc được dự án")?;
    if !p.chunks.is_empty() && p.vectors.len() != p.chunks.len() {
        return Err("Dữ liệu vector của dự án bị lệch — hãy xóa và tạo lại dự án.".into());
    }
    if !p.embed_model.is_empty() && p.embed_model != embed_model {
        return Err(format!(
            "Dự án đã tạo vector bằng model \"{}\", khác model hiện tại \"{embed_model}\".",
            p.embed_model
        ));
    }
    Ok(p)
}

fn split(doc_id: &str, clean: &str) -> Vec<store::StoredChunk> {
    chunker::chunk(clean, chunker::Options::default())
        .into_iter()
        .enumerate()
        .map(|(i, c)| store::StoredChunk { doc_id: doc_id.to_string(), idx: i, section: c.section, text: c.text })
        .collect()
}

/// Ghi nhận số chiều vector mới vào dự án (phải khớp vector đã có).
fn set_dim(p: &mut Project, vecs: &[Vec<f32>]) -> Result<(), String> {
    if let Some(v) = vecs.first() {
        if p.dim != 0 && p.dim != v.len() {
            return Err("Kích thước vector không khớp dự án.".into());
        }
        p.dim = v.len();
    }
    Ok(())
}

/// Thêm một tài liệu vào dự án. `progress(thông báo)` để hiện tiến độ. Trả về số chunk tạo ra.
pub fn add_document(
    project_id: &str,
    title: &str,
    text: &str,
    ollama_url: &str,
    embed_model: &str,
    mut progress: impl FnMut(String),
) -> Result<usize, String> {
    let mut p = load_for_write(project_id, embed_model)?;
    progress("Đang chuẩn hóa văn bản…".into());
    let clean = normalize::clean_text(text);
    if clean.trim().is_empty() {
        return Err("Văn bản trống.".into());
    }
    let mut doc = store::Document {
        id: format!("doc{}", crate::util::new_id().trim_start_matches("acc")),
        title: if title.trim().is_empty() { format!("Tài liệu {}", p.documents.len() + 1) } else { title.trim().to_string() },
        chars: clean.chars().count(),
        added_at: crate::memory::now_str(),
        ..Default::default()
    };
    let new_chunks = split(&doc.id, &clean);
    progress(format!("Đã chia {} chunk, đang tạo vector bằng {embed_model}…", new_chunks.len()));
    let texts: Vec<String> = new_chunks.iter().map(|c| index_text(&doc.title, c)).collect();
    let vecs = embed::embed_many(ollama_url, embed_model, &texts, |done, total| {
        progress(format!("Đang tạo vector {done}/{total}…"))
    })?;
    set_dim(&mut p, &vecs)?;
    let n = new_chunks.len();
    doc.source = store::write_source(project_id, &doc.id, &clean)?;
    p.documents.push(doc.clone());
    p.chunks.extend(new_chunks);
    p.vectors.extend(vecs);
    p.embed_model = embed_model.to_string();
    p.updated_at = crate::memory::now_str();
    store::save(&p)?;
    log(&format!("Database dự án \"{}\": thêm \"{}\" — {} chunk", p.name, doc.title, n));
    Ok(n)
}

/// Văn bản của một tài liệu để mở ra sửa.
pub struct DocText {
    pub title: String,
    pub text: String,
    /// true: tài liệu thêm từ bản cũ, không còn văn bản gốc nên được ghép lại từ các chunk
    pub rebuilt: bool,
}

pub fn document_text(project_id: &str, doc_id: &str) -> Option<DocText> {
    let p = store::load_meta(project_id)?;
    let doc = p.documents.iter().find(|d| d.id == doc_id)?;
    if let Some(text) = store::read_source(project_id, &doc.source) {
        return Some(DocText { title: doc.title.clone(), text, rebuilt: false });
    }
    let mut chunks: Vec<&store::StoredChunk> = p.chunks.iter().filter(|c| c.doc_id == doc_id).collect();
    chunks.sort_by_key(|c| c.idx);
    let text = chunker::rebuild(chunks.iter().map(|c| (c.section.as_str(), c.text.as_str())), chunker::Options::default());
    Some(DocText { title: doc.title.clone(), text, rebuilt: true })
}

/// Sửa tiêu đề / nội dung một tài liệu, giữ nguyên chỗ của nó trong dự án. Chunk không đổi thì dùng lại vector cũ.
/// Trả về (tổng số chunk, số chunk phải tạo vector lại). Lỗi giữa chừng thì tài liệu cũ còn nguyên.
pub fn update_document(
    project_id: &str,
    doc_id: &str,
    title: &str,
    text: &str,
    ollama_url: &str,
    embed_model: &str,
    mut progress: impl FnMut(String),
) -> Result<(usize, usize), String> {
    let title = title.trim();
    if title.is_empty() {
        return Err("Hãy nhập tiêu đề tài liệu.".into());
    }
    let clean = normalize::clean_text(text);
    let chunks = split(doc_id, &clean);
    if chunks.is_empty() {
        return Err("Tài liệu chưa có nội dung. Muốn bỏ hẳn tài liệu thì dùng nút Xóa tài liệu.".into());
    }
    let p = load_for_write(project_id, embed_model)?;
    let old_title = p.doc_title(doc_id);
    let known: std::collections::HashMap<String, &Vec<f32>> =
        p.chunks.iter().zip(&p.vectors).filter(|(c, _)| c.doc_id == doc_id).map(|(c, v)| (index_text(old_title, c), v)).collect();
    let texts: Vec<String> = chunks.iter().map(|c| index_text(title, c)).collect();
    let missing: Vec<String> = texts.iter().filter(|t| !known.contains_key(*t)).cloned().collect();
    progress(format!("{} chunk, cần tạo lại vector cho {} chunk…", chunks.len(), missing.len()));
    let fresh = embed::embed_many(ollama_url, embed_model, &missing, |done, total| {
        progress(format!("Đang tạo vector {done}/{total}…"))
    })?;
    let mut fresh_it = fresh.iter();
    let vecs: Vec<Vec<f32>> =
        texts.iter().map(|t| known.get(t).copied().or_else(|| fresh_it.next()).cloned().unwrap_or_default()).collect();

    // tạo vector có thể mất vài phút: đọc lại dự án rồi mới thay
    let mut p = load_for_write(project_id, embed_model)?;
    set_dim(&mut p, &fresh)?;
    let Some(di) = p.documents.iter().position(|d| d.id == doc_id) else {
        return Err("Tài liệu này không còn trong dự án.".into());
    };
    let at = p.chunks.iter().position(|c| c.doc_id == doc_id).unwrap_or(p.chunks.len());
    let n = chunks.len();
    drop_chunks(&mut p, doc_id);
    p.chunks.splice(at..at, chunks);
    p.vectors.splice(at..at, vecs);
    let now = crate::memory::now_str();
    let source = store::write_source(project_id, doc_id, &clean)?;
    let doc = &mut p.documents[di];
    doc.title = title.to_string();
    doc.chars = clean.chars().count();
    doc.edited_at = now.clone();
    let old_source = std::mem::replace(&mut doc.source, source);
    p.embed_model = embed_model.to_string();
    p.updated_at = now;
    store::save(&p)?;
    store::remove_source(project_id, &old_source);
    log(&format!("Database dự án \"{}\": sửa \"{title}\" — {n} chunk, tạo lại vector {}", p.name, missing.len()));
    Ok((n, missing.len()))
}

/// Bỏ các chunk (và vector đi kèm) của một tài liệu.
fn drop_chunks(p: &mut Project, doc_id: &str) {
    let keep: Vec<bool> = p.chunks.iter().map(|c| c.doc_id != doc_id).collect();
    if p.vectors.len() == p.chunks.len() {
        let mut k = keep.iter();
        p.vectors.retain(|_| *k.next().unwrap_or(&true));
    }
    p.chunks.retain(|c| c.doc_id != doc_id);
}

pub fn remove_document(project_id: &str, doc_id: &str) -> Result<(), String> {
    let mut p = store::load(project_id).ok_or("Không đọc được dự án")?;
    drop_chunks(&mut p, doc_id);
    let source = p.documents.iter().find(|d| d.id == doc_id).map(|d| d.source.clone()).unwrap_or_default();
    p.documents.retain(|d| d.id != doc_id);
    p.updated_at = crate::memory::now_str();
    store::save(&p)?;
    store::remove_source(project_id, &source);
    Ok(())
}

/// Một kết quả truy xuất.
pub struct Found {
    /// tên dự án (để AI biết đoạn này thuộc dự án nào khi tài khoản dùng nhiều dự án)
    pub project: String,
    pub title: String,
    pub section: String,
    pub text: String,
    pub cosine: f32,
    pub bm25: f32,
}

/// Tìm các chunk liên quan nhất tới câu hỏi.
pub fn retrieve(project_id: &str, query: &str, ollama_url: &str, embed_model: &str, k: usize) -> Result<Vec<Found>, String> {
    let p = store::load(project_id).ok_or("Không đọc được dự án")?;
    if p.chunks.is_empty() {
        return Ok(vec![]);
    }
    if p.vectors.len() != p.chunks.len() {
        return Err("Dự án chưa có vector đầy đủ.".into());
    }
    let model = if p.embed_model.is_empty() { embed_model } else { p.embed_model.as_str() };
    let qv = embed::embed_one(ollama_url, model, query)?;
    let tokens: Vec<Vec<String>> = p.chunks.iter().map(|c| normalize::tokens(&index_text(p.doc_title(&c.doc_id), c))).collect();
    // bge-m3: thử thực tế câu đúng ~0,49–0,61, câu lạc đề ~0,36–0,39 -> ngưỡng 0,45
    let hits = search::hybrid(&qv, query, &p.vectors, &tokens, k, 0.45);
    Ok(hits
        .into_iter()
        .map(|h| {
            let c = &p.chunks[h.index];
            Found {
                project: p.name.clone(),
                title: p.doc_title(&c.doc_id).to_string(),
                section: c.section.clone(),
                text: c.text.clone(),
                cosine: h.cosine,
                bm25: h.bm25,
            }
        })
        .collect())
}

/// Tìm trong nhiều dự án cùng lúc: mỗi dự án lấy `k` đoạn, gộp lại xếp theo độ khớp, giữ `k` đoạn tốt nhất.
/// Dự án lỗi (ví dụ chưa có vector) được bỏ qua; chỉ báo lỗi khi mọi dự án đều lỗi.
pub fn retrieve_many(project_ids: &[String], query: &str, ollama_url: &str, embed_model: &str, k: usize) -> Result<Vec<Found>, String> {
    let mut all: Vec<Found> = vec![];
    let mut errors: Vec<String> = vec![];
    for id in project_ids {
        match retrieve(id, query, ollama_url, embed_model, k) {
            Ok(f) => all.extend(f),
            Err(e) => errors.push(e),
        }
    }
    if all.is_empty() && !errors.is_empty() && errors.len() == project_ids.len() {
        return Err(errors.join("; "));
    }
    // ưu tiên đoạn vừa khớp nghĩa vừa khớp từ khóa
    all.sort_by(|a, b| {
        let sa = a.cosine + if a.bm25 > 0.0 { 0.05 } else { 0.0 };
        let sb = b.cosine + if b.bm25 > 0.0 { 0.05 } else { 0.0 };
        sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
    });
    all.truncate(k);
    Ok(all)
}

/// Định dạng kết quả thành RAG_CONTEXT (có nguồn để AI biết thông tin lấy từ đâu).
pub fn format_context(found: &[Found]) -> String {
    found
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let src = match (f.title.is_empty(), f.section.is_empty()) {
                (false, false) => format!("{} › {}", f.title, f.section),
                (false, true) => f.title.clone(),
                (true, false) => f.section.clone(),
                (true, true) => "tài liệu dự án".into(),
            };
            let src = if f.project.is_empty() { src } else { format!("dự án {} — {src}", f.project) };
            format!("[{}] (nguồn: {src})\n{}", i + 1, f.text.trim())
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chạy thật với Ollama + bge-m3: `cargo test live_rag -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_rag() {
        let doc = "DỰ ÁN VINHOMES GRAND PARK\n\
            Khu đô thị 271ha tại TP Thủ Đức, do Vinhomes phát triển.\n\n\
            I. Vị trí\n\
            Nằm trên đường Nguyễn Xiển, cách trung tâm Quận 1 khoảng 30 phút lái xe.\n\n\
            II. Tiện ích\n\
            Công viên ánh sáng 36ha, trường học liên cấp Vinschool, bệnh viện Vinmec.\n\n\
            III. Bảng giá tham khảo\n\
            Loại căn\tDiện tích\tGiá\n\
            1PN+1\t47m2\t2,4 tỷ\n\
            2PN\t65m2\t3,1 tỷ\n\
            3PN\t82m2\t4,2 tỷ\n\n\
            IV. Chính sách thanh toán\n\
            Thanh toán 15% ký hợp đồng mua bán, ngân hàng hỗ trợ vay 70%, ân hạn lãi 18 tháng.";
        let p = store::create("__test_rag__").expect("create");
        let n = add_document(&p.id, "Thông tin dự án", doc, "http://127.0.0.1:11434", "bge-m3:latest", |m| println!("  … {m}"))
            .expect("add");
        println!("CHUNKS: {n}");
        for q in ["căn hai phòng ngủ bao nhiêu tiền", "gần trường học không", "trả trước bao nhiêu phần trăm", "thời tiết hôm nay thế nào"] {
            let found = retrieve(&p.id, q, "http://127.0.0.1:11434", "bge-m3:latest", 2).expect("retrieve");
            println!("\nQ: {q}");
            for f in &found {
                println!("  cos={:.2} bm25={:.1} [{}] {}", f.cosine, f.bm25, f.section, f.text.replace('\n', " / ").chars().take(80).collect::<String>());
            }
            if found.is_empty() {
                println!("  (không có đoạn liên quan)");
            }
        }
        store::delete(&p.id).expect("delete");
    }

    /// Ghép lại mọi tài liệu đang có rồi chia lại: phải ra đúng các chunk cũ. Chỉ đọc.
    /// `cargo test live_rebuild -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_rebuild() {
        for (id, name, ..) in store::list() {
            let p = store::load_meta(&id).unwrap();
            for d in &p.documents {
                let t = document_text(&id, &d.id).unwrap();
                let new = split(&d.id, &normalize::clean_text(&t.text));
                let mut old: Vec<_> = p.chunks.iter().filter(|c| c.doc_id == d.id).collect();
                old.sort_by_key(|c| c.idx);
                let same = new.iter().zip(&old).filter(|(a, b)| a.section == b.section && a.text == b.text).count();
                println!("{name} / {}: cũ {} chunk, chia lại {}, giống {same}", d.title, old.len(), new.len());
                if let Some((a, b)) = new.iter().zip(&old).find(|(a, b)| a.section != b.section || a.text != b.text) {
                    println!("   CŨ  [{}] {:?}\n   MỚI [{}] {:?}", b.section, b.text.chars().take(200).collect::<String>(), a.section, a.text.chars().take(200).collect::<String>());
                }
            }
        }
    }

    /// Thêm → sửa → đổi tên → xóa, chạy thật với Ollama. Đặt LOCALAPPDATA sang thư mục tạm.
    /// `cargo test live_edit_document -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_edit_document() {
        let (url, model) = ("http://127.0.0.1:11434", "bge-m3:latest");
        let p = store::create("__test_sua__").expect("create");
        let doc = "I. Vị trí\nNằm trên đường Nguyễn Xiển.\n\nII. Giá bán\nCăn 2PN giá 3,1 tỷ.\n\nIII. Vay\nVay 70%, ân hạn 18 tháng.";
        add_document(&p.id, "Bảng giá", doc, url, model, |_| {}).expect("add");
        add_document(&p.id, "Khác", "Tài liệu khác, không được đụng tới.", url, model, |_| {}).expect("add 2");
        let before = store::load(&p.id).unwrap();
        let id = before.documents[0].id.clone();
        let t = document_text(&p.id, &id).unwrap();
        assert!(!t.rebuilt && t.text == doc);

        let edited = t.text.replace("3,1 tỷ", "3,5 tỷ");
        assert_eq!(update_document(&p.id, &id, "Bảng giá", &edited, url, model, |_| {}).expect("sửa"), (3, 1));
        let a = store::load(&p.id).unwrap();
        assert_eq!((a.documents.len(), a.chunks.len(), a.vectors.len()), (2, 4, 4));
        assert_eq!(a.documents[0].id, id);
        assert!(!a.documents[0].edited_at.is_empty());
        assert_eq!(document_text(&p.id, &id).unwrap().text, edited);
        assert_eq!((&a.vectors[0], &a.vectors[2], &a.vectors[3]), (&before.vectors[0], &before.vectors[2], &before.vectors[3]));
        assert_ne!(a.vectors[1], before.vectors[1]);
        let f = retrieve(&p.id, "căn 2PN giá bao nhiêu", url, model, 2).unwrap();
        assert!(f[0].text.contains("3,5 tỷ") && !f.iter().any(|x| x.text.contains("3,1 tỷ")));

        // Ollama lỗi, văn bản trống: giữ nguyên bản đang có
        assert!(update_document(&p.id, &id, "Bảng giá", "Nội dung mới", "http://127.0.0.1:9", model, |_| {}).is_err());
        assert!(update_document(&p.id, &id, "Bảng giá", " \n", url, model, |_| {}).is_err());
        assert_eq!(document_text(&p.id, &id).unwrap().text, edited);

        // đổi tên: vector có kèm tên tài liệu nên phải tạo lại hết
        assert_eq!(update_document(&p.id, &id, "Bảng giá T12", &edited, url, model, |_| {}).expect("đổi tên"), (3, 3));
        let docs = store::root().join(&p.id).join("docs");
        assert_eq!(std::fs::read_dir(&docs).unwrap().count(), 2, "file văn bản cũ phải được dọn");
        remove_document(&p.id, &id).expect("xóa");
        let z = store::load(&p.id).unwrap();
        assert_eq!((z.documents.len(), z.chunks.len(), z.vectors.len()), (1, 1, 1));
        assert_eq!(std::fs::read_dir(&docs).unwrap().count(), 1);
        store::delete(&p.id).expect("delete");
    }

    /// Bỏ phần chỉ dành cho trình xem Markdown (ảnh, đường dẫn file) trước khi nạp vào RAG:
    /// `![alt](đường dẫn)` → `[Ảnh: alt]`, dòng chú thích lặp lại alt bị bỏ, `[chữ](link)` → `chữ`.
    fn md_for_rag(md: &str) -> String {
        let img = regex_lite_img();
        let mut out: Vec<String> = vec![];
        let mut last_alt = String::new();
        for line in md.lines() {
            let t = line.trim();
            if let Some(alt) = img(t) {
                last_alt = alt.clone();
                if !alt.is_empty() {
                    out.push(format!("[Ảnh: {alt}]"));
                }
                continue;
            }
            if !last_alt.is_empty() && t == format!("*{last_alt}*") {
                last_alt.clear();
                continue;
            }
            last_alt.clear();
            out.push(strip_links(line));
        }
        out.join("\n")
    }

    /// Trả về Some(alt) nếu dòng chỉ là một ảnh Markdown.
    fn regex_lite_img() -> impl Fn(&str) -> Option<String> {
        |t: &str| {
            let rest = t.strip_prefix("![")?;
            let close = rest.find("](")?;
            if !t.ends_with(')') {
                return None;
            }
            Some(rest[..close].trim().to_string())
        }
    }

    fn strip_links(s: &str) -> String {
        let mut out = String::new();
        let mut rest = s;
        while let Some(open) = rest.find('[') {
            let after = &rest[open + 1..];
            match after.find("](") {
                Some(mid) if !after[..mid].contains('[') => {
                    let tail = &after[mid + 2..];
                    if let Some(end) = tail.find(')') {
                        out.push_str(&rest[..open]);
                        out.push_str(&after[..mid]);
                        rest = &tail[end + 1..];
                        continue;
                    }
                    out.push_str(&rest[..=open]);
                    rest = after;
                }
                _ => {
                    out.push_str(&rest[..=open]);
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        out
    }

    #[test]
    fn rag_markdown_cleanup() {
        let md = "Chữ đầu\n![Mặt bằng 2PN](a/b.jpg)\n*Mặt bằng 2PN*\n\nXem [lô A](x/lo.md) và [PDF](p.pdf).\n![](c.jpg)\n";
        assert_eq!(md_for_rag(md), "Chữ đầu\n[Ảnh: Mặt bằng 2PN]\n\nXem lô A và PDF.");
    }

    /// Nạp 3 dự án đã tải về vào Database dự án (tạo dự án nếu chưa có; tài liệu trùng tên thì bỏ qua).
    /// `cargo test live_import_projects -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_import_docs() {
        // MLC_PROJECT=<tên dự án (tạo nếu chưa có)> MLC_DOCS=<file tsv: tiêu đề \t đường dẫn .md>
        // MLC_REPLACE=1: xóa tài liệu cùng tiêu đề rồi nạp lại (cập nhật giỏ hàng)
        let name = std::env::var("MLC_PROJECT").expect("MLC_PROJECT");
        let list = std::fs::read_to_string(std::env::var("MLC_DOCS").expect("MLC_DOCS")).expect("MLC_DOCS");
        let replace = std::env::var("MLC_REPLACE").map(|v| v == "1").unwrap_or(false);
        let cfg = crate::ai::AiConfig::load();
        let (url, model) = (cfg.connection.ollama_url.clone(), cfg.connection.embed_model.clone());
        // MLC_RESET=1: xóa hẳn dự án cùng tên rồi tạo lại
        if std::env::var("MLC_RESET").map(|v| v == "1").unwrap_or(false) {
            if let Some((id, ..)) = store::list().into_iter().find(|(_, n, _, _)| *n == name) {
                store::delete(&id).expect("delete");
            }
        }
        let pid = match store::list().into_iter().find(|(_, n, _, _)| *n == name) {
            Some((id, ..)) => id,
            None => store::create(&name).expect("create").id,
        };
        for line in list.lines().filter(|l| !l.trim().is_empty()) {
            let (title, file) = line.split_once('\t').expect("dòng phải có dạng tiêu đề<TAB>đường dẫn");
            let old = store::load(&pid).and_then(|p| p.documents.iter().find(|d| d.title == title).map(|d| d.id.clone()));
            if let Some(doc) = old {
                if !replace {
                    println!("đã có \"{title}\", bỏ qua (MLC_REPLACE=1 để nạp lại)");
                    continue;
                }
                remove_document(&pid, &doc).expect("remove");
            }
            let text = std::fs::read_to_string(file.trim()).expect(file);
            let t0 = std::time::Instant::now();
            let n = add_document(&pid, title, &text, &url, &model, |_| {}).expect("add_document");
            println!("+ \"{title}\": {} ký tự → {n} chunk ({} giây)", text.chars().count(), t0.elapsed().as_secs());
        }
        let qs = std::env::var("MLC_QS").unwrap_or_else(|_| "giá căn AS48-40||căn nào dưới 6 tỷ||song lập Global Park||số tài khoản đặt cọc||phiếu tính giá TL12A-149".into());
        for q in qs.split("||").map(str::trim).filter(|q| !q.is_empty()) {
            let f = retrieve(&pid, q, &url, &model, 3).expect("retrieve");
            for (i, x) in f.iter().enumerate().skip(1) { println!("      #{} cos={:.2} [{}]", i + 1, x.cosine, x.section); }
            let top = f.first().map(|x| format!("cos={:.2} [{}] {}", x.cosine, x.section, x.text.replace('\n', " ").chars().take(100).collect::<String>()));
            println!("   Q: {q} → {}", top.unwrap_or_else(|| "(không tìm thấy)".into()));
        }
        let p = store::load(&pid).unwrap();
        println!("{pid}  {}: {} tài liệu, {} chunk", p.name, p.documents.len(), p.chunks.len());
    }

    #[test]
    #[ignore]
    fn live_import_projects() {
        let base = std::path::Path::new("D:/ollama-models/du-lieu-du-an");
        let plan: [(&str, &[(&str, &str)]); 3] = [
            (
                "Vinhomes Green Paradise Cần Giờ",
                &[
                    ("Tổng quan dự án (vinhomecangio.vn)", "vinhomes-green-paradise-can-gio.md"),
                    ("Danh sách lô Khu A – Vịnh Tiên", "vinhomes-can-gio/lo-khu-A-vinh-tien.md"),
                    ("Danh sách lô Khu B – Vịnh Ngọc", "vinhomes-can-gio/lo-khu-B-vinh-ngoc.md"),
                ],
            ),
            (
                "Vinhomes Saigon Park Hóc Môn",
                &[
                    ("Tổng quan dự án (vinhomeshocmon.vn)", "vinhomes-hoc-mon.md"),
                    ("Tin tức 11/2026", "vinhomes-hoc-mon/tin-tuc.md"),
                    ("Mẫu nhà liền kề đợt đầu", "vinhomes-hoc-mon/mau-nha-layout-dot-dau.md"),
                    ("Danh sách lô Global Park & Ivy Park", "vinhomes-hoc-mon/lo-global-ivy-park.md"),
                ],
            ),
            (
                "The Global City",
                &[
                    ("Tổng quan dự án (theglobal-city.vn)", "the-global-city.md"),
                    ("Tin tức", "the-global-city/tin-tuc.md"),
                ],
            ),
        ];
        let cfg = crate::ai::AiConfig::load();
        let (url, model) = (cfg.connection.ollama_url.clone(), cfg.connection.embed_model.clone());
        for (name, docs) in plan {
            let pid = match store::list().into_iter().find(|(_, n, _, _)| n == name) {
                Some((id, ..)) => id,
                None => store::create(name).expect("create").id,
            };
            for (title, file) in docs {
                let have = store::load(&pid).map(|p| p.documents.iter().any(|d| d.title == *title)).unwrap_or(false);
                if have {
                    println!("[{name}] đã có \"{title}\", bỏ qua");
                    continue;
                }
                let md = std::fs::read_to_string(base.join(file)).expect(file);
                let text = md_for_rag(&md);
                let t0 = std::time::Instant::now();
                let n = add_document(&pid, title, &text, &url, &model, |_| {}).expect("add_document");
                println!("[{name}] + \"{title}\": {} ký tự → {n} chunk ({} giây)", text.chars().count(), t0.elapsed().as_secs());
            }
            for q in ["giá bán bao nhiêu", "pháp lý dự án", "tiện ích nội khu"] {
                let f = retrieve(&pid, q, &url, &model, 3).expect("retrieve");
            for (i, x) in f.iter().enumerate().skip(1) { println!("      #{} cos={:.2} [{}]", i + 1, x.cosine, x.section); }
                let top = f.first().map(|x| format!("cos={:.2} [{}] {}", x.cosine, x.section, x.text.replace('\n', " ").chars().take(90).collect::<String>()));
                println!("   Q: {q} → {}", top.unwrap_or_else(|| "(không tìm thấy)".into()));
            }
        }
        for (id, name, d, c) in store::list() {
            println!("{id}  {name}: {d} tài liệu, {c} chunk");
        }
    }
}

/// (id, tên) các dự án — cho ô chọn trong Trợ lý AI.
pub fn project_names() -> Vec<(String, String)> {
    store::list().into_iter().map(|(id, name, _, _)| (id, name)).collect()
}

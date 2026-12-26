//! Lưu dự án trên đĩa: %LOCALAPPDATA%\MinhlandChat\projects\<id>\
//!   project.json — thông tin dự án, danh sách tài liệu, nội dung + mục của từng chunk
//!   vectors.bin  — vector của các chunk (f32 little-endian, nối liền, cùng thứ tự với chunks)
//!   docs\*.txt   — văn bản gốc của từng tài liệu, để mở ra sửa (tài liệu thêm trước bản 0.4.17 không có)

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::util::{data_root, valid_id};

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Document {
    pub id: String,
    pub title: String,
    pub chars: usize,
    pub added_at: String,
    /// lần sửa gần nhất (rỗng: chưa sửa)
    #[serde(skip_serializing_if = "String::is_empty")]
    pub edited_at: String,
    /// tên file văn bản gốc trong docs\ (rỗng: chưa lưu, phải ghép lại từ các chunk)
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct StoredChunk {
    pub doc_id: String,
    /// thứ tự chunk trong tài liệu
    pub idx: usize,
    pub section: String,
    pub text: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub created_at: String,
    pub updated_at: String,
    /// model tạo vector đã dùng (đổi model thì phải tạo lại vector)
    pub embed_model: String,
    pub dim: usize,
    pub documents: Vec<Document>,
    pub chunks: Vec<StoredChunk>,
    #[serde(skip)]
    pub vectors: Vec<Vec<f32>>,
}

pub fn root() -> PathBuf {
    data_root().join("projects")
}

fn dir(id: &str) -> Option<PathBuf> {
    valid_id(id).then(|| root().join(id))
}

impl Project {
    pub fn doc_title(&self, doc_id: &str) -> &str {
        self.documents.iter().find(|d| d.id == doc_id).map(|d| d.title.as_str()).unwrap_or("")
    }
    pub fn chunk_count(&self, doc_id: &str) -> usize {
        self.chunks.iter().filter(|c| c.doc_id == doc_id).count()
    }
}

/// (id, tên, số tài liệu, số chunk) của mọi dự án.
pub fn list() -> Vec<(String, String, usize, usize)> {
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(root()) {
        for e in rd.flatten() {
            let id = e.file_name().to_string_lossy().to_string();
            if let Some(p) = load_meta(&id) {
                out.push((p.id, p.name, p.documents.len(), p.chunks.len()));
            }
        }
    }
    out.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
    out
}

/// Đọc dự án không kèm vector (nhanh — để liệt kê / xem chunk).
pub fn load_meta(id: &str) -> Option<Project> {
    let d = dir(id)?;
    let s = std::fs::read_to_string(d.join("project.json")).ok()?;
    serde_json::from_str(&s).ok()
}

/// Đọc dự án kèm vector.
pub fn load(id: &str) -> Option<Project> {
    let mut p = load_meta(id)?;
    let bytes = std::fs::read(dir(id)?.join("vectors.bin")).unwrap_or_default();
    if p.dim > 0 && bytes.len() == p.dim * p.chunks.len() * 4 {
        p.vectors = bytes
            .chunks_exact(p.dim * 4)
            .map(|v| v.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
            .collect();
    }
    Some(p)
}

pub fn save(p: &Project) -> Result<(), String> {
    let d = dir(&p.id).ok_or("id dự án không hợp lệ")?;
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(p).map_err(|e| e.to_string())?;
    let mut bin: Vec<u8> = Vec::with_capacity(p.vectors.len() * p.dim * 4);
    for v in &p.vectors {
        for x in v {
            bin.extend_from_slice(&x.to_le_bytes());
        }
    }
    let (tj, tb) = (d.join("project.json.tmp"), d.join("vectors.bin.tmp"));
    std::fs::write(&tj, json).map_err(|e| e.to_string())?;
    std::fs::write(&tb, bin).map_err(|e| e.to_string())?;
    std::fs::rename(&tb, d.join("vectors.bin")).map_err(|e| e.to_string())?;
    std::fs::rename(&tj, d.join("project.json")).map_err(|e| e.to_string())?;
    Ok(())
}

fn source_path(project_id: &str, source: &str) -> Option<PathBuf> {
    valid_id(source).then_some(())?;
    Some(dir(project_id)?.join("docs").join(format!("{source}.txt")))
}

/// Ghi văn bản gốc ra file MỚI, trả về tên để đặt vào `Document::source`. Mỗi lần sửa là một file khác, nên project.json
/// luôn trỏ tới đúng văn bản đã chia chunk dù app tắt giữa chừng.
pub fn write_source(project_id: &str, doc_id: &str, text: &str) -> Result<String, String> {
    let name = format!("{doc_id}r{}", crate::util::new_id().trim_start_matches("acc"));
    let path = source_path(project_id, &name).ok_or("id tài liệu không hợp lệ")?;
    std::fs::create_dir_all(path.parent().ok_or("đường dẫn không hợp lệ")?).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| e.to_string())?;
    Ok(name)
}

pub fn read_source(project_id: &str, source: &str) -> Option<String> {
    std::fs::read_to_string(source_path(project_id, source)?).ok()
}

pub fn remove_source(project_id: &str, source: &str) {
    if let Some(p) = source_path(project_id, source) {
        let _ = std::fs::remove_file(p);
    }
}

pub fn create(name: &str) -> Result<Project, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Hãy đặt tên dự án.".into());
    }
    if list().iter().any(|(_, n, _, _)| n.eq_ignore_ascii_case(name)) {
        return Err(format!("Đã có dự án tên \"{name}\"."));
    }
    let now = crate::memory::now_str();
    let p = Project {
        id: format!("prj{}", crate::util::new_id().trim_start_matches("acc")),
        name: name.to_string(),
        created_at: now.clone(),
        updated_at: now,
        ..Default::default()
    };
    save(&p)?;
    Ok(p)
}

pub fn delete(id: &str) -> Result<(), String> {
    let d = dir(id).ok_or("id dự án không hợp lệ")?;
    std::fs::remove_dir_all(d).map_err(|e| e.to_string())
}

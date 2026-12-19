//! Kho ảnh của từng dự án: ảnh được thu nhỏ + nén JPEG khi nhập để gửi nhẹ, nhanh và không lộ thông tin EXIF/GPS.
//!
//! Lưu tại %LOCALAPPDATA%\MinhlandChat\projects\<id dự án>\
//!   images.json          — danh sách ảnh (mô tả là thứ AI dựa vào để chọn ảnh)
//!   images\<id ảnh>.jpg  — ảnh đã nén

use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use serde::{Deserialize, Serialize};
use windows_sys::core::GUID;
use windows_sys::Win32::Graphics::GdiPlus::*;
// GDI+ có hằng Status `Ok` — dùng Ok của Rust
use std::result::Result::Ok;

use crate::util::{valid_id, w};

/// cạnh dài tối đa sau khi thu nhỏ (Zalo hiển thị tối đa cỡ này; ảnh to hơn chỉ tốn dung lượng)
pub const MAX_EDGE: u32 = 1600;
/// cố giữ mỗi ảnh dưới mức này bằng cách giảm dần chất lượng JPEG
pub const TARGET_BYTES: u64 = 450 * 1024;
/// ảnh gốc lớn hơn mức này thì không nhận (tránh treo khi lỡ chọn file khổng lồ)
const MAX_SOURCE_BYTES: u64 = 60 * 1024 * 1024;
const QUALITIES: [u32; 4] = [82, 74, 66, 58];

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct ImageItem {
    pub id: String,
    /// mô tả ngắn — AI chọn ảnh theo mô tả này (trống = AI không dùng ảnh)
    pub caption: String,
    pub width: u32,
    pub height: u32,
    /// dung lượng sau khi nén
    pub bytes: u64,
    pub orig_name: String,
    pub orig_bytes: u64,
    pub added_at: String,
}

fn project_dir(project_id: &str) -> Option<PathBuf> {
    valid_id(project_id).then(|| crate::database_du_an::store::root().join(project_id))
}

fn index_path(project_id: &str) -> Option<PathBuf> {
    project_dir(project_id).map(|d| d.join("images.json"))
}

/// Đường dẫn file ảnh đã nén.
pub fn file(project_id: &str, image_id: &str) -> Option<PathBuf> {
    if !valid_id(image_id) {
        return None;
    }
    project_dir(project_id).map(|d| d.join("images").join(format!("{image_id}.jpg")))
}

pub fn list(project_id: &str) -> Vec<ImageItem> {
    index_path(project_id)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_list(project_id: &str, items: &[ImageItem]) -> Result<(), String> {
    let p = index_path(project_id).ok_or("id dự án không hợp lệ")?;
    let tmp = p.with_extension("json.tmp");
    let s = serde_json::to_string_pretty(items).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, s).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &p).map_err(|e| e.to_string())
}

/// Ảnh AI được phép chọn: có mô tả và file còn trên đĩa.
/// Đường dẫn ảnh `image_id` trong bất kỳ dự án nào của danh sách.
pub fn file_any(project_ids: &[String], image_id: &str) -> Option<PathBuf> {
    project_ids.iter().filter_map(|p| file(p, image_id)).find(|p| p.is_file())
}

/// Ảnh dùng được của nhiều dự án (giữ thứ tự dự án).
pub fn usable_many(project_ids: &[String]) -> Vec<ImageItem> {
    project_ids.iter().flat_map(|p| usable(p)).collect()
}

/// Mọi ảnh của nhiều dự án.
pub fn list_many(project_ids: &[String]) -> Vec<ImageItem> {
    project_ids.iter().flat_map(|p| list(p)).collect()
}

/// Xếp ảnh theo mức khớp giữa mô tả và câu khách vừa nhắn, giữ `k` ảnh đầu (ảnh không khớp giữ thứ tự cũ).
/// Từ có trong nhiều mô tả (tên dự án, "vinhomes"…) nặng ít; cặp từ ("mặt bằng", "nhà mẫu") nặng gấp đôi.
pub fn rank(items: Vec<ImageItem>, query: &str, k: usize) -> Vec<ImageItem> {
    use std::collections::{HashMap, HashSet};
    use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};
    // bỏ dấu để khách gõ không dấu ("mat bang") vẫn khớp
    let tokens = |s: &str| -> Vec<String> {
        let plain: String = s.nfd().filter(|c| !is_combining_mark(*c)).collect::<String>().replace(['đ', 'Đ'], "d");
        crate::database_du_an::normalize::tokens(&plain)
    };
    let q: HashSet<String> = tokens(query).into_iter().collect();
    if q.is_empty() || items.len() <= k {
        return items.into_iter().take(k).collect();
    }
    let toks: Vec<HashSet<String>> = items.iter().map(|i| tokens(&i.caption).into_iter().collect()).collect();
    let mut df: HashMap<&str, usize> = HashMap::new();
    for t in &toks {
        for w in t {
            *df.entry(w.as_str()).or_default() += 1;
        }
    }
    let n = items.len() as f64;
    let mut scored: Vec<(f64, usize, ImageItem)> = items
        .into_iter()
        .enumerate()
        .map(|(i, it)| {
            let sc: f64 = toks[i]
                .iter()
                .filter(|w| q.contains(*w))
                .map(|w| (n / df[w.as_str()] as f64).ln() * if w.contains(' ') { 2.0 } else { 1.0 })
                .sum();
            (sc, i, it)
        })
        .collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.cmp(&b.1)));
    scored.into_iter().take(k).map(|(_, _, it)| it).collect()
}

pub fn usable(project_id: &str) -> Vec<ImageItem> {
    list(project_id)
        .into_iter()
        .filter(|i| !i.caption.trim().is_empty() && file(project_id, &i.id).map(|f| f.is_file()).unwrap_or(false))
        .collect()
}

/// Mô tả gợi ý từ tên file; tên kiểu máy ảnh / điện thoại (IMG_2024…, DSC0001, Screenshot…) thì để trống.
pub fn caption_from_name(path: &Path) -> String {
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let lower = stem.to_lowercase();
    let camera = ["img", "dsc", "pxl", "screenshot", "zalo", "image", "photo", "received"]
        .iter()
        .any(|p| lower.starts_with(p) && lower[p.len()..].trim_start_matches(['_', '-', ' ']).starts_with(|c: char| c.is_ascii_digit()));
    let mut digits = 0;
    let mut long_number = false;
    for c in stem.chars() {
        digits = if c.is_ascii_digit() { digits + 1 } else { 0 };
        long_number |= digits >= 6;
    }
    if camera || long_number {
        return String::new();
    }
    stem.replace(['_', '-', '.'], " ").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Nhập một ảnh vào kho của dự án: thu nhỏ, nén, lưu. Trả về mục vừa thêm.
pub fn add(project_id: &str, src: &Path) -> Result<ImageItem, String> {
    let dir = project_dir(project_id).ok_or("id dự án không hợp lệ")?;
    if !dir.join("project.json").is_file() {
        return Err("Dự án không còn tồn tại.".into());
    }
    let orig_bytes = std::fs::metadata(src).map_err(|e| format!("không đọc được file: {e}"))?.len();
    if orig_bytes > MAX_SOURCE_BYTES {
        return Err(format!("file quá lớn ({})", human_size(orig_bytes)));
    }
    let img_dir = dir.join("images");
    std::fs::create_dir_all(&img_dir).map_err(|e| e.to_string())?;
    let mut items = list(project_id);
    let base = crate::util::new_id().trim_start_matches("acc").to_string();
    let mut id = format!("img{base}");
    let mut k = 1;
    while items.iter().any(|i| i.id == id) || img_dir.join(format!("{id}.jpg")).exists() {
        id = format!("img{base}{k}");
        k += 1;
    }
    let dst = img_dir.join(format!("{id}.jpg"));
    let (width, height, bytes) = compress(src, &dst)?;
    let item = ImageItem {
        id,
        caption: caption_from_name(src),
        width,
        height,
        bytes,
        orig_name: src.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
        orig_bytes,
        added_at: crate::memory::now_str(),
    };
    items.push(item.clone());
    if let Err(e) = save_list(project_id, &items) {
        let _ = std::fs::remove_file(&dst);
        return Err(e);
    }
    Ok(item)
}

pub fn remove(project_id: &str, image_id: &str) -> Result<(), String> {
    let mut items = list(project_id);
    items.retain(|i| i.id != image_id);
    save_list(project_id, &items)?;
    if let Some(f) = file(project_id, image_id) {
        let _ = std::fs::remove_file(f);
    }
    Ok(())
}

pub fn set_caption(project_id: &str, image_id: &str, caption: &str) -> Result<(), String> {
    let mut items = list(project_id);
    let it = items.iter_mut().find(|i| i.id == image_id).ok_or("Không thấy ảnh")?;
    it.caption = caption.split_whitespace().collect::<Vec<_>>().join(" ");
    save_list(project_id, &items)
}

pub fn human_size(b: u64) -> String {
    if b >= 1024 * 1024 {
        format!("{:.1} MB", b as f64 / 1048576.0)
    } else {
        format!("{} KB", (b + 1023) / 1024)
    }
}

// ---------------- nén ảnh bằng GDI+ ----------------

const PIXEL_FORMAT_24BPP_RGB: i32 = 0x0002_1808;
const PROPERTY_TAG_ORIENTATION: u32 = 0x0112;
/// {557CF401-1A04-11D3-9A73-0000F81EF32E}
const CLSID_JPEG: GUID = GUID::from_u128(0x557cf401_1a04_11d3_9a73_0000f81ef32e);
/// {1D5BE4B5-FA4A-452D-9CDD-5DB35105E7EB}
const ENCODER_QUALITY: GUID = GUID::from_u128(0x1d5be4b5_fa4a_452d_9cdd_5db35105e7eb);

struct GpImg(*mut GpImage);
impl Drop for GpImg {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { GdipDisposeImage(self.0) };
        }
    }
}

/// Hướng chụp trong EXIF -> phép xoay/lật của GDI+ để ảnh đứng đúng chiều.
unsafe fn exif_rotation(img: *mut GpImage) -> RotateFlipType {
    let mut size = 0u32;
    if GdipGetPropertyItemSize(img, PROPERTY_TAG_ORIENTATION, &mut size) != 0 || (size as usize) < std::mem::size_of::<PropertyItem>() {
        return 0;
    }
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    let item = buf.as_mut_ptr() as *mut PropertyItem;
    if GdipGetPropertyItem(img, PROPERTY_TAG_ORIENTATION, size, item) != 0 || (*item).value.is_null() || (*item).length < 2 {
        return 0;
    }
    match *((*item).value as *const u16) {
        2 => 4, // RotateNoneFlipX
        3 => 2, // Rotate180FlipNone
        4 => 6, // Rotate180FlipX
        5 => 5, // Rotate90FlipX
        6 => 1, // Rotate90FlipNone
        7 => 7, // Rotate270FlipX
        8 => 3, // Rotate270FlipNone
        _ => 0,
    }
}

unsafe fn save_jpeg(img: *mut GpImage, dst: &Path, quality: u32) -> Result<u64, String> {
    let mut q = quality;
    let params = EncoderParameters {
        Count: 1,
        Parameter: [EncoderParameter {
            Guid: ENCODER_QUALITY,
            NumberOfValues: 1,
            Type: EncoderParameterValueTypeLong as u32,
            Value: &mut q as *mut u32 as *mut core::ffi::c_void,
        }],
    };
    let tmp = dst.with_extension("tmp");
    let p = w(&tmp.to_string_lossy());
    let st = GdipSaveImageToFile(img, p.as_ptr(), &CLSID_JPEG, &params);
    if st != 0 {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("không lưu được ảnh (GDI+ {st})"));
    }
    std::fs::rename(&tmp, dst).map_err(|e| e.to_string())?;
    Ok(std::fs::metadata(dst).map(|m| m.len()).unwrap_or(0))
}

/// Đọc ảnh (JPG, PNG, BMP, GIF, TIFF), xoay đúng chiều, thu nhỏ cạnh dài về `MAX_EDGE`,
/// nền trắng cho ảnh trong suốt, lưu JPEG (bỏ toàn bộ EXIF/GPS). Trả về (rộng, cao, dung lượng).
pub fn compress(src: &Path, dst: &Path) -> Result<(u32, u32, u64), String> {
    unsafe {
        let p = w(&src.to_string_lossy());
        let mut raw: *mut GpImage = null_mut();
        if GdipLoadImageFromFile(p.as_ptr(), &mut raw) != 0 || raw.is_null() {
            let ext = src.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            return Err(if matches!(ext.as_str(), "heic" | "heif" | "webp" | "avif") {
                format!("chưa đọc được ảnh .{ext} — hãy chuyển sang JPG/PNG")
            } else {
                "không đọc được ảnh (file hỏng hoặc không phải ảnh)".into()
            });
        }
        let src_img = GpImg(raw);
        let rot = exif_rotation(src_img.0);
        if rot != 0 {
            GdipImageRotateFlip(src_img.0, rot);
        }
        let (mut iw, mut ih) = (0u32, 0u32);
        GdipGetImageWidth(src_img.0, &mut iw);
        GdipGetImageHeight(src_img.0, &mut ih);
        if iw == 0 || ih == 0 {
            return Err("ảnh rỗng".into());
        }
        let scale = (MAX_EDGE as f64 / iw.max(ih) as f64).min(1.0);
        let nw = ((iw as f64 * scale).round() as i32).max(1);
        let nh = ((ih as f64 * scale).round() as i32).max(1);

        let mut bmp: *mut GpBitmap = null_mut();
        if GdipCreateBitmapFromScan0(nw, nh, 0, PIXEL_FORMAT_24BPP_RGB, null(), &mut bmp) != 0 || bmp.is_null() {
            return Err("không đủ bộ nhớ để xử lý ảnh".into());
        }
        let out = GpImg(bmp as *mut GpImage);
        let mut g: *mut GpGraphics = null_mut();
        if GdipGetImageGraphicsContext(out.0, &mut g) != 0 || g.is_null() {
            return Err("không vẽ được ảnh".into());
        }
        GdipGraphicsClear(g, 0xFFFF_FFFF);
        GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
        GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
        // lặp mép ảnh khi lấy mẫu để viền không bị tối
        let mut attr: *mut GpImageAttributes = null_mut();
        GdipCreateImageAttributes(&mut attr);
        if !attr.is_null() {
            GdipSetImageAttributesWrapMode(attr, WrapModeTileFlipXY, 0, 0);
        }
        let st = GdipDrawImageRectRectI(g, src_img.0, 0, 0, nw, nh, 0, 0, iw as i32, ih as i32, UnitPixel, attr, 0, null_mut());
        if !attr.is_null() {
            GdipDisposeImageAttributes(attr);
        }
        GdipDeleteGraphics(g);
        if st != 0 {
            return Err(format!("không thu nhỏ được ảnh (GDI+ {st})"));
        }
        drop(src_img); // nhả file gốc
        let mut bytes = 0;
        for q in QUALITIES {
            bytes = save_jpeg(out.0, dst, q)?;
            if bytes <= TARGET_BYTES {
                break;
            }
        }
        Ok((nw as u32, nh as u32, bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rank_by_customer_question() {
        let it = |id: &str, c: &str| ImageItem { id: id.into(), caption: c.into(), ..Default::default() };
        let mut items: Vec<ImageItem> = (0..50).map(|i| it(&format!("p{i}"), &format!("Phối cảnh The Global City góc {i}"))).collect();
        items.push(it("mb", "Mặt bằng khu Soho The Global City"));
        items.push(it("nm", "Nhà mẫu căn hộ The Global City"));
        items.push(it("lo", "Layout shophouse Soho 2A-2B"));
        let r = rank(items.clone(), "cho anh xem mặt bằng soho với", 40);
        assert_eq!(r.len(), 40);
        assert_eq!(r[0].id, "mb");
        assert_eq!(r[1].id, "lo"); // "soho"
        let r = rank(items.clone(), "nha mau the nao em", 3);
        assert_eq!(r[0].id, "nm");
        // không khớp gì: giữ thứ tự cũ
        let r = rank(items, "alo", 2);
        assert_eq!((r[0].id.as_str(), r[1].id.as_str()), ("p0", "p1"));
    }

    /// Nạp ảnh hàng loạt từ file TSV "tên dự án<TAB>đường dẫn ảnh<TAB>mô tả" (bỏ qua ảnh đã có cùng tên file).
    /// `$env:MLC_IMG_MANIFEST="…tsv"; cargo test live_import_images -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_import_images() {
        crate::gfx::gdiplus_init();
        let manifest = std::env::var("MLC_IMG_MANIFEST").expect("MLC_IMG_MANIFEST");
        let projects = crate::database_du_an::project_names();
        let (mut added, mut skipped, mut failed) = (0, 0, 0);
        for line in std::fs::read_to_string(manifest).unwrap().lines().filter(|l| !l.trim().is_empty()) {
            let f: Vec<&str> = line.split('\t').collect();
            assert_eq!(f.len(), 3, "dòng sai: {line}");
            let pid = &projects.iter().find(|(_, n)| n == f[0]).unwrap_or_else(|| panic!("không có dự án {}", f[0])).0;
            let src = Path::new(f[1]);
            let name = src.file_name().unwrap().to_string_lossy().to_string();
            if list(pid).iter().any(|i| i.orig_name == name) {
                skipped += 1;
                continue;
            }
            match add(pid, src) {
                Ok(item) => {
                    set_caption(pid, &item.id, f[2]).unwrap();
                    added += 1;
                }
                Err(e) => {
                    println!("LỖI {name}: {e}");
                    failed += 1;
                }
            }
        }
        for (pid, n) in &projects {
            let l = list(pid);
            let kb: u64 = l.iter().map(|i| i.bytes).sum::<u64>() / 1024;
            println!("{n}: {} ảnh, {} có mô tả, {kb} KB", l.len(), usable(pid).len());
        }
        println!("thêm {added}, bỏ qua {skipped}, lỗi {failed}");
    }

    #[test]
    fn captions_from_file_names() {
        assert_eq!(caption_from_name(Path::new(r"C:\a\Phoi_canh-tong the.jpg")), "Phoi canh tong the");
        assert_eq!(caption_from_name(Path::new("IMG_20241103_101112.jpg")), "");
        assert_eq!(caption_from_name(Path::new("DSC0042.JPG")), "");
        assert_eq!(caption_from_name(Path::new("z5123456789012_abc.jpg")), "");
        assert_eq!(caption_from_name(Path::new("Mặt bằng tầng 5.png")), "Mặt bằng tầng 5");
        assert_eq!(caption_from_name(Path::new("image.png")), "image");
    }

    /// Nén một ảnh lớn (tạo bằng GDI+) và kiểm tra kích thước / dung lượng sau nén.
    #[test]
    fn compress_shrinks_large_image() {
        crate::gfx::gdiplus_init();
        let dir = std::env::temp_dir().join(format!("mlc-img-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("big.png");
        unsafe {
            // ảnh 4000x3000 có nhiễu (khó nén) để thử bậc giảm chất lượng
            let (wd, ht) = (4000i32, 3000i32);
            let mut px = vec![0u8; (wd * ht * 3) as usize];
            let mut x: u32 = 12345;
            for (i, b) in px.iter_mut().enumerate() {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                *b = ((i / 3) as u32 % 251) as u8 ^ (x as u8 & 0x3F);
            }
            let mut bmp: *mut GpBitmap = null_mut();
            assert_eq!(GdipCreateBitmapFromScan0(wd, ht, wd * 3, PIXEL_FORMAT_24BPP_RGB, px.as_ptr(), &mut bmp), 0);
            // PNG encoder {557CF406-1A04-11D3-9A73-0000F81EF32E}
            let png = GUID::from_u128(0x557cf406_1a04_11d3_9a73_0000f81ef32e);
            let p = w(&src.to_string_lossy());
            assert_eq!(GdipSaveImageToFile(bmp as *mut GpImage, p.as_ptr(), &png, null()), 0);
            GdipDisposeImage(bmp as *mut GpImage);
        }
        let dst = dir.join("out.jpg");
        let (wd, ht, bytes) = compress(&src, &dst).expect("compress");
        let orig = std::fs::metadata(&src).unwrap().len();
        println!("{} -> {wd}x{ht}, {}", human_size(orig), human_size(bytes));
        assert_eq!((wd, ht), (1600, 1200));
        assert!(bytes < orig / 4, "nén chưa đủ: {bytes}");
        assert_eq!(&std::fs::read(&dst).unwrap()[..2], &[0xFF, 0xD8]); // JPEG
        let _ = std::fs::remove_dir_all(&dir);
    }
}

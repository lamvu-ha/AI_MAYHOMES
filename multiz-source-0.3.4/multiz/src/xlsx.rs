//! Ghi file Excel .xlsx tối giản (một trang tính) — không cần thư viện ngoài.
//! .xlsx là file zip chứa vài file XML; ở đây các file được lưu không nén (Excel đọc bình thường).
//! Dòng đầu là tiêu đề (chữ đậm, nền xám, cố định khi cuộn, có lọc); ô chữ giữ nguyên (số điện thoại không mất số 0).

/// CRC-32 (đa thức 0xEDB88320) cho từng file trong zip.
fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

/// Zip không nén.
fn zip(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    // ngày giờ DOS cố định 2026-01-01 00:00 (Excel không dùng)
    let (time, date): (u16, u16) = (0, ((2026 - 1980) << 9) | (1 << 5) | 1);
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let off = out.len() as u32;
        let crc = crc32(data);
        let n = data.len() as u32;
        let head = |sig: u32, central_dir: bool| {
            let mut h = Vec::new();
            h.extend_from_slice(&sig.to_le_bytes());
            if central_dir {
                h.extend_from_slice(&20u16.to_le_bytes()); // phiên bản tạo
            }
            h.extend_from_slice(&20u16.to_le_bytes()); // phiên bản cần
            h.extend_from_slice(&0x0800u16.to_le_bytes()); // tên file UTF-8
            h.extend_from_slice(&0u16.to_le_bytes()); // không nén
            h.extend_from_slice(&time.to_le_bytes());
            h.extend_from_slice(&date.to_le_bytes());
            h.extend_from_slice(&crc.to_le_bytes());
            h.extend_from_slice(&n.to_le_bytes());
            h.extend_from_slice(&n.to_le_bytes());
            h.extend_from_slice(&(name.len() as u16).to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes()); // extra
            if central_dir {
                h.extend_from_slice(&0u16.to_le_bytes()); // comment
                h.extend_from_slice(&0u16.to_le_bytes()); // đĩa
                h.extend_from_slice(&0u16.to_le_bytes()); // thuộc tính trong
                h.extend_from_slice(&0u32.to_le_bytes()); // thuộc tính ngoài
                h.extend_from_slice(&off.to_le_bytes());
            }
            h.extend_from_slice(name.as_bytes());
            h
        };
        out.extend_from_slice(&head(0x0403_4b50, false));
        out.extend_from_slice(data);
        central.extend_from_slice(&head(0x0201_4b50, true));
    }
    let cd_off = out.len() as u32;
    let cd_len = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_len.to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\t' | '\n' | '\r' => o.push(c),
            c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => {} // XML không cho phép
            c => o.push(c),
        }
    }
    o
}

/// Tên cột Excel: 0 -> A, 25 -> Z, 26 -> AA.
fn col(mut i: usize) -> String {
    let mut s = Vec::new();
    loop {
        s.push(b'A' + (i % 26) as u8);
        if i < 26 {
            break;
        }
        i = i / 26 - 1;
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

/// Một cột: tiêu đề, độ rộng (ký tự), là số (ghi kiểu số nếu ô là số nguyên), xuống dòng trong ô.
pub struct Col<'a> {
    pub head: &'a str,
    pub width: f32,
    pub number: bool,
    pub wrap: bool,
}

/// Nội dung file .xlsx: một trang tính `sheet` với các cột `cols` và các dòng `rows`.
pub fn build(sheet: &str, cols: &[Col], rows: &[Vec<String>]) -> Vec<u8> {
    let mut x = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
         <sheetViews><sheetView workbookViewId=\"0\"><pane ySplit=\"1\" topLeftCell=\"A2\" activePane=\"bottomLeft\" state=\"frozen\"/></sheetView></sheetViews>\
         <sheetFormatPr defaultRowHeight=\"15\"/><cols>",
    );
    for (i, c) in cols.iter().enumerate() {
        x.push_str(&format!("<col min=\"{n}\" max=\"{n}\" width=\"{:.1}\" customWidth=\"1\"/>", c.width, n = i + 1));
    }
    x.push_str("</cols><sheetData>");
    let cell = |x: &mut String, r: usize, i: usize, v: &str, style: u32, number: bool| {
        let rf = format!("{}{}", col(i), r);
        if number && !v.is_empty() && v.len() < 15 && v.bytes().all(|b| b.is_ascii_digit()) {
            x.push_str(&format!("<c r=\"{rf}\" s=\"{style}\"><v>{v}</v></c>"));
        } else {
            x.push_str(&format!("<c r=\"{rf}\" s=\"{style}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>", esc(v)));
        }
    };
    x.push_str("<row r=\"1\">");
    for (i, c) in cols.iter().enumerate() {
        cell(&mut x, 1, i, c.head, 1, false);
    }
    x.push_str("</row>");
    for (k, row) in rows.iter().enumerate() {
        let r = k + 2;
        x.push_str(&format!("<row r=\"{r}\">"));
        for (i, c) in cols.iter().enumerate() {
            let v = row.get(i).map(|s| s.as_str()).unwrap_or("");
            cell(&mut x, r, i, v, if c.wrap { 2 } else { 3 }, c.number);
        }
        x.push_str("</row>");
    }
    x.push_str("</sheetData>");
    if !cols.is_empty() {
        x.push_str(&format!("<autoFilter ref=\"A1:{}{}\"/>", col(cols.len() - 1), rows.len() + 1));
    }
    x.push_str("<pageMargins left=\"0.5\" right=\"0.5\" top=\"0.75\" bottom=\"0.75\" header=\"0.3\" footer=\"0.3\"/></worksheet>");

    let sheet_name: String = esc(&sheet.chars().filter(|c| !"[]:*?/\\".contains(*c)).take(31).collect::<String>());
    let workbook = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
         <sheets><sheet name=\"{sheet_name}\" sheetId=\"1\" r:id=\"rId1\"/></sheets>\
         <definedNames><definedName name=\"_xlnm._FilterDatabase\" localSheetId=\"0\" hidden=\"1\">'{}'!$A$1:${}${}</definedName></definedNames>\
         </workbook>",
        sheet_name.replace('\'', "''"),
        col(cols.len().max(1) - 1),
        rows.len() + 1
    );
    let styles = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
        <fonts count=\"2\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font><font><b/><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts>\
        <fills count=\"3\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill>\
        <fill><patternFill patternType=\"solid\"><fgColor rgb=\"FFE5E7EB\"/><bgColor indexed=\"64\"/></patternFill></fill></fills>\
        <borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders>\
        <cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>\
        <cellXfs count=\"4\">\
        <xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/>\
        <xf numFmtId=\"0\" fontId=\"1\" fillId=\"2\" borderId=\"0\" xfId=\"0\" applyFont=\"1\" applyFill=\"1\" applyAlignment=\"1\"><alignment vertical=\"center\"/></xf>\
        <xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyAlignment=\"1\"><alignment vertical=\"top\" wrapText=\"1\"/></xf>\
        <xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyAlignment=\"1\"><alignment vertical=\"top\"/></xf>\
        </cellXfs>\
        <cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles>\
        </styleSheet>";
    let content_types = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
        <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
        <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
        <Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\
        <Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>\
        <Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>\
        </Types>";
    let rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>\
        </Relationships>";
    let wb_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/>\
        <Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>\
        </Relationships>";
    zip(&[
        ("[Content_Types].xml", content_types.as_bytes().to_vec()),
        ("_rels/.rels", rels.as_bytes().to_vec()),
        ("xl/workbook.xml", workbook.into_bytes()),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes().to_vec()),
        ("xl/styles.xml", styles.as_bytes().to_vec()),
        ("xl/worksheets/sheet1.xml", x.into_bytes()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_and_cols() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(col(0), "A");
        assert_eq!(col(25), "Z");
        assert_eq!(col(26), "AA");
        assert_eq!(esc("a<b & \u{1}c"), "a&lt;b &amp; c");
    }

    #[test]
    fn builds_zip() {
        let cols = [
            Col { head: "STT", width: 6.0, number: true, wrap: false },
            Col { head: "SĐT", width: 14.0, number: false, wrap: false },
            Col { head: "Khách nhắn", width: 40.0, number: false, wrap: true },
        ];
        let b = build("Khách", &cols, &[vec!["1".into(), "0901234567".into(), "Gửi anh giá căn 2PN & 3PN <view sông>
Cuối tuần xem".into()]]);
        assert_eq!(&b[..4], b"PK\x03\x04");
        let s = String::from_utf8_lossy(&b);
        assert!(s.contains("<v>1</v>"));
        assert!(s.contains(">0901234567</t>")); // số điện thoại là chữ, giữ số 0
        // nếu có thư mục tạm cho kiểm tra thủ công
        if let Ok(p) = std::env::var("XLSX_TEST_OUT") {
            let _ = std::fs::write(p, &b);
        }
    }
}

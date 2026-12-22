//! Kho dữ liệu khách hàng: danh sách tên + số điện thoại, lưu ở %LOCALAPPDATA%\MinhlandChat\contacts.json.
//!
//! Mỗi liên hệ có trạng thái riêng theo từng tài khoản Zalo (mới, đã gửi kết bạn, đã là bạn, đã nhắn…),
//! dùng cho các chiến dịch kết bạn / nhắn tin đầu tiên ở giai đoạn sau.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::util::{data_root, log};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    #[default]
    New,
    /// không tìm thấy tài khoản Zalo theo số này
    NotFound,
    /// đã gửi lời mời kết bạn
    Requested,
    /// đã là bạn bè
    Friend,
    /// đã nhắn tin đầu tiên (và gửi ảnh nếu có)
    Messaged,
    /// lỗi khi thực hiện
    Failed,
    /// bỏ qua (ví dụ khách từ chối liên hệ)
    Skipped,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Stage::New => "Mới",
            Stage::NotFound => "Không có Zalo",
            Stage::Requested => "Đã gửi kết bạn",
            Stage::Friend => "Đã là bạn",
            Stage::Messaged => "Đã nhắn tin",
            Stage::Failed => "Lỗi",
            Stage::Skipped => "Bỏ qua",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Progress {
    pub stage: Stage,
    pub updated_at: String,
    pub detail: String,
    /// dự án chiến dịch đã chào khách (trợ lý AI trả lời khách này theo đúng dự án đó); trống = chưa rõ
    #[serde(skip_serializing_if = "String::is_empty")]
    pub project: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Contact {
    pub name: String,
    /// số đã chuẩn hóa dạng 0xxxxxxxxx — dùng làm khóa chống trùng
    pub phone: String,
    pub note: String,
    pub added_at: String,
    /// tài khoản Zalo sở hữu số này (danh sách khách riêng của tài khoản; trống = chưa gán)
    pub owner: String,
    /// trạng thái theo id tài khoản Zalo
    pub progress: HashMap<String, Progress>,
    /// chiến dịch (lô) mà số này thuộc về — mỗi lần dán danh sách là một chiến dịch; chạy lần lượt, xong lô cũ mới tới lô mới
    pub batch: String,
}

/// Tên chiến dịch tự đặt khi không ghi tên: "Lô 02/12 13:07" (từ "YYYY-MM-DD HH:MM").
pub fn auto_batch_name(added_at: &str) -> String {
    match (added_at.get(5..7), added_at.get(8..10), added_at.get(11..16)) {
        (Some(m), Some(d), Some(t)) => format!("Lô {d}/{m} {t}"),
        _ => "Lô cũ".to_string(),
    }
}

/// Một chiến dịch (lô) trong danh sách của một tài khoản.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Batch {
    pub name: String,
    /// thời điểm thêm sớm nhất (sắp thứ tự chạy)
    pub started: String,
    pub total: usize,
    /// số chưa liên hệ ("Mới")
    pub new: usize,
}

impl Contact {
    /// Ghi chú về người nhận đưa cho AI. Ghi chú trùng tên chiến dịch (ghi cho cả lô, vd "Khách chạy 30/11 AI") không phải
    /// thông tin về khách — không đưa, tránh AI bịa "theo nhu cầu anh/chị chạy 30/11".
    pub fn ai_note(&self) -> String {
        if self.note.trim().is_empty() || self.note.trim() == self.batch.trim() {
            String::new()
        } else {
            self.note.trim().to_string()
        }
    }

    /// Trạng thái tóm tắt để hiện trong danh sách.
    pub fn summary(&self, account_names: &HashMap<String, String>) -> String {
        if self.progress.is_empty() {
            return Stage::New.label().to_string();
        }
        let mut parts: Vec<String> = self
            .progress
            .iter()
            .map(|(acc, p)| {
                let who = account_names.get(acc).cloned().unwrap_or_else(|| "?".into());
                format!("{} ({who})", p.stage.label())
            })
            .collect();
        parts.sort();
        parts.join("; ")
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Store {
    pub contacts: Vec<Contact>,
}

/// Kết quả khi dán danh sách.
#[derive(Default, Debug)]
pub struct ImportResult {
    pub added: usize,
    pub updated_names: usize,
    pub duplicates: usize,
    pub invalid: Vec<String>,
    /// số cũng đang nằm trong danh sách của tài khoản khác: (số, id tài khoản đó) — VẪN thêm cho tài khoản này
    /// (mỗi tài khoản một danh sách riêng); dán vào "Chưa gán tài khoản" thì số đã có chủ không thêm
    pub taken: Vec<(String, String)>,
    /// số chưa gán tài khoản nay gán cho tài khoản này
    pub claimed: usize,
    /// tên chiến dịch (lô) vừa tạo
    pub batch: String,
}

/// Xem trước danh sách dán vào trước khi chia cho nhiều tài khoản.
#[derive(Default, Debug)]
pub struct FreeLines {
    /// các dòng có số hợp lệ — giữ thứ tự dán, mỗi số một lần (số đã có ở tài khoản nào thì không chia lại cho
    /// chính tài khoản đó, vẫn chia được cho tài khoản khác)
    pub lines: Vec<String>,
    /// số đã thuộc danh sách một tài khoản: (số, id tài khoản)
    pub taken: Vec<(String, String)>,
    /// số lặp lại trong chính danh sách dán
    pub duplicates: usize,
    pub invalid: Vec<String>,
}

impl Store {
    fn path() -> std::path::PathBuf {
        data_root().join("contacts.json")
    }

    pub fn load() -> Store {
        let mut s = Self::load_raw();
        s.migrate_owners();
        s.migrate_batches();
        s
    }

    /// Dữ liệu cũ chưa có chiến dịch: mỗi lần dán (cùng giờ thêm, cùng ghi chú) thành một chiến dịch.
    fn migrate_batches(&mut self) {
        for c in self.contacts.iter_mut().filter(|c| c.batch.trim().is_empty()) {
            c.batch = if c.note.trim().is_empty() { auto_batch_name(&c.added_at) } else { c.note.trim().to_string() };
        }
    }

    /// Các chiến dịch của một tài khoản, theo thứ tự chạy (thêm trước chạy trước).
    pub fn batches(&self, owner: &str) -> Vec<Batch> {
        let mut out: Vec<Batch> = Vec::new();
        for c in self.of(owner) {
            let new = c.progress.get(owner).map_or(true, |p| p.stage == Stage::New);
            let i = match out.iter().position(|b| b.name == c.batch) {
                Some(i) => i,
                None => {
                    out.push(Batch { name: c.batch.clone(), started: c.added_at.clone(), ..Default::default() });
                    out.len() - 1
                }
            };
            let b = &mut out[i];
            if c.added_at < b.started {
                b.started = c.added_at.clone();
            }
            b.total += 1;
            b.new += new as usize;
        }
        // sắp ổn định theo thời điểm thêm
        out.sort_by(|a, b| a.started.cmp(&b.started));
        out
    }

    /// Số chưa có chủ (dữ liệu cũ): đã có đúng một tài khoản liên hệ thì gán cho tài khoản đó.
    fn migrate_owners(&mut self) {
        for c in self.contacts.iter_mut().filter(|c| c.owner.is_empty()) {
            if c.progress.len() == 1 {
                c.owner = c.progress.keys().next().cloned().unwrap_or_default();
            }
        }
    }

    /// Mục của số `phone` dành cho tài khoản `acc`: mục trong danh sách của tài khoản đó, không có thì mục đã có
    /// trạng thái của tài khoản đó (dữ liệu cũ), không có nữa thì mục đầu tiên của số này.
    pub fn entry_idx(&self, acc: &str, phone: &str) -> Option<usize> {
        let same = |c: &Contact| c.phone == phone;
        self.contacts
            .iter()
            .position(|c| same(c) && c.owner == acc)
            .or_else(|| self.contacts.iter().position(|c| same(c) && c.progress.contains_key(acc)))
            .or_else(|| self.contacts.iter().position(|c| same(c)))
    }

    pub fn entry(&self, acc: &str, phone: &str) -> Option<&Contact> {
        self.entry_idx(acc, phone).map(|i| &self.contacts[i])
    }

    pub fn entry_mut(&mut self, acc: &str, phone: &str) -> Option<&mut Contact> {
        self.entry_idx(acc, phone).map(move |i| &mut self.contacts[i])
    }

    /// Tài khoản `acc` đã có số này trong danh sách riêng.
    pub fn has(&self, acc: &str, phone: &str) -> bool {
        self.contacts.iter().any(|c| c.owner == acc && c.phone == phone)
    }

    /// Danh sách của một tài khoản ("" = chưa gán).
    pub fn of(&self, owner: &str) -> impl Iterator<Item = &Contact> + '_ {
        let owner = owner.to_string();
        self.contacts.iter().filter(move |c| c.owner == owner)
    }

    /// Chuyển các số trong danh sách của `from` sang tài khoản `owner` (giữ trạng thái đã liên hệ). Tài khoản nhận
    /// đã có số đó thì gộp trạng thái vào mục sẵn có và bỏ mục trùng. Trả về số đã chuyển.
    pub fn move_to(&mut self, phones: &HashSet<String>, from: &str, owner: &str) -> usize {
        if from == owner {
            return 0;
        }
        let mut n = 0;
        let mut drop: Vec<usize> = Vec::new();
        for i in 0..self.contacts.len() {
            let c = &self.contacts[i];
            if c.owner != from || !phones.contains(&c.phone) {
                continue;
            }
            n += 1;
            match self.contacts.iter().position(|x| x.owner == owner && x.phone == c.phone) {
                Some(j) => {
                    let prog = c.progress.clone();
                    for (k, v) in prog {
                        self.contacts[j].progress.entry(k).or_insert(v);
                    }
                    drop.push(i);
                }
                None => self.contacts[i].owner = owner.to_string(),
            }
        }
        for i in drop.into_iter().rev() {
            self.contacts.remove(i);
        }
        n
    }

    fn load_raw() -> Store {
        let p = Self::path();
        match std::fs::read_to_string(&p) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
                log(&format!("contacts.json lỗi, giữ bản hỏng ở contacts.broken.json: {e}"));
                let _ = std::fs::copy(&p, data_root().join("contacts.broken.json"));
                Store::default()
            }),
            Err(_) => Store::default(),
        }
    }

    pub fn save(&self) {
        let p = Self::path();
        let tmp = data_root().join("contacts.json.tmp");
        if let Ok(s) = serde_json::to_string_pretty(self) {
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
    }

    /// Thêm từ văn bản dán vào (mỗi dòng một người). Trùng số thì không thêm;
    /// nếu dòng mới có tên mà bản cũ chưa có tên thì điền tên.
    /// Mỗi lần dán là MỘT chiến dịch mới: tên = ghi chú (trùng tên chiến dịch đã có thì thêm "(2)", "(3)"…),
    /// để trống thì "Lô dd/mm HH:MM".
    pub fn import_text(&mut self, text: &str, note: &str, owner: &str) -> ImportResult {
        let mut r = ImportResult::default();
        let base = if note.trim().is_empty() { auto_batch_name(&crate::memory::now_str()) } else { note.trim().to_string() };
        let used: HashSet<String> = self.of(owner).map(|c| c.batch.clone()).collect();
        let mut batch = base.clone();
        let mut k = 2;
        while used.contains(&batch) {
            batch = format!("{base} ({k})");
            k += 1;
        }
        r.batch = batch.clone();
        let mut index: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, c) in self.contacts.iter().enumerate() {
            index.entry(c.phone.clone()).or_default().push(i);
        }
        let mut seen_in_paste: HashSet<String> = HashSet::new();
        let now = crate::memory::now_str();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            let Some((name, phone)) = parse_line(line) else {
                // dòng tiêu đề (Tên / SĐT…) hoặc không có số hợp lệ
                if line.chars().any(|c| c.is_ascii_digit()) {
                    r.invalid.push(line.chars().take(60).collect());
                }
                continue;
            };
            if !seen_in_paste.insert(phone.clone()) {
                r.duplicates += 1;
                continue;
            }
            let ids = index.get(&phone).cloned().unwrap_or_default();
            // mục của chính tài khoản này, không có thì mục chưa gán (nhận về)
            let mine = ids.iter().copied().find(|&i| self.contacts[i].owner == owner);
            let free = ids.iter().copied().find(|&i| self.contacts[i].owner.is_empty());
            let others: Vec<String> =
                ids.iter().map(|&i| self.contacts[i].owner.clone()).filter(|o| !o.is_empty() && o != owner).collect();
            if let Some(o) = others.first().filter(|_| mine.is_none()) {
                r.taken.push((phone.clone(), o.clone()));
                if owner.is_empty() {
                    // dán vào "Chưa gán tài khoản": số đã có chủ thì thôi
                    continue;
                }
            }
            let known_name = ids.iter().map(|&i| self.contacts[i].name.clone()).find(|n| !n.trim().is_empty()).unwrap_or_default();
            match mine.or(free) {
                Some(i) => {
                    let c = &mut self.contacts[i];
                    if c.owner.is_empty() && !owner.is_empty() {
                        c.owner = owner.to_string();
                        c.batch = batch.clone();
                        r.claimed += 1;
                    } else {
                        // đã nằm trong một chiến dịch của tài khoản này: giữ ở chiến dịch cũ, không nhắn lần nữa
                        r.duplicates += 1;
                    }
                    if c.name.trim().is_empty() && !name.is_empty() {
                        c.name = name;
                        r.updated_names += 1;
                    }
                }
                None => {
                    // số mới với tài khoản này (có thể đang ở danh sách tài khoản khác: mỗi tài khoản nhắn riêng)
                    index.entry(phone.clone()).or_default().push(self.contacts.len());
                    self.contacts.push(Contact {
                        name: if name.is_empty() { known_name } else { name },
                        phone,
                        note: note.trim().to_string(),
                        added_at: now.clone(),
                        owner: owner.to_string(),
                        progress: HashMap::new(),
                        batch: batch.clone(),
                    });
                    r.added += 1;
                }
            }
        }
        r
    }

    /// Xem trước một danh sách dán vào để chia cho nhiều tài khoản: giữ các dòng có số hợp lệ, mỗi số một lần.
    /// Số đã có trong danh sách tài khoản nào vẫn giữ (ghi vào `taken`): khi chia sẽ không giao lại cho chính tài khoản đó.
    pub fn free_lines(&self, text: &str) -> FreeLines {
        let owners: HashMap<&str, &str> = self.contacts.iter().map(|c| (c.phone.as_str(), c.owner.as_str())).collect();
        let mut seen: HashSet<String> = HashSet::new();
        let mut r = FreeLines::default();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            let Some((_, phone)) = parse_line(line) else {
                if line.chars().any(|c| c.is_ascii_digit()) {
                    r.invalid.push(line.chars().take(60).collect());
                }
                continue;
            };
            if !seen.insert(phone.clone()) {
                r.duplicates += 1;
                continue;
            }
            if let Some(o) = owners.get(phone.as_str()).filter(|o| !o.is_empty()) {
                r.taken.push((phone, o.to_string()));
            }
            r.lines.push(line.to_string());
        }
        r
    }

    /// Chia một danh sách cho nhiều tài khoản: `alloc` = (tài khoản, số lượng), lấy lần lượt từ đầu danh sách
    /// (tài khoản thứ nhất nhận n1 số đầu, tài khoản thứ hai n2 số tiếp theo…). Mỗi tài khoản nhận phần của mình
    /// thành một chiến dịch (lô) mới cùng tên. Phần chưa chia để ở "Chưa gán tài khoản" (owner "").
    pub fn import_split(&mut self, text: &str, note: &str, alloc: &[(String, usize)]) -> (FreeLines, Vec<(String, ImportResult)>) {
        let free = self.free_lines(text);
        let mut out = Vec::new();
        let phone_of = |l: &str| parse_line(l).map(|(_, p)| p).unwrap_or_default();
        let mut rest: Vec<String> = free.lines.clone();
        for (acc, n) in alloc.iter().filter(|(a, n)| !a.is_empty() && *n > 0) {
            // lấy lần lượt từ đầu các số tài khoản này chưa có (số nó đã có để lại cho tài khoản khác)
            let mut take: Vec<String> = Vec::new();
            let mut keep: Vec<String> = Vec::new();
            for l in rest {
                if take.len() < *n && !self.has(acc, &phone_of(&l)) {
                    take.push(l);
                } else {
                    keep.push(l);
                }
            }
            rest = keep;
            if take.is_empty() {
                continue;
            }
            let r = self.import_text(&take.join("\n"), note, acc);
            out.push((acc.clone(), r));
        }
        // phần chưa chia: chỉ số chưa thuộc tài khoản nào mới để ở "Chưa gán tài khoản"
        let rest: Vec<String> = rest.into_iter().filter(|l| !self.contacts.iter().any(|c| c.phone == phone_of(l))).collect();
        if !rest.is_empty() {
            let r = self.import_text(&rest.join("\n"), note, "");
            out.push((String::new(), r));
        }
        (free, out)
    }

    /// Xóa các số khỏi danh sách của tài khoản `owner` (danh sách tài khoản khác giữ nguyên).
    pub fn remove_phones(&mut self, owner: &str, phones: &HashSet<String>) -> usize {
        let before = self.contacts.len();
        self.contacts.retain(|c| !(c.owner == owner && phones.contains(&c.phone)));
        before - self.contacts.len()
    }

    /// Xuất CSV (UTF-8 có BOM để Excel đọc đúng tiếng Việt).
    /// `batch`: chỉ xuất một chiến dịch (None = cả danh sách của tài khoản).
    pub fn to_csv(&self, account_names: &HashMap<String, String>, owner: &str, batch: Option<&str>) -> String {
        let esc = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
        let mut out = String::from("\u{feff}Tên,Số điện thoại,Trạng thái,Chiến dịch,Ghi chú,Ngày thêm\r\n");
        for c in self.of(owner).filter(|c| batch.map_or(true, |b| c.batch == b)) {
            out.push_str(&format!(
                "{},{},{},{},{},{}\r\n",
                esc(&c.name),
                esc(&c.phone),
                esc(&c.summary(account_names)),
                esc(&c.batch),
                esc(&c.note),
                esc(&c.added_at)
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phones() {
        assert_eq!(normalize_phone("0901234567").as_deref(), Some("0901234567"));
        assert_eq!(normalize_phone("+84 901 234 567").as_deref(), Some("0901234567"));
        assert_eq!(normalize_phone("84901234567").as_deref(), Some("0901234567"));
        assert_eq!(normalize_phone("901234567").as_deref(), Some("0901234567")); // Excel mất số 0
        assert_eq!(normalize_phone("090.123.4567").as_deref(), Some("0901234567"));
        assert_eq!(normalize_phone("0201234567"), None); // không phải đầu số di động
        assert_eq!(normalize_phone("12345"), None);
        // số nước ngoài (khách WhatsApp): Anh, Thụy Điển, có / không có dấu +
        assert_eq!(normalize_phone("447858898251").as_deref(), Some("+447858898251"));
        assert_eq!(normalize_phone("46704283711").as_deref(), Some("+46704283711"));
        assert_eq!(normalize_phone("+44 7858 898251").as_deref(), Some("+447858898251"));
        assert_eq!(normalize_phone("0044 7858 898251").as_deref(), Some("+447858898251"));
        assert_eq!(normalize_phone("+1 (415) 555-0132").as_deref(), Some("+14155550132"));
        assert_eq!(normalize_phone("0084901234567").as_deref(), Some("0901234567"));
        // không nhầm: số VN sai độ dài, số ngắn không có mã nước, quá 15 chữ số, +84 sai
        assert_eq!(normalize_phone("090123456789"), None);
        assert_eq!(normalize_phone("4412345678"), None);
        assert_eq!(normalize_phone("4478588982511234"), None);
        assert_eq!(normalize_phone("+84 12345"), None);
        assert_eq!(normalize_phone("849012345678"), None);
    }

    #[test]
    fn lines() {
        let p = |s: &str| parse_line(s).map(|(n, ph)| format!("{n}|{ph}"));
        assert_eq!(p("Nguyễn Văn A, 0901234567").as_deref(), Some("Nguyễn Văn A|0901234567"));
        assert_eq!(p("0901234567 - Trần Thị B").as_deref(), Some("Trần Thị B|0901234567"));
        assert_eq!(p("Lê C\t+84 912 345 678\tKhách VIP").as_deref(), Some("Lê C|0912345678"));
        assert_eq!(p("1\tPhạm D\t0987654321").as_deref(), Some("Phạm D|0987654321"));
        assert_eq!(p("0388888888").as_deref(), Some("|0388888888"));
        assert_eq!(p("Tên, Số điện thoại"), None);
        // dán từ Excel: số nước ngoài không có dấu +
        assert_eq!(p("Stephen Wan Kong Chan\t447858898251").as_deref(), Some("Stephen Wan Kong Chan|+447858898251"));
        assert_eq!(p("Tran Tom Khac Nghi Wang\t46707713547").as_deref(), Some("Tran Tom Khac Nghi Wang|+46707713547"));
        assert_eq!(p("Nguyễn Việt Hùng +44 7956 126859").as_deref(), Some("Nguyễn Việt Hùng|+447956126859"));
    }

    #[test]
    fn import_dedupe() {
        let mut s = Store::default();
        let r = s.import_text("Tên\tSĐT\nA, 0901234567\nB, 0901234567\n0912345678\nsai, 0201234567", "lô 1", "accA");
        assert_eq!((r.added, r.duplicates, r.invalid.len()), (2, 1, 1));
        let r2 = s.import_text("Có tên rồi, 0912345678", "", "accA");
        assert_eq!((r2.added, r2.duplicates, r2.updated_names), (0, 1, 1));
        assert_eq!(s.contacts[1].name, "Có tên rồi");
        // tài khoản khác dán số đã có ở accA: vẫn thêm vào danh sách riêng của accB (báo là trùng tài khoản khác)
        s.contacts[0].progress.insert("accA".into(), Progress { stage: Stage::Messaged, ..Default::default() });
        let r3 = s.import_text("X, 0901234567\nY, 0933333333", "", "accB");
        assert_eq!((r3.added, r3.taken.len()), (2, 1));
        assert_eq!(s.of("accA").count(), 2);
        assert_eq!(s.of("accB").count(), 2);
        // trạng thái riêng từng tài khoản
        assert_eq!(s.entry("accA", "0901234567").unwrap().progress.get("accA").unwrap().stage, Stage::Messaged);
        assert!(s.entry("accB", "0901234567").unwrap().progress.is_empty());
        assert_eq!(s.entry_mut("accB", "0901234567").unwrap().owner, "accB");
        // dán lại cho accB: trùng trong chính accB thì bỏ qua
        let r4 = s.import_text("0901234567", "", "accB");
        assert_eq!((r4.added, r4.duplicates), (0, 1));
        // chuyển sang tài khoản đã có số đó: gộp, không nhân đôi
        let n = s.move_to(&["0901234567".to_string()].into_iter().collect(), "accA", "accB");
        assert_eq!((n, s.of("accB").count(), s.of("accA").count()), (1, 2, 1));
        assert_eq!(s.entry("accB", "0901234567").unwrap().progress.get("accA").unwrap().stage, Stage::Messaged);
        // xóa chỉ trong danh sách một tài khoản
        s.import_text("0912345678", "", "accB");
        assert_eq!(s.remove_phones("accB", &["0912345678".to_string()].into_iter().collect()), 1);
        assert!(s.has("accA", "0912345678"));
    }

    #[test]
    fn batches_split() {
        let mut s = Store::default();
        let a = s.import_text("A, 0901234567\nB, 0912345678", "Đợt 1", "acc");
        // dán lại số cũ cùng số mới: số cũ ở lại chiến dịch cũ
        let b = s.import_text("A, 0901234567\nC, 0933333333", "Đợt 1", "acc");
        assert_eq!((a.batch.as_str(), b.batch.as_str()), ("Đợt 1", "Đợt 1 (2)"));
        assert_eq!(b.duplicates, 1);
        s.contacts[0].progress.insert("acc".into(), Progress { stage: Stage::Messaged, ..Default::default() });
        let bs = s.batches("acc");
        assert_eq!(bs.iter().map(|b| (b.name.as_str(), b.total, b.new)).collect::<Vec<_>>(), vec![("Đợt 1", 2, 1), ("Đợt 1 (2)", 1, 1)]);
        assert_eq!(auto_batch_name("2026-12-02 13:07"), "Lô 02/12 13:07");
    }

    #[test]
    fn split_many_accounts() {
        let mut s = Store::default();
        s.import_text("Cũ, 0900000001", "", "accA");
        let text: String = (2..=11).map(|i| format!("K{i}, 09000000{i:02}\n")).collect::<String>() + "Cũ, 0900000001\nK2, 0900000002\n";
        let free = s.free_lines(&text);
        assert_eq!((free.lines.len(), free.taken.len(), free.duplicates), (11, 1, 1));
        let (_, rs) = s.import_split(&text, "Sự kiện", &[("accA".into(), 3), ("accB".into(), 0), ("accC".into(), 4)]);
        let got: Vec<(&str, usize)> = rs.iter().map(|(a, r)| (a.as_str(), r.added)).collect();
        // "Cũ" (đã thuộc accA) không chia lại cho accA, vẫn chia được cho accC
        assert_eq!(got, vec![("accA", 3), ("accC", 4), ("", 3)]);
        // lấy lần lượt từ đầu danh sách, mỗi tài khoản một chiến dịch cùng tên
        assert_eq!(s.of("accA").filter(|c| c.batch == "Sự kiện").map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["K2", "K3", "K4"]);
        assert_eq!(s.of("accC").map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["K5", "K6", "K7", "K8"]);
        assert_eq!(s.of("").count(), 3);
        assert_eq!(s.of("accC").next().map(|c| c.batch.as_str()), Some("Sự kiện"));
        // số accA đã có đứng đầu danh sách: accA bỏ qua số đó, tài khoản sau vẫn nhận
        let mut s = Store::default();
        s.import_text("Cũ, 0900000001", "", "accA");
        let (_, rs) = s.import_split("Cũ, 0900000001
Mới, 0900000002", "Đợt 2", &[("accA".into(), 1), ("accC".into(), 1)]);
        let got: Vec<(&str, usize)> = rs.iter().map(|(a, r)| (a.as_str(), r.added)).collect();
        assert_eq!(got, vec![("accA", 1), ("accC", 1)]);
        assert_eq!(s.of("accA").map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["Cũ", "Mới"]);
        assert_eq!(s.of("accC").map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["Cũ"]);
    }
}

/// Chuẩn hóa số điện thoại: di động Việt Nam -> dạng 0xxxxxxxxx (10 số); số nước ngoài (khách WhatsApp) -> dạng
/// quốc tế "+<mã nước><số>" ("447858898251" -> "+447858898251"). Trả None nếu không hợp lệ.
/// Số nước ngoài: có "+" / "00" đứng đầu thì 8–15 chữ số; không có thì phải 11–15 chữ số (đủ dài để chắc là có mã nước,
/// không nhầm với số Việt Nam bị thiếu / thừa chữ số).
pub fn normalize_phone(s: &str) -> Option<String> {
    let plus = s.trim_start().starts_with('+');
    let all: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    // "00" = mã gọi quốc tế ("0044…", "0084…")
    let (digits, explicit) = match all.strip_prefix("00") {
        Some(rest) if !plus => (rest.to_string(), true),
        _ => (all, plus),
    };
    if let Some(vn) = normalize_vn(&digits) {
        return Some(vn);
    }
    let n = digits.len();
    let foreign = !digits.starts_with('0') && !digits.starts_with("84") && if explicit { (8..=15).contains(&n) } else { (11..=15).contains(&n) };
    foreign.then(|| format!("+{digits}"))
}

/// Di động Việt Nam -> 0xxxxxxxxx.
fn normalize_vn(digits: &str) -> Option<String> {
    let digits = digits.to_string();
    let d = if let Some(rest) = digits.strip_prefix("84") {
        if digits.len() == 11 { format!("0{rest}") } else { digits.clone() }
    } else if digits.len() == 9 && !digits.starts_with('0') {
        format!("0{digits}") // Excel hay làm mất số 0 đầu
    } else {
        digits
    };
    // di động VN: 03, 05, 07, 08, 09 + 8 số
    let ok = d.len() == 10 && d.starts_with('0') && matches!(d.as_bytes()[1], b'3' | b'5' | b'7' | b'8' | b'9');
    ok.then_some(d)
}

/// Tách một dòng thành (tên, số). Chấp nhận: "Tên, 09xx", "09xx - Tên", dán từ Excel (tab), "+84 9xx".
pub fn parse_line(line: &str) -> Option<(String, String)> {
    // tìm cụm ký tự giống số điện thoại (chữ số, khoảng trắng, dấu chấm, gạch, +)
    let chars: Vec<char> = line.chars().collect();
    let mut best: Option<(usize, usize)> = None;
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() || chars[i] == '+' {
            let start = i;
            let mut j = i;
            while j < chars.len() && (chars[j].is_ascii_digit() || matches!(chars[j], ' ' | '.' | '-' | '+' | '(' | ')')) {
                j += 1;
            }
            let cand: String = chars[start..j].iter().collect();
            if normalize_phone(&cand).is_some() {
                best = Some((start, j));
                break;
            }
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    let (s, e) = best?;
    let phone = normalize_phone(&chars[s..e].iter().collect::<String>())?;
    let rest: String = chars[..s].iter().chain(chars[e..].iter()).collect();
    let name = rest
        .split(['\t', ',', ';', '|'])
        .map(|x| x.trim().trim_matches(['-', ':', '.']).trim())
        .find(|x| !x.is_empty() && x.chars().any(|c| c.is_alphabetic()))
        .unwrap_or("")
        .to_string();
    Some((name, phone))
}

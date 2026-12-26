//! Cửa sổ "Gửi tin chủ động": soạn nội dung + chọn ảnh + chọn bạn bè Zalo nhận tin, rồi để luồng trợ lý gửi dần.
//! AI chỉ đổi cách diễn đạt cho từng khách; con số, ngày tháng, mã căn và các cụm ghi ở ô "giữ nguyên" không đổi.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::bot::{Friend, Label};
use crate::broadcast::{self, Job, Recipient, Status};
use crate::gfx::*;
use crate::util::{log, w};

const SS_LEFT: u32 = 0x0000;
const SS_NOPREFIX: u32 = 0x0080;

const ID_MSG: i32 = 5001;
const ID_IMGS: i32 = 5002;
const ID_ADDFILE: i32 = 5003;
const ID_LABEL: i32 = 5004;
const ID_SEARCH: i32 = 5005;
const ID_PEOPLE: i32 = 5006;
const ID_ALL: i32 = 5007;
const ID_NONE: i32 = 5008;
const ID_PREVIEW: i32 = 5009;
const ID_START: i32 = 5010;
const ID_CLOSE: i32 = 5011;
const ID_PROJ: i32 = 5012;
const TIMER_REFRESH: usize = 77;
const WM_PREVIEW_DONE: u32 = 0x8000 + 60;
/// đổi ảnh xem trước (Post để không đụng RefCell đang mượn)
const WM_IMG_PREVIEW: u32 = 0x8000 + 61;

const CW: i32 = 1300;
const CH: i32 = 700;
const RX: i32 = 740; // cột phải
/// danh sách ảnh + khung xem trước (cột trái)
const IMG_Y: i32 = 404;
const IMG_H: i32 = 190;
const IMG_LW: i32 = 440;
const PV_X: i32 = 24 + IMG_LW + 10;
const PV_W: i32 = RX - 24 - 24 - IMG_LW - 10;

fn pv_rect(sc: f32) -> RECT {
    rc(s(sc, PV_X), s(sc, IMG_Y), s(sc, PV_X + PV_W), s(sc, IMG_Y + IMG_H))
}

const STATE_CHECKED: u32 = 2 << 12;
const STATE_UNCHECKED: u32 = 1 << 12;
const STATE_MASK: u32 = 0xF000;

struct Img {
    path: String,
    caption: String,
    project: String,
    /// id dự án ("" = ảnh từ máy)
    pid: String,
}

struct Dlg {
    sc: f32,
    done: bool,
    filling: bool,
    font: HFONT,
    font_b: HFONT,
    acc: String,
    acc_name: String,
    msg: HWND,
    keep: HWND,
    rewrite: HWND,
    imgs: HWND,
    img_count: HWND,
    proj: HWND,
    /// (id dự án, tên) theo thứ tự trong ô chọn dự án (sau mục "Tất cả")
    projects: Vec<(String, String)>,
    /// ảnh đang hiện (chỉ số vào `images`)
    shown_imgs: Vec<usize>,
    /// ảnh xem trước đã thu nhỏ vừa khung (đường dẫn, ảnh)
    preview: Option<(String, Image)>,
    label: HWND,
    search: HWND,
    people: HWND,
    people_count: HWND,
    per_day: HWND,
    dmin: HWND,
    dmax: HWND,
    hfrom: HWND,
    hto: HWND,
    status: HWND,
    start: HWND,
    preview_btn: HWND,
    grays: Vec<HWND>,
    images: Vec<Img>,
    img_checked: HashSet<String>,
    friends: Vec<Friend>,
    labels: Vec<Label>,
    /// bạn bè đang hiện trong danh sách (chỉ số vào `friends`)
    shown: Vec<usize>,
    checked: HashSet<String>,
    job: Job,
    /// phân loại khách (classify.rs)
    cls: crate::classify::Book,
    /// tài khoản WhatsApp: người nhận là các hội thoại trong danh sách chat, không có thẻ phân loại như Zalo
    wa: bool,
}

thread_local! {
    static DLG: RefCell<Option<Dlg>> = const { RefCell::new(None) };
}

static PREVIEW: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn s(sc: f32, v: i32) -> i32 {
    (v as f32 * sc).round() as i32
}

unsafe fn get_text(h: HWND) -> String {
    let n = GetWindowTextLengthW(h).max(0) as usize;
    let mut buf = vec![0u16; n + 1];
    GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..n])
}

unsafe fn set_text(h: HWND, t: &str) {
    let v = w(&t.replace("\r\n", "\n").replace('\n', "\r\n"));
    SetWindowTextW(h, v.as_ptr());
}

unsafe fn msgbox(hwnd: HWND, t: &str, flags: u32) -> i32 {
    let tt = w(t);
    let c = w("Gửi tin chủ động");
    MessageBoxW(hwnd, tt.as_ptr(), c.as_ptr(), flags)
}

fn gender_label(g: i32) -> &'static str {
    match g {
        0 => "Nam",
        1 => "Nữ",
        _ => "",
    }
}

unsafe fn lv_add_columns(list: HWND, sc: f32, cols: &[(&str, i32)]) {
    for (i, (t, cx)) in cols.iter().enumerate() {
        let mut tt = w(t);
        let mut col: LVCOLUMNW = std::mem::zeroed();
        col.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_SUBITEM;
        col.cx = s(sc, *cx);
        col.pszText = tt.as_mut_ptr();
        col.iSubItem = i as i32;
        SendMessageW(list, LVM_INSERTCOLUMNW, i, &col as *const _ as LPARAM);
    }
}

unsafe fn lv_row(list: HWND, row: usize, cols: &[String], checked: bool) {
    let mut t0 = w(&cols[0]);
    let mut lv: LVITEMW = std::mem::zeroed();
    lv.mask = LVIF_TEXT;
    lv.iItem = row as i32;
    lv.pszText = t0.as_mut_ptr();
    let r = SendMessageW(list, LVM_INSERTITEMW, 0, &lv as *const _ as LPARAM);
    for (k, text) in cols.iter().enumerate().skip(1) {
        let mut tk = w(text);
        let mut sub: LVITEMW = std::mem::zeroed();
        sub.iSubItem = k as i32;
        sub.pszText = tk.as_mut_ptr();
        SendMessageW(list, LVM_SETITEMTEXTW, r as WPARAM, &sub as *const _ as LPARAM);
    }
    let mut st: LVITEMW = std::mem::zeroed();
    st.stateMask = STATE_MASK;
    st.state = if checked { STATE_CHECKED } else { STATE_UNCHECKED };
    SendMessageW(list, LVM_SETITEMSTATE, r as WPARAM, &st as *const _ as LPARAM);
}

unsafe fn lv_set(list: HWND, row: usize, col: i32, text: &str) {
    let mut t = w(text);
    let mut sub: LVITEMW = std::mem::zeroed();
    sub.iSubItem = col;
    sub.pszText = t.as_mut_ptr();
    SendMessageW(list, LVM_SETITEMTEXTW, row, &sub as *const _ as LPARAM);
}

fn status_of(job: &Job, cls: &crate::classify::Book, id: &str) -> String {
    let sent = job.recipients.iter().find(|r| r.user_id == id).map(|r| r.status.label().to_string()).unwrap_or_default();
    match cls.get(id) {
        Some(e) if sent.is_empty() => e.class.label().to_string(),
        Some(e) => format!("{sent} · {}", e.class.label()),
        None => sent,
    }
}

/// Khách không được nhắn chủ động nữa: đã báo không quan tâm (hệ thống xếp hoặc bạn gắn thẻ trên Zalo).
fn refused(cls: &crate::classify::Book, labels: &[Label], f: &crate::bot::Friend) -> bool {
    let tag = crate::classify::Class::NotInterested.tag();
    cls.get(&f.id).map(|e| e.class == crate::classify::Class::NotInterested).unwrap_or(false)
        || f.labels.iter().any(|id| labels.iter().any(|l| l.id == *id && l.name == tag))
}

/// Đổ lại danh sách người nhận theo nhãn + ô tìm.
unsafe fn fill_people(d: &mut Dlg) {
    d.filling = true;
    let sel = SendMessageW(d.label, CB_GETCURSEL, 0, 0).max(0) as usize;
    // 0 = tất cả, 1 = chưa gắn nhãn, 2.. = nhãn
    let q = crate::database_du_an::normalize::fold(get_text(d.search).trim());
    d.shown = d
        .friends
        .iter()
        .enumerate()
        .filter(|(_, f)| match sel {
            0 => true,
            1 => f.labels.is_empty(),
            k => d.labels.get(k - 2).map(|l| f.labels.contains(&l.id)).unwrap_or(true),
        })
        .filter(|(_, f)| q.is_empty() || crate::database_du_an::normalize::fold(&f.name).contains(&q))
        .map(|(i, _)| i)
        .collect();
    SendMessageW(d.people, WM_SETREDRAW, 0, 0);
    SendMessageW(d.people, LVM_DELETEALLITEMS, 0, 0);
    for (row, &i) in d.shown.iter().enumerate() {
        let f = &d.friends[i];
        let labels = f
            .labels
            .iter()
            .filter_map(|id| d.labels.iter().find(|l| l.id == *id).map(|l| l.name.clone()))
            .collect::<Vec<_>>()
            .join(", ");
        let cols = [f.name.clone(), gender_label(f.g).to_string(), labels, status_of(&d.job, &d.cls, &f.id)];
        lv_row(d.people, row, &cols, d.checked.contains(&f.id));
    }
    SendMessageW(d.people, WM_SETREDRAW, 1, 0);
    InvalidateRect(d.people, null(), 1);
    d.filling = false;
    update_counts(d);
}

unsafe fn fill_images(d: &mut Dlg) {
    d.filling = true;
    let sel = SendMessageW(d.proj, CB_GETCURSEL, 0, 0).max(0) as usize;
    let want = if sel == 0 { None } else { d.projects.get(sel - 1).map(|p| p.0.clone()) };
    d.shown_imgs = d
        .images
        .iter()
        .enumerate()
        .filter(|(_, im)| im.pid.is_empty() || want.as_ref().map(|w| &im.pid == w).unwrap_or(true))
        .map(|(i, _)| i)
        .collect();
    SendMessageW(d.imgs, WM_SETREDRAW, 0, 0);
    SendMessageW(d.imgs, LVM_DELETEALLITEMS, 0, 0);
    for (row, &i) in d.shown_imgs.iter().enumerate() {
        let im = &d.images[i];
        let cols = [im.caption.clone(), im.project.clone()];
        lv_row(d.imgs, row, &cols, d.img_checked.contains(&im.path));
    }
    SendMessageW(d.imgs, WM_SETREDRAW, 1, 0);
    InvalidateRect(d.imgs, null(), 1);
    d.filling = false;
    update_counts(d);
}

/// Ảnh đang chọn trong danh sách ảnh -> khung xem trước (nạp ngoài lúc mượn RefCell).
unsafe fn refresh_preview(hwnd: HWND) {
    let want = DLG.with(|dd| {
        let b = dd.try_borrow().ok()?;
        let d = b.as_ref()?;
        let row = SendMessageW(d.imgs, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as LPARAM);
        let path = (row >= 0).then(|| d.shown_imgs.get(row as usize).map(|&i| d.images[i].path.clone())).flatten();
        let cur = d.preview.as_ref().map(|p| p.0.clone());
        (cur != path).then_some((path, d.sc))
    });
    let Some((path, sc)) = want else { return };
    let img = path.as_ref().and_then(|p| load_image_fit(std::path::Path::new(p), s(sc, PV_W) - 2, s(sc, IMG_H) - 2));
    DLG.with(|dd| {
        if let Ok(mut b) = dd.try_borrow_mut() {
            if let Some(d) = b.as_mut() {
                d.preview = path.zip(img);
            }
        }
    });
    let r = pv_rect(sc);
    InvalidateRect(hwnd, &r, 1);
}

unsafe fn update_counts(d: &Dlg) {
    set_text(d.people_count, &format!("Đã chọn {} / {} người", d.checked.len(), d.friends.len()));
    set_text(d.img_count, &format!("Đã chọn {} ảnh", d.img_checked.len()));
}

unsafe fn refresh_status(d: &mut Dlg) {
    d.job = broadcast::load(&d.acc);
    d.cls = crate::classify::load(&d.acc);
    let j = &d.job;
    let cls_line = if d.wa {
        "Người nhận là các hội thoại 1-1 trong danh sách chat WhatsApp (bỏ nhóm và tài khoản hệ thống).".to_string()
    } else if d.cls.entries.is_empty() {
        "Sau khi gửi, khách tự được gắn thẻ Zalo: KH quan tâm / chưa trả lời / không quan tâm.".to_string()
    } else {
        use crate::classify::Class;
        format!(
            "Phân loại (thẻ Zalo): {} quan tâm · {} chưa trả lời · {} không quan tâm (tự bỏ qua).",
            d.cls.count(Class::Interested),
            d.cls.count(Class::NoReply),
            d.cls.count(Class::NotInterested)
        )
    };
    let today = {
        let mut st: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut st);
        format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay)
    };
    let total = j.recipients.len();
    let t = if total == 0 {
        format!("Chưa có đợt gửi nào. Soạn tin, chọn ảnh và người nhận rồi bấm \"Bắt đầu gửi\".\n{cls_line}")
    } else {
        let pend = j.count(Status::Pending);
        let state = if j.running && pend > 0 {
            "ĐANG GỬI"
        } else if pend > 0 {
            "ĐANG TẠM DỪNG"
        } else {
            "ĐÃ XONG"
        };
        format!(
            "Đợt gửi: {state} — đã gửi {} / {total}, lỗi {}, bỏ qua {}, còn {pend}; hôm nay {} / {}.\n{cls_line}",
            j.count(Status::Sent),
            j.count(Status::Failed),
            j.count(Status::Skipped),
            j.sent_today(&today),
            j.per_day
        )
    };
    set_text(d.status, &t);
    let pend = j.count(Status::Pending);
    set_text(d.start, if j.running && pend > 0 { "Tạm dừng" } else if pend > 0 { "Tiếp tục gửi" } else { "Bắt đầu gửi" });
    for (row, &i) in d.shown.iter().enumerate() {
        let st = status_of(&d.job, &d.cls, &d.friends[i].id);
        lv_set(d.people, row, 3, &st);
    }
}

unsafe fn pick_files(owner: HWND) -> Vec<String> {
    let mut buf = vec![0u16; 65536];
    let filter: Vec<u16> = "Ảnh (*.jpg; *.jpeg; *.png; *.gif)\0*.jpg;*.jpeg;*.png;*.gif\0\0".encode_utf16().collect();
    let title = w("Chọn ảnh gửi kèm");
    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_ALLOWMULTISELECT | OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY;
    if GetOpenFileNameW(&mut ofn) == 0 {
        return vec![];
    }
    let parts: Vec<String> = buf.split(|c| *c == 0).take_while(|p| !p.is_empty()).map(String::from_utf16_lossy).collect();
    match parts.len() {
        0 => vec![],
        1 => vec![parts[0].clone()],
        _ => parts[1..].iter().map(|n| std::path::Path::new(&parts[0]).join(n).to_string_lossy().to_string()).collect(),
    }
}

unsafe fn num(h: HWND, default: u32, max: u32) -> u32 {
    get_text(h).trim().parse::<u32>().map(|v| v.min(max)).unwrap_or(default)
}

/// Đọc các ô thành cấu hình đợt gửi (chưa có người nhận).
unsafe fn read_form(d: &Dlg) -> Result<Job, String> {
    let message = get_text(d.msg).replace("\r\n", "\n").trim().to_string();
    if message.chars().count() < 5 {
        return Err("Hãy soạn nội dung tin trước.".into());
    }
    let (from, to) = (get_text(d.hfrom).trim().to_string(), get_text(d.hto).trim().to_string());
    if !crate::ai::valid_hhmm(&from) || !crate::ai::valid_hhmm(&to) {
        return Err("Khung giờ gửi phải có dạng HH:MM, ví dụ 08:30 và 20:30.".into());
    }
    let dmin = num(d.dmin, 3, 240).max(1);
    let dmax = num(d.dmax, 8, 240).max(dmin);
    Ok(Job {
        message,
        keep: get_text(d.keep).lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect(),
        images: d.images.iter().filter(|i| d.img_checked.contains(&i.path)).map(|i| i.path.clone()).collect(),
        rewrite: SendMessageW(d.rewrite, BM_GETCHECK, 0, 0) == BST_CHECKED as isize,
        per_day: num(d.per_day, 30, 500),
        delay_min: dmin,
        delay_max: dmax,
        hours_from: from,
        hours_to: to,
        ..Default::default()
    })
}

unsafe fn do_start(hwnd: HWND) {
    // đang gửi -> tạm dừng; đang dừng giữa chừng -> hỏi tiếp tục hay tạo đợt mới
    let (acc, running, pending) = match DLG.with(|dd| {
        dd.borrow().as_ref().map(|d| (d.acc.clone(), d.job.running, d.job.count(Status::Pending)))
    }) {
        Some(x) => x,
        None => return,
    };
    if running && pending > 0 {
        let _ = broadcast::update(&acc, |j| j.running = false);
        log("Gửi tin chủ động: tạm dừng");
        DLG.with(|dd| {
            if let Some(d) = dd.borrow_mut().as_mut() {
                refresh_status(d);
            }
        });
        return;
    }
    let form = DLG.with(|dd| {
        dd.borrow().as_ref().map(|d| {
            let no: HashSet<String> = d.friends.iter().filter(|f| refused(&d.cls, &d.labels, f)).map(|f| f.id.clone()).collect();
            (read_form(d), d.checked.clone(), d.friends.clone(), d.acc_name.clone(), no)
        })
    });
    let Some((form, checked, friends, acc_name, refused_ids)) = form else { return };
    let mut job = match form {
        Ok(j) => j,
        Err(e) => {
            msgbox(hwnd, &e, MB_OK | MB_ICONWARNING);
            return;
        }
    };
    let old = broadcast::load(&acc);
    let same_msg = old.message.trim() == job.message.trim();
    if pending > 0 && same_msg && checked.is_empty() {
        // tiếp tục đợt cũ, cập nhật cấu hình
        if !crate::power::confirm(hwnd, &acc, &acc_name) || !crate::hold::confirm(hwnd, &acc, &acc_name) {
            return;
        }
        let _ = broadcast::update(&acc, |j| {
            j.keep = job.keep.clone();
            j.images = job.images.clone();
            j.rewrite = job.rewrite;
            j.per_day = job.per_day;
            j.delay_min = job.delay_min;
            j.delay_max = job.delay_max;
            j.hours_from = job.hours_from.clone();
            j.hours_to = job.hours_to.clone();
            j.running = true;
        });
    } else {
        if checked.is_empty() {
            msgbox(hwnd, "Hãy tích chọn người nhận trong danh sách bên phải.", MB_OK | MB_ICONINFORMATION);
            return;
        }
        // cùng nội dung với đợt trước: giữ lịch sử (người đã nhận thì không gửi lại), thêm người mới tích
        let mut recips: Vec<Recipient> = if same_msg {
            old.recipients.iter().filter(|r| r.status != Status::Pending || checked.contains(&r.user_id)).cloned().collect()
        } else {
            vec![]
        };
        let mut skipped = 0;
        recips.retain(|r| r.status != Status::Pending || !refused_ids.contains(&r.user_id));
        for f in friends.iter().filter(|f| checked.contains(&f.id)) {
            if refused_ids.contains(&f.id) {
                skipped += 1;
                continue;
            }
            if !recips.iter().any(|r| r.user_id == f.id) {
                recips.push(Recipient {
                    user_id: f.id.clone(),
                    name: f.name.clone(),
                    gender: match f.g {
                        0 => "nam".into(),
                        1 => "nữ".into(),
                        _ => String::new(),
                    },
                    birth_year: f.year,
                    ..Default::default()
                });
            }
        }
        job.recipients = recips;
        let n = job.recipients.iter().filter(|r| r.status == Status::Pending).count();
        let q = format!(
            "Gửi tin này tới {n} người từ tài khoản \"{acc_name}\"?\n\n\
             • {}\n• Tối đa {} người / ngày, nghỉ {}–{} phút giữa hai người, trong khung {}–{}.\n• {}{}\n\n\
             Chỉ gửi cho khách đã đồng ý nhận thông tin từ bạn. Bạn có thể tạm dừng bất cứ lúc nào.",
            if job.rewrite { "AI đổi cách diễn đạt cho từng người, giữ nguyên số liệu và các cụm bạn ghi." } else { "Gửi nguyên văn." },
            job.per_day,
            job.delay_min,
            job.delay_max,
            job.hours_from,
            job.hours_to,
            if job.images.is_empty() { "Không kèm ảnh.".to_string() } else { format!("Kèm {} ảnh sau phần chữ.", job.images.len()) },
            if skipped > 0 { format!("\n• Bỏ qua {skipped} khách đã báo không quan tâm.") } else { String::new() }
        );
        if n == 0 {
            let why = if skipped > 0 {
                "Những người đã chọn đều đã nhận tin này hoặc đã báo không quan tâm."
            } else {
                "Những người đã chọn đều đã nhận tin này rồi."
            };
            msgbox(hwnd, why, MB_OK | MB_ICONINFORMATION);
            return;
        }
        if msgbox(hwnd, &q, MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) != IDYES
            || !crate::power::confirm(hwnd, &acc, &acc_name)
            || !crate::hold::confirm(hwnd, &acc, &acc_name)
        {
            return;
        }
        job.running = true;
        job.created_at = crate::memory::now_str();
        job.today = old.today.clone();
        if let Err(e) = broadcast::save(&acc, &job) {
            msgbox(hwnd, &format!("Không lưu được: {e}"), MB_OK | MB_ICONWARNING);
            return;
        }
        log(&format!("Gửi tin chủ động: bắt đầu đợt mới cho {n} người (tài khoản {acc_name})"));
    }
    DLG.with(|dd| {
        if let Some(d) = dd.borrow_mut().as_mut() {
            refresh_status(d);
        }
    });
}

/// "AI viết thử": viết cho người đang chọn (hoặc người được tích đầu tiên), chạy nền.
unsafe fn do_preview(hwnd: HWND) {
    let job = DLG.with(|dd| {
        dd.borrow().as_ref().map(|d| {
            let row = SendMessageW(d.people, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as LPARAM);
            let f = if row >= 0 {
                d.shown.get(row as usize).map(|&i| d.friends[i].clone())
            } else {
                d.friends.iter().find(|f| d.checked.contains(&f.id)).cloned()
            };
            (read_form(d), f, d.preview_btn)
        })
    });
    let Some((form, f, btn)) = job else { return };
    let job = match form {
        Ok(j) => j,
        Err(e) => {
            msgbox(hwnd, &e, MB_OK | MB_ICONWARNING);
            return;
        }
    };
    let f = f.unwrap_or(Friend { name: "Nguyễn Văn Hùng".into(), g: 0, ..Default::default() });
    EnableWindow(btn, 0);
    set_text(btn, "AI đang viết…");
    let target = hwnd as isize;
    std::thread::spawn(move || {
        let conn = crate::ai::AiConfig::load().connection;
        let who = match f.g {
            0 => Some("anh"),
            1 => Some("chị"),
            _ => None,
        };
        let started = std::time::Instant::now();
        let (msgs, note) = broadcast::compose(&conn, &job, &f.name, who, "em", 0);
        let facts = broadcast::key_facts(&job.message, &job.keep);
        let text = format!(
            "Bản AI viết cho \"{}\" ({note}, {} giây):\n\n{}\n\n— Giữ nguyên: {}{}",
            f.name,
            started.elapsed().as_secs(),
            msgs.join("\n\n"),
            if facts.is_empty() { "(không có)".into() } else { facts.join(" · ") },
            if job.images.is_empty() { String::new() } else { format!("\n— Kèm {} ảnh sau phần chữ.", job.images.len()) }
        );
        if let Ok(mut p) = PREVIEW.lock() {
            *p = Some(text);
        }
        unsafe { PostMessageW(target as HWND, WM_PREVIEW_DONE, 0, 0) };
    });
}

/// Mở ảnh đang xem trước bằng trình xem ảnh của Windows.
unsafe fn open_preview_full() {
    let path = DLG.with(|d| d.try_borrow().ok().and_then(|d| d.as_ref().and_then(|d| d.preview.as_ref().map(|p| p.0.clone()))));
    if let Some(p) = path {
        let op = w("open");
        let f = w(&p);
        windows_sys::Win32::UI::Shell::ShellExecuteW(null_mut(), op.as_ptr(), f.as_ptr(), null(), null(), SW_SHOWNORMAL);
    }
}

unsafe extern "system" fn dlg_proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut cr);
            let mut cv = Canvas::new(hdc);
            cv.fill_rect(cr, 0xFFFFFF);
            DLG.with(|d| {
                if let Some(d) = d.try_borrow().ok().as_deref().and_then(|d| d.as_ref()) {
                    let sc = d.sc;
                    cv.text(
                        rc(s(sc, 24), s(sc, 10), cr.right - s(sc, 24), s(sc, 40)),
                        &format!("Gửi tin chủ động — {}", d.acc_name),
                        d.font_b,
                        0x111827,
                        DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                    );
                    let r = pv_rect(sc);
                    cv.fill_round(r.left, r.top, r.right - r.left, r.bottom - r.top, s(sc, 6), 0xF3F4F6);
                    match &d.preview {
                        Some((_, img)) => {
                            let x = r.left + (r.right - r.left - img.w as i32) / 2;
                            let y = r.top + (r.bottom - r.top - img.h as i32) / 2;
                            cv.image_at(img, x, y);
                        }
                        None => cv.text(
                            rc(r.left + s(sc, 8), r.top, r.right - s(sc, 8), r.bottom),
                            "Bấm vào một ảnh trong danh sách để xem trước",
                            d.font,
                            0x6B7280,
                            DT_CENTER | DT_VCENTER | DT_WORDBREAK,
                        ),
                    }
                }
            });
            cv.finish();
            EndPaint(hwnd, &ps);
            0
        }
        WM_CTLCOLORSTATIC => {
            let ctl = lp as HWND;
            let gray = DLG.with(|d| d.try_borrow().ok().and_then(|d| d.as_ref().map(|d| d.grays.contains(&ctl))).unwrap_or(false));
            SetBkColor(wp as HDC, cref(0xFFFFFF));
            SetTextColor(wp as HDC, cref(if gray { 0x6B7280 } else { 0x1F2937 }));
            GetStockObject(WHITE_BRUSH) as LRESULT
        }
        WM_TIMER if wp == TIMER_REFRESH => {
            DLG.with(|dd| {
                if let Ok(mut b) = dd.try_borrow_mut() {
                    if let Some(d) = b.as_mut() {
                        refresh_status(d);
                    }
                }
            });
            0
        }
        WM_IMG_PREVIEW => {
            refresh_preview(hwnd);
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
            let hit = DLG.with(|d| d.try_borrow().ok().and_then(|d| d.as_ref().map(|d| d.preview.is_some() && contains(&pv_rect(d.sc), x, y))));
            if hit == Some(true) {
                open_preview_full();
            }
            0
        }
        WM_SETCURSOR => {
            let mut pt: POINT = std::mem::zeroed();
            GetCursorPos(&mut pt);
            ScreenToClient(hwnd, &mut pt);
            let over = DLG.with(|d| d.try_borrow().ok().and_then(|d| d.as_ref().map(|d| d.preview.is_some() && contains(&pv_rect(d.sc), pt.x, pt.y))));
            if over == Some(true) && (lp & 0xFFFF) as u32 == HTCLIENT {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                return 1;
            }
            DefWindowProcW(hwnd, m, wp, lp)
        }
        WM_PREVIEW_DONE => {
            let text = PREVIEW.lock().ok().and_then(|mut p| p.take());
            let btn = DLG.with(|d| d.try_borrow().ok().and_then(|d| d.as_ref().map(|d| d.preview_btn)));
            if let Some(b) = btn {
                EnableWindow(b, 1);
                set_text(b, "AI viết thử…");
            }
            if let Some(t) = text {
                msgbox(hwnd, &t, MB_OK | MB_ICONINFORMATION);
            }
            0
        }
        WM_NOTIFY => {
            let hdr = &*(lp as *const NMHDR);
            if hdr.code == LVN_ITEMCHANGED && hdr.idFrom == ID_IMGS as usize {
                let nm = &*(lp as *const NMLISTVIEW);
                if (nm.uNewState ^ nm.uOldState) & LVIS_SELECTED != 0 {
                    PostMessageW(hwnd, WM_IMG_PREVIEW, 0, 0);
                }
            }
            if hdr.code == NM_DBLCLK && hdr.idFrom == ID_IMGS as usize {
                open_preview_full();
            }
            if hdr.code == LVN_ITEMCHANGED && (hdr.idFrom == ID_PEOPLE as usize || hdr.idFrom == ID_IMGS as usize) {
                let nm = &*(lp as *const NMLISTVIEW);
                if nm.uChanged & LVIF_STATE != 0
                    && (nm.uNewState & STATE_MASK) != (nm.uOldState & STATE_MASK)
                    && (nm.uOldState & STATE_MASK) != 0
                {
                    let on = nm.uNewState & STATE_MASK == STATE_CHECKED;
                    DLG.with(|dd| {
                        if let Ok(mut b) = dd.try_borrow_mut() {
                            if let Some(d) = b.as_mut() {
                                if d.filling || nm.iItem < 0 {
                                    return;
                                }
                                let row = nm.iItem as usize;
                                if hdr.idFrom == ID_PEOPLE as usize {
                                    if let Some(&i) = d.shown.get(row) {
                                        let id = d.friends[i].id.clone();
                                        if on {
                                            d.checked.insert(id);
                                        } else {
                                            d.checked.remove(&id);
                                        }
                                    }
                                } else if let Some(im) = d.shown_imgs.get(row).and_then(|&i| d.images.get(i)) {
                                    let p = im.path.clone();
                                    if on {
                                        d.img_checked.insert(p);
                                    } else {
                                        d.img_checked.remove(&p);
                                    }
                                }
                                update_counts(d);
                            }
                        }
                    });
                }
            }
            0
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            match id {
                ID_PROJ if code == CBN_SELCHANGE => {
                    DLG.with(|dd| {
                        if let Some(d) = dd.borrow_mut().as_mut() {
                            fill_images(d);
                        }
                    });
                    PostMessageW(hwnd, WM_IMG_PREVIEW, 0, 0);
                }
                ID_LABEL if code == CBN_SELCHANGE => DLG.with(|dd| {
                    if let Some(d) = dd.borrow_mut().as_mut() {
                        fill_people(d);
                    }
                }),
                ID_SEARCH if code == EN_CHANGE => DLG.with(|dd| {
                    if let Ok(mut b) = dd.try_borrow_mut() {
                        if let Some(d) = b.as_mut() {
                            fill_people(d);
                        }
                    }
                }),
                ID_ALL | ID_NONE => DLG.with(|dd| {
                    if let Some(d) = dd.borrow_mut().as_mut() {
                        for &i in &d.shown {
                            let fid = d.friends[i].id.clone();
                            if id == ID_ALL {
                                d.checked.insert(fid);
                            } else {
                                d.checked.remove(&fid);
                            }
                        }
                        fill_people(d);
                    }
                }),
                ID_ADDFILE => {
                    let files = pick_files(hwnd);
                    DLG.with(|dd| {
                        if let Some(d) = dd.borrow_mut().as_mut() {
                            for f in files {
                                if !d.images.iter().any(|i| i.path == f) {
                                    let cap = std::path::Path::new(&f).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                                    d.images.insert(0, Img { path: f.clone(), caption: cap, project: "(ảnh từ máy)".into(), pid: String::new() });
                                }
                                d.img_checked.insert(f);
                            }
                            fill_images(d);
                        }
                    });
                }
                ID_PREVIEW => do_preview(hwnd),
                ID_START => do_start(hwnd),
                ID_CLOSE => DLG.with(|d| {
                    if let Some(d) = d.borrow_mut().as_mut() {
                        d.done = true;
                    }
                }),
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            DLG.with(|d| {
                if let Some(d) = d.borrow_mut().as_mut() {
                    d.done = true;
                }
            });
            0
        }
        _ => DefWindowProcW(hwnd, m, wp, lp),
    }
}

/// Mở cửa sổ gửi tin chủ động cho tài khoản `acc` (modal trên `owner`).
pub fn open(owner: HWND, acc: &str, acc_name: &str) {
    unsafe {
        let icc = INITCOMMONCONTROLSEX { dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_LISTVIEW_CLASSES };
        InitCommonControlsEx(&icc);
        let hinst = GetModuleHandleW(null());
        let cls = w("MinhlandChatBroadcastDialog");
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(dlg_proc);
        wc.hInstance = hinst;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hbrBackground = GetStockObject(WHITE_BRUSH) as HBRUSH;
        wc.lpszClassName = cls.as_ptr();
        RegisterClassExW(&wc);

        let dpi = GetDpiForWindow(owner).max(96);
        let sc = crate::page::fit(owner, dpi, CW, CH);
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
        let mut r = rc(0, 0, s(sc, CW), s(sc, CH));
        AdjustWindowRectExForDpi(&mut r, style, 0, WS_EX_DLGMODALFRAME, dpi);
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let mut or: RECT = std::mem::zeroed();
        GetWindowRect(owner, &mut or);
        let x = (or.left + ((or.right - or.left) - ww) / 2).max(0);
        let y = (or.top + ((or.bottom - or.top) - wh) / 2).max(0);
        let wa = crate::config::Config::load().accounts.iter().any(|a| a.id == acc && a.is_wa());
        let title = w(if wa { "Gửi tin chủ động cho khách trên WhatsApp" } else { "Gửi tin chủ động cho khách đã kết bạn" });
        let dlg = CreateWindowExW(WS_EX_DLGMODALFRAME, cls.as_ptr(), title.as_ptr(), style, x, y, ww, wh, owner, null_mut(), hinst, null());
        let font = make_font(s(sc, 14), 400, "Segoe UI");
        let font_b = make_font(s(sc, 18), 600, "Segoe UI");
        let mk = |class: &str, text: &str, st: u32, x: i32, y: i32, wd: i32, ht: i32, id: i32| -> HWND {
            let c = w(class);
            let t = w(text);
            let h = CreateWindowExW(0, c.as_ptr(), t.as_ptr(), WS_CHILD | WS_VISIBLE | st, s(sc, x), s(sc, y), s(sc, wd), s(sc, ht), dlg, id as isize as HMENU, hinst, null());
            SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
            h
        };
        let label = |t: &str, x: i32, y: i32, wd: i32| mk("STATIC", t, SS_LEFT | SS_NOPREFIX, x, y + 4, wd, 22, -1);
        let note = |t: &str, x: i32, y: i32, wd: i32, ht: i32| mk("STATIC", t, SS_LEFT | SS_NOPREFIX, x, y, wd, ht, -1);
        let edit = |t: &str, x: i32, y: i32, wd: i32, id: i32| mk("EDIT", t, WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32, x, y, wd, 28, id);
        let multi = |t: &str, x: i32, y: i32, wd: i32, ht: i32, id: i32| {
            let st = WS_TABSTOP | WS_BORDER | WS_VSCROLL | ES_MULTILINE as u32 | ES_WANTRETURN as u32 | ES_AUTOVSCROLL as u32;
            mk("EDIT", &t.replace('\n', "\r\n"), st, x, y, wd, ht, id)
        };
        let btn = |t: &str, x: i32, y: i32, wd: i32, id: i32| mk("BUTTON", t, WS_TABSTOP | BS_PUSHBUTTON as u32, x, y, wd, 32, id);
        let checklist = |x: i32, y: i32, wd: i32, ht: i32, id: i32| {
            let h = mk("SysListView32", "", WS_TABSTOP | WS_BORDER | LVS_REPORT | LVS_SHOWSELALWAYS | LVS_SINGLESEL, x, y, wd, ht, id);
            SendMessageW(h, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as LPARAM);
            h
        };

        let old = broadcast::load(acc);
        let a = crate::ai::AiConfig::load().account(acc);
        let lw = RX - 24 - 24; // bề rộng cột trái

        // ---- cột trái: nội dung + ảnh ----
        label("Nội dung tin bạn soạn (AI chỉ đổi cách diễn đạt, không thêm bớt thông tin)", 24, 48, lw);
        let msg = multi(&old.message, 24, 74, lw, 150, ID_MSG);
        let cue = w("Ví dụ: Chào anh/chị, bên em vừa mở bán khu Vịnh Tiên: nhà liền kề SX2 80 m2 giá 13,3 – 14 tỷ, thanh toán 30% đến 07/2026…");
        SendMessageW(msg, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
        label("Thông tin phải giữ nguyên từng chữ — mỗi dòng một cụm", 24, 232, lw);
        let keep = multi(&old.keep.join("\n"), 24, 258, lw, 56, 0);
        let n1 = note("Số liệu, %, ngày tháng, mã căn (SX2, VT41…) trong tin luôn được giữ nguyên.", 24, 318, lw, 22);
        let rewrite = mk("BUTTON", "Cho AI đổi cách diễn đạt cho từng khách (tránh tin giống hệt nhau)", WS_TABSTOP | BS_AUTOCHECKBOX as u32, 24, 344, lw, 26, 0);
        SendMessageW(rewrite, BM_SETCHECK, if old.message.is_empty() || old.rewrite { BST_CHECKED as usize } else { 0 }, 0);
        label("Ảnh gửi kèm — dự án:", 24, 374, 150);
        let proj = mk("COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32, 176, 372, 390, 300, ID_PROJ);
        let img_count = note("", 576, 378, lw - 552, 22);
        let imgs = checklist(24, IMG_Y, IMG_LW, IMG_H, ID_IMGS);
        lv_add_columns(imgs, sc, &[("Mô tả ảnh (tích để gửi kèm)", IMG_LW - 150), ("Dự án", 120)]);
        btn("Thêm ảnh từ máy…", 24, 600, 170, ID_ADDFILE);
        let n3 = note("Bấm một dòng để xem trước; bấm vào ảnh để xem cỡ lớn.", PV_X, 598, PV_W, 40);

        // ---- cột phải: người nhận ----
        let rw = CW - RX - 24;
        label(if wa { "Người nhận — hội thoại WhatsApp" } else { "Người nhận — bạn bè Zalo" }, RX, 48, 260);
        let label_cb = mk("COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32, RX, 74, 250, 300, ID_LABEL);
        let search = edit("", RX + 260, 74, rw - 260, ID_SEARCH);
        let sc_cue = w("Tìm theo tên");
        SendMessageW(search, EM_SETCUEBANNER, 1, sc_cue.as_ptr() as LPARAM);
        let people = checklist(RX, 108, rw, 330, ID_PEOPLE);
        lv_add_columns(people, sc, &[(if wa { "Tên / số WhatsApp" } else { "Tên Zalo" }, 220), ("Giới tính", 70), ("Nhãn", 130), ("Trạng thái", rw - 445)]);
        btn("Chọn tất cả đang hiện", RX, 444, 190, ID_ALL);
        btn("Bỏ chọn", RX + 198, 444, 100, ID_NONE);
        let people_count = note("", RX + 310, 450, rw - 310, 22);
        label("Tối đa mỗi ngày", RX, 492, 130);
        let per_day = edit(&old.per_day.to_string(), RX + 134, 492, 56, 0);
        label("người · nghỉ", RX + 198, 492, 90);
        let dmin = edit(&old.delay_min.to_string(), RX + 290, 492, 44, 0);
        label("–", RX + 340, 492, 14);
        let dmax = edit(&old.delay_max.to_string(), RX + 356, 492, 44, 0);
        label("phút giữa 2 người", RX + 406, 492, rw - 406);
        label("Khung giờ gửi", RX, 528, 130);
        let hfrom = edit(&old.hours_from, RX + 134, 528, 64, 0);
        label("đến", RX + 206, 528, 36);
        let hto = edit(&old.hours_to, RX + 246, 528, 64, 0);
        let status = note("", RX, 568, rw, 62);

        let n2 = note(
            if wa {
                "⚠ Chỉ gửi cho khách đã đồng ý nhận tin. WhatsApp dễ khóa số khi bị báo cáo spam — giữ số người / ngày thấp."
            } else {
                "⚠ Chỉ gửi cho khách đã đồng ý nhận tin. Gửi hàng loạt dễ bị Zalo hạn chế — giữ số người / ngày thấp."
            },
            24,
            CH - 58,
            660,
            44,
        );
        let preview_btn = btn("AI viết thử…", RX + rw - 110 * 3 - 20 - 30, CH - 48, 140, ID_PREVIEW);
        let start = btn("Bắt đầu gửi", RX + rw - 110 * 2 - 10 - 20, CH - 48, 130, ID_START);
        btn("Đóng", RX + rw - 110, CH - 48, 110, ID_CLOSE);

        // ảnh: Kho ảnh của các dự án tài khoản đang dùng (chưa tích dự án nào thì mọi dự án)
        // mọi dự án có ảnh; dự án tài khoản đang tích lên trước
        let names = crate::database_du_an::project_names();
        let ticked = a.projects();
        let mut pids: Vec<String> = ticked.clone();
        for (id, _) in &names {
            if !pids.contains(id) {
                pids.push(id.clone());
            }
        }
        let mut images: Vec<Img> = old
            .images
            .iter()
            .filter(|p| !p.contains("\\projects\\"))
            .map(|p| Img {
                path: p.clone(),
                caption: std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                project: "(ảnh từ máy)".into(),
                pid: String::new(),
            })
            .collect();
        let mut projects: Vec<(String, String)> = vec![];
        for pid in &pids {
            let pname = names.iter().find(|(id, _)| id == pid).map(|(_, n)| n.clone()).unwrap_or_default();
            for it in crate::images::usable(pid) {
                if let Some(f) = crate::images::file(pid, &it.id) {
                    images.push(Img { path: f.to_string_lossy().to_string(), caption: it.caption.clone(), project: pname.clone(), pid: pid.clone() });
                }
            }
            let n = images.iter().filter(|i| &i.pid == pid).count();
            if n > 0 {
                projects.push((pid.clone(), pname));
            }
        }
        let add_proj = |t: &str| {
            let v = w(t);
            SendMessageW(proj, CB_ADDSTRING, 0, v.as_ptr() as LPARAM);
        };
        add_proj(&format!("Tất cả dự án ({} ảnh)", images.iter().filter(|i| !i.pid.is_empty()).count()));
        for (pid, pname) in &projects {
            let n = images.iter().filter(|i| &i.pid == pid).count();
            add_proj(&format!("{}{pname} ({n} ảnh)", if ticked.contains(pid) { "✓ " } else { "" }));
        }
        // mặc định: dự án đầu tiên tài khoản đang tích (đỡ phải kéo qua ảnh dự án khác)
        let first = projects.iter().position(|(pid, _)| ticked.contains(pid)).map(|i| i + 1).unwrap_or(0);
        SendMessageW(proj, CB_SETCURSEL, first, 0);
        let img_checked: HashSet<String> = old.images.iter().cloned().collect();

        // bạn bè
        let (friends, labels, load_err) = match crate::bot::read_friends(crate::bot::account_port(acc)) {
            Ok((f, l)) => {
                // chỉ hiện nhãn có bạn bè (nhãn chỉ gắn cho nhóm / trống thì bỏ)
                let l: Vec<Label> = l.into_iter().filter(|l| f.iter().any(|x| x.labels.contains(&l.id))).collect();
                (f, l, None)
            }
            Err(e) => (vec![], vec![], Some(e)),
        };
        let add_cb = |t: &str| {
            let v = w(t);
            SendMessageW(label_cb, CB_ADDSTRING, 0, v.as_ptr() as LPARAM);
        };
        if wa {
            add_cb(&format!("Tất cả hội thoại ({})", friends.len()));
        } else {
            add_cb(&format!("Tất cả bạn bè ({})", friends.len()));
            add_cb(&format!("Chưa gắn nhãn ({})", friends.iter().filter(|f| f.labels.is_empty()).count()));
        }
        for l in &labels {
            let n = friends.iter().filter(|f| f.labels.contains(&l.id)).count();
            add_cb(&format!("Nhãn: {} ({n})", l.name));
        }
        SendMessageW(label_cb, CB_SETCURSEL, 0, 0);
        // đợt cũ còn người chờ gửi: tích sẵn những người đó
        let checked: HashSet<String> = old.recipients.iter().filter(|r| r.status == Status::Pending).map(|r| r.user_id.clone()).collect();

        let mut d = Dlg {
            sc,
            done: false,
            filling: false,
            font,
            font_b,
            acc: acc.to_string(),
            acc_name: acc_name.to_string(),
            msg,
            keep,
            rewrite,
            imgs,
            img_count,
            proj,
            projects,
            shown_imgs: vec![],
            preview: None,
            label: label_cb,
            search,
            people,
            people_count,
            per_day,
            dmin,
            dmax,
            hfrom,
            hto,
            status,
            start,
            preview_btn,
            grays: vec![n1, n2, n3, img_count, people_count, status],
            images,
            img_checked,
            friends,
            labels,
            shown: vec![],
            checked,
            job: old,
            cls: crate::classify::load(acc),
            wa,
        };
        fill_images(&mut d);
        fill_people(&mut d);
        // chọn sẵn ảnh đầu để khung xem trước có ảnh ngay
        if !d.shown_imgs.is_empty() {
            let mut it: LVITEMW = std::mem::zeroed();
            it.stateMask = LVIS_SELECTED | LVIS_FOCUSED;
            it.state = LVIS_SELECTED | LVIS_FOCUSED;
            SendMessageW(d.imgs, LVM_SETITEMSTATE, 0, &it as *const _ as LPARAM);
        }
        refresh_status(&mut d);
        if let Some(e) = &load_err {
            set_text(
                d.status,
                &if wa {
                    format!("Không đọc được danh sách chat: {e}. Hãy mở tài khoản này cho WhatsApp Web tải xong rồi mở lại cửa sổ.")
                } else {
                    format!("Không đọc được danh sách bạn bè: {e}. Hãy mở tài khoản này cho Zalo Web tải xong rồi mở lại cửa sổ.")
                },
            );
        }
        DLG.with(|dd| *dd.borrow_mut() = Some(d));
        SetTimer(dlg, TIMER_REFRESH, 3000, None);

        crate::page::attach(dlg, owner);
        let mut m: MSG = std::mem::zeroed();
        loop {
            let done = DLG.with(|d| d.borrow().as_ref().map(|d| d.done).unwrap_or(true));
            if done {
                break;
            }
            if GetMessageW(&mut m, null_mut(), 0, 0) <= 0 {
                PostQuitMessage(0);
                break;
            }
            if m.message == WM_KEYDOWN && m.wParam == VK_ESCAPE as usize {
                DLG.with(|d| {
                    if let Some(d) = d.borrow_mut().as_mut() {
                        d.done = true;
                    }
                });
                continue;
            }
            if IsDialogMessageW(dlg, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        KillTimer(dlg, TIMER_REFRESH);
        // lưu bản nháp nội dung để lần sau mở lại còn nguyên (không đụng tới đợt đang chạy)
        let draft = DLG.with(|dd| dd.borrow().as_ref().map(|d| (get_text(d.msg).replace("\r\n", "\n"), d.acc.clone())));
        if let Some((text, acc)) = draft {
            let j = broadcast::load(&acc);
            if j.recipients.is_empty() && !text.trim().is_empty() {
                let _ = broadcast::update(&acc, |j| j.message = text.trim().to_string());
            }
        }
        crate::page::detach(dlg, owner);
        DestroyWindow(dlg);
        if let Some(d) = DLG.with(|d| d.borrow_mut().take()) {
            DeleteObject(d.font as _);
            DeleteObject(d.font_b as _);
        }
    }
}

#[cfg(test)]
mod tests {
    /// Mở cửa sổ cho tài khoản Đặng Nam, giữ `MLC_HOLD` giây (mặc định 12) rồi đóng — để chụp màn hình.
    /// `cargo test live_broadcast_dialog -- --ignored --nocapture` (cần MLC_PORT = cổng CDP của tài khoản)
    #[test]
    #[ignore]
    fn live_broadcast_dialog() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_CLOSE};
        crate::gfx::gdiplus_init();
        let port: u16 = std::env::var("MLC_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(0);
        crate::bot::set_targets(vec![crate::bot::Target { id: "acc1a211fde9d5".into(), name: "Đặng Nam".into(), port, active: false }]);
        let hold: u64 = std::env::var("MLC_HOLD").ok().and_then(|v| v.parse().ok()).unwrap_or(12);
        std::thread::spawn(move || unsafe {
            std::thread::sleep(std::time::Duration::from_secs(hold));
            let c = crate::util::w("MinhlandChatBroadcastDialog");
            PostMessageW(FindWindowW(c.as_ptr(), std::ptr::null()), WM_CLOSE, 0, 0);
        });
        super::open(std::ptr::null_mut(), "acc1a211fde9d5", "Đặng Nam");
        println!("đã đóng");
    }
}

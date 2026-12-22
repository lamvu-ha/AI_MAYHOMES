//! Hộp thoại "Chiến dịch kết bạn & nhắn tin": cấu hình theo tài khoản + "AI viết thử" cho một người.

use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::campaign::{self, Campaign, Draft, Outreach};
use crate::gfx::*;
use crate::util::{log, w};

const SS_LEFT: u32 = 0x0000;
const SS_NOPREFIX: u32 = 0x0080;

const ID_ACCOUNT: i32 = 3001;
const ID_PICK: i32 = 3002;
const ID_PREVIEW: i32 = 3003;
const ID_SAVE: i32 = 3004;
const ID_CANCEL: i32 = 3005;
const ID_PICK_PROJ: i32 = 3006;
const ID_PROJECT: i32 = 3007;
const ID_STYLE: i32 = 3008;
const ID_RUN: i32 = 3009;
const TIMER_STATUS: usize = 1;
/// (giá trị lưu, chữ hiện) — cùng thứ tự với ô chọn
const STYLES: [(&str, &str); 5] = [
    (campaign::STYLE_CONSULT, "Chào mời chuyên nghiệp, cá nhân hóa (AI học 10 bài mẫu + thông tin bạn dán)"),
    (campaign::STYLE_CHAT, "Nhắn tự nhiên: vài tin ngắn + ảnh (như người thật)"),
    (campaign::STYLE_FULL, "Tin chào mời đầy đủ (hạ tầng, giá, chính sách)"),
    (campaign::STYLE_SHORT, "Tin làm quen ngắn"),
    (campaign::STYLE_TEMPLATE, "Gửi nguyên bài mẫu ở ô Mục tiêu (chỉ đổi tên, anh/chị)"),
];
/// kết quả "AI viết thử" từ luồng nền
const WM_PREVIEW_DONE: u32 = 0x8000 + 31;

/// (giá trị lưu, chữ hiện) ngôn ngữ AI viết tin — chỉ hiện với tài khoản WhatsApp
const LANGS: [(&str, &str); 2] = [(campaign::LANG_VI, "Tiếng Việt"), (campaign::LANG_EN, "English (tiếng Anh)")];

const ADDRESS: [&str; 4] = ["em - anh/chị", "mình - bạn", "tôi - quý khách", "em - quý khách"];
const CW: i32 = 760;
const CH: i32 = 840;
const LX: i32 = 24;
const LW: i32 = 230;
const FX: i32 = 260;
const FW: i32 = 476;
/// dải ảnh gửi kèm (vẽ tay): ô vuông THUMB, cách nhau GAP, góc trên bên phải có nút ×
const STRIP_Y: i32 = 334;
const THUMB: i32 = 70;
const GAP: i32 = 8;
const XBTN: i32 = 20;
/// đường kẻ ngang trên phần "Xem thử AI viết"
const SEP_Y: i32 = 512;

static PREVIEW: Mutex<Option<Result<Draft, String>>> = Mutex::new(None);

struct Dlg {
    sc: f32,
    done: bool,
    font: HFONT,
    font_b: HFONT,
    accounts: Vec<(String, String)>,
    cur: usize,
    outreach: Outreach,
    sender: HWND,
    goal: HWND,
    address: HWND,
    style: HWND,
    /// (id, tên) dự án; vị trí 0 trong ô chọn = "không chọn"
    projects: Vec<(String, String)>,
    project: HWND,
    /// ảnh gửi kèm: (đường dẫn, ảnh thu nhỏ)
    images: Vec<(String, Option<Image>)>,
    limit: HWND,
    dmin: HWND,
    dmax: HWND,
    from: HWND,
    to: HWND,
    /// "AI nhắn bằng" (chỉ hiện khi đang chọn tài khoản WhatsApp)
    lang_label: HWND,
    lang: HWND,
    pname: HWND,
    pnote: HWND,
    pbtn: HWND,
    result: HWND,
    run_btn: HWND,
    status: HWND,
    grays: Vec<HWND>,
}

thread_local! {
    static DLG: RefCell<Option<Dlg>> = const { RefCell::new(None) };
}

fn s(sc: f32, v: i32) -> i32 {
    (v as f32 * sc).round() as i32
}

unsafe fn get_text(h: HWND) -> String {
    let n = GetWindowTextLengthW(h).max(0) as usize;
    let mut buf = vec![0u16; n + 1];
    GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..n]).replace("\r\n", "\n")
}

unsafe fn set_text(h: HWND, t: &str) {
    let v = w(&t.replace("\r\n", "\n").replace('\n', "\r\n"));
    SetWindowTextW(h, v.as_ptr());
}

unsafe fn num(h: HWND, default: u32, max: u32) -> u32 {
    get_text(h).trim().parse::<u32>().map(|v| v.min(max)).unwrap_or(default)
}

fn thumbs(paths: &[String]) -> Vec<(String, Option<Image>)> {
    paths.iter().map(|p| (p.clone(), load_image_fit(std::path::Path::new(p), THUMB * 3, THUMB * 3))).collect()
}

unsafe fn fill(d: &mut Dlg, c: &Campaign) {
    d.images = thumbs(&c.images);
    set_text(d.sender, &c.sender);
    set_text(d.goal, &c.goal);
    set_text(d.address, &c.address_style);
    let sel = d.projects.iter().position(|(id, _)| *id == c.project_id).map(|i| i + 1).unwrap_or(0);
    SendMessageW(d.project, CB_SETCURSEL, sel, 0);
    let st = STYLES.iter().position(|(v, _)| *v == c.message_style).unwrap_or(0);
    SendMessageW(d.style, CB_SETCURSEL, st, 0);
    set_text(d.limit, &c.daily_limit.to_string());
    set_text(d.dmin, &c.delay_min.to_string());
    set_text(d.dmax, &c.delay_max.to_string());
    set_text(d.from, &c.hours_from);
    set_text(d.to, &c.hours_to);
    let li = LANGS.iter().position(|(v, _)| *v == c.language).unwrap_or(0);
    SendMessageW(d.lang, CB_SETCURSEL, li, 0);
    let show = if campaign::is_wa_account(&d.accounts[d.cur].0) { SW_SHOW } else { SW_HIDE };
    ShowWindow(d.lang_label, show);
    ShowWindow(d.lang, show);
}

unsafe fn collect(d: &Dlg) -> Result<Campaign, String> {
    let mut c = Campaign {
        sender: get_text(d.sender).trim().to_string(),
        goal: get_text(d.goal).trim().to_string(),
        project_id: selected_project(d).map(|(id, _)| id).unwrap_or_default(),
        address_style: get_text(d.address).trim().to_string(),
        message_style: STYLES[(SendMessageW(d.style, CB_GETCURSEL, 0, 0).max(0) as usize).min(STYLES.len() - 1)].0.to_string(),
        images: d.images.iter().map(|(p, _)| p.clone()).collect(),
        daily_limit: num(d.limit, 50, 200).max(1),
        delay_min: num(d.dmin, 3, 240).max(1),
        delay_max: num(d.dmax, 8, 480).max(1),
        hours_from: get_text(d.from).trim().to_string(),
        hours_to: get_text(d.to).trim().to_string(),
        // Zalo luôn nhắn tiếng Việt; WhatsApp theo ô "AI nhắn bằng"
        language: if campaign::is_wa_account(&d.accounts[d.cur].0) {
            LANGS[(SendMessageW(d.lang, CB_GETCURSEL, 0, 0).max(0) as usize).min(LANGS.len() - 1)].0.to_string()
        } else {
            campaign::LANG_VI.to_string()
        },
    };
    if c.delay_max < c.delay_min {
        std::mem::swap(&mut c.delay_min, &mut c.delay_max);
    }
    if campaign::is_wa_account(&d.accounts[d.cur].0) && c.delay_min < campaign::WA_DELAY_MIN {
        return Err(format!(
            "WhatsApp: nghỉ giữa 2 người tối thiểu {} phút — WhatsApp khóa số rất nhanh khi nhắn dồn dập cho người lạ.",
            campaign::WA_DELAY_MIN
        ));
    }
    if !crate::ai::valid_hhmm(&c.hours_from) || !crate::ai::valid_hhmm(&c.hours_to) {
        return Err("Khung giờ chạy phải có dạng HH:MM, ví dụ 08:30 và 20:00.".into());
    }
    if let Some(bad) = c.images.iter().find(|p| !std::path::Path::new(p).is_file()) {
        return Err(format!("Không tìm thấy file ảnh:\n{bad}"));
    }
    Ok(c)
}

unsafe fn selected_project(d: &Dlg) -> Option<(String, String)> {
    let i = SendMessageW(d.project, CB_GETCURSEL, 0, 0);
    if i <= 0 {
        return None;
    }
    d.projects.get(i as usize - 1).cloned()
}

/// Ô ảnh thứ `i` trong dải (tọa độ đã nhân tỉ lệ màn hình).
fn cell(sc: f32, i: usize) -> RECT {
    let x = FX + i as i32 * (THUMB + GAP);
    rc(s(sc, x), s(sc, STRIP_Y), s(sc, x + THUMB), s(sc, STRIP_Y + THUMB))
}

fn xbtn(sc: f32, i: usize) -> RECT {
    let c = cell(sc, i);
    rc(c.right - s(sc, XBTN + 3), c.top + s(sc, 3), c.right - s(sc, 3), c.top + s(sc, XBTN + 3))
}

unsafe fn paint_strip(cv: &mut Canvas, d: &Dlg) {
    let sc = d.sc;
    if d.images.is_empty() {
        let r = rc(s(sc, FX), s(sc, STRIP_Y), s(sc, FX + FW), s(sc, STRIP_Y + THUMB));
        cv.fill_round(r.left, r.top, r.right - r.left, r.bottom - r.top, s(sc, 8), 0xF9FAFB);
        cv.stroke_round(r.left, r.top, r.right - r.left, r.bottom - r.top, s(sc, 8), 0xD1D5DB, 1.0);
        cv.text(r, "Chưa có ảnh — chọn từ Kho ảnh dự án hoặc từ máy", d.font, 0x6B7280, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        return;
    }
    for (i, (path, img)) in d.images.iter().enumerate() {
        let c = cell(sc, i);
        let (cw, ch) = (c.right - c.left, c.bottom - c.top);
        match img {
            Some(img) => cv.image_round(img, c.left, c.top, cw, ch, s(sc, 8)),
            None => {
                cv.fill_round(c.left, c.top, cw, ch, s(sc, 8), 0xFEE2E2);
                let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                cv.text(rc(c.left + 4, c.top, c.right - 4, c.bottom), &format!("lỗi ảnh\n{name}"), d.font, 0xB91C1C, DT_CENTER | DT_WORDBREAK);
            }
        }
        cv.stroke_round(c.left, c.top, cw, ch, s(sc, 8), 0xD1D5DB, 1.0);
        let x = xbtn(sc, i);
        cv.fill_circle(x.left, x.top, x.right - x.left, 0x374151);
        cv.text(x, "×", d.font, 0xFFFFFF, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
    }
}

/// Bấm vào dải ảnh: × = bỏ ảnh, chỗ khác = mở ảnh.
unsafe fn strip_click(hwnd: HWND, x: i32, y: i32) {
    let act = DLG.with(|dd| {
        let mut b = dd.borrow_mut();
        let d = b.as_mut()?;
        for i in 0..d.images.len() {
            if contains(&xbtn(d.sc, i), x, y) {
                d.images.remove(i);
                return Some(None);
            }
            if contains(&cell(d.sc, i), x, y) {
                return Some(Some(d.images[i].0.clone()));
            }
        }
        None
    });
    match act {
        Some(None) => {
            InvalidateRect(hwnd, null(), 1);
        }
        Some(Some(path)) => {
            let (op, f) = (w("open"), w(&path));
            windows_sys::Win32::UI::Shell::ShellExecuteW(null_mut(), op.as_ptr(), f.as_ptr(), null(), null(), SW_SHOWNORMAL);
        }
        None => {}
    }
}

/// Thêm ảnh vào dải (bỏ trùng, tối đa MAX_IMAGES).
unsafe fn add_images(hwnd: HWND, files: Vec<String>) {
    let dropped = DLG.with(|dd| {
        let mut b = dd.borrow_mut();
        let Some(d) = b.as_mut() else { return 0 };
        let mut dropped = 0;
        for f in files {
            if d.images.iter().any(|(p, _)| p.eq_ignore_ascii_case(&f)) {
                continue;
            }
            if d.images.len() >= campaign::MAX_IMAGES {
                dropped += 1;
                continue;
            }
            d.images.extend(thumbs(&[f]));
        }
        dropped
    });
    InvalidateRect(hwnd, null(), 1);
    if dropped > 0 {
        msg(hwnd, &format!("Mỗi người chỉ gửi kèm tối đa {} ảnh — đã bỏ bớt {dropped} ảnh.", campaign::MAX_IMAGES));
    }
}

/// "Kho ảnh dự án…": chọn ảnh trong kho ảnh của dự án đang chọn.
unsafe fn pick_from_project(hwnd: HWND) {
    let job = DLG.with(|dd| {
        let b = dd.borrow();
        let d = b.as_ref()?;
        let (pid, pname) = selected_project(d)?;
        let dir = crate::database_du_an::store::root().join(&pid).join("images");
        let mut preset = vec![];
        let mut others = 0;
        for (p, _) in &d.images {
            let pb = std::path::Path::new(p);
            match pb.parent().filter(|par| *par == dir.as_path()).and(pb.file_stem()) {
                Some(stem) => preset.push(stem.to_string_lossy().to_string()),
                None => others += 1,
            }
        }
        Some((pid, pname, preset, others, dir))
    });
    let Some((pid, pname, preset, others, dir)) = job else {
        msg(hwnd, "Chọn \"Dự án tư vấn\" trước, rồi bấm \"Kho ảnh dự án…\" để lấy ảnh của dự án đó.");
        return;
    };
    let max = campaign::MAX_IMAGES.saturating_sub(others);
    if max == 0 {
        msg(hwnd, &format!("Đã đủ {} ảnh gửi kèm. Bấm × trên ảnh để bỏ bớt.", campaign::MAX_IMAGES));
        return;
    }
    let Some(ids) = crate::image_pick::pick(hwnd, &pid, &pname, &preset, max) else { return };
    let chosen: Vec<String> =
        ids.iter().filter_map(|id| crate::images::file(&pid, id)).map(|f| f.to_string_lossy().to_string()).collect();
    DLG.with(|dd| {
        if let Some(d) = dd.borrow_mut().as_mut() {
            // thay phần ảnh của dự án này bằng lựa chọn mới, giữ nguyên ảnh lấy từ máy
            d.images.retain(|(p, _)| std::path::Path::new(p).parent().map(|par| par != dir.as_path()).unwrap_or(true));
        }
    });
    add_images(hwnd, chosen);
}

/// Dòng trạng thái chiến dịch của tài khoản đang chọn + chữ trên nút chạy.
unsafe fn refresh_status() {
    DLG.with(|dd| {
        let b = dd.borrow();
        let Some(d) = b.as_ref() else { return };
        let acc = &d.accounts[d.cur].0;
        let r = campaign::run(acc);
        let c = d.outreach.campaign(acc);
        let mut tm: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut tm);
        let day = format!("{:04}-{:02}-{:02}", tm.wYear, tm.wMonth, tm.wDay);
        let left = campaign::pending(acc).len();
        let head = if r.running {
            if r.limited_day == day {
                "Đang chạy — tạm nghỉ đến mai (Zalo giới hạn tìm số)".to_string()
            } else if r.fr_paused() {
                let mins = (r.fr_pause_until.saturating_sub(campaign::unix_now()) + 59) / 60;
                format!("Đang chạy — tạm dừng kết bạn thêm ~{}h{:02} (vẫn nhắn tin, lời mời gửi bù sau)", mins / 60, mins % 60)
            } else {
                format!("Đang chạy · hôm nay {}/{} người", r.today_count(&day), c.daily_limit)
            }
        } else {
            "Chưa chạy".to_string()
        };
        let mut t = format!("{head} · còn {left} số chưa liên hệ\n{}", campaign::queue_text(acc));
        if !r.last.is_empty() {
            t.push_str(&format!("\nGần nhất: {}", r.last));
        }
        set_text(d.status, &t);
        set_text(d.run_btn, if r.running { "Tạm dừng" } else { "Bắt đầu chạy" });
    });
}

/// Bấm "Bắt đầu chạy" / "Tạm dừng".
unsafe fn toggle_run(hwnd: HWND) {
    let job = DLG.with(|dd| {
        let mut b = dd.borrow_mut();
        let d = b.as_mut()?;
        let acc = d.accounts[d.cur].clone();
        Some((acc, collect(d)))
    });
    let Some(((acc, acc_name), camp)) = job else { return };
    if campaign::is_running(&acc) {
        campaign::update_run(&acc, |r| {
            r.running = false;
            r.last = "Bạn đã tạm dừng chiến dịch.".into();
        });
        crate::bot::reset_campaign_draft(&acc);
        log(&format!("Chiến dịch [{acc_name}]: tạm dừng"));
        refresh_status();
        return;
    }
    let camp = match camp {
        Ok(c) => c,
        Err(e) => {
            msg(hwnd, &e);
            return;
        }
    };
    let left = campaign::pending(&acc).len();
    if left == 0 {
        msg(hwnd, "Danh sách SĐT không còn số nào chưa liên hệ cho tài khoản này. Dán thêm số vào danh sách trước.");
        return;
    }
    if camp.project_id.is_empty() && camp.goal.trim().is_empty() {
        msg(hwnd, "Chọn \"Dự án tư vấn\" hoặc ghi \"Mục tiêu & lời giới thiệu\" để AI có nội dung chào mời.");
        return;
    }
    let wa = campaign::is_wa_account(&acc);
    if camp.message_style == campaign::STYLE_TEMPLATE && campaign::wa_template_messages(&camp.goal, "").is_empty() {
        msg(hwnd, "Kiểu \"Gửi nguyên bài mẫu\": dán bài mẫu vào ô \"Mục tiêu & lời giới thiệu thêm\".");
        return;
    }
    let q = if wa {
        let content = if camp.message_style == campaign::STYLE_TEMPLATE {
            let n = campaign::wa_template_messages(&camp.goal, "").len();
            let base = if n > 1 { format!("gửi nguyên bài mẫu ({n} tin, tách bằng dòng ---)") } else { "gửi nguyên bài mẫu".to_string() };
            let lang = if campaign::template_closing_lang(&camp) == campaign::LANG_EN { " tiếng Anh" } else { "" };
            let warn = if campaign::template_vietnamese(&camp) {
                "\n   ⚠ Đã chọn nhắn tiếng Anh nhưng bài mẫu đang viết tiếng Việt: tin gửi đi vẫn là tiếng Việt (câu chốt cũng tiếng Việt). \
                 Muốn nhắn tiếng Anh, dán bài mẫu tiếng Anh vào ô Mục tiêu hoặc chọn kiểu tin do AI viết."
            } else {
                ""
            };
            format!("{base} + một câu chốt cuối{lang} đổi theo từng khách ({} câu xoay vòng){warn}", campaign::WA_CLOSINGS.len())
        } else {
            let lang = if camp.english() { "TIẾNG ANH" } else { "tiếng Việt" };
            format!("AI viết riêng cho từng người bằng {lang} theo dự án / mục tiêu đã chọn")
        };
        w(&format!(
            "Bắt đầu chiến dịch WhatsApp cho tài khoản \"{acc_name}\"?\n\n\
             • {left} số chưa liên hệ trong Danh sách SĐT — chạy lần lượt từng chiến dịch, xong lô cũ mới sang lô mới\n\
             • {queue}\n\
             • Mỗi người: mở hội thoại theo số (trang WhatsApp tải lại) → gửi tin{}; số không dùng WhatsApp thì bỏ qua\n\
             • Nội dung: {content}\n\
             • Tối đa {} người/ngày, nghỉ {}–{} phút giữa 2 người, chạy {}–{}\n\n\
             Chiến dịch chạy khi ứng dụng mở và WhatsApp của tài khoản này đang đăng nhập; bạn đang dùng tài khoản đó thì tự chờ.\n\
             ⚠ WhatsApp khóa số rất nhanh khi người nhận bấm \"Báo cáo\" / \"Chặn\". Chỉ gửi cho khách đã đồng ý nhận tin.",
            if camp.images.is_empty() { String::new() } else { format!(" + {} ảnh", camp.images.len()) },
            camp.daily_limit,
            camp.delay_min,
            camp.delay_max,
            camp.hours_from,
            camp.hours_to,
            queue = campaign::queue_text(&acc),
        ))
    } else {
        w(&format!(
        "Bắt đầu chiến dịch cho tài khoản \"{acc_name}\"?\n\n\
         • {left} số chưa liên hệ trong Danh sách SĐT — chạy lần lượt từng chiến dịch, xong lô cũ mới sang lô mới\n\
         • {queue}\n\
         • Mỗi người: tìm số → gửi kết bạn (kèm lời nhắn) → gửi tin chào mời{}\n\
         • Tối đa {} người/ngày, nghỉ {}–{} phút giữa 2 người, chạy {}–{}\n\
         • AI viết riêng cho từng người theo dự án / mục tiêu đã chọn\n\n\
         Chiến dịch chạy khi ứng dụng mở và Zalo của tài khoản này đang đăng nhập; bạn đang dùng tài khoản đó thì tự chờ.\n\
         Chỉ nên gửi cho khách đã đồng ý nhận thông tin — gửi nhiều cho người lạ dễ bị Zalo khóa tính năng.",
        if camp.images.is_empty() { String::new() } else { format!(" + {} ảnh", camp.images.len()) },
        camp.daily_limit,
        camp.delay_min,
        camp.delay_max,
        camp.hours_from,
        camp.hours_to,
        queue = campaign::queue_text(&acc),
        ))
    };
    let cap = w("Chạy chiến dịch");
    if MessageBoxW(hwnd, q.as_ptr(), cap.as_ptr(), MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) != IDYES {
        return;
    }
    // lưu cấu hình đang thấy trên màn hình rồi bật chạy
    DLG.with(|dd| {
        if let Some(d) = dd.borrow_mut().as_mut() {
            d.outreach.campaigns.insert(acc.clone(), camp.clone());
            d.outreach.save();
        }
    });
    crate::bot::reset_campaign_draft(&acc);
    campaign::update_run(&acc, |r| {
        r.running = true;
        r.limited_day.clear();
        r.fr_pause_until = 0;
        r.last = "Đã bắt đầu — AI đang viết tin cho người đầu tiên…".into();
    });
    log(&format!("Chiến dịch [{acc_name}]: bắt đầu ({left} số, tối đa {}/ngày)", camp.daily_limit));
    refresh_status();
}

unsafe fn msg(hwnd: HWND, t: &str) {
    let tt = w(t);
    let c = w("Chiến dịch");
    MessageBoxW(hwnd, tt.as_ptr(), c.as_ptr(), MB_OK | MB_ICONWARNING);
}

/// Hộp chọn nhiều ảnh; trả về danh sách đường dẫn.
unsafe fn pick_images(owner: HWND) -> Vec<String> {
    let mut buf = vec![0u16; 32 * 1024];
    let filter: Vec<u16> = "Ảnh (*.jpg;*.jpeg;*.png;*.gif;*.webp)\0*.jpg;*.jpeg;*.png;*.gif;*.webp\0\0".encode_utf16().collect();
    let title = w("Chọn ảnh gửi kèm");
    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_ALLOWMULTISELECT | OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if GetOpenFileNameW(&mut ofn) == 0 {
        return vec![];
    }
    // "thư mục\0file1\0file2\0\0" hoặc "đường dẫn đầy đủ\0\0"
    let parts: Vec<String> = buf
        .split(|&c| c == 0)
        .take_while(|p| !p.is_empty())
        .map(String::from_utf16_lossy)
        .collect();
    match parts.len() {
        0 => vec![],
        1 => parts,
        _ => parts[1..].iter().map(|f| format!("{}\\{}", parts[0].trim_end_matches('\\'), f)).collect(),
    }
}

unsafe fn start_preview(hwnd: HWND) {
    let job = DLG.with(|dd| {
        dd.borrow().as_ref().map(|d| (collect(d), get_text(d.pname), get_text(d.pnote), d.pbtn, d.result))
    });
    let Some((camp, name, note, btn, result)) = job else { return };
    let camp = match camp {
        Ok(c) => c,
        Err(e) => {
            msg(hwnd, &e);
            return;
        }
    };
    // WhatsApp + gửi nguyên bài mẫu: không cần AI, hiện đúng các tin sẽ gửi
    let wa = DLG.with(|dd| dd.borrow().as_ref().map(|d| campaign::is_wa_account(&d.accounts[d.cur].0)).unwrap_or(false));
    if wa && camp.message_style == campaign::STYLE_TEMPLATE {
        let acc = DLG.with(|dd| dd.borrow().as_ref().map(|d| d.accounts[d.cur].0.clone())).unwrap_or_default();
        let m = campaign::wa_template_messages(&camp.goal, &name);
        let m = if m.is_empty() { m } else { campaign::wa_with_closing(m, campaign::wa_closing(&acc, campaign::run(&acc).total, campaign::template_closing_lang(&camp))) };
        let t = if m.is_empty() {
            "Chưa có bài mẫu: dán nội dung vào ô \"Mục tiêu & lời giới thiệu thêm\".".to_string()
        } else {
            m.iter()
                .enumerate()
                .map(|(i, x)| format!("Tin {} ({} ký tự):\n{x}", i + 1, x.chars().count()))
                .collect::<Vec<_>>()
                .join("\n\n")
                + "\n\n(Câu chốt cuối tin đổi lần lượt theo từng khách — xem thử lại để thấy câu khác sau mỗi người đã nhắn.)"
                + if campaign::template_vietnamese(&camp) {
                    "\n⚠ Đã chọn nhắn tiếng Anh nhưng bài mẫu đang viết tiếng Việt — dán bài mẫu tiếng Anh, hoặc chọn kiểu tin do AI viết để AI viết tiếng Anh."
                } else {
                    ""
                }
        };
        set_text(result, &t);
        return;
    }
    EnableWindow(btn, 0);
    set_text(result, "AI đang đọc dữ liệu dự án và viết… (khoảng 30–90 giây)");
    let conn = crate::ai::AiConfig::load().connection;
    let target = hwnd as isize;
    std::thread::spawn(move || {
        let r = campaign::write_for(&conn, &camp, &name, &note);
        if let Ok(mut p) = PREVIEW.lock() {
            *p = Some(r);
        }
        PostMessageW(target as HWND, WM_PREVIEW_DONE, 0, 0);
    });
}

unsafe fn switch_account(new_idx: usize) {
    DLG.with(|dd| {
        if let Some(d) = dd.borrow_mut().as_mut() {
            if new_idx == d.cur || new_idx >= d.accounts.len() {
                return;
            }
            if let Ok(c) = collect(d) {
                let id = d.accounts[d.cur].0.clone();
                d.outreach.campaigns.insert(id, c);
            }
            d.cur = new_idx;
            let c = d.outreach.campaign(&d.accounts[new_idx].0);
            fill(d, &c);
            InvalidateRect(GetParent(d.goal), null(), 1);
        }
    });
    refresh_status();
}

unsafe fn do_save(hwnd: HWND) {
    let r = DLG.with(|dd| {
        dd.borrow_mut().as_mut().map(|d| match collect(d) {
            Ok(c) => {
                let id = d.accounts[d.cur].0.clone();
                d.outreach.campaigns.insert(id.clone(), c);
                d.outreach.save();
                crate::bot::reset_campaign_draft(&id);
                d.done = true;
                Ok(())
            }
            Err(e) => Err(e),
        })
    });
    match r {
        Some(Err(e)) => msg(hwnd, &e),
        Some(Ok(())) => log("Đã lưu cấu hình chiến dịch kết bạn"),
        None => {}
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
                if let Ok(d) = d.try_borrow() {
                    if let Some(d) = d.as_ref() {
                        let sc = d.sc;
                        cv.text(
                            rc(s(sc, LX), s(sc, 12), cr.right - s(sc, 24), s(sc, 42)),
                            "Chiến dịch kết bạn & nhắn tin đầu tiên",
                            d.font_b,
                            0x111827,
                            DT_SINGLELINE | DT_VCENTER,
                        );
                        let ly = s(sc, SEP_Y);
                        cv.fill_rect(rc(s(sc, LX), ly, cr.right - s(sc, 24), ly + 1), 0xE6E8EB);
                        paint_strip(&mut cv, d);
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
        WM_TIMER => {
            if wp == TIMER_STATUS {
                refresh_status();
            }
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
            strip_click(hwnd, x, y);
            0
        }
        WM_PREVIEW_DONE => {
            let r = PREVIEW.lock().ok().and_then(|mut p| p.take());
            DLG.with(|d| {
                if let Some(d) = d.borrow().as_ref() {
                    EnableWindow(d.pbtn, 1);
                    let t = match r {
                        Some(Ok(dr)) => format!(
                            "Lời mời kết bạn ({} ký tự):\n{}\n\nTin nhắn đầu tiên ({} ký tự):\n{}",
                            dr.friend_request.chars().count(),
                            dr.friend_request,
                            dr.first_message.chars().count(),
                            dr.first_message
                        ),
                        Some(Err(e)) => format!("Không viết được: {e}"),
                        None => String::new(),
                    };
                    set_text(d.result, &t);
                }
            });
            0
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            match id {
                ID_SAVE => do_save(hwnd),
                ID_CANCEL => DLG.with(|d| {
                    if let Some(d) = d.borrow_mut().as_mut() {
                        d.done = true;
                    }
                }),
                ID_PREVIEW => start_preview(hwnd),
                ID_PICK => {
                    let files = pick_images(hwnd);
                    if !files.is_empty() {
                        add_images(hwnd, files);
                    }
                }
                ID_PICK_PROJ => pick_from_project(hwnd),
                ID_RUN => toggle_run(hwnd),
                ID_ACCOUNT if code == CBN_SELCHANGE => {
                    let sel = SendMessageW(lp as HWND, CB_GETCURSEL, 0, 0).max(0) as usize;
                    switch_account(sel);
                }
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

/// Mở hộp thoại. `accounts`: (id, tên) các tài khoản Zalo; `sample`: (tên, ghi chú) người để viết thử.
pub fn open(owner: HWND, accounts: Vec<(String, String)>, selected: Option<String>, sample: (String, String)) {
    if accounts.is_empty() {
        return;
    }
    unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = w("MinhlandChatCampaignDialog");
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(dlg_proc);
        wc.hInstance = hinst;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hbrBackground = GetStockObject(WHITE_BRUSH) as HBRUSH;
        wc.lpszClassName = cls.as_ptr();
        RegisterClassExW(&wc);

        let dpi = GetDpiForWindow(owner).max(96);
        let sc = dpi as f32 / 96.0;
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
        let mut r = rc(0, 0, s(sc, CW), s(sc, CH));
        AdjustWindowRectExForDpi(&mut r, style, 0, WS_EX_DLGMODALFRAME, dpi);
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let mut or: RECT = std::mem::zeroed();
        GetWindowRect(owner, &mut or);
        let x = or.left + ((or.right - or.left) - ww) / 2;
        let y = (or.top + ((or.bottom - or.top) - wh) / 2).max(or.top);
        let title = w("Chiến dịch kết bạn & nhắn tin");
        let dlg = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            cls.as_ptr(),
            title.as_ptr(),
            style,
            x,
            y,
            ww,
            wh,
            owner,
            null_mut(),
            hinst,
            null(),
        );
        let font = make_font(s(sc, 14), 400, "Segoe UI");
        let font_b = make_font(s(sc, 18), 600, "Segoe UI");
        let mk = |class: &str, text: &str, st: u32, x: i32, y: i32, wd: i32, ht: i32, id: i32| -> HWND {
            let c = w(class);
            let t = w(text);
            let h = CreateWindowExW(
                0,
                c.as_ptr(),
                t.as_ptr(),
                WS_CHILD | WS_VISIBLE | st,
                s(sc, x),
                s(sc, y),
                s(sc, wd),
                s(sc, ht),
                dlg,
                id as isize as HMENU,
                hinst,
                null(),
            );
            SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
            h
        };
        let label = |t: &str, x: i32, y: i32, wd: i32| mk("STATIC", t, SS_LEFT | SS_NOPREFIX, x, y + 4, wd, 22, -1);
        let note = |t: &str, x: i32, y: i32, wd: i32, ht: i32| mk("STATIC", t, SS_LEFT | SS_NOPREFIX, x, y, wd, ht, -1);
        let edit = |x: i32, y: i32, wd: i32| mk("EDIT", "", WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32, x, y, wd, 28, 0);
        let multi = |x: i32, y: i32, wd: i32, ht: i32, ro: bool| {
            let mut st = WS_TABSTOP | WS_BORDER | WS_VSCROLL | ES_MULTILINE as u32 | ES_WANTRETURN as u32 | ES_AUTOVSCROLL as u32;
            if ro {
                st |= ES_READONLY as u32;
            }
            mk("EDIT", "", st, x, y, wd, ht, 0)
        };
        let btn = |t: &str, x: i32, y: i32, wd: i32, id: i32| mk("BUTTON", t, WS_TABSTOP | BS_PUSHBUTTON as u32, x, y, wd, 32, id);

        label("Tài khoản gửi (Zalo / WhatsApp)", LX, 56, LW);
        let account = mk("COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32, FX, 56, 300, 240, ID_ACCOUNT);
        for (_, name) in &accounts {
            let v = w(name);
            SendMessageW(account, CB_ADDSTRING, 0, v.as_ptr() as LPARAM);
        }
        let cur = selected.and_then(|sid| accounts.iter().position(|(id, _)| *id == sid)).unwrap_or(0);
        SendMessageW(account, CB_SETCURSEL, cur, 0);

        label("Bạn là ai (người gửi)", LX, 96, LW);
        let sender = edit(FX, 96, FW);
        let cue = w("ví dụ: Vũ - chuyên viên tư vấn Mayhomes");
        SendMessageW(sender, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
        label("Dự án tư vấn", LX, 136, LW);
        let project = mk("COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32, FX, 136, FW, 300, ID_PROJECT);
        let projects = crate::database_du_an::project_names();
        let none = w("(không chọn — AI chỉ dùng phần giới thiệu bên dưới)");
        SendMessageW(project, CB_ADDSTRING, 0, none.as_ptr() as LPARAM);
        for (_, name) in &projects {
            let v = w(name);
            SendMessageW(project, CB_ADDSTRING, 0, v.as_ptr() as LPARAM);
        }
        label("Mục tiêu & lời giới thiệu thêm (AI dùng phần này + dữ liệu của dự án đã chọn)", LX, 176, CW - LX * 2);
        let goal = multi(LX, 202, CW - LX * 2, 80, false);
        label("Xưng hô · kiểu tin đầu", LX, 294, LW);
        let address = mk("COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWN as u32 | CBS_AUTOHSCROLL as u32, FX, 294, 150, 240, 0);
        let style = mk("COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32, FX + 160, 294, FW - 160, 240, ID_STYLE);
        for (_, t) in STYLES {
            let v = w(t);
            SendMessageW(style, CB_ADDSTRING, 0, v.as_ptr() as LPARAM);
        }
        for a in ADDRESS {
            let v = w(a);
            SendMessageW(address, CB_ADDSTRING, 0, v.as_ptr() as LPARAM);
        }
        label(&format!("Ảnh gửi kèm (tối đa {})", campaign::MAX_IMAGES), LX, STRIP_Y - 4, LW);
        btn("Kho ảnh dự án…", LX, STRIP_Y + 26, 128, ID_PICK_PROJ);
        btn("Từ máy…", LX + 134, STRIP_Y + 26, 90, ID_PICK);
        label("Tối đa mỗi ngày (người)", LX, 420, LW);
        let limit = edit(FX, 420, 70);
        label("Nghỉ giữa 2 người (phút)", FX + 90, 420, 180);
        let dmin = edit(FX + 270, 420, 50);
        label("–", FX + 326, 420, 14);
        let dmax = edit(FX + 342, 420, 50);
        label("Khung giờ chạy", LX, 460, LW);
        let from = edit(FX, 460, 70);
        label("đến", FX + 80, 460, 36);
        let to = edit(FX + 120, 460, 70);
        let lang_label = label("AI nhắn bằng", FX + 212, 460, 100);
        let lang = mk("COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32, FX + 312, 460, FW - 312, 120, 0);
        for (_, t) in LANGS {
            let v = w(t);
            SendMessageW(lang, CB_ADDSTRING, 0, v.as_ptr() as LPARAM);
        }

        label("Xem thử AI viết cho:", LX, 528, LW);
        let pname = edit(FX, 528, 200);
        let pnote = edit(FX + 210, 528, 156);
        let pbtn = btn("AI viết thử", FX + FW - 100, 526, 100, ID_PREVIEW);
        let result = multi(LX, 566, CW - LX * 2, 150, true);
        let status = note("", LX, 724, CW - LX * 2, 64);
        let run_btn = btn("Bắt đầu chạy", LX, CH - 48, 150, ID_RUN);
        let n1 = note("Lưu = chỉ lưu cấu hình · Bắt đầu chạy = gửi thật", LX + 160, CH - 42, CW - LX * 2 - 160 - 240, 40);
        btn("Đóng", CW - LX - 110 * 2 - 10, CH - 48, 110, ID_CANCEL);
        btn("Lưu", CW - LX - 110, CH - 48, 110, ID_SAVE);

        let outreach = Outreach::load();
        let mut d = Dlg {
            sc,
            done: false,
            font,
            font_b,
            accounts,
            cur,
            outreach,
            sender,
            goal,
            address,
            style,
            projects,
            project,
            images: vec![],
            limit,
            dmin,
            dmax,
            from,
            to,
            lang_label,
            lang,
            pname,
            pnote,
            pbtn,
            result,
            run_btn,
            status,
            grays: vec![n1],
        };
        let c = d.outreach.campaign(&d.accounts[cur].0);
        fill(&mut d, &c);
        set_text(pname, &sample.0);
        set_text(pnote, &sample.1);
        let pc = w("Tên người nhận");
        SendMessageW(pname, EM_SETCUEBANNER, 1, pc.as_ptr() as LPARAM);
        let nc = w("Ghi chú");
        SendMessageW(pnote, EM_SETCUEBANNER, 1, nc.as_ptr() as LPARAM);
        DLG.with(|dd| *dd.borrow_mut() = Some(d));
        refresh_status();
        SetTimer(dlg, TIMER_STATUS, 3000, None);

        EnableWindow(owner, 0);
        ShowWindow(dlg, SW_SHOW);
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
        EnableWindow(owner, 1);
        SetForegroundWindow(owner);
        DestroyWindow(dlg);
        if let Some(d) = DLG.with(|d| d.borrow_mut().take()) {
            DeleteObject(d.font as _);
            DeleteObject(d.font_b as _);
        }
    }
}

#[cfg(test)]
mod tests {
    /// Mở hộp thoại thật để xem giao diện: `cargo test live_campaign_dialog -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_campaign_dialog() {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        crate::gfx::gdiplus_init();
        unsafe {
            windows_sys::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let cls = crate::util::w("STATIC");
            let t = crate::util::w("owner");
            let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            let owner = CreateWindowExW(0, cls.as_ptr(), t.as_ptr(), WS_POPUP, sw / 2 - 10, sh / 2 - 10, 20, 20, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
            super::open(owner, vec![("accTESTONLY".into(), "Tài khoản thử".into())], None, ("Nguyễn Hồng Sử".into(), "Khách chạy 30/11 AI".into()));
        }
    }
}

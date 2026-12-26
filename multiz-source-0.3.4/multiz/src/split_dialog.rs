//! Cửa sổ "Chia số cho nhiều tài khoản": dán một danh sách lớn một lần, tick chọn các tài khoản Zalo,
//! đặt số lượng mỗi tài khoản nhận (chia đều / theo tốc độ mỗi ngày / tự gõ). Mỗi tài khoản nhận phần của mình
//! thành một chiến dịch trong danh sách riêng rồi tự nhắn lần lượt — các tài khoản chạy song song, độc lập.

use std::cell::RefCell;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::*;
use crate::util::w;

const SS_LEFT: u32 = 0x0000;
const SS_NOPREFIX: u32 = 0x0080;

const ID_EVEN: i32 = 3001;
const ID_SPEED: i32 = 3002;
const ID_NONE: i32 = 3003;
const ID_START: i32 = 3004;
const ID_OK: i32 = 3005;
const ID_CANCEL: i32 = 3006;
const ID_PROJECT: i32 = 3007;
const ID_GOAL: i32 = 3008;
const ID_IMAGES: i32 = 3009;
/// ô tick tài khoản thứ i: ID_CHK + i; ô số lượng: ID_CNT + i
const ID_CHK: i32 = 3100;
const ID_CNT: i32 = 3300;

const SS_ENDELLIPSIS: u32 = 0x4000;

/// bề rộng vùng nội dung khi danh sách tài khoản 1 cột / 2 cột
const CW: i32 = 860;
const CW2: i32 = 1272;
/// bề rộng một cột tài khoản khi chia 2 cột
const COLW: i32 = 600;
const ROW: i32 = 32;
const TOP: i32 = 118;
/// phần đáy luôn hiện (tóm tắt, "Chạy ngay", nút Chia và chạy / Hủy) — không cuộn theo phần trên
const BAR: i32 = 140;
/// phần nội dung dưới danh sách tài khoản (nút chia, dự án, lời giới thiệu, ảnh, kiểu tin)
const BELOW: i32 = 290;

/// Thông tin một tài khoản để chia số.
#[derive(Clone, Debug)]
pub struct AccInfo {
    pub id: String,
    pub name: String,
    /// số người tối đa mỗi ngày của chiến dịch tài khoản này
    pub daily_limit: u32,
    /// số "Mới" đang chờ trong danh sách của tài khoản (chạy trước phần mới chia)
    pub pending: usize,
    pub running: bool,
    /// chiến dịch đã thiết lập (có dự án hoặc nội dung giới thiệu) — mới chạy được
    pub configured: bool,
    /// dự án chiến dịch đang dùng ("" = chưa chọn)
    pub project_id: String,
}

impl AccInfo {
    pub fn load(id: &str, name: &str) -> AccInfo {
        let c = crate::campaign::Outreach::load().campaign(id);
        AccInfo {
            id: id.to_string(),
            name: name.to_string(),
            daily_limit: c.daily_limit.max(1),
            pending: crate::campaign::pending(id).len(),
            running: crate::campaign::is_running(id),
            configured: !c.project_id.is_empty() || !c.goal.trim().is_empty(),
            project_id: c.project_id,
        }
    }
}

/// Kết quả: (tài khoản, số lượng) theo thứ tự trong cửa sổ, và có bật chiến dịch ngay không.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub alloc: Vec<(String, usize)>,
    pub start: bool,
    /// Some(id dự án) = áp cấu hình chung (dự án + lời giới thiệu `goal`) cho các tài khoản được chia;
    /// None = giữ cấu hình riêng của từng tài khoản
    pub project: Option<String>,
    pub goal: String,
    /// ảnh gửi kèm chọn chung (đường dẫn file) — Some khi đã chọn dự án; None = giữ ảnh riêng từng tài khoản
    pub images: Option<Vec<String>>,
}

/// Chia `total` theo trọng số (phần dư chia lần lượt cho người có phần lẻ lớn nhất). Trọng số 0 → 0.
pub fn share(total: usize, weights: &[u64]) -> Vec<usize> {
    let sum: u64 = weights.iter().sum();
    if sum == 0 {
        return vec![0; weights.len()];
    }
    let mut out: Vec<usize> = weights.iter().map(|&wt| (total as u64 * wt / sum) as usize).collect();
    let mut left = total - out.iter().sum::<usize>();
    let mut order: Vec<usize> = (0..weights.len()).filter(|&i| weights[i] > 0).collect();
    order.sort_by_key(|&i| std::cmp::Reverse((total as u64 * weights[i]) % sum));
    for &i in order.iter().cycle() {
        if left == 0 {
            break;
        }
        out[i] += 1;
        left -= 1;
    }
    out
}

struct Dlg {
    sc: f32,
    done: bool,
    font: HFONT,
    font_b: HFONT,
    heading: String,
    total: usize,
    accs: Vec<AccInfo>,
    chks: Vec<HWND>,
    cnts: Vec<HWND>,
    infos: Vec<HWND>,
    summary: HWND,
    start_chk: HWND,
    /// ô chọn dự án: mục 0 = giữ cấu hình riêng, sau đó theo `projects`
    project_box: HWND,
    projects: Vec<(String, String)>,
    goal: HWND,
    /// ảnh gửi kèm đang chọn (id ảnh trong Kho ảnh của dự án đang chọn) + dòng mô tả + nút chọn
    images: Vec<String>,
    img_label: HWND,
    img_btn: HWND,
    outreach: crate::campaign::Outreach,
    ok: HWND,
    grays: Vec<HWND>,
    /// tổng đang vượt số có: tô đỏ dòng tóm tắt
    bad: bool,
    /// lần chia tự động gần nhất (Some(theo tốc độ?)) — tick/bỏ tick tài khoản thì chia lại theo cách đó;
    /// None khi người dùng tự gõ số lượng
    mode: Option<bool>,
    /// tài khoản bạn tự gõ số lượng: giữ nguyên số đó, phần còn lại chia cho các tài khoản tick khác
    pinned: Vec<bool>,
    result: Option<Plan>,
    /// số dòng của danh sách tài khoản (mỗi cột)
    rows: i32,
    /// vùng cuộn chứa phần trên của cửa sổ
    panel: HWND,
}

thread_local! {
    static DLG: RefCell<Option<Dlg>> = const { RefCell::new(None) };
    /// vùng cuộn: (vị trí cuộn, chiều cao nội dung, chiều cao khung nhìn) — điểm ảnh thật
    static VIEW: std::cell::Cell<(i32, i32, i32)> = const { std::cell::Cell::new((0, 0, 0)) };
}

/// Cuộn phần trên tới vị trí `pos` (điểm ảnh), giữ trong giới hạn; các ô con dời theo.
unsafe fn scroll_to(panel: HWND, pos: i32) {
    let (cur, content, page) = VIEW.with(|v| v.get());
    let pos = pos.clamp(0, (content - page).max(0));
    if pos == cur {
        return;
    }
    VIEW.with(|v| v.set((pos, content, page)));
    let mut si: SCROLLINFO = std::mem::zeroed();
    si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
    si.fMask = SIF_POS;
    si.nPos = pos;
    SetScrollInfo(panel, SB_VERT as i32, &si, 1);
    ScrollWindowEx(panel, 0, cur - pos, null(), null(), null_mut(), null_mut(), SW_SCROLLCHILDREN | SW_INVALIDATE | SW_ERASE);
    UpdateWindow(panel);
}

/// Ô đang được chọn (bấm Tab) nằm khuất trong phần cuộn: cuộn tới ô đó.
unsafe fn show_focused(panel: HWND) {
    let f = GetFocus();
    if f.is_null() || IsChild(panel, f) == 0 {
        return;
    }
    let mut r: RECT = std::mem::zeroed();
    GetWindowRect(f, &mut r);
    MapWindowPoints(null_mut(), panel, &mut r as *mut RECT as *mut POINT, 2);
    let (pos, _, page) = VIEW.with(|v| v.get());
    if r.top < 8 {
        scroll_to(panel, pos + r.top - 8);
    } else if r.bottom > page - 8 {
        scroll_to(panel, pos + r.bottom - page + 8);
    }
}

/// Khung cuộn chứa phần trên: chuyển thông điệp của các ô con (bấm, đổi chữ, màu chữ) lên cửa sổ chính.
unsafe extern "system" fn panel_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND | WM_CTLCOLORSTATIC => SendMessageW(GetParent(hwnd), msg, wp, lp),
        WM_VSCROLL => {
            let (cur, _, page) = VIEW.with(|v| v.get());
            let line = DLG.with(|d| d.try_borrow().ok().and_then(|d| d.as_ref().map(|d| s(d.sc, ROW)))).unwrap_or(32);
            let pos = match (wp & 0xFFFF) as i32 {
                x if x == SB_LINEUP as i32 => cur - line,
                x if x == SB_LINEDOWN as i32 => cur + line,
                x if x == SB_PAGEUP as i32 => cur - page,
                x if x == SB_PAGEDOWN as i32 => cur + page,
                x if x == SB_TOP as i32 => 0,
                x if x == SB_BOTTOM as i32 => i32::MAX / 2,
                x if x == SB_THUMBTRACK as i32 || x == SB_THUMBPOSITION as i32 => {
                    let mut si: SCROLLINFO = std::mem::zeroed();
                    si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
                    si.fMask = SIF_TRACKPOS;
                    GetScrollInfo(hwnd, SB_VERT as i32, &mut si);
                    si.nTrackPos
                }
                _ => cur,
            };
            scroll_to(hwnd, pos);
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp >> 16) & 0xFFFF) as i16 as i32;
            let (cur, _, _) = VIEW.with(|v| v.get());
            let line = DLG.with(|d| d.try_borrow().ok().and_then(|d| d.as_ref().map(|d| s(d.sc, ROW)))).unwrap_or(32);
            scroll_to(hwnd, cur - delta * 3 * line / 120);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut cr);
            let mut cv = Canvas::new(hdc);
            cv.fill_rect(cr, 0xFFFFFF);
            let (pos, _, _) = VIEW.with(|v| v.get());
            DLG.with(|d| {
                if let Ok(d) = d.try_borrow() {
                    if let Some(d) = d.as_ref() {
                        let sc = d.sc;
                        cv.text(
                            rc(s(sc, 24), s(sc, 12) - pos, cr.right - s(sc, 24), s(sc, 42) - pos),
                            &d.heading,
                            d.font_b,
                            0x111827,
                            DT_SINGLELINE | DT_VCENTER,
                        );
                        for y in [TOP - 6, TOP + d.rows * ROW + 2, TOP + d.rows * ROW + 14 + 42] {
                            let ly = s(sc, y) - pos;
                            cv.fill_rect(rc(s(sc, 24), ly, cr.right - s(sc, 24), ly + 1), 0xE6E8EB);
                        }
                    }
                }
            });
            cv.finish();
            EndPaint(hwnd, &ps);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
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

unsafe fn checked(h: HWND) -> bool {
    SendMessageW(h, BM_GETCHECK, 0, 0) as u32 == BST_CHECKED
}

/// Dự án đang chọn để áp chung (None = giữ cấu hình riêng từng tài khoản).
unsafe fn chosen_project(d: &Dlg) -> Option<String> {
    let i = SendMessageW(d.project_box, CB_GETCURSEL, 0, 0);
    if i <= 0 {
        return None;
    }
    d.projects.get(i as usize - 1).map(|(id, _)| id.clone())
}

/// Ảnh gửi kèm mặc định của dự án: ảnh (trong Kho ảnh dự án) của tài khoản đang chạy dự án đó.
fn preset_images(o: &crate::campaign::Outreach, project_id: &str) -> Vec<String> {
    let dir = crate::database_du_an::store::root().join(project_id).join("images");
    o.template_for(project_id)
        .map(|c| {
            c.images
                .iter()
                .filter_map(|p| {
                    let pb = std::path::Path::new(p);
                    (pb.parent() == Some(dir.as_path()) && pb.is_file()).then(|| pb.file_stem().map(|x| x.to_string_lossy().to_string()))?
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Dòng mô tả ảnh gửi kèm + bật/tắt nút "Chọn ảnh…".
unsafe fn show_images(d: &Dlg) {
    let Some(pid) = chosen_project(d) else {
        set_text(d.img_label, "Giữ ảnh riêng của từng tài khoản — chọn \"Dự án tư vấn\" để chọn ảnh chung.");
        EnableWindow(d.img_btn, 0);
        return;
    };
    EnableWindow(d.img_btn, 1);
    if d.images.is_empty() {
        set_text(d.img_label, "Không gửi ảnh — bấm \"Chọn ảnh…\" để chọn ảnh trong Kho ảnh dự án.");
        return;
    }
    let caps: std::collections::HashMap<String, String> =
        crate::images::list(&pid).into_iter().map(|i| (i.id.clone(), i.caption.clone())).collect();
    let names: Vec<String> = d
        .images
        .iter()
        .map(|id| {
            let c = caps.get(id).cloned().unwrap_or_default();
            let c = if c.trim().is_empty() { id.clone() } else { c };
            let short: String = c.chars().take(42).collect();
            if short.chars().count() < c.chars().count() { format!("{}…", short.trim_end()) } else { short }
        })
        .collect();
    set_text(d.img_label, &format!("{}/{} ảnh: {}", d.images.len(), crate::campaign::MAX_IMAGES, names.join(" · ")));
}

/// "Chọn ảnh…": mở Kho ảnh của dự án đang chọn (không mượn DLG trong lúc cửa sổ chọn ảnh đang mở).
unsafe fn pick_images(hwnd: HWND) {
    let job = DLG.with(|dd| {
        let b = dd.borrow();
        let d = b.as_ref()?;
        let pid = chosen_project(d)?;
        let pname = d.projects.iter().find(|(id, _)| *id == pid).map(|(_, n)| n.clone()).unwrap_or_default();
        Some((pid, pname, d.images.clone()))
    });
    let Some((pid, pname, preset)) = job else { return };
    let Some(ids) = crate::image_pick::pick(hwnd, &pid, &pname, &preset, crate::campaign::MAX_IMAGES) else { return };
    DLG.with(|dd| {
        if let Some(d) = dd.borrow_mut().as_mut() {
            d.images = ids;
            show_images(d);
        }
    });
}

unsafe fn counts(d: &Dlg) -> Vec<usize> {
    (0..d.accs.len())
        .map(|i| if checked(d.chks[i]) { get_text(d.cnts[i]).trim().parse().unwrap_or(0) } else { 0 })
        .collect()
}

/// Cập nhật dòng tình trạng từng tài khoản và dòng tóm tắt.
unsafe fn update(d: &mut Dlg) {
    let cs = counts(d);
    let proj = chosen_project(d);
    let mut slowest = 0usize;
    for (i, a) in d.accs.iter().enumerate() {
        let on = checked(d.chks[i]);
        EnableWindow(d.cnts[i], on as i32);
        let state = if !a.configured {
            if proj.is_some() { "thiết lập theo dự án đã chọn" } else { "chưa thiết lập chiến dịch" }
        } else if a.running {
            "đang chạy"
        } else {
            "đang dừng"
        };
        let mut t = format!("{}/ngày · {state}", a.daily_limit);
        if on && a.configured && proj.as_ref().is_some_and(|p| *p != a.project_id) {
            t.push_str(" · đổi dự án");
        }
        if a.pending > 0 {
            t.push_str(&format!(" · còn {} số lô trước", a.pending));
        }
        if on && cs[i] > 0 {
            let days = (a.pending + cs[i]).div_ceil(a.daily_limit as usize);
            slowest = slowest.max(days);
            t.push_str(&format!(" · xong sau ~{days} ngày"));
        }
        set_text(d.infos[i], &t);
    }
    let sum: usize = cs.iter().sum();
    let k = cs.iter().filter(|&&n| n > 0).count();
    d.bad = sum > d.total;
    let msg = if d.bad {
        format!("Đã chia {sum}/{} số — vượt {} số, hãy giảm bớt.", d.total, sum - d.total)
    } else if sum == 0 {
        "Tick chọn tài khoản rồi bấm \"Chia đều\" hoặc tự gõ số lượng mỗi tài khoản.".to_string()
    } else {
        let mut m = format!("Đã chia {sum}/{} số cho {k} tài khoản", d.total);
        if sum < d.total {
            m.push_str(&format!(" · còn {} số để ở «Chưa gán tài khoản» (chia sau)", d.total - sum));
        }
        if slowest > 0 {
            m.push_str(&format!(" · tài khoản chậm nhất xong sau ~{slowest} ngày"));
        }
        let pins = (0..d.accs.len()).filter(|&i| d.pinned[i] && checked(d.chks[i])).count();
        if pins > 0 {
            m.push_str(&format!(" · giữ số bạn tự gõ ở {pins} tài khoản, phần còn lại chia đều cho các tài khoản khác"));
        }
        let idle: Vec<&str> = d
            .accs
            .iter()
            .zip(&cs)
            .filter(|(a, &n)| n > 0 && !a.configured && proj.is_none())
            .map(|(a, _)| a.name.as_str())
            .collect();
        if !idle.is_empty() {
            m.push_str(&format!(
                ". Chưa thiết lập chiến dịch: {} — chọn \"Dự án tư vấn\" bên dưới để thiết lập chung",
                idle.join(", ")
            ));
        }
        m.push('.');
        m
    };
    set_text(d.summary, &msg);
    EnableWindow(d.ok, (sum > 0 && !d.bad) as i32);
    InvalidateRect(d.summary, null(), 1);
}

/// Chia đều (by_speed = false) hoặc theo số người/ngày (by_speed = true) cho các tài khoản đang tick.
unsafe fn auto_split(d: &mut Dlg, by_speed: bool) {
    // số bạn tự gõ (tài khoản đang tick) giữ nguyên; phần còn lại chia cho các tài khoản tick chưa tự gõ
    let fixed: usize = (0..d.accs.len())
        .filter(|&i| d.pinned[i] && checked(d.chks[i]))
        .map(|i| get_text(d.cnts[i]).trim().parse::<usize>().unwrap_or(0))
        .sum();
    let weights: Vec<u64> = (0..d.accs.len())
        .map(|i| {
            if checked(d.chks[i]) && !d.pinned[i] {
                if by_speed { d.accs[i].daily_limit as u64 } else { 1 }
            } else {
                0
            }
        })
        .collect();
    let out = share(d.total.saturating_sub(fixed), &weights);
    for (i, n) in out.iter().enumerate() {
        if !(d.pinned[i] && checked(d.chks[i])) {
            set_text(d.cnts[i], &n.to_string());
        }
    }
    d.mode = Some(by_speed);
    update(d);
}

unsafe extern "system" fn dlg_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut cr);
            let mut cv = Canvas::new(hdc);
            cv.fill_rect(cr, 0xFFFFFF);
            // đường kẻ ngăn phần cuộn với phần đáy luôn hiện
            let (_, _, page) = VIEW.with(|v| v.get());
            cv.fill_rect(rc(0, page, cr.right, page + 1), 0xD1D5DB);
            cv.finish();
            EndPaint(hwnd, &ps);
            0
        }
        WM_CTLCOLORSTATIC => {
            let ctl = lp as HWND;
            let color = DLG.with(|d| {
                d.try_borrow()
                    .ok()
                    .and_then(|d| {
                        d.as_ref().map(|d| {
                            if ctl == d.summary && d.bad {
                                0xB91C1C
                            } else if d.grays.contains(&ctl) {
                                0x6B7280
                            } else {
                                0x1F2937
                            }
                        })
                    })
                    .unwrap_or(0x1F2937)
            });
            SetBkColor(wp as HDC, cref(0xFFFFFF));
            SetTextColor(wp as HDC, cref(color));
            GetStockObject(WHITE_BRUSH) as LRESULT
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            if id == ID_IMAGES {
                pick_images(hwnd);
                return 0;
            }
            // các thay đổi do chính chương trình đặt (đang mượn DLG) thì bỏ qua: try_borrow_mut thất bại
            DLG.with(|dd| {
                let Ok(mut b) = dd.try_borrow_mut() else { return };
                let Some(d) = b.as_mut() else { return };
                let n = d.accs.len() as i32;
                match id {
                    // bấm chia lại: bỏ các số tự gõ, chia lại từ đầu
                    ID_EVEN => {
                        d.pinned.iter_mut().for_each(|p| *p = false);
                        auto_split(d, false)
                    }
                    ID_SPEED => {
                        d.pinned.iter_mut().for_each(|p| *p = false);
                        auto_split(d, true)
                    }
                    ID_NONE => {
                        for &c in &d.chks {
                            SendMessageW(c, BM_SETCHECK, 0, 0);
                        }
                        d.pinned.iter_mut().for_each(|p| *p = false);
                        auto_split(d, d.mode.unwrap_or(false));
                    }
                    _ if (ID_CHK..ID_CHK + n).contains(&id) && code == BN_CLICKED => {
                        let i = (id - ID_CHK) as usize;
                        if !checked(d.chks[i]) {
                            d.pinned[i] = false;
                        }
                        auto_split(d, d.mode.unwrap_or(false));
                    }
                    // bạn tự gõ số cho một tài khoản: giữ số đó, chia lại phần còn lại cho các tài khoản khác
                    _ if (ID_CNT..ID_CNT + n).contains(&id) && code == EN_CHANGE => {
                        d.pinned[(id - ID_CNT) as usize] = true;
                        auto_split(d, d.mode.unwrap_or(false));
                    }
                    ID_OK => {
                        let cs = counts(d);
                        if cs.iter().sum::<usize>() > 0 && !d.bad {
                            d.result = Some(Plan {
                                alloc: d.accs.iter().zip(cs).filter(|(_, n)| *n > 0).map(|(a, n)| (a.id.clone(), n)).collect(),
                                start: checked(d.start_chk),
                                project: chosen_project(d),
                                goal: get_text(d.goal).trim().to_string(),
                                images: chosen_project(d).map(|pid| {
                                    d.images
                                        .iter()
                                        .filter_map(|id| crate::images::file(&pid, id))
                                        .map(|f| f.to_string_lossy().to_string())
                                        .collect()
                                }),
                            });
                            d.done = true;
                        }
                    }
                    ID_CANCEL => d.done = true,
                    ID_PROJECT if code == CBN_SELCHANGE => {
                        // điền sẵn lời giới thiệu của tài khoản đã chạy dự án này (sửa được)
                        let goal = chosen_project(d)
                            .and_then(|p| d.outreach.template_for(&p).map(|c| c.goal.clone()))
                            .unwrap_or_default();
                        set_text(d.goal, &goal);
                        d.images = chosen_project(d).map(|p| preset_images(&d.outreach, &p)).unwrap_or_default();
                        show_images(d);
                        update(d);
                    }
                    _ => {}
                }
            });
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
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Mở cửa sổ chia `total` số (chiến dịch tên `batch`) cho các tài khoản `accs`. None = hủy.
pub fn open(owner: HWND, total: usize, batch: &str, accs: Vec<AccInfo>) -> Option<Plan> {
    if accs.is_empty() {
        return None;
    }
    unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = w("MinhlandChatSplitDialog");
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(dlg_proc);
        wc.hInstance = hinst;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hbrBackground = GetStockObject(WHITE_BRUSH) as HBRUSH;
        wc.lpszClassName = cls.as_ptr();
        RegisterClassExW(&wc);

        let n = accs.len() as i32;
        let dpi = GetDpiForWindow(owner).max(96);
        let sc = dpi as f32 / 96.0;
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
        // vùng làm việc của màn hình (trừ thanh tác vụ) nơi cửa sổ chính đang nằm
        let mon = MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(mon, &mut mi);
        let mut work = mi.rcWork;
        // thử bố cục màn hình nhỏ trên máy lớn: SPLIT_TEST_WORK="1920x1040" (chỉ trong bài kiểm tra)
        #[cfg(test)]
        if let Some((tw, th)) = std::env::var("SPLIT_TEST_WORK").ok().and_then(|v| {
            let (a, b) = v.split_once('x')?;
            Some((a.trim().parse::<i32>().ok()?, b.trim().parse::<i32>().ok()?))
        }) {
            work = rc(work.left, work.top, work.left + tw, work.top + th);
        }
        // hiện trong app: chỗ có được là khung bên phải (cộng viền cửa sổ, vì viền sẽ được bỏ khi thành trang)
        if let Some((rw, rh)) = crate::page::room(owner) {
            let mut e = rc(0, 0, 0, 0);
            AdjustWindowRectExForDpi(&mut e, style, 0, WS_EX_DLGMODALFRAME, dpi);
            work = rc(work.left, work.top, work.left + rw + e.right - e.left, work.top + rh + e.bottom - e.top);
        }
        let (work_w, work_h) = (work.right - work.left, work.bottom - work.top);
        // phần khung (thanh tiêu đề, viền) của cửa sổ, tính theo điểm ảnh thật
        let frame = |cw: i32, ch: i32| {
            let mut r = rc(0, 0, s(sc, cw), s(sc, ch));
            AdjustWindowRectExForDpi(&mut r, style, 0, WS_EX_DLGMODALFRAME, dpi);
            (r.right - r.left, r.bottom - r.top)
        };
        let full = |rows: i32| TOP + rows * ROW + 14 + BELOW + BAR;
        // màn hình thấp: chia danh sách tài khoản 2 cột nếu đủ rộng; vẫn không vừa thì phần trên cuộn được
        let mut cols = 1;
        if n > 6 && frame(CW, full(n)).1 > work_h && frame(CW2, full((n + 1) / 2)).0 <= work_w {
            cols = 2;
        }
        let rows = (n + cols - 1) / cols;
        let cw = if cols == 1 { CW } else { CW2 };
        let yb = TOP + rows * ROW + 14;
        let content_h = yb + BELOW;
        let (ww, want_h) = frame(cw, content_h + BAR);
        let nonclient_h = want_h - s(sc, content_h + BAR);
        let wh = want_h.min(work_h);
        let client_h = wh - nonclient_h;
        let page = (client_h - s(sc, BAR)).max(s(sc, 120));
        VIEW.with(|v| v.set((0, s(sc, content_h), page)));
        let mut or: RECT = std::mem::zeroed();
        GetWindowRect(owner, &mut or);
        let x = (or.left + ((or.right - or.left) - ww) / 2).clamp(work.left, (work.right - ww).max(work.left));
        let y = (or.top + ((or.bottom - or.top) - wh) / 2).clamp(work.top, (work.bottom - wh).max(work.top));
        let title = w("Chia số cho nhiều tài khoản");
        let dlg = CreateWindowExW(
            WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT,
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
        // khung cuộn cho phần trên
        let pcls = w("MinhlandChatSplitPanel");
        let mut pc: WNDCLASSEXW = std::mem::zeroed();
        pc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        pc.lpfnWndProc = Some(panel_proc);
        pc.hInstance = hinst;
        pc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        pc.hbrBackground = GetStockObject(WHITE_BRUSH) as HBRUSH;
        pc.lpszClassName = pcls.as_ptr();
        RegisterClassExW(&pc);
        let mut dcr: RECT = std::mem::zeroed();
        GetClientRect(dlg, &mut dcr);
        let panel = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            pcls.as_ptr(),
            null(),
            WS_CHILD | WS_VISIBLE | WS_VSCROLL | WS_CLIPCHILDREN,
            0,
            0,
            dcr.right,
            page,
            dlg,
            null_mut(),
            hinst,
            null(),
        );
        let mut si: SCROLLINFO = std::mem::zeroed();
        si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
        si.fMask = SIF_RANGE | SIF_PAGE | SIF_POS;
        si.nMin = 0;
        si.nMax = s(sc, content_h) - 1;
        si.nPage = page as u32;
        si.nPos = 0;
        SetScrollInfo(panel, SB_VERT as i32, &si, 1);
        // phần đáy (luôn hiện): toạ độ logic tính từ đầu vùng đáy
        let bar_y = (page as f32 / sc).round() as i32;

        let font = make_font(s(sc, 14), 400, "Segoe UI");
        let font_b = make_font(s(sc, 18), 600, "Segoe UI");
        let mk_in = |parent: HWND, class: &str, text: &str, st: u32, x: i32, y: i32, wd: i32, ht: i32, id: i32| -> HWND {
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
                parent,
                id as isize as HMENU,
                hinst,
                null(),
            );
            SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
            h
        };
        // ô trong phần cuộn / ô ở phần đáy
        let mk = |class: &str, text: &str, st: u32, x: i32, y: i32, wd: i32, ht: i32, id: i32| {
            mk_in(panel, class, text, st, x, y, wd, ht, id)
        };
        let label = |t: &str, x: i32, y: i32, wd: i32, ht: i32| mk("STATIC", t, SS_LEFT | SS_NOPREFIX, x, y, wd, ht, -1);
        let btn = |t: &str, x: i32, y: i32, wd: i32, id: i32| mk("BUTTON", t, WS_TABSTOP | BS_PUSHBUTTON as u32, x, y, wd, 32, id);

        let intro = label(
            &format!(
                "Mỗi tài khoản nhận phần của mình thành chiến dịch «{batch}» trong danh sách riêng, rồi tự kết bạn & nhắn \
                 lần lượt. Các tài khoản chạy song song; số chia lần lượt từ đầu danh sách."
            ),
            24,
            46,
            cw - 48,
            44,
        );
        // vị trí trong một cột: (ô tick, ô số, dòng tình trạng) = (x, rộng)
        let (chk_w, cnt_x, cnt_w, inf_x) = if cols == 1 { (256, 266, 84, 366) } else { (232, 238, 64, 312) };
        let col_w = if cols == 1 { cw - 48 } else { COLW };
        let mut heads = Vec::new();
        for c in 0..cols {
            let bx = 24 + c * (COLW + 24);
            heads.push(label("Tài khoản", bx, TOP - 26, 200, 20));
            heads.push(label("Số giao", bx + cnt_x, TOP - 26, 80, 20));
            heads.push(label("Tình trạng", bx + inf_x, TOP - 26, 200, 20));
        }

        let mut chks = Vec::new();
        let mut cnts = Vec::new();
        let mut infos = Vec::new();
        for (i, a) in accs.iter().enumerate() {
            let (c, r) = (i as i32 / rows, i as i32 % rows);
            let bx = 24 + c * (COLW + 24);
            let y = TOP + r * ROW;
            let ck = mk("BUTTON", &a.name, WS_TABSTOP | BS_AUTOCHECKBOX as u32, bx, y, chk_w, 26, ID_CHK + i as i32);
            let e = mk(
                "EDIT",
                "0",
                WS_TABSTOP | WS_BORDER | ES_NUMBER as u32 | ES_RIGHT as u32 | ES_AUTOHSCROLL as u32,
                bx + cnt_x,
                y,
                cnt_w,
                26,
                ID_CNT + i as i32,
            );
            let inf = mk("STATIC", "", SS_LEFT | SS_NOPREFIX | SS_ENDELLIPSIS, bx + inf_x, y + 3, col_w - inf_x, 22, -1);
            chks.push(ck);
            cnts.push(e);
            infos.push(inf);
        }
        // tick sẵn các tài khoản đã thiết lập chiến dịch (không có thì tick hết)
        let any_cfg = accs.iter().any(|a| a.configured);
        for (i, a) in accs.iter().enumerate() {
            if a.configured || !any_cfg {
                SendMessageW(chks[i], BM_SETCHECK, BST_CHECKED as WPARAM, 0);
            }
        }

        btn("Chia đều", 24, yb, 110, ID_EVEN);
        btn("Chia theo tốc độ mỗi ngày", 142, yb, 210, ID_SPEED);
        btn("Bỏ chọn hết", 360, yb, 120, ID_NONE);

        // cấu hình chung cho các tài khoản được chia: dự án + lời giới thiệu
        let outreach = crate::campaign::Outreach::load();
        let projects = crate::database_du_an::project_names();
        let _l1 = label("Dự án tư vấn", 24, yb + 50, 130, 22);
        let project_box =
            mk("COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32, 160, yb + 46, cw - 184, 300, ID_PROJECT);
        let keep = w("(giữ cấu hình riêng của từng tài khoản)");
        SendMessageW(project_box, CB_ADDSTRING, 0, keep.as_ptr() as LPARAM);
        for (_, name) in &projects {
            let v = w(name);
            SendMessageW(project_box, CB_ADDSTRING, 0, v.as_ptr() as LPARAM);
        }
        // chọn sẵn dự án nhiều tài khoản đang chạy nhất
        let mut freq: Vec<(usize, usize)> = projects
            .iter()
            .enumerate()
            .map(|(i, (id, _))| (accs.iter().filter(|a| a.configured && a.project_id == *id).count(), i))
            .filter(|(k, _)| *k > 0)
            .collect();
        freq.sort_by_key(|(k, i)| (std::cmp::Reverse(*k), *i));
        let sel = freq.first().map_or(0, |(_, i)| i + 1);
        SendMessageW(project_box, CB_SETCURSEL, sel, 0);
        let _l2 = label(
            "Mục tiêu & lời giới thiệu thêm — dùng chung cho các tài khoản được chia (AI kết hợp với dữ liệu dự án)",
            24,
            yb + 86,
            cw - 48,
            22,
        );
        let goal = mk(
            "EDIT",
            "",
            WS_TABSTOP | WS_BORDER | WS_VSCROLL | ES_MULTILINE as u32 | ES_WANTRETURN as u32 | ES_AUTOVSCROLL as u32,
            24,
            yb + 110,
            cw - 48,
            90,
            ID_GOAL,
        );
        if sel > 0 {
            if let Some(c) = outreach.template_for(&projects[sel - 1].0) {
                set_text(goal, &c.goal);
            }
        }
        let _l4 = label("Ảnh gửi kèm", 24, yb + 214, 130, 22);
        let img_label = label("", 160, yb + 214, cw - 184 - 150, 40);
        let img_btn = btn("Chọn ảnh…", cw - 24 - 136, yb + 210, 136, ID_IMAGES);
        let images = if sel > 0 { preset_images(&outreach, &projects[sel - 1].0) } else { vec![] };
        let l3 = label(
            "Kiểu tin: Chào mời chuyên nghiệp, cá nhân hóa · ảnh gửi ngay sau tin · mỗi tài khoản giữ người gửi, giới hạn/ngày riêng",
            24,
            yb + 258,
            cw - 48,
            22,
        );
        // phần đáy luôn hiện: tóm tắt, "Chạy ngay", nút Chia và chạy / Hủy
        let summary = mk_in(dlg, "STATIC", "", SS_LEFT | SS_NOPREFIX, 24, bar_y + 10, cw - 48, 44, -1);
        let start_chk = mk_in(
            dlg,
            "BUTTON",
            "Chạy ngay sau khi chia (tài khoản đang chạy tự nhận số mới, nhắn sau lô đang dở)",
            WS_TABSTOP | BS_AUTOCHECKBOX as u32,
            24,
            bar_y + 58,
            cw - 48,
            28,
            ID_START,
        );
        SendMessageW(start_chk, BM_SETCHECK, BST_CHECKED as WPARAM, 0);
        let ok = mk_in(dlg, "BUTTON", "Chia và chạy", WS_TABSTOP | BS_PUSHBUTTON as u32, cw - 24 - 110 - 10 - 210, bar_y + 94, 210, 32, ID_OK);
        mk_in(dlg, "BUTTON", "Hủy", WS_TABSTOP | BS_PUSHBUTTON as u32, cw - 24 - 110, bar_y + 94, 110, 32, ID_CANCEL);

        DLG.with(|dd| {
            *dd.borrow_mut() = Some(Dlg {
                sc,
                done: false,
                font,
                font_b,
                heading: format!("Chia {total} số cho nhiều tài khoản"),
                total,
                accs,
                chks,
                cnts,
                grays: infos.iter().copied().chain(heads.iter().copied()).chain([intro, l3]).collect(),
                infos,
                summary,
                start_chk,
                project_box,
                projects,
                goal,
                images,
                img_label,
                img_btn,
                outreach,
                ok,
                bad: false,
                mode: Some(false),
                pinned: vec![false; n as usize],
                result: None,
                rows,
                panel,
            })
        });
        DLG.with(|dd| {
            if let Some(d) = dd.borrow_mut().as_mut() {
                show_images(d);
                auto_split(d, false);
            }
        });

        crate::page::attach(dlg, owner);

        let mut msg: MSG = std::mem::zeroed();
        loop {
            let done = DLG.with(|d| d.borrow().as_ref().map(|d| d.done).unwrap_or(true));
            if done {
                break;
            }
            if GetMessageW(&mut msg, null_mut(), 0, 0) <= 0 {
                PostQuitMessage(0);
                break;
            }
            if msg.message == WM_KEYDOWN && msg.wParam == VK_ESCAPE as usize {
                DLG.with(|d| {
                    if let Some(d) = d.borrow_mut().as_mut() {
                        d.done = true;
                    }
                });
                continue;
            }
            // con lăn chuột trên phần trên: cuộn cả khung (trừ khi đang ở ô lời giới thiệu, ô đó tự cuộn chữ;
            // ô chọn dự án cũng không đổi lựa chọn theo con lăn)
            if msg.message == WM_MOUSEWHEEL {
                let (panel, goal) = DLG.with(|d| d.borrow().as_ref().map(|d| (d.panel, d.goal))).unwrap_or((null_mut(), null_mut()));
                let pt = POINT { x: (msg.lParam & 0xFFFF) as i16 as i32, y: ((msg.lParam >> 16) & 0xFFFF) as i16 as i32 };
                let under = WindowFromPoint(pt);
                if !panel.is_null() && under != goal && (under == panel || IsChild(panel, under) != 0) {
                    SendMessageW(panel, WM_MOUSEWHEEL, msg.wParam, msg.lParam);
                    continue;
                }
            }
            if IsDialogMessageW(dlg, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if msg.message == WM_KEYDOWN && msg.wParam == VK_TAB as usize {
                show_focused(panel);
            }
        }
        crate::page::detach(dlg, owner);
        DestroyWindow(dlg);
        DLG.with(|d| d.borrow_mut().take()).and_then(|d| {
            DeleteObject(d.font as _);
            DeleteObject(d.font_b as _);
            d.result
        })
    }
}

#[cfg(test)]
mod tests {
    use super::share;

    #[test]
    fn share_counts() {
        assert_eq!(share(10, &[1, 1, 1]), vec![4, 3, 3]);
        assert_eq!(share(10, &[1, 0, 1]), vec![5, 0, 5]);
        assert_eq!(share(100, &[20, 40, 40]), vec![20, 40, 40]);
        assert_eq!(share(7, &[30, 10]), vec![5, 2]);
        assert_eq!(share(5, &[0, 0]), vec![0, 0]);
        assert_eq!(share(0, &[1, 1]), vec![0, 0]);
    }

    /// Mở thử cửa sổ: `cargo test live_split_dialog -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_split_dialog() {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        crate::gfx::gdiplus_init();
        unsafe {
            windows_sys::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let cls = crate::util::w("STATIC");
            let t = crate::util::w("owner");
            let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            let owner = CreateWindowExW(0, cls.as_ptr(), t.as_ptr(), WS_POPUP, sw / 2 - 10, sh / 2 - 10, 20, 20, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
            let accs: Vec<super::AccInfo> = crate::config::Config::load()
                .accounts
                .into_iter()
                .filter(|a| !a.is_oa() && !a.is_wa())
                .map(|a| super::AccInfo::load(&a.id, &a.name))
                .collect();
            let plan = super::open(owner, 1000, "Lô 02/12 17:00", accs);
            println!("{plan:?}");
        }
    }
}

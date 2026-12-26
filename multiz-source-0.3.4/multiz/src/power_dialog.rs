//! Trang "Bật / tắt AI" dùng chung: trên cùng là công tắc tắt hẳn AI (trả lại card màn hình), dưới là danh sách tài khoản
//! có ô tích — tích rồi bấm "Bật AI" / "Tắt AI" một lượt. Mỗi dòng ghi loại (Zalo / WhatsApp / Zalo OA) và còn đăng nhập
//! hay đã bị văng (login.rs); bấm đúp thì mở tài khoản đó để quét lại mã QR. Phần xử lý ở power.rs.

use super::*;
use crate::login::{self, Login};
use crate::power::{self, Acc, Work};

const CW: i32 = 880;
const CH: i32 = 640;
const RX: i32 = 640; // cột phải
const RW: i32 = 216;
const LIST_W: i32 = 600;
/// (tên cột, bề rộng)
const COLS: [(&str, i32); 4] = [("Tài khoản", 192), ("Loại", 78), ("Đăng nhập", 146), ("AI", 160)];
const CARD: (i32, i32) = (56, 84); // y, cao

const ID_POWER: i32 = 1;
const ID_ON: i32 = 2;
const ID_OFF: i32 = 3;
const ID_ALL: i32 = 4;
const ID_NONE: i32 = 5;
const ID_CLOSE: i32 = 6;
const TIMER: usize = 1;
const HINT: &str = "Tích tài khoản, rồi bấm Bật hoặc Tắt";

struct Pw {
    sc: f32,
    done: bool,
    font: HFONT,
    font_b: HFONT,
    font_m: HFONT,
    notes: Vec<HWND>,
    list: HWND,
    ids: Vec<String>,
    names: Vec<String>,
    kinds: Vec<String>,
    /// (đăng nhập, AI) đang hiện ở từng dòng
    shown: Vec<(Login, String, Acc)>,
    /// dòng cảnh báo tài khoản đã đăng xuất
    warn: HWND,
    warned: (usize, usize),
    ticked: Vec<String>,
    hint: HWND,
    all_off: bool,
    count: HWND,
    result: HWND,
    power: HWND,
    status: (String, String, u32),
    btn: &'static str,
    ticks: u32,
}

thread_local! {
    static PW: RefCell<Option<Pw>> = const { RefCell::new(None) };
}

/// Bộ nhớ card màn hình mô hình đang chiếm, đọc ở luồng nền (Ollama có thể trả lời chậm).
static GPU: std::sync::Mutex<Option<u64>> = std::sync::Mutex::new(None);

fn read_gpu() {
    std::thread::spawn(|| {
        let v = power::gpu_used();
        if let Ok(mut g) = GPU.lock() {
            *g = v;
        }
    });
}

unsafe fn say(hwnd: HWND, text: &str, flags: u32) -> i32 {
    let (t, c) = (w(text), w("Bật / tắt AI"));
    MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), flags)
}

fn close() {
    PW.with(|p| {
        if let Some(p) = p.borrow_mut().as_mut() {
            p.done = true;
        }
    });
}

/// Việc sẽ xảy ra khi bật AI cho các tài khoản đã tích.
#[derive(Default, Debug, PartialEq)]
struct Plan {
    /// đang tắt ở công tắc chung: mở lại như trước
    resume: Vec<String>,
    /// chế độ đang là "Tắt", không có việc gì chạy: chuyển sang Tự động
    fresh: Vec<String>,
    /// WhatsApp vừa đăng nhập lại: phải cho chạy riêng từng tài khoản
    held: Vec<String>,
}

/// `states`: (id, trạng thái đang hiện, tắt ở công tắc chung?, chế độ, có việc gửi đang chạy?)
fn plan(states: &[(String, Acc, bool, Mode, bool)]) -> Plan {
    let mut p = Plan::default();
    for (id, st, switched, mode, sending) in states {
        if *st == Acc::Held {
            p.held.push(id.clone());
            continue;
        }
        if *mode == Mode::Off && !sending {
            p.fresh.push(id.clone());
        } else if *switched {
            p.resume.push(id.clone());
        }
    }
    p
}

unsafe fn turn_on(hwnd: HWND) {
    let Some((ids, all)) = PW.with(|p| p.borrow().as_ref().map(|p| (checked_projects(p.list, &p.ids), p.ids.iter().cloned().zip(p.names.iter().cloned()).collect::<Vec<_>>())))
    else {
        return;
    };
    if ids.is_empty() {
        say(hwnd, "Hãy tích ít nhất một tài khoản trong danh sách.", MB_OK | MB_ICONINFORMATION);
        return;
    }
    let name = |id: &String| all.iter().find(|(i, _)| i == id).map(|(_, n)| n.clone()).unwrap_or_default();
    let names = |v: &[String]| v.iter().map(name).collect::<Vec<_>>().join(", ");
    let mut cfg = AiConfig::load();
    let states: Vec<_> =
        ids.iter().map(|id| (id.clone(), power::state_of(&cfg, id), power::account_off(id), cfg.mode_of(id), power::sending(id))).collect();
    let p = plan(&states);
    let camp: Vec<String> =
        p.resume.iter().filter(|id| crate::campaign::is_running(id) || crate::broadcast::is_running(id)).cloned().collect();
    if !p.fresh.is_empty() || !camp.is_empty() {
        let mut q = format!("Bật AI cho {} tài khoản?", p.fresh.len() + p.resume.len());
        if !p.fresh.is_empty() {
            q.push_str(&format!(
                "\n\n• AI sẽ TỰ GỬI tin trả lời khách, kể cả các tin còn chưa đọc, ở: {}.\n  Muốn AI chỉ soạn sẵn để bạn gửi thì chọn \"Chỉ gợi ý\" trong Trợ lý AI của tài khoản đó.",
                names(&p.fresh)
            ));
            let bare: Vec<String> = p.fresh.iter().filter(|id| cfg.account(id).projects().is_empty()).cloned().collect();
            if !bare.is_empty() {
                q.push_str(&format!("\n\n• Chưa tích dự án nào nên AI chưa có giá, chính sách để tư vấn: {}.", names(&bare)));
            }
        }
        if !camp.is_empty() {
            q.push_str(&format!("\n\n• Chiến dịch / đợt gửi tin đang dở sẽ chạy tiếp ngay ở: {}.", names(&camp)));
        }
        if say(hwnd, &q, MB_YESNO | MB_ICONQUESTION) != IDYES {
            return;
        }
        // hộp hỏi có thể mở lâu: đọc lại cấu hình trước khi ghi
        cfg = AiConfig::load();
    }
    for id in &p.fresh {
        let mut a = cfg.account(id);
        a.mode = Mode::Auto;
        if !a.reply_private && !a.reply_group_mention {
            a.reply_private = true;
        }
        if a.persona.trim().is_empty() {
            a.persona = AccountAi::default().persona;
        }
        cfg.accounts.insert(id.clone(), a);
    }
    if !p.fresh.is_empty() {
        cfg.save();
    }
    for id in p.fresh.iter().chain(&p.resume) {
        power::set_account(id, true);
    }
    let n = p.fresh.len() + p.resume.len();
    if n > 0 {
        log(&format!("Bật AI cho {n} tài khoản: {}", names(&[p.fresh.clone(), p.resume.clone()].concat())));
    }
    let mut msg = if n > 0 { format!("Đã bật AI cho {n} tài khoản.") } else { "Các tài khoản đã tích đều đang bật.".to_string() };
    if !p.held.is_empty() {
        if n == 0 {
            msg.clear();
        }
        msg.push_str(&format!(" {} vừa đăng nhập lại WhatsApp: mở tài khoản rồi bấm \"Cho AI chạy lại\".", names(&p.held)));
    }
    show_result(msg.trim());
    refresh(hwnd);
    if power::all_off() && n > 0 && say(hwnd, "AI đang tắt hẳn nên các tài khoản này chưa chạy.\n\nBật lại AI luôn?", MB_YESNO | MB_ICONQUESTION) == IDYES {
        power::start_all(crate::actions::hwnd_main() as isize);
        refresh(hwnd);
    }
}

unsafe fn turn_off(hwnd: HWND) {
    let Some((ids, names)) = PW.with(|p| p.borrow().as_ref().map(|p| (checked_projects(p.list, &p.ids), p.ids.iter().cloned().zip(p.names.iter().cloned()).collect::<Vec<_>>())))
    else {
        return;
    };
    if ids.is_empty() {
        say(hwnd, "Hãy tích ít nhất một tài khoản trong danh sách.", MB_OK | MB_ICONINFORMATION);
        return;
    }
    let cfg = AiConfig::load();
    let on: Vec<&String> = ids.iter().filter(|id| power::state_of(&cfg, id).on()).collect();
    for id in &on {
        power::set_account(id, false);
    }
    if on.is_empty() {
        show_result("Các tài khoản đã tích đều đang tắt.");
    } else {
        let list = names.iter().filter(|(i, _)| on.contains(&i)).map(|(_, n)| n.as_str()).collect::<Vec<_>>().join(", ");
        log(&format!("Tắt AI ở {} tài khoản: {list}", on.len()));
        show_result(&format!("Đã tắt AI ở {} tài khoản. Cài đặt được giữ nguyên.", on.len()));
    }
    refresh(hwnd);
}

fn show_result(text: &str) {
    if let Some(h) = PW.with(|p| p.borrow().as_ref().map(|p| p.result)) {
        unsafe { set_text(h, text) };
    }
}

unsafe fn toggle_power(hwnd: HWND) {
    if power::work() != Work::Idle {
        return;
    }
    let main = crate::actions::hwnd_main() as isize;
    if power::all_off() {
        power::start_all(main);
    } else {
        let q = "Tắt hẳn AI?\n\n\
                 • AI dừng ở mọi tài khoản: không trả lời khách, không chạy chiến dịch, không chăm khách. Zalo và WhatsApp vẫn mở, bạn vẫn nhắn tay bình thường.\n\
                 • Mô hình được gỡ khỏi card màn hình để máy dùng việc khác.\n\n\
                 Khi bật lại phải chờ nạp mô hình (khoảng 1 phút), rồi mọi tài khoản chạy như trước.";
        if say(hwnd, q, MB_YESNO | MB_ICONQUESTION) != IDYES {
            return;
        }
        power::stop_all(main);
    }
    show_result("");
    refresh(hwnd);
}

/// (dòng chính, dòng giải thích, màu chấm, chữ trên nút)
fn status(gpu: Option<u64>, on: usize) -> (String, String, u32, &'static str) {
    let note = power::note();
    match power::work() {
        Work::Starting => {
            return ("Đang bật lại AI…".into(), "Đang nạp mô hình, thường mất khoảng 1 phút. Bạn cứ làm việc khác.".into(), 0xD97706, "Đang bật…")
        }
        Work::Stopping => return ("Đang tắt AI…".into(), "Mọi tài khoản đã dừng, đang gỡ mô hình khỏi card màn hình.".into(), 0xD97706, "Đang tắt…"),
        Work::Idle => {}
    }
    if power::all_off() {
        let d = if note.is_empty() { "AI không nhắn gì ở mọi tài khoản.".to_string() } else { note };
        return ("AI đã tắt hẳn".into(), d, 0xE5484D, "Bật lại AI");
    }
    let mem = match gpu {
        Some(b) if b > 0 => format!("Mô hình đang chiếm {} bộ nhớ card màn hình.", power::gb(b)),
        Some(_) => "Mô hình chưa nạp lên card màn hình, sẽ nạp khi có việc.".into(),
        None => String::new(),
    };
    (format!("AI đang bật ở {on} tài khoản"), mem, if on > 0 { 0x1D9E75 } else { 0x9CA3AF }, "Tắt hẳn AI")
}

fn warning((out, on): (usize, usize)) -> String {
    match (out, on) {
        (0, _) => String::new(),
        (n, 0) => format!("{n} tài khoản đã đăng xuất. Bấm đúp vào tên để mở và quét lại mã QR."),
        (n, k) => format!("{n} tài khoản đã đăng xuất, {k} trong đó đang bật AI nên không ai trả lời khách. Bấm đúp vào tên để mở và quét lại mã QR."),
    }
}

unsafe fn set_cell(list: HWND, row: usize, col: i32, text: &str) {
    let mut t = w(text);
    let mut sub: LVITEMW = std::mem::zeroed();
    sub.iSubItem = col;
    sub.pszText = t.as_mut_ptr();
    SendMessageW(list, LVM_SETITEMTEXTW, row, &sub as *const _ as LPARAM);
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "wa" => "WhatsApp",
        "oa" => "Zalo OA",
        _ => "Zalo",
    }
}

/// Màu chữ của một ô (cột 0 = tên).
fn cell_color(col: i32, kind: &str, li: Login, ai: Acc) -> u32 {
    match (col, li) {
        (0, Login::Out) => 0xDC2626,
        (1, _) => match kind {
            "wa" => 0x15803D,
            "oa" => 0x7C3AED,
            _ => 0x0068FF,
        },
        (2, Login::Out) => 0xDC2626,
        (2, Login::In) => 0x15803D,
        (2, _) => 0x6B7280,
        (3, _) if ai == Acc::Held => 0xB45309,
        (3, _) if !ai.on() => 0x6B7280,
        _ => 0x1F2937,
    }
}

/// Cập nhật mọi thứ đang hiện theo trạng thái thật; chỉ vẽ lại phần thay đổi.
unsafe fn refresh(hwnd: HWND) {
    let cfg = AiConfig::load();
    let gpu = GPU.lock().map(|g| *g).unwrap_or(None);
    let mut save = None;
    PW.with(|p| {
        let mut p = p.borrow_mut();
        let Some(p) = p.as_mut() else { return };
        if IsWindow(p.list) == 0 {
            return; // app đang thoát: danh sách đã bị hủy, đọc ra "không tích gì" sẽ xóa mất dấu tích đã nhớ
        }
        let states: Vec<Acc> = p.ids.iter().map(|id| power::state_of(&cfg, id)).collect();
        for (i, st) in states.iter().enumerate() {
            let (li, text) = login::describe(&p.ids[i]);
            let new = (li, text, *st);
            if p.shown[i] != new {
                p.shown[i] = new;
                set_cell(p.list, i, 2, &p.shown[i].1);
                set_cell(p.list, i, 3, st.label());
            }
        }
        let out: Vec<&Acc> = p.shown.iter().filter(|x| x.0 == Login::Out).map(|x| &x.2).collect();
        let warned = (out.len(), out.iter().filter(|s| s.on()).count());
        if p.warned != warned {
            p.warned = warned;
            set_text(p.warn, &warning(warned));
        }
        if p.all_off != power::all_off() {
            p.all_off = !p.all_off;
            // đang tắt hẳn: danh sách là trạng thái sẽ có khi bật lại
            set_text(p.hint, if p.all_off { "Khi bật lại AI, các tài khoản sẽ chạy như sau:" } else { HINT });
        }
        let on = states.iter().filter(|s| s.on()).count();
        let (a, b, dot, btn) = status(gpu, on);
        if p.status != (a.clone(), b.clone(), dot) {
            p.status = (a, b, dot);
            let r = rc(0, s(p.sc, CARD.0), s(p.sc, CW), s(p.sc, CARD.0 + CARD.1));
            InvalidateRect(hwnd, &r, 0);
        }
        if p.btn != btn {
            p.btn = btn;
            set_text(p.power, btn);
            EnableWindow(p.power, (power::work() == Work::Idle) as i32);
        }
        let now = checked_projects(p.list, &p.ids);
        if now != p.ticked {
            set_text(p.count, &format!("Đã tích {} tài khoản", now.len()));
            p.ticked = now.clone();
            save = Some(now);
        }
    });
    if let Some(t) = save {
        power::set_ticked(t);
    }
}

unsafe fn flip(list: HWND, row: usize) {
    let st = SendMessageW(list, LVM_GETITEMSTATE, row, LVIS_STATEIMAGEMASK_ as LPARAM) as u32;
    set_check(list, row, st & LVIS_STATEIMAGEMASK_ != STATE_CHECKED);
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut cr);
            let mut cv = Canvas::new(hdc);
            cv.fill_rect(cr, 0xFFFFFF);
            PW.with(|p| {
                if let Some(p) = p.try_borrow().ok().as_ref().and_then(|p| p.as_ref()) {
                    let sc = p.sc;
                    let one = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
                    cv.text(rc(s(sc, LX), s(sc, 14), cr.right - s(sc, LX), s(sc, 44)), "Bật / tắt AI", p.font_b, 0x111827, one);
                    let (x, y, wd, h) = (s(sc, LX), s(sc, CARD.0), s(sc, CW - LX * 2), s(sc, CARD.1));
                    cv.fill_round(x, y, wd, h, s(sc, 10), 0xF6F7F9);
                    cv.stroke_round(x, y, wd, h, s(sc, 10), 0xE6E8EB, 1.0);
                    let d = s(sc, 12);
                    cv.fill_circle(x + s(sc, 18), y + s(sc, 19), d, p.status.2);
                    let (tx, right) = (x + s(sc, 42), x + wd - s(sc, 176));
                    cv.text(rc(tx, y + s(sc, 12), right, y + s(sc, 38)), &p.status.0, p.font_m, 0x111827, one);
                    cv.text(rc(tx, y + s(sc, 38), right, y + h - s(sc, 4)), &p.status.1, p.font, 0x6B7280, DT_WORDBREAK | DT_END_ELLIPSIS);
                    let by = cr.bottom - s(sc, 64);
                    cv.fill_rect(rc(0, by, cr.right, by + 1), 0xE6E8EB);
                }
            });
            cv.finish();
            EndPaint(hwnd, &ps);
            0
        }
        WM_CTLCOLORSTATIC => {
            let ctl = lp as HWND;
            let gray = PW.with(|p| p.try_borrow().ok().and_then(|p| p.as_ref().map(|p| p.notes.contains(&ctl))).unwrap_or(false));
            SetBkColor(wp as HDC, cref(0xFFFFFF));
            let red = PW.with(|p| p.try_borrow().ok().and_then(|p| p.as_ref().map(|p| p.warn == ctl)).unwrap_or(false));
            SetTextColor(wp as HDC, cref(if red { 0xDC2626 } else if gray { 0x6B7280 } else { 0x1F2937 }));
            GetStockObject(WHITE_BRUSH) as LRESULT
        }
        WM_TIMER => {
            let n = PW.with(|p| {
                p.try_borrow_mut().ok().and_then(|mut p| {
                    p.as_mut().map(|p| {
                        p.ticks += 1;
                        p.ticks
                    })
                })
            });
            if n.map(|n| n % 5 == 0).unwrap_or(false) {
                read_gpu();
            }
            refresh(hwnd);
            0
        }
        WM_NOTIFY => {
            // bấm vào tên / trạng thái cũng tích được, không phải ngắm đúng ô vuông (ô vuông thì danh sách tự xử lý)
            let h = &*(lp as *const NMHDR);
            let list = PW.with(|p| p.try_borrow().ok().and_then(|p| p.as_ref().map(|p| p.list)));
            if h.code == NM_CUSTOMDRAW && Some(h.hwndFrom) == list {
                let d = &mut *(lp as *mut NMLVCUSTOMDRAW);
                return match d.nmcd.dwDrawStage {
                    CDDS_PREPAINT => CDRF_NOTIFYITEMDRAW as LRESULT,
                    CDDS_ITEMPREPAINT => CDRF_NOTIFYSUBITEMDRAW as LRESULT,
                    x if x == CDDS_ITEMPREPAINT | CDDS_SUBITEM => {
                        let (row, col) = (d.nmcd.dwItemSpec, d.iSubItem);
                        PW.with(|p| {
                            if let Some(p) = p.try_borrow().ok().as_ref().and_then(|p| p.as_ref()) {
                                if let (Some(k), Some((li, _, ai))) = (p.kinds.get(row), p.shown.get(row)) {
                                    d.clrText = cref(cell_color(col, k, *li, *ai));
                                }
                            }
                        });
                        CDRF_DODEFAULT as LRESULT
                    }
                    _ => CDRF_DODEFAULT as LRESULT,
                };
            }
            if h.code == NM_DBLCLK && Some(h.hwndFrom) == list {
                // mở tài khoản đó (để quét lại mã QR). Lần bấm đầu của bấm đúp đã đổi dấu tích: trả lại như cũ
                let a = &*(lp as *const NMITEMACTIVATE);
                let mut hit: LVHITTESTINFO = std::mem::zeroed();
                hit.pt = a.ptAction;
                SendMessageW(h.hwndFrom, LVM_SUBITEMHITTEST, 0, &mut hit as *mut _ as LPARAM);
                if hit.iItem >= 0 && (hit.flags & LVHT_ONITEMSTATEICON == 0 || hit.iSubItem > 0) {
                    let row = hit.iItem as usize;
                    flip(h.hwndFrom, row);
                    crate::page::leave_then(crate::Hit::Account(row));
                }
                return 0;
            }
            if h.code == NM_CLICK && Some(h.hwndFrom) == list {
                let a = &*(lp as *const NMITEMACTIVATE);
                let mut hit: LVHITTESTINFO = std::mem::zeroed();
                hit.pt = a.ptAction;
                SendMessageW(h.hwndFrom, LVM_SUBITEMHITTEST, 0, &mut hit as *mut _ as LPARAM);
                if hit.iItem >= 0 && (hit.flags & LVHT_ONITEMSTATEICON == 0 || hit.iSubItem > 0) {
                    let row = hit.iItem as usize;
                    flip(h.hwndFrom, row);
                }
            }
            0
        }
        WM_COMMAND => {
            match (wp & 0xFFFF) as i32 {
                ID_POWER => toggle_power(hwnd),
                ID_ON => turn_on(hwnd),
                ID_OFF => turn_off(hwnd),
                id @ (ID_ALL | ID_NONE) => {
                    if let Some(list) = PW.with(|p| p.borrow().as_ref().map(|p| p.list)) {
                        set_check(list, usize::MAX, id == ID_ALL);
                        refresh(hwnd);
                    }
                }
                ID_CLOSE => close(),
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            close();
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

pub fn open(owner: HWND) {
    unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = w("MinhlandChatPowerDialog");
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(proc_);
        wc.hInstance = hinst;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hbrBackground = GetStockObject(WHITE_BRUSH) as HBRUSH;
        wc.lpszClassName = cls.as_ptr();
        RegisterClassExW(&wc);

        let dpi = GetDpiForWindow(owner).max(96);
        let sc = crate::page::fit(owner, dpi, CW, CH);
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let mut r = rc(0, 0, s(sc, CW), s(sc, CH));
        AdjustWindowRectExForDpi(&mut r, style, 0, WS_EX_DLGMODALFRAME, dpi);
        let title = w("Bật / tắt AI");
        let dlg = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            cls.as_ptr(),
            title.as_ptr(),
            style,
            100,
            100,
            r.right - r.left,
            r.bottom - r.top,
            owner,
            null_mut(),
            hinst,
            null(),
        );
        let font = make_font(s(sc, 14), 400, "Segoe UI");
        let font_b = make_font(s(sc, 18), 600, "Segoe UI");
        let font_m = make_font(s(sc, 15), 600, "Segoe UI");
        let mut b = Builder { dlg, hinst, font, sc, page: 0, ctls: vec![], notes: vec![] };

        let power = b.button("Tắt hẳn AI", CW - LX - 160, CARD.0 + 24, 144, ID_POWER);
        let hint = b.label(HINT, LX, 154, LIST_W);
        let icc = INITCOMMONCONTROLSEX { dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_LISTVIEW_CLASSES };
        InitCommonControlsEx(&icc);
        let st = WS_TABSTOP | WS_BORDER | WS_VSCROLL | LVS_REPORT | LVS_NOSORTHEADER | LVS_SINGLESEL;
        let list = b.mk("SysListView32", "", st, 0, LX, 184, LIST_W, 376, 0);
        SendMessageW(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as LPARAM);
        for (i, (name, wd)) in COLS.iter().enumerate() {
            let mut t = w(name);
            let mut col: LVCOLUMNW = std::mem::zeroed();
            col.mask = LVCF_WIDTH | LVCF_TEXT;
            col.cx = s(sc, *wd);
            col.pszText = t.as_mut_ptr();
            SendMessageW(list, LVM_INSERTCOLUMNW, i, &col as *const _ as LPARAM);
        }
        let accounts = crate::config::Config::load().accounts;
        let names: Vec<String> = accounts.iter().map(|a| a.name.clone()).collect();
        let kinds: Vec<String> = accounts.iter().map(|a| a.kind.clone()).collect();
        let mut ids = vec![];
        fill_checks(list, accounts.into_iter().map(|a| (a.id, a.name)).collect(), &mut ids, &power::ticked());
        for (i, k) in kinds.iter().enumerate() {
            set_cell(list, i, 1, kind_label(k));
        }

        let count = b.label("Đã tích 0 tài khoản", RX, 184, RW);
        b.button("Bật AI", RX, 216, 104, ID_ON);
        b.button("Tắt AI", RX + 112, 216, 104, ID_OFF);
        b.button("Chọn tất cả", RX, 256, 104, ID_ALL);
        b.button("Bỏ chọn", RX + 112, 256, 104, ID_NONE);
        let result = b.label("", RX, 296, RW);
        let warn = b.label("", RX, 382, RW);
        for (h, ht) in [(result, 82), (warn, 94)] {
            SetWindowPos(h, null_mut(), 0, 0, s(sc, RW), s(sc, ht), SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        b.note("Tắt AI ở tài khoản nào thì chiến dịch và chăm khách ở đó cũng dừng. Dấu tích được nhớ cho lần sau.", RX, 484, RW, 80);
        b.button("Đóng", CW - LX - 110, CH - 48, 110, ID_CLOSE);
        let Builder { ctls, notes, .. } = b;
        for (h, _) in &ctls {
            ShowWindow(*h, SW_SHOW);
        }
        let shown = vec![(Login::Loading, String::new(), Acc::Off); ids.len()];
        PW.with(|p| {
            *p.borrow_mut() = Some(Pw {
                sc,
                done: false,
                font,
                font_b,
                font_m,
                notes,
                list,
                ids,
                names,
                kinds,
                shown,
                warn,
                warned: (0, 0),
                ticked: vec![],
                hint,
                all_off: false,
                count,
                result,
                power,
                status: Default::default(),
                btn: "",
                ticks: 0,
            })
        });
        read_gpu();
        refresh(dlg);
        SetTimer(dlg, TIMER, 400, None);

        crate::page::attach(dlg, owner);
        let mut m: MSG = std::mem::zeroed();
        loop {
            if PW.with(|p| p.borrow().as_ref().map(|p| p.done).unwrap_or(true)) {
                break;
            }
            if GetMessageW(&mut m, null_mut(), 0, 0) <= 0 {
                PostQuitMessage(0);
                break;
            }
            if m.message == WM_KEYDOWN && m.wParam == VK_ESCAPE as usize {
                close();
                continue;
            }
            if IsDialogMessageW(dlg, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        KillTimer(dlg, TIMER);
        refresh(dlg); // lưu dấu tích vừa bấm ngay trước khi rời trang
        crate::page::detach(dlg, owner);
        DestroyWindow(dlg);
        if let Some(p) = PW.with(|p| p.borrow_mut().take()) {
            for f in [p.font, p.font_b, p.font_m] {
                DeleteObject(f as _);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_for_ticked_accounts() {
        let x = |id: &str, st, sw, mode, sending| (id.to_string(), st, sw, mode, sending);
        let p = plan(&[
            x("dang bat", Acc::Auto, false, Mode::Auto, false),
            x("tat o cong tac", Acc::Off, true, Mode::Suggest, false),
            x("chua bat", Acc::Off, false, Mode::Off, false),
            x("chi chien dich", Acc::Off, true, Mode::Off, true),
            x("wa moi vao lai", Acc::Held, true, Mode::Auto, true),
        ]);
        assert_eq!(p.resume, ["tat o cong tac", "chi chien dich"], "bật lại đúng như trước, không đổi chế độ");
        assert_eq!(p.fresh, ["chua bat"]);
        assert_eq!(p.held, ["wa moi vao lai"], "không bật theo loạt tài khoản vừa bị đăng xuất");
    }
}

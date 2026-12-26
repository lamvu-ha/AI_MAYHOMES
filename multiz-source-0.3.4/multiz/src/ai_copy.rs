//! Trang "Sao chép cấu hình": chép cài đặt Trợ lý AI của tài khoản đang mở sang nhiều tài khoản khác một lượt.
//! Mục nào được chép: xem `ai::CopyParts`.

use super::*;
use crate::ai::CopyParts;

const CW: i32 = 720;
const CH: i32 = 640;
const RX: i32 = 376; // cột phải
const RW: i32 = 320;

const ID_ALL: i32 = 1;
const ID_NONE: i32 = 2;
const ID_COPY: i32 = 3;
const ID_CLOSE: i32 = 4;

/// (tên mục, giải thích, tích sẵn)
const PARTS: [(&str, &str, bool); 7] = [
    ("Dự án đang bán", "Các dự án đã tích ở trang Cơ bản", true),
    ("Cách trả lời", "Xưng hô, vai trò, hội thoại mẫu, ảnh, độ dài", true),
    ("Giờ hoạt động và giới hạn", "Giờ làm việc, thời gian chờ, số tin tối đa", true),
    ("Từ khóa chuyển người thật", "", true),
    ("Chăm khách chủ động", "Kịch bản, lịch nhắn, số lượt mỗi ngày", true),
    ("Giới thiệu về bạn", "Chỉ tích khi các tài khoản là cùng một người", false),
    ("Bật / tắt AI", "Nếu đang Tự động: AI trả lời khách ngay ở các tài khoản đó", false),
];

struct Cp {
    sc: f32,
    done: bool,
    heading: String,
    font: HFONT,
    font_b: HFONT,
    notes: Vec<HWND>,
    list: HWND,
    ids: Vec<String>,
    parts: Vec<HWND>,
    src_name: String,
    src: AccountAi,
}

thread_local! {
    static CP: RefCell<Option<Cp>> = const { RefCell::new(None) };
}

unsafe fn say(hwnd: HWND, text: &str, flags: u32) -> i32 {
    let (t, c) = (w(text), w("Sao chép cấu hình"));
    MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), flags)
}

unsafe fn do_copy(hwnd: HWND) {
    let Some((to, on, name, src)) = CP.with(|c| {
        c.borrow().as_ref().map(|c| {
            (checked_projects(c.list, &c.ids), c.parts.iter().map(|h| checked(*h)).collect::<Vec<_>>(), c.src_name.clone(), c.src.clone())
        })
    }) else {
        return;
    };
    if to.is_empty() {
        say(hwnd, "Hãy tích ít nhất một tài khoản ở cột bên trái.", MB_OK | MB_ICONINFORMATION);
        return;
    }
    let picked: Vec<&str> = PARTS.iter().zip(&on).filter(|(_, on)| **on).map(|(p, _)| p.0).collect();
    if picked.is_empty() {
        say(hwnd, "Hãy tích ít nhất một mục cần chép ở cột bên phải.", MB_OK | MB_ICONINFORMATION);
        return;
    }
    let mut q = format!(
        "Chép từ \"{name}\" sang {} tài khoản:\n\n• {}\n\nCài đặt cũ của các mục này ở những tài khoản đó sẽ được thay bằng của \"{name}\".",
        to.len(),
        picked.join("\n• ")
    );
    if on[6] && src.mode == Mode::Auto {
        q.push_str("\n\n⚠ AI sẽ TỰ GỬI tin trả lời khách ở các tài khoản này ngay sau khi chép.");
    }
    if say(hwnd, &q, MB_YESNO | MB_ICONQUESTION) != IDYES {
        return;
    }
    let parts =
        CopyParts { projects: on[0], replies: on[1], hours: on[2], handoff: on[3], nurture: on[4], seller: on[5], mode: on[6] };
    // giữ một bản trước khi chép, để còn quay lại được
    let p = AiConfig::path();
    let _ = std::fs::copy(&p, p.with_file_name("ai.json.bak-truoc-sao-chep"));
    let mut cfg = AiConfig::load();
    for id in &to {
        let mut a = cfg.account(id);
        a.copy_from(&src, &parts);
        cfg.accounts.insert(id.clone(), a);
        if parts.mode && src.mode != Mode::Off {
            crate::power::set_account(id, true);
        }
    }
    cfg.save();
    log(&format!("Sao chép cấu hình AI từ {name} sang {} tài khoản: {}", to.len(), picked.join(", ")));
    say(hwnd, &format!("Đã chép sang {} tài khoản.", to.len()), MB_OK | MB_ICONINFORMATION);
    close();
}

fn close() {
    CP.with(|c| {
        if let Some(c) = c.borrow_mut().as_mut() {
            c.done = true;
        }
    });
}

unsafe extern "system" fn copy_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut cr);
            let mut cv = Canvas::new(hdc);
            cv.fill_rect(cr, 0xFFFFFF);
            CP.with(|c| {
                if let Some(c) = c.try_borrow().ok().as_ref().and_then(|c| c.as_ref()) {
                    let r = rc(s(c.sc, LX), s(c.sc, 14), cr.right - s(c.sc, LX), s(c.sc, 44));
                    cv.text(r, &c.heading, c.font_b, 0x111827, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
                    let by = cr.bottom - s(c.sc, 64);
                    cv.fill_rect(rc(0, by, cr.right, by + 1), 0xE6E8EB);
                }
            });
            cv.finish();
            EndPaint(hwnd, &ps);
            0
        }
        WM_CTLCOLORSTATIC => {
            let ctl = lp as HWND;
            let gray = CP.with(|c| c.try_borrow().ok().and_then(|c| c.as_ref().map(|c| c.notes.contains(&ctl))).unwrap_or(false));
            SetBkColor(wp as HDC, cref(0xFFFFFF));
            SetTextColor(wp as HDC, cref(if gray { 0x6B7280 } else { 0x1F2937 }));
            GetStockObject(WHITE_BRUSH) as LRESULT
        }
        WM_COMMAND => {
            match (wp & 0xFFFF) as i32 {
                id @ (ID_ALL | ID_NONE) => {
                    if let Some(list) = CP.with(|c| c.borrow().as_ref().map(|c| c.list)) {
                        set_check(list, usize::MAX, id == ID_ALL);
                    }
                }
                ID_COPY => do_copy(hwnd),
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

/// Mở trang sao chép. `src` là nội dung đang hiện ở trang Trợ lý AI của `src_id` (kể cả phần chưa lưu).
pub(super) fn open(owner: HWND, src_id: &str, src_name: &str, src: AccountAi) {
    unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = w("MinhlandChatAiCopyDialog");
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(copy_proc);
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
        let title = w("Sao chép cấu hình");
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
        let mut b = Builder { dlg, hinst, font, sc, page: 0, ctls: vec![], notes: vec![] };

        b.note("Lấy đúng nội dung đang hiện ở trang Trợ lý AI của tài khoản này.", LX, 48, CW - LX * 2, 22);
        b.label("Chép sang tài khoản", LX, 78, 320);
        let list = b.checklist(LX, 108, 320, 400);
        let cfg = AiConfig::load();
        let rows: Vec<(String, String)> = crate::config::Config::load()
            .accounts
            .into_iter()
            .filter(|x| x.id != src_id)
            .map(|x| {
                let mode = if crate::power::account_off(&x.id) { Mode::Off } else { cfg.account(&x.id).mode };
                let label = format!("{}   ·   {}", x.name, mode.short());
                (x.id, label)
            })
            .collect();
        let mut ids = vec![];
        fill_checks(list, rows, &mut ids, &[]);
        b.button("Chọn tất cả", LX, 520, 130, ID_ALL);
        b.button("Bỏ chọn", LX + 140, 520, 110, ID_NONE);

        b.label("Chép những mục nào", RX, 78, RW);
        let mut parts = vec![];
        let mut y = 106;
        for (name, hint, on) in PARTS {
            parts.push(b.check(name, on, RX, y, RW));
            if hint.is_empty() {
                y += 34;
            } else {
                b.note(hint, RX + 18, y + 25, RW - 18, 38);
                y += if hint.chars().count() > 46 { 70 } else { 54 };
            }
        }
        b.note("Danh sách hội thoại tắt AI của từng tài khoản luôn được giữ nguyên.", RX, 516, RW, 40);

        b.button("Đóng", CW - LX - 250, CH - 48, 110, ID_CLOSE);
        b.button("Sao chép", CW - LX - 130, CH - 48, 130, ID_COPY);
        let Builder { ctls, notes, .. } = b;
        for (h, _) in &ctls {
            ShowWindow(*h, SW_SHOW);
        }
        CP.with(|c| {
            *c.borrow_mut() = Some(Cp {
                sc,
                done: false,
                heading: format!("Sao chép cấu hình từ {src_name}"),
                font,
                font_b,
                notes,
                list,
                ids,
                parts,
                src_name: src_name.to_string(),
                src,
            })
        });

        crate::page::attach(dlg, owner);
        let mut m: MSG = std::mem::zeroed();
        loop {
            if CP.with(|c| c.borrow().as_ref().map(|c| c.done).unwrap_or(true)) {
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
        crate::page::detach(dlg, owner);
        DestroyWindow(dlg);
        if let Some(c) = CP.with(|c| c.borrow_mut().take()) {
            DeleteObject(c.font as _);
            DeleteObject(c.font_b as _);
        }
    }
}

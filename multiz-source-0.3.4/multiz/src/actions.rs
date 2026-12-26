//! Các thao tác có hộp thoại / menu: thêm, sửa, xóa tài khoản, cài đặt, khay hệ thống.

use super::*;

pub(crate) fn hwnd_main() -> HWND {
    with_app(|a| a.hwnd).unwrap_or(null_mut())
}

/// App đang chạy ẩn dưới khay hệ thống?
pub(crate) fn in_tray() -> bool {
    with_app(|a| a.hidden_to_tray).unwrap_or(false)
}

pub(crate) fn msgbox(text: &str, flags: u32) -> i32 {
    let t = w(text);
    let c = w(APP_NAME);
    unsafe { MessageBoxW(hwnd_main(), t.as_ptr(), c.as_ptr(), flags) }
}

pub(crate) fn open_path(p: &str) {
    let op = w("open");
    let f = w(p);
    unsafe { ShellExecuteW(hwnd_main(), op.as_ptr(), f.as_ptr(), null(), null(), SW_SHOWNORMAL) };
}

pub(crate) fn add_account() {
    let main = hwnd_main();
    let mut pt = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut pt) };
    let kind = match popup_menu(
        &[
            (1, "Tài khoản Zalo cá nhân (chat.zalo.me)…", false, true),
            (2, "Zalo OA – Official Account (có AI qua API)…", false, true),
            (3, "Tài khoản WhatsApp (web.whatsapp.com)…", false, true),
        ],
        pt.x,
        pt.y,
    ) {
        1 => "",
        2 => "oa",
        3 => "wa",
        _ => return,
    };
    let next_color = with_app(|a| a.cfg.accounts.len() % COLORS.len()).unwrap_or(0);
    let n = with_app(|a| a.cfg.accounts.len()).unwrap_or(0);
    let suggestion = match kind {
        "oa" => "Zalo OA".to_string(),
        "wa" => format!("WhatsApp {}", n + 1),
        _ => format!("Zalo {}", n + 1),
    };
    let title = match kind {
        "oa" => "Thêm Zalo OA",
        "wa" => "Thêm tài khoản WhatsApp",
        _ => "Thêm tài khoản Zalo",
    };
    if let Some((name, color)) = dialog::account_dialog(main, title, &suggestion, next_color, "Thêm")
    {
        with_app(|a| {
            let acc = Account { id: util::new_id(), name, color, autostart: true, muted: false, kind: kind.to_string() };
            log(&format!("Thêm tài khoản {} ({})", acc.name, acc.id));
            a.cfg.accounts.push(acc);
            let idx = a.cfg.accounts.len() - 1;
            a.scroll = idx.saturating_sub(2);
            let id = a.cfg.accounts[idx].id.clone();
            a.select(idx);
            a.start(&id);
        });
        if kind == "wa" {
            msgbox(
                "Đã thêm tài khoản WhatsApp.\n\n\
                 Đăng nhập: trên điện thoại mở WhatsApp → Cài đặt → Thiết bị đã liên kết → Liên kết thiết bị, \
                 rồi quét mã QR trong khung bên phải.\n\n\
                 Mỗi số WhatsApp nên là một tài khoản riêng trong Minhland Chat.",
                MB_OK | MB_ICONINFORMATION,
            );
        }
        if kind == "oa" {
            msgbox(
                "Đã thêm Zalo OA.\n\n\
                 1. Đăng nhập trang quản lý OA trong khung bên phải (quét mã QR bằng Zalo của người quản trị OA).\n\
                 2. Chuột phải vào tài khoản OA ở cột trái → \"Zalo OA API…\" để nhập App ID, Secret Key và bấm Kết nối.\n\
                 3. Bật AI trong \"Trợ lý AI\" như tài khoản cá nhân (nên dùng \"Chỉ gợi ý\" trước).",
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }
}

/// Mở hộp thoại kết nối API Zalo OA của tài khoản.
pub(crate) fn open_oa_api(id: &str) {
    let Some((name, port)) = with_app(|a| {
        let name = a.account(id).map(|x| x.name.clone()).unwrap_or_default();
        let port = a.sessions.get(id).map(|s| s.debug_port).unwrap_or(0);
        (name, port)
    }) else {
        return;
    };
    oa_dialog::open(hwnd_main(), id, &name, port);
    request_focus();
}

pub(crate) fn edit_account(idx: usize) {
    let main = hwnd_main();
    let Some(acc) = with_app(|a| a.cfg.accounts.get(idx).cloned()).flatten() else { return };
    if let Some((name, color)) = dialog::account_dialog(main, "Đổi tên và màu", &acc.name, acc.color, "Lưu") {
        with_app(|a| {
            if let Some(x) = a.cfg.accounts.get_mut(idx) {
                x.name = name;
                x.color = color;
            }
            a.cfg.save();
            a.invalidate();
        });
    }
}

pub(crate) fn change_avatar(id: &str) {
    let Some(file) = avatar::pick_file(hwnd_main()) else { return };
    match avatar::import(&file, id) {
        Ok(()) => {
            with_app(|a| {
                match avatar::load(id) {
                    Some(img) => {
                        a.avatars.insert(id.to_string(), img);
                    }
                    None => {
                        a.avatars.remove(id);
                    }
                }
                a.invalidate();
            });
        }
        Err(e) => {
            log(&format!("Đổi ảnh đại diện lỗi: {e}"));
            msgbox(&e, MB_OK | MB_ICONWARNING);
        }
    }
}

pub(crate) fn delete_account(idx: usize) {
    let Some(acc) = with_app(|a| a.cfg.accounts.get(idx).cloned()).flatten() else { return };
    let q = format!(
        "Xóa tài khoản \"{}\" khỏi {APP_NAME}?\n\nDữ liệu đăng nhập và tin nhắn lưu trên máy của tài khoản này sẽ bị xóa. Tài khoản Zalo của bạn không bị ảnh hưởng: bạn có thể thêm lại và đăng nhập bằng mã QR bất cứ lúc nào.",
        acc.name
    );
    if msgbox(&q, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) != IDYES {
        return;
    }
    with_app(|a| {
        a.stop(&acc.id);
        // chỉ xóa khi id hợp lệ: tránh config.json bị sửa trỏ ra thư mục khác
        if util::valid_id(&acc.id) {
            let dir = util::profiles_dir().join(&acc.id);
            if let Err(e) = std::fs::remove_dir_all(&dir) {
                log(&format!("Không xóa hết được {}: {e}", dir.display()));
            }
        } else {
            log(&format!("Không xóa thư mục cho id không hợp lệ: {:?}", acc.id));
        }
        a.avatars.remove(&acc.id);
        if a.ai.accounts.remove(&acc.id).is_some() {
            a.ai.save();
        }
        nurture::remove_account(&acc.id);
        a.cfg.accounts.retain(|x| x.id != acc.id);
        if a.cfg.selected.as_deref() == Some(&acc.id) {
            a.cfg.selected = a.cfg.accounts.first().map(|x| x.id.clone());
        }
        a.cfg.save();
        log(&format!("Đã xóa tài khoản {} ({})", acc.name, acc.id));
        a.place_all();
        a.invalidate();
    });
}

/// Cửa sổ "Kho dữ liệu khách hàng".
pub(crate) fn open_store() {
    let main = hwnd_main();
    let (accounts, selected) = with_app(|a| {
        (a.cfg.accounts.iter().map(|x| (x.id.clone(), x.name.clone())).collect::<Vec<_>>(), a.selected_id())
    })
    .unwrap_or_default();
    store_dialog::open(main, accounts, selected);
    let n = contacts::Store::load().contacts.len();
    with_app(|a| {
        a.contacts_count = n;
        a.invalidate();
    });
    request_focus();
}

/// Hộp thoại "Trợ lý AI" cho tài khoản `id`.
pub(crate) fn open_ai_settings(id: &str) {
    open_ai_settings_page(id, ai_dialog::P_BASIC);
}

/// Hộp thoại "Trợ lý AI" mở sẵn trang `page` (ví dụ trang "Chăm khách chủ động").
pub(crate) fn open_ai_settings_page(id: &str, page: usize) {
    let main = hwnd_main();
    let Some(name) = with_app(|a| a.account(id).map(|x| x.name.clone())).flatten() else { return };
    let saved = ai_dialog::open_page(main, id, &name, page);
    // trang chăm khách có nút mở danh sách số điện thoại: cập nhật lại số đếm
    let n = contacts::Store::load().contacts.len();
    with_app(|a| {
        a.contacts_count = n;
        a.invalidate();
    });
    if let Some(cfg) = saved {
        with_app(|a| {
            a.ai = cfg;
            a.invalidate();
        });
    }
    request_focus();
}

/// Hội thoại đang mở lúc bấm nút, do luồng nền đọc: (id tài khoản, bấm "Chăm khách"?, kết quả).
static OPEN_READ: std::sync::Mutex<Option<(String, bool, Option<bot::OpenInfo>)>> = std::sync::Mutex::new(None);
static OPEN_READING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Bấm nút "Tắt AI" / "Chăm khách": đọc lại hội thoại đang mở NGAY LÚC BẤM (không dùng giá trị có thể đã cũ, để không
/// tắt nhầm). Đọc ở luồng nền vì trang Zalo có thể trả lời chậm; đọc xong báo về giao diện (`open_chat_read`).
fn read_open_chat(id: &str, for_nurture: bool) {
    use std::sync::atomic::Ordering;
    if OPEN_READING.swap(true, Ordering::SeqCst) {
        return; // lần bấm trước chưa xong
    }
    let port = with_app(|a| a.sessions.get(id).map(|s| s.debug_port)).flatten().unwrap_or(0);
    let (id, main) = (id.to_string(), hwnd_main() as isize);
    std::thread::spawn(move || {
        let info = bot::read_open_info(port);
        if let Ok(mut r) = OPEN_READ.lock() {
            *r = Some((id, for_nurture, info));
        }
        OPEN_READING.store(false, Ordering::SeqCst);
        unsafe { PostMessageW(main as HWND, WM_APP_OPEN_READ, 0, 0) };
    });
}

/// Luồng nền đã đọc xong hội thoại đang mở: làm tiếp việc của nút vừa bấm.
pub(crate) fn open_chat_read() {
    let Some((id, for_nurture, info)) = OPEN_READ.lock().ok().and_then(|mut r| r.take()) else { return };
    if for_nurture {
        toggle_nurture(&id, info);
    } else if let Some(conv) = info.map(|i| i.name).or_else(|| bot::open_conversation(&id)) {
        toggle_ai(&id, &conv);
    }
}

/// Bật / tắt AI cho hội thoại đang mở của tài khoản `id` (lưu vào danh sách "bỏ qua" trong ai.json).
pub(crate) fn toggle_ai_for_open_chat(id: &str) {
    read_open_chat(id, false);
}

fn toggle_ai(id: &str, conv: &str) {
    let mut cfg = ai::AiConfig::load();
    let mut acc = cfg.account(id);
    // hội thoại AI đã bàn giao (đang tạm dừng): bấm = cho AI tiếp tục
    if !bot::is_ai_off(&acc, conv) && bot::paused_reason(id, conv).is_some() {
        bot::request_resume(id, conv);
        log(&format!("Tiếp tục AI cho hội thoại \"{conv}\""));
        with_app(|a| a.invalidate());
        tray::notify(hwnd_main(), "AI tiếp tục trả lời", &format!("{conv}\nAI sẽ trả lời tin mới tiếp theo của khách."));
        request_focus();
        return;
    }
    let key = conv.trim().to_lowercase();
    let now_off = match acc.ignore_chats.iter().position(|x| x.trim().to_lowercase() == key) {
        Some(pos) => {
            acc.ignore_chats.remove(pos);
            bot::request_resume(id, conv); // bật lại thì xóa luôn trạng thái tạm dừng (nếu có)
            false
        }
        None => {
            acc.ignore_chats.push(conv.trim().to_string());
            nurture::disable(id, conv); // tắt AI ở hội thoại thì dừng luôn chăm khách
            true
        }
    };
    cfg.accounts.insert(id.to_string(), acc);
    cfg.save();
    log(&format!("{} AI cho hội thoại \"{}\"", if now_off { "Tắt" } else { "Bật lại" }, conv));
    let h = hwnd_main();
    with_app(|a| {
        a.ai = cfg;
        a.ai_mtime = ai::AiConfig::modified();
        a.invalidate();
    });
    tray::notify(
        h,
        if now_off { "Đã tắt AI cho hội thoại" } else { "Đã bật lại AI cho hội thoại" },
        &format!(
            "{conv}\n{}",
            if now_off { "AI sẽ không soạn hay gửi tin ở đây nữa." } else { "AI hoạt động lại theo cấu hình của tài khoản." }
        ),
    );
    request_focus();
}

/// Bật / tắt "Chăm khách" cho hội thoại đang mở của tài khoản `id`.
pub(crate) fn toggle_nurture_for_open_chat(id: &str) {
    read_open_chat(id, true);
}

fn toggle_nurture(id: &str, info: Option<bot::OpenInfo>) {
    let Some(info) = info else {
        msgbox("Hãy mở một hội thoại trên Zalo trước.", MB_OK | MB_ICONINFORMATION);
        return;
    };
    let conv = info.name.clone();
    if nurture::is_active(id, &conv) {
        nurture::disable(id, &conv);
        with_app(|a| a.invalidate());
        tray::notify(hwnd_main(), "Đã tắt chăm khách", &format!("{conv}\nAI không chủ động nhắn khách này nữa."));
        request_focus();
        return;
    }
    let name = with_app(|a| a.account(id).map(|x| x.name.clone())).flatten().unwrap_or_default();
    if !power::confirm(hwnd_main(), id, &name) {
        return;
    }
    if hold::is_held(id) {
        msgbox(
            "AI của tài khoản này đang dừng vì WhatsApp vừa phải đăng nhập lại.\n\nBấm \"Cho AI chạy lại\" trên thanh trên trước, rồi bật chăm khách.",
            MB_OK | MB_ICONINFORMATION,
        );
        return;
    }
    if info.group {
        msgbox("Chăm khách chỉ dùng cho hội thoại cá nhân (1-1), không dùng cho nhóm.", MB_OK | MB_ICONINFORMATION);
        return;
    }
    let mut cfg = ai::AiConfig::load();
    let mut acc = cfg.account(id);
    let follow = if acc.nurture_followups.is_empty() {
        "không nhắn lại".to_string()
    } else {
        acc.nurture_followups.iter().map(|d| format!("{d} ngày")).collect::<Vec<_>>().join(", rồi ")
    };
    let q = format!(
        "Bật chăm khách cho \"{conv}\"?\n\n\
         • Khoảng 1–2 phút nữa (trong khung giờ {}–{}), AI sẽ tự viết và GỬI một tin hỏi thăm dựa trên lịch sử chat, \
         hồ sơ khách và Database dự án.\n\
         • Khách chưa trả lời: AI nhắn lại sau {follow}; vẫn im lặng thì tự dừng.\n\
         • Khách trả lời: AI tự trò chuyện tiếp như người thật (gửi luôn, không cần bạn bấm). \
         Trò chuyện xong, im {} ngày thì AI hỏi thăm lại.\n\
         • Khách cần người thật / không muốn nhận tin: AI dừng và báo bạn.\n\n\
         Chỉ nên bật cho khách đã từng trao đổi với bạn. Bấm lại nút để tắt bất cứ lúc nào.",
        acc.nurture_from, acc.nurture_to, acc.nurture_gap_days
    );
    if msgbox(&q, MB_YESNO | MB_ICONQUESTION) != IDYES {
        return;
    }
    // bật chăm khách = bật AI cho hội thoại này
    let key = conv.trim().to_lowercase();
    if let Some(pos) = acc.ignore_chats.iter().position(|x| x.trim().to_lowercase() == key) {
        acc.ignore_chats.remove(pos);
        cfg.accounts.insert(id.to_string(), acc);
        cfg.save();
        with_app(|a| {
            a.ai = cfg;
            a.ai_mtime = ai::AiConfig::modified();
        });
    }
    bot::request_resume(id, &conv);
    nurture::enable(id, &conv, &info.id);
    with_app(|a| a.invalidate());
    tray::notify(hwnd_main(), "Đã bật chăm khách", &format!("{conv}\nAI sẽ nhắn hỏi thăm trong ít phút tới."));
    request_focus();
}

pub(crate) fn pick_exe() {
    let main = hwnd_main();
    let mut file = [0u16; 1024];
    let filter: Vec<u16> =
        "Trình duyệt (chrome.exe, msedge.exe)\0chrome.exe;msedge.exe;brave.exe\0\0".encode_utf16().collect();
    let title = w("Chọn trình duyệt Chrome hoặc Edge");
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = main;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file.as_mut_ptr();
    ofn.nMaxFile = file.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if unsafe { GetOpenFileNameW(&mut ofn) } != 0 {
        let p = util::from_w(&file);
        if !session::is_browser(std::path::Path::new(&p)) {
            msgbox("Hãy chọn chrome.exe (Google Chrome) hoặc msedge.exe (Microsoft Edge).", MB_OK | MB_ICONWARNING);
            return;
        }
        with_app(|a| {
            a.cfg.zalo_path = Some(p.clone());
            a.cfg.save();
            a.zalo = session::find_browser(Some(&p));
            log(&format!("Người dùng chọn trình duyệt: {p}"));
            a.invalidate();
        });
    }
}

pub(crate) fn popup_menu(items: &[(u32, &str, bool, bool)], x: i32, y: i32) -> u32 {
    // items: (id, nhãn, checked, enabled); id 0 = vạch ngăn
    unsafe {
        let m = CreatePopupMenu();
        let mut keep: Vec<Vec<u16>> = vec![];
        for (id, label, checked, enabled) in items {
            if *id == 0 {
                AppendMenuW(m, MF_SEPARATOR, 0, null());
                continue;
            }
            let t = w(label);
            let mut fl = MF_STRING;
            if *checked {
                fl |= MF_CHECKED;
            }
            if !*enabled {
                fl |= MF_GRAYED;
            }
            AppendMenuW(m, fl, *id as usize, t.as_ptr());
            keep.push(t);
        }
        let main = hwnd_main();
        SetForegroundWindow(main);
        let r =
            TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_TOPALIGN, x, y, 0, main, null());
        PostMessageW(main, WM_NULL, 0, 0);
        DestroyMenu(m);
        r as u32
    }
}

// ---- khởi động cùng Windows ----
pub(crate) const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

/// Bản cũ đăng ký khởi động cùng Windows với tên "MultiZ" / "Zaloo": chuyển sang tên mới.
pub(crate) fn migrate_autorun() {
    let sub = w(RUN_KEY);
    let mut had_old = false;
    for name in ["MultiZ", "Zaloo"] {
        let old = w(name);
        let mut len = 0u32;
        let exists = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, sub.as_ptr(), old.as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), &mut len)
                == 0
        };
        if exists {
            unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, sub.as_ptr(), old.as_ptr()) };
            had_old = true;
        }
    }
    if had_old {
        set_autorun(true);
    } else if autorun_enabled() {
        // cập nhật đường dẫn nếu file .exe đã đổi tên / đổi chỗ
        set_autorun(true);
    }
}

pub(crate) fn autorun_enabled() -> bool {
    let sub = w(RUN_KEY);
    let val = w(APP_NAME);
    let mut len = 0u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, sub.as_ptr(), val.as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), &mut len)
            == 0
    }
}

pub(crate) fn set_autorun(on: bool) {
    let sub = w(RUN_KEY);
    let val = w(APP_NAME);
    unsafe {
        if on {
            let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
            let data = w(&format!("\"{exe}\" --tray"));
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                sub.as_ptr(),
                val.as_ptr(),
                REG_SZ,
                data.as_ptr() as *const _,
                (data.len() * 2) as u32,
            );
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, sub.as_ptr(), val.as_ptr());
        }
    }
}

pub(crate) const LICENSE_TEXT: &str = "Giấy phép MIT (MIT License)

Copyright (c) 2026 Sudo Software — https://sudo.vn

Được phép sử dụng, sao chép, chỉnh sửa, gộp, xuất bản, phân phối, cấp phép lại và/hoặc bán bản sao của phần mềm này, miễn phí, với điều kiện giữ nguyên thông báo bản quyền và giấy phép này trong mọi bản sao.

PHẦN MỀM ĐƯỢC CUNG CẤP \"NGUYÊN TRẠNG\", KHÔNG KÈM BẤT KỲ BẢO ĐẢM NÀO. TÁC GIẢ KHÔNG CHỊU TRÁCH NHIỆM VỀ BẤT KỲ THIỆT HẠI NÀO PHÁT SINH TỪ VIỆC SỬ DỤNG PHẦN MỀM.

Minhland Chat là bản sửa đổi dựa trên MultiZ (mã nguồn MIT ở trên): mở Zalo Web (chat.zalo.me) bằng trình duyệt Chrome/Edge thay cho Zalo PC.

Lưu ý:
• Minhland Chat là phần mềm độc lập, không phải sản phẩm chính thức và không liên kết với Zalo / VNG.
• \"Zalo\" là nhãn hiệu của chủ sở hữu tương ứng.
• Minhland Chat mở trang Zalo Web chính thức trong trình duyệt của người dùng; người dùng tự chịu trách nhiệm tuân thủ điều khoản sử dụng của Zalo.

Bản tiếng Anh đầy đủ của giấy phép có trong file LICENSE của mã nguồn.";

pub(crate) fn show_about() {
    let zalo = with_app(|a| a.zalo.as_ref().map(|p| p.display().to_string()))
        .flatten()
        .unwrap_or_else(|| "(chưa tìm thấy)".into());
    let text = format!(
        "{APP_NAME} {APP_VERSION}\n\
         Quản lý nhiều tài khoản Zalo Web (chat.zalo.me) trong một cửa sổ.\n\
         Mỗi tài khoản dùng một thư mục dữ liệu trình duyệt riêng.\n\n\
         Dựa trên MultiZ của {DEVELOPER} — {DEVELOPER_URL}\n\
         Giấy phép MIT — miễn phí, mã nguồn mở, không quảng cáo.\n\n\
         Quyền riêng tư:\n\
         • {APP_NAME} không kết nối Internet và không thu thập dữ liệu gì.\n\
         • Mỗi tài khoản Zalo có một thư mục dữ liệu riêng trên máy bạn.\n\
         • {APP_NAME} không sửa và không chèn mã vào Zalo.\n\n\
         {APP_NAME} không phải sản phẩm chính thức của Zalo / VNG.\n\n\
         Trình duyệt: {zalo}\n\
         Dữ liệu: {}",
        util::data_root().display()
    );
    msgbox(&text, MB_OK | MB_ICONINFORMATION);
}

pub(crate) fn settings_menu(x: i32, y: i32) {
    let Some((embed, notify, hide, tray_close)) =
        with_app(|a| (a.cfg.embed, a.cfg.notify, a.cfg.hide_content, a.cfg.close_to_tray))
    else {
        return;
    };
    let autorun = autorun_enabled();
    let items = [
        (1, "Thông báo khi có tin nhắn mới", notify, true),
        (2, "Ẩn nội dung tin trong thông báo", hide, notify),
        (3, "Bấm X thì chạy ẩn dưới khay hệ thống", tray_close, true),
        (4, "Khởi động cùng Windows", autorun, true),
        (5, "Tắt thông báo trùng của trình duyệt…", false, true),
        (0, "", false, true),
        (6, "Hiển thị: nhúng Zalo vào trong ứng dụng", embed, true),
        (7, "Hiển thị: cửa sổ Zalo gắn kèm (dùng khi nhúng bị lỗi)", !embed, true),
        (0, "", false, true),
        (8, "Chọn trình duyệt (Chrome / Edge)…", false, true),
        (9, "Mở thư mục dữ liệu", false, true),
        (17, "Báo khách phản hồi chiến dịch…", false, true),
        (0, "", false, true),
        (16, "Kiểm tra và cập nhật bản mới ngay", false, true),
        (12, "Trang chủ Sudo Software", false, true),
        (13, "Giấy phép", false, true),
        (14, "Giới thiệu Minhland Chat", false, true),
    ];
    match popup_menu(&items, x, y) {
        1 => {
            with_app(|a| {
                a.cfg.notify = !a.cfg.notify;
                a.cfg.save();
            });
        }
        2 => {
            with_app(|a| {
                a.cfg.hide_content = !a.cfg.hide_content;
                a.cfg.save();
            });
        }
        3 => {
            with_app(|a| {
                a.cfg.close_to_tray = !a.cfg.close_to_tray;
                a.cfg.save();
            });
        }
        4 => set_autorun(!autorun),
        5 => {
            msgbox(
                &format!("Nếu bạn cho phép chat.zalo.me gửi thông báo, trình duyệt cũng tự hiện thông báo, nhưng không cho biết tin đến tài khoản nào.\n\nNếu thấy thông báo của {APP_NAME} hoạt động tốt, bạn có thể tắt thông báo của trình duyệt để không bị báo trùng:\nWindows Settings → System → Notifications → Google Chrome (hoặc Microsoft Edge) → Tắt.\n\nBấm OK để mở trang cài đặt thông báo của Windows."),
                MB_OK | MB_ICONINFORMATION,
            );
            open_path("ms-settings:notifications");
        }
        6 => {
            with_app(|a| a.set_mode(true));
        }
        7 => {
            with_app(|a| a.set_mode(false));
        }
        8 => pick_exe(),
        9 => open_path(&util::data_root().to_string_lossy()),
        17 => {
            let accs: Vec<(String, String)> = with_app(|a| {
                a.cfg.accounts.iter().filter(|x| x.kind.is_empty()).map(|x| (x.id.clone(), x.name.clone())).collect()
            })
            .unwrap_or_default();
            crate::report_dialog::open(hwnd_main(), accs);
        }
        16 => {
            update::update_now();
            with_app(|a| a.invalidate());
        }
        12 => open_path(DEVELOPER_URL),
        13 => {
            msgbox(LICENSE_TEXT, MB_OK | MB_ICONINFORMATION);
        }
        14 => show_about(),
        _ => {}
    }
}

pub(crate) fn account_menu(idx: usize, x: i32, y: i32) {
    let Some((acc, running, has_avatar)) = with_app(|a| {
        a.cfg.accounts.get(idx).cloned().map(|acc| {
            let running = a.sessions.contains_key(&acc.id);
            let has_avatar = a.avatars.contains_key(&acc.id);
            (acc, running, has_avatar)
        })
    })
    .flatten() else {
        return;
    };
    let mut items = vec![
        (1, if running { "Khởi động lại" } else if acc.is_wa() { "Mở WhatsApp" } else { "Mở Zalo" }, false, true),
        (2, "Tắt", false, running),
        (0, "", false, true),
    ];
    if acc.is_oa() {
        items.push((10, "Zalo OA API… (kết nối, tin AI soạn sẵn)", false, true));
        items.push((0, "", false, true));
    }
    items.extend([
        (3, "Đổi tên và màu…", false, true),
        (8, "Đổi ảnh đại diện…", false, true),
        (9, "Dùng lại chữ viết tắt", false, has_avatar),
        (7, "Tắt thông báo của tài khoản này", acc.muted, true),
        (4, "Tự mở khi khởi động Minhland Chat", acc.autostart, true),
        (5, "Mở thư mục dữ liệu của tài khoản", false, true),
        (0, "", false, true),
        (6, "Xóa tài khoản…", false, true),
    ]);
    match popup_menu(&items, x, y) {
        10 => open_oa_api(&acc.id),
        1 => {
            with_app(|a| {
                a.stop(&acc.id);
                a.start(&acc.id);
                a.select(idx);
            });
        }
        2 => {
            with_app(|a| a.stop(&acc.id));
        }
        3 => edit_account(idx),
        8 => change_avatar(&acc.id),
        9 => {
            avatar::remove(&acc.id);
            with_app(|a| {
                a.avatars.remove(&acc.id);
                a.invalidate();
            });
        }
        4 => {
            with_app(|a| {
                if let Some(x) = a.cfg.accounts.get_mut(idx) {
                    x.autostart = !x.autostart;
                }
                a.cfg.save();
            });
        }
        7 => {
            with_app(|a| {
                if let Some(x) = a.cfg.accounts.get_mut(idx) {
                    x.muted = !x.muted;
                }
                a.cfg.save();
                a.invalidate();
            });
        }
        5 => {
            let d = util::profiles_dir().join(&acc.id);
            let _ = std::fs::create_dir_all(&d);
            open_path(&d.to_string_lossy());
        }
        6 => delete_account(idx),
        _ => {}
    }
}

pub(crate) fn tray_menu(x: i32, y: i32) {
    let Some(notify) = with_app(|a| a.cfg.notify) else { return };
    let items = [
        (1, "Mở Minhland Chat", false, true),
        (2, "Thông báo khi có tin nhắn mới", notify, true),
        (0, "", false, true),
        (3, "Thoát Minhland Chat", false, true),
    ];
    match popup_menu(&items, x, y) {
        1 => {
            with_app(|a| a.show_main());
        }
        2 => {
            with_app(|a| {
                a.cfg.notify = !a.cfg.notify;
                a.cfg.save();
            });
        }
        3 => exit_app(),
        _ => {}
    }
}

pub(crate) fn exit_app() {
    let n = with_app(|a| a.sessions.len()).unwrap_or(0);
    if n > 0 {
        let q = format!("Thoát {APP_NAME} sẽ tắt {n} tài khoản Zalo đang chạy.\n\nBạn có muốn thoát không?");
        if msgbox(&q, MB_YESNO | MB_ICONQUESTION) != IDYES {
            return;
        }
    }
    close_all_and_quit();
}

/// Đóng êm tất cả cửa sổ cùng lúc (Chrome lưu phiên), chờ chung tối đa `wait` rồi mới buộc tắt.
pub(crate) fn close_sessions(sessions: Vec<Session>, wait: Duration) {
    for s in &sessions {
        session::request_close(s);
    }
    let deadline = Instant::now() + wait;
    for s in &sessions {
        let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
        if !session::wait_exit(s, left) {
            log(&format!("pid={} chưa tự đóng xong, buộc tắt (phiên đăng nhập có thể không kịp lưu)", s.pid));
        }
    }
    for s in sessions {
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(s.job, 0);
            CloseHandle(s.job);
        }
    }
}

/// Đóng êm mọi tài khoản đang chạy, lưu cấu hình rồi thoát app (không hỏi lại — dùng cả khi tự cập nhật).
pub(crate) fn close_all_and_quit() {
    let h = with_app(|a| {
        unsafe { KillTimer(a.hwnd, TIMER_TICK) };
        let sessions: Vec<Session> = a.sessions.drain().map(|(_, s)| s).collect();
        close_sessions(sessions, Duration::from_millis(session::CLOSE_WAIT_MS));
        a.cfg.save();
        tray::remove(a.hwnd);
        a.hwnd
    });
    if let Some(h) = h {
        unsafe { DestroyWindow(h) };
    }
}

pub(crate) fn do_hit(hit: Hit, screen_pt: POINT) {
    // đang mở trang cấu hình trong khung bên phải: đóng trang (hỏi nếu chưa lưu) rồi mới làm việc vừa bấm
    if !matches!(hit, Hit::None | Hit::Btn(Act::Toggle)) && page::leave_then(hit) {
        return;
    }
    match hit {
        Hit::Account(i) => {
            with_app(|a| a.select(i));
        }
        Hit::Btn(act) => {
            let id = with_app(|a| a.selected_id()).flatten();
            match act {
                Act::AddAcc => add_account(),
                // "Chăm khách chủ động" nằm trong Trợ lý AI (kịch bản nhắn, ảnh, lịch, danh sách SĐT)
                Act::Store => match id.clone() {
                    Some(id) => open_ai_settings_page(&id, ai_dialog::P_NURTURE),
                    None => open_store(),
                },
                Act::Projects => {
                    let main = hwnd_main();
                    project_dialog::open(main, None);
                    request_focus();
                }
                Act::Power => {
                    ai_dialog::power_page::open(hwnd_main());
                    with_app(|a| {
                        a.ai = ai::AiConfig::load();
                        a.ai_mtime = ai::AiConfig::modified();
                        a.invalidate();
                    });
                    request_focus();
                }
                Act::Ai => {
                    if let Some(id) = id.clone() {
                        open_ai_settings(&id);
                    }
                }
                Act::AiChat => {
                    if let Some(id) = id.clone() {
                        toggle_ai_for_open_chat(&id);
                    }
                }
                Act::Nurture => {
                    if let Some(id) = id.clone() {
                        toggle_nurture_for_open_chat(&id);
                    }
                }
                Act::Release => {
                    if let Some(id) = id.clone() {
                        let name = with_app(|a| a.account(&id).map(|x| x.name.clone())).flatten().unwrap_or_default();
                        hold::confirm(hwnd_main(), &id, &name);
                        with_app(|a| a.invalidate());
                        request_focus();
                    }
                }
                Act::Settings => settings_menu(screen_pt.x, screen_pt.y),
                Act::Download => open_path("https://www.google.com/chrome/"),
                Act::PickExe => pick_exe(),
                Act::Update => {
                    update::update_now();
                    with_app(|a| a.invalidate());
                }
                Act::Developer => open_path(DEVELOPER_URL),
                Act::Toggle => {
                    with_app(|a| a.toggle_sidebar());
                }
                Act::Start => {
                    if let Some(id) = id {
                        with_app(|a| {
                            a.failed.remove(&id);
                            a.start(&id)
                        });
                    }
                }
                Act::Stop => {
                    if let Some(id) = id {
                        with_app(|a| a.stop(&id));
                    }
                }
                Act::Restart => {
                    if let Some(id) = id {
                        with_app(|a| {
                            a.stop(&id);
                            a.start(&id)
                        });
                    }
                }
                Act::Reattach => {
                    if let Some(id) = id {
                        with_app(|a| a.reattach(&id));
                    }
                }
            }
        }
        Hit::None => {}
    }
}

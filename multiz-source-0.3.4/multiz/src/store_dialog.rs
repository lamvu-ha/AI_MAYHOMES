//! Cửa sổ "Danh sách số điện thoại": mỗi tài khoản Zalo một danh sách khách riêng (chiến dịch của tài khoản
//! chỉ liên hệ danh sách của nó) — xem / tìm / dán thêm / chuyển tài khoản / xóa / xuất CSV.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::contacts::Store;
use crate::gfx::*;
use crate::util::{from_w, log, w};

const SS_LEFT: u32 = 0x0000;
const SS_NOPREFIX: u32 = 0x0080;

const ID_FILTER: i32 = 2001;
const ID_LIST: i32 = 2002;
const ID_PASTE: i32 = 2003;
const ID_ADD: i32 = 2004;
const ID_DELETE: i32 = 2005;
const ID_EXPORT: i32 = 2006;
const ID_CLOSE: i32 = 2007;
const ID_NOTE: i32 = 2008;
const ID_CAMPAIGN: i32 = 2009;
const ID_ACCOUNT: i32 = 2010;
const ID_MOVE: i32 = 2011;
const ID_RERUN: i32 = 2012;
const ID_BATCH: i32 = 2013;
const ID_SPLIT: i32 = 2014;
const ID_RERUN_FAILED: usize = 2201;
const ID_RERUN_SELECTED: usize = 2202;
const ID_RERUN_PENDING: usize = 2203;
/// mục menu "Chuyển sang tài khoản…": ID_MOVE_BASE + chỉ số tài khoản
const ID_MOVE_BASE: usize = 2100;

const CW: i32 = 1060;
const CH: i32 = 720;

struct Dlg {
    sc: f32,
    done: bool,
    font: HFONT,
    font_b: HFONT,
    heading: String,
    store: Store,
    account_names: HashMap<String, String>,
    accounts: Vec<(String, String)>,
    selected: Option<String>,
    /// tài khoản đang xem ("" = các số chưa gán tài khoản)
    cur: String,
    account_box: HWND,
    /// ô chọn chiến dịch (lô): mục 0 = tất cả, sau đó theo `batch_names`
    batch_box: HWND,
    batch_names: Vec<String>,
    /// chiến dịch đang xem (None = tất cả)
    cur_batch: Option<String>,
    filter: HWND,
    list: HWND,
    paste: HWND,
    note_edit: HWND,
    result: HWND,
    count: HWND,
    grays: Vec<HWND>,
    changed: bool,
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
    let v = w(t);
    SetWindowTextW(h, v.as_ptr());
}

/// Đổ lại bảng theo ô tìm kiếm.
unsafe fn refill(d: &mut Dlg) {
    SendMessageW(d.list, LVM_DELETEALLITEMS, 0, 0);
    let q = get_text(d.filter).trim().to_lowercase();
    let q_digits: String = q.chars().filter(|c| c.is_ascii_digit()).collect();
    let mut shown = 0usize;
    for (idx, c) in d.store.contacts.iter().enumerate() {
        if c.owner != d.cur {
            continue;
        }
        if d.cur_batch.as_ref().map_or(false, |b| *b != c.batch) {
            continue;
        }
        if !q.is_empty() {
            let hit = c.name.to_lowercase().contains(&q)
                || c.note.to_lowercase().contains(&q)
                || (!q_digits.is_empty() && c.phone.contains(&q_digits));
            if !hit {
                continue;
            }
        }
        let (stage, detail) = match c.progress.get(&d.cur) {
            Some(p) => (p.stage.label().to_string(), p.detail.clone()),
            None if d.cur.is_empty() => (c.summary(&d.account_names), String::new()),
            None => (crate::contacts::Stage::New.label().to_string(), String::new()),
        };
        let cols = [c.name.clone(), c.phone.clone(), stage, detail, c.batch.clone(), c.note.clone(), c.added_at.clone()];
        let mut t0 = w(&cols[0]);
        let mut it: LVITEMW = std::mem::zeroed();
        it.mask = LVIF_TEXT | LVIF_PARAM;
        it.iItem = shown as i32;
        it.pszText = t0.as_mut_ptr();
        it.lParam = idx as LPARAM;
        let row = SendMessageW(d.list, LVM_INSERTITEMW, 0, &it as *const _ as LPARAM);
        for (k, text) in cols.iter().enumerate().skip(1) {
            let mut tk = w(text);
            let mut sub: LVITEMW = std::mem::zeroed();
            sub.iSubItem = k as i32;
            sub.pszText = tk.as_mut_ptr();
            SendMessageW(d.list, LVM_SETITEMTEXTW, row as WPARAM, &sub as *const _ as LPARAM);
        }
        shown += 1;
    }
    let total = d.store.of(&d.cur).filter(|c| d.cur_batch.as_ref().map_or(true, |b| *b == c.batch)).count();
    let txt = if q.is_empty() { format!("{total} số") } else { format!("Hiện {shown} / {total} số") };
    set_text(d.count, &txt);
}

/// Đổ lại ô chọn tài khoản (kèm số lượng) và chọn `d.cur`.
unsafe fn fill_accounts(d: &mut Dlg) {
    SendMessageW(d.account_box, CB_RESETCONTENT, 0, 0);
    let mut sel = 0usize;
    for (i, (id, name)) in d.accounts.iter().enumerate() {
        let v = w(&format!("{name}  ({} số)", d.store.of(id).count()));
        SendMessageW(d.account_box, CB_ADDSTRING, 0, v.as_ptr() as LPARAM);
        if *id == d.cur {
            sel = i;
        }
    }
    let unassigned = d.store.of("").count();
    if unassigned > 0 {
        let v = w(&format!("(Chưa gán tài khoản)  ({unassigned} số)"));
        SendMessageW(d.account_box, CB_ADDSTRING, 0, v.as_ptr() as LPARAM);
        if d.cur.is_empty() {
            sel = d.accounts.len();
        }
    }
    SendMessageW(d.account_box, CB_SETCURSEL, sel, 0);
    fill_batches(d);
}

/// Đổ lại ô chọn chiến dịch của tài khoản đang xem. Giữ chiến dịch đang xem nếu còn; chưa chọn thì
/// mở chiến dịch đang chạy (lô cũ nhất còn số "Mới"), không có thì chiến dịch mới nhất.
unsafe fn fill_batches(d: &mut Dlg) {
    SendMessageW(d.batch_box, CB_RESETCONTENT, 0, 0);
    let bs = d.store.batches(&d.cur);
    let running = !d.cur.is_empty() && crate::campaign::is_running(&d.cur);
    let first_open = bs.iter().position(|b| b.new > 0);
    let all = w(&format!("Tất cả chiến dịch ({} số)", d.store.of(&d.cur).count()));
    SendMessageW(d.batch_box, CB_ADDSTRING, 0, all.as_ptr() as LPARAM);
    for (i, b) in bs.iter().enumerate() {
        let state = if b.new == 0 {
            "xong".to_string()
        } else if Some(i) == first_open {
            if running { "đang chạy".into() } else { "chạy trước (đang dừng)".into() }
        } else {
            "chờ lô trước xong".into()
        };
        let v = w(&format!("{}. {} · {state} · {}/{}", i + 1, b.name, b.total - b.new, b.total));
        SendMessageW(d.batch_box, CB_ADDSTRING, 0, v.as_ptr() as LPARAM);
    }
    d.batch_names = bs.iter().map(|b| b.name.clone()).collect();
    if d.cur_batch.as_ref().map_or(false, |c| !d.batch_names.contains(c)) {
        d.cur_batch = None;
    }
    let sel = match &d.cur_batch {
        Some(c) => d.batch_names.iter().position(|n| n == c).map_or(0, |i| i + 1),
        None => 0,
    };
    SendMessageW(d.batch_box, CB_SETCURSEL, sel, 0);
}

/// Chiến dịch nên mở mặc định: đang chạy (lô cũ nhất còn số "Mới"), không có thì lô mới nhất.
fn default_batch(store: &Store, acc: &str) -> Option<String> {
    let bs = store.batches(acc);
    bs.iter().find(|b| b.new > 0).or(bs.last()).map(|b| b.name.clone())
}

/// Số điện thoại của các dòng đang chọn.
unsafe fn selected_phones(d: &Dlg) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut i: isize = -1;
    loop {
        i = SendMessageW(d.list, LVM_GETNEXTITEM, i as WPARAM, LVNI_SELECTED as LPARAM);
        if i < 0 {
            break;
        }
        let mut it: LVITEMW = std::mem::zeroed();
        it.mask = LVIF_PARAM;
        it.iItem = i as i32;
        SendMessageW(d.list, LVM_GETITEMW, 0, &mut it as *mut _ as LPARAM);
        if let Some(c) = d.store.contacts.get(it.lParam as usize) {
            out.insert(c.phone.clone());
        }
    }
    out
}

unsafe fn do_add(hwnd: HWND) {
    DLG.with(|dd| {
        let mut b = dd.borrow_mut();
        let Some(d) = b.as_mut() else { return };
        let text = get_text(d.paste);
        if text.trim().is_empty() {
            set_text(d.result, "Hãy dán danh sách vào ô bên trên trước.");
            return;
        }
        if d.cur.is_empty() {
            set_text(d.result, "Chọn tài khoản Zalo ở ô \"Tài khoản\" phía trên trước — số dán vào sẽ thuộc danh sách của tài khoản đó.");
            return;
        }
        let note = get_text(d.note_edit);
        // đọc lại từ đĩa: chiến dịch đang chạy có thể vừa ghi trạng thái mới
        d.store = Store::load();
        let r = d.store.import_text(&text, &note, &d.cur);
        d.store.save();
        d.changed = true;
        let who = d.account_names.get(&d.cur).cloned().unwrap_or_default();
        let mut msg = format!("Đã tạo chiến dịch «{}» với {} số cho {who}", r.batch, r.added + r.claimed);
        if r.added + r.claimed > 0 {
            let before: Vec<String> = d
                .store
                .batches(&d.cur)
                .into_iter()
                .filter(|b| b.new > 0 && b.name != r.batch)
                .map(|b| format!("«{}» ({} số)", b.name, b.new))
                .collect();
            if !before.is_empty() {
                msg.push_str(&format!(" — sẽ chạy sau khi xong {}", before.join(", ")));
            }
            d.cur_batch = Some(r.batch.clone());
        }
        if !r.taken.is_empty() {
            let mut by: HashMap<String, usize> = HashMap::new();
            for (_, acc) in &r.taken {
                *by.entry(d.account_names.get(acc).cloned().unwrap_or_else(|| "tài khoản khác".into())).or_default() += 1;
            }
            let list: Vec<String> = by.into_iter().map(|(n, k)| format!("{k} số với {n}")).collect();
            msg.push_str(&format!(" (trong đó {} số cũng có ở danh sách tài khoản khác: {} — vẫn thêm, mỗi tài khoản nhắn riêng)", r.taken.len(), list.join(", ")));
        }
        if r.duplicates > 0 {
            msg.push_str(&format!(", {} số đã có trong danh sách / chiến dịch trước (bỏ qua, không nhắn lại)", r.duplicates));
        }
        if r.updated_names > 0 {
            msg.push_str(&format!(", bổ sung tên cho {}", r.updated_names));
        }
        if !r.invalid.is_empty() {
            msg.push_str(&format!(
                ", {} dòng có số không hợp lệ (ví dụ: {})",
                r.invalid.len(),
                r.invalid.iter().take(2).cloned().collect::<Vec<_>>().join(" | ")
            ));
        }
        msg.push('.');
        log(&format!("Kho dữ liệu: {msg}"));
        set_text(d.result, &msg);
        if r.invalid.is_empty() {
            set_text(d.paste, "");
        }
        fill_accounts(d);
        refill(d);
    });
    let _ = hwnd;
}

/// "Chia cho nhiều tài khoản…": một danh sách lớn chia cho nhiều tài khoản, mỗi tài khoản một chiến dịch
/// trong danh sách riêng rồi tự nhắn phần của mình; bật chiến dịch cho các tài khoản đã thiết lập.
unsafe fn do_split(hwnd: HWND) {
    let job = DLG.with(|dd| {
        let mut b = dd.borrow_mut();
        let d = b.as_mut()?;
        let text = get_text(d.paste);
        if text.trim().is_empty() {
            set_text(d.result, "Hãy dán danh sách vào ô bên trên trước, rồi bấm \"Chia cho nhiều tài khoản…\".");
            return None;
        }
        d.store = Store::load();
        let free = d.store.free_lines(&text);
        if free.lines.is_empty() {
            set_text(
                d.result,
                &format!(
                    "Không có số hợp lệ nào để chia ({} dòng không hợp lệ).",
                    free.invalid.len()
                ),
            );
            return None;
        }
        Some((text, get_text(d.note_edit), free.lines.len(), d.accounts.clone()))
    });
    let Some((text, note, total, accounts)) = job else { return };
    let batch = if note.trim().is_empty() {
        crate::contacts::auto_batch_name(&crate::memory::now_str())
    } else {
        note.trim().to_string()
    };
    let infos: Vec<crate::split_dialog::AccInfo> =
        accounts.iter().map(|(id, name)| crate::split_dialog::AccInfo::load(id, name)).collect();
    let Some(plan) = crate::split_dialog::open(hwnd, total, &batch, infos) else { return };

    DLG.with(|dd| {
        let mut b = dd.borrow_mut();
        let Some(d) = b.as_mut() else { return };
        // đọc lại từ đĩa: chiến dịch đang chạy có thể vừa ghi trạng thái mới
        d.store = Store::load();
        let (free, rs) = d.store.import_split(&text, &note, &plan.alloc);
        d.store.save();
        d.changed = true;
        let name = |id: &str| d.account_names.get(id).cloned().unwrap_or_else(|| "?".into());
        // cấu hình chung: cùng dự án + lời giới thiệu cho mọi tài khoản vừa nhận số
        let mut outreach = crate::campaign::Outreach::load();
        let mut reconfigured: Vec<String> = Vec::new();
        if let Some(pid) = &plan.project {
            let got: Vec<String> =
                rs.iter().filter(|(a, r)| !a.is_empty() && r.added + r.claimed > 0).map(|(a, _)| a.clone()).collect();
            reconfigured = outreach.apply_shared(&got, pid, &plan.goal, plan.images.as_deref());
            outreach.save();
            for acc in &reconfigured {
                // tin đã viết sẵn theo cấu hình cũ: bỏ, viết lại theo dự án mới
                crate::bot::reset_campaign_draft(acc);
            }
            if !reconfigured.is_empty() {
                log(&format!(
                    "Chiến dịch: áp cấu hình chung (dự án {pid}) cho {}",
                    reconfigured.iter().map(|a| name(a)).collect::<Vec<_>>().join(", ")
                ));
            }
        }
        let mut parts = Vec::new();
        let mut held: Vec<String> = vec![];
        let (mut started, mut running, mut stopped, mut idle) = (vec![], vec![], vec![], vec![]);
        let mut rest = 0;
        for (acc, r) in &rs {
            let n = r.added + r.claimed;
            if acc.is_empty() {
                rest = n;
                continue;
            }
            parts.push(format!("{} {n}", name(acc)));
            if acc == &d.cur {
                d.cur_batch = Some(r.batch.clone());
            }
            let c = outreach.campaign(acc);
            if c.project_id.is_empty() && c.goal.trim().is_empty() {
                idle.push(name(acc));
            } else if crate::campaign::is_running(acc) {
                running.push(name(acc));
            } else if crate::hold::is_held(acc) {
                // vừa đăng nhập lại: chỉ nhận số, không bật theo cả loạt
                held.push(name(acc));
            } else if plan.start && !crate::power::is_off(acc) {
                crate::hold::release(acc);
                crate::bot::reset_campaign_draft(acc);
                crate::campaign::update_run(acc, |r| {
                    r.running = true;
                    r.last = format!("Đã nhận {n} số mới — AI đang viết tin cho người đầu tiên…");
                });
                started.push(name(acc));
            } else {
                stopped.push(name(acc));
            }
        }
        let shared: usize = rs.iter().filter(|(a, _)| !a.is_empty()).map(|(_, r)| r.added + r.claimed).sum();
        let mut msg = format!("Đã chia {shared} số (chiến dịch «{batch}»): {}", parts.join(" · "));
        if rest > 0 {
            msg.push_str(&format!(" · {rest} số chưa chia để ở «Chưa gán tài khoản»"));
        }
        let overlap: usize = rs.iter().filter(|(a, _)| !a.is_empty()).map(|(_, r)| r.taken.len()).sum();
        if overlap > 0 {
            msg.push_str(&format!(" ({overlap} số cũng có ở danh sách tài khoản khác — vẫn chia, mỗi tài khoản nhắn riêng)"));
        }
        msg.push('.');
        if !reconfigured.is_empty() {
            msg.push_str(&format!(" Đã thiết lập theo dự án đã chọn: {}.", reconfigured.iter().map(|a| name(a)).collect::<Vec<_>>().join(", ")));
        }
        if !started.is_empty() {
            msg.push_str(&format!(" Đã bật chiến dịch: {}.", started.join(", ")));
        }
        if !running.is_empty() {
            msg.push_str(&format!(" Đang chạy sẵn, tự nhận số mới: {}.", running.join(", ")));
        }
        if !stopped.is_empty() {
            msg.push_str(&format!(" Đang dừng (bật khi sẵn sàng): {}.", stopped.join(", ")));
        }
        if !held.is_empty() {
            msg.push_str(&format!(" Vừa đăng nhập lại nên CHƯA chạy (tự bật ở \"Chiến dịch…\" khi sẵn sàng): {}.", held.join(", ")));
        }
        if !idle.is_empty() {
            msg.push_str(&format!(" Chưa thiết lập chiến dịch: {} — chọn tài khoản rồi bấm \"Chiến dịch kết bạn & nhắn tin…\".", idle.join(", ")));
        }
        let mut skipped = Vec::new();

        if free.duplicates > 0 {
            skipped.push(format!("{} số lặp", free.duplicates));
        }
        if !free.invalid.is_empty() {
            skipped.push(format!("{} dòng không hợp lệ", free.invalid.len()));
        }
        if !skipped.is_empty() {
            msg.push_str(&format!(" Bỏ qua {}.", skipped.join(", ")));
        }
        log(&format!("Danh sách SĐT: {msg}"));
        set_text(d.result, &msg);
        if free.invalid.is_empty() {
            set_text(d.paste, "");
        }
        fill_accounts(d);
        refill(d);
    });
}

unsafe fn do_delete(hwnd: HWND) {
    let phones = DLG.with(|dd| dd.borrow().as_ref().map(|d| selected_phones(d))).unwrap_or_default();
    if phones.is_empty() {
        return;
    }
    let q = w(&format!("Xóa {} liên hệ đã chọn khỏi kho?", phones.len()));
    let c = w("Kho dữ liệu");
    if MessageBoxW(hwnd, q.as_ptr(), c.as_ptr(), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) != IDYES {
        return;
    }
    DLG.with(|dd| {
        if let Some(d) = dd.borrow_mut().as_mut() {
            d.store = Store::load();
            let n = d.store.remove_phones(&d.cur, &phones);
            d.store.save();
            d.changed = true;
            log(&format!("Kho dữ liệu: xóa {n} liên hệ"));
            set_text(d.result, &format!("Đã xóa {n} liên hệ."));
            fill_accounts(d);
            refill(d);
        }
    });
}

/// "Chuyển sang tài khoản…": menu các tài khoản khác, chuyển các số đang chọn sang danh sách đó.
unsafe fn do_move(hwnd: HWND) {
    let job = DLG.with(|dd| dd.borrow().as_ref().map(|d| (selected_phones(d), d.accounts.clone(), d.cur.clone())));
    let Some((phones, accounts, cur)) = job else { return };
    if phones.is_empty() {
        DLG.with(|dd| {
            if let Some(d) = dd.borrow().as_ref() {
                set_text(d.result, "Chọn (bôi đen) các số cần chuyển trong bảng trước.");
            }
        });
        return;
    }
    let menu = CreatePopupMenu();
    for (i, (id, name)) in accounts.iter().enumerate() {
        if *id != cur {
            let t = w(name);
            AppendMenuW(menu, MF_STRING, ID_MOVE_BASE + i, t.as_ptr());
        }
    }
    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, null());
    DestroyMenu(menu);
    let Some((to, to_name)) = (cmd as usize).checked_sub(ID_MOVE_BASE).and_then(|i| accounts.get(i).cloned()) else { return };
    DLG.with(|dd| {
        if let Some(d) = dd.borrow_mut().as_mut() {
            d.store = Store::load();
            let n = d.store.move_to(&phones, &cur, &to);
            d.store.save();
            d.changed = true;
            log(&format!("Danh sách SĐT: chuyển {n} số sang {to_name}"));
            set_text(d.result, &format!("Đã chuyển {n} số sang danh sách của {to_name}."));
            fill_accounts(d);
            refill(d);
        }
    });
}

/// "Chạy lại số lỗi…": đặt các số "Lỗi" (hoặc các số đang chọn) về "Mới" để chiến dịch liên hệ lại,
/// rồi hỏi có bật lại chiến dịch đang dừng không.
unsafe fn do_rerun(hwnd: HWND) {
    let job = DLG.with(|dd| {
        dd.borrow_mut().as_mut().map(|d| {
            d.store = Store::load();
            let failed = crate::campaign::failed_count(&d.store, &d.cur);
            let name = d.account_names.get(&d.cur).cloned().unwrap_or_default();
            (d.cur.clone(), name, selected_phones(d), failed)
        })
    });
    let Some((acc, acc_name, sel, failed)) = job else { return };
    let say = |t: &str| {
        DLG.with(|dd| {
            if let Some(d) = dd.borrow().as_ref() {
                set_text(d.result, t);
            }
        })
    };
    if acc.is_empty() {
        say("Chọn tài khoản Zalo ở ô \"Tài khoản\" trước.");
        return;
    }
    let menu = CreatePopupMenu();
    let t1 = w(&format!("Chạy lại tất cả số bị Lỗi ({failed} số)"));
    AppendMenuW(menu, MF_STRING | if failed == 0 { MF_GRAYED } else { 0 }, ID_RERUN_FAILED, t1.as_ptr());
    let t2 = w(&format!("Chạy lại các số đang chọn ({} số)", sel.len()));
    AppendMenuW(menu, MF_STRING | if sel.is_empty() { MF_GRAYED } else { 0 }, ID_RERUN_SELECTED, t2.as_ptr());
    let pending = crate::campaign::pending(&acc).len();
    let t3 = w(&format!("Chạy chiến dịch cho các số \"Mới\" ({pending} số)"));
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    AppendMenuW(menu, MF_STRING | if pending == 0 { MF_GRAYED } else { 0 }, ID_RERUN_PENDING, t3.as_ptr());
    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, null()) as usize;
    DestroyMenu(menu);
    let (n, kept) = match cmd {
        ID_RERUN_FAILED => crate::campaign::rerun(&acc, None),
        ID_RERUN_SELECTED => crate::campaign::rerun(&acc, Some(&sel)),
        ID_RERUN_PENDING => (0, 0),
        _ => return,
    };
    let mut text = if n == 0 {
        "Không có số nào cần đặt lại — các số \"Mới\" vốn chưa được liên hệ, chỉ cần chạy chiến dịch.".to_string()
    } else {
        format!("Đã đặt lại {n} số về \"Mới\" — chiến dịch của {acc_name} sẽ liên hệ lại các số này.")
    };
    if kept > 0 {
        text.push_str(&format!(" Giữ nguyên {kept} số đã gửi kết bạn / đã nhắn tin (tránh gửi trùng cho khách)."));
    }
    if cmd != ID_RERUN_PENDING {
        log(&format!("Danh sách SĐT [{acc_name}]: chạy lại {n} số"));
    }
    if cmd == ID_RERUN_PENDING {
        text.clear();
    }
    DLG.with(|dd| {
        if let Some(d) = dd.borrow_mut().as_mut() {
            d.store = Store::load();
            d.changed = true;
            set_text(d.result, &text);
            fill_accounts(d);
            refill(d);
        }
    });
    if crate::campaign::is_running(&acc) {
        say(&format!("{text} Chiến dịch của {acc_name} đang chạy — sẽ tự liên hệ các số \"Mới\"."));
        return;
    }
    let left = crate::campaign::pending(&acc).len();
    if left == 0 {
        return;
    }
    let configured = crate::campaign::Outreach::load().campaigns.get(&acc).map_or(false, |c| {
        !c.project_id.is_empty() || !c.goal.trim().is_empty()
    });
    if !configured {
        say(&format!("{text} Chiến dịch của {acc_name} chưa được thiết lập — bấm \"Chiến dịch kết bạn & nhắn tin…\" để thiết lập và chạy."));
        return;
    }
    let q = w(&format!(
        "{}Chiến dịch của \"{acc_name}\" đang dừng — bắt đầu chạy lại ngay với cấu hình đã lưu?\n\
         ({left} số chưa liên hệ; Zalo của tài khoản này phải đang đăng nhập)",
        if n > 0 { format!("Đã đặt lại {n} số về \"Mới\".\n\n") } else { String::new() }
    ));
    let cap = w("Chạy lại chiến dịch");
    if MessageBoxW(hwnd, q.as_ptr(), cap.as_ptr(), MB_YESNO | MB_ICONQUESTION) != IDYES {
        return;
    }
    if !crate::power::confirm(hwnd, &acc, &acc_name) || !crate::hold::confirm(hwnd, &acc, &acc_name) {
        return;
    }
    crate::bot::reset_campaign_draft(&acc);
    crate::campaign::update_run(&acc, |r| {
        r.running = true;
        r.limited_day.clear();
        r.fr_pause_until = 0;
        r.last = "Đã chạy lại — AI đang viết tin cho người đầu tiên…".into();
    });
    log(&format!("Chiến dịch [{acc_name}]: chạy lại ({left} số)"));
    say(&format!("{text} Chiến dịch đã chạy lại."));
}

unsafe fn do_export(hwnd: HWND) {
    let mut file = [0u16; 1024];
    let def = w("khach-hang.csv");
    file[..def.len()].copy_from_slice(&def);
    let filter: Vec<u16> = "CSV (*.csv)\0*.csv\0\0".encode_utf16().collect();
    let title = w("Xuất danh sách ra CSV");
    let ext = w("csv");
    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = hwnd;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file.as_mut_ptr();
    ofn.nMaxFile = file.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.lpstrDefExt = ext.as_ptr();
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if GetSaveFileNameW(&mut ofn) == 0 {
        return;
    }
    let path = from_w(&file);
    DLG.with(|dd| {
        if let Some(d) = dd.borrow().as_ref() {
            let b = d.cur_batch.as_deref();
            let msg = match std::fs::write(&path, d.store.to_csv(&d.account_names, &d.cur, b)) {
                Ok(()) => format!(
                    "Đã xuất {} số{} ra {path}",
                    d.store.of(&d.cur).filter(|c| b.map_or(true, |b| c.batch == b)).count(),
                    b.map(|b| format!(" của chiến dịch «{b}»")).unwrap_or_default()
                ),
                Err(e) => format!("Không ghi được file: {e}"),
            };
            set_text(d.result, &msg);
        }
    });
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
            DLG.with(|d| {
                if let Ok(d) = d.try_borrow() {
                    if let Some(d) = d.as_ref() {
                        let sc = d.sc;
                        cv.text(
                            rc(s(sc, 24), s(sc, 12), cr.right - s(sc, 24), s(sc, 42)),
                            &d.heading,
                            d.font_b,
                            0x111827,
                            DT_SINGLELINE | DT_VCENTER,
                        );
                        let ly = s(sc, 470);
                        cv.fill_rect(rc(s(sc, 24), ly, cr.right - s(sc, 24), ly + 1), 0xE6E8EB);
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
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            match id {
                ID_ADD => do_add(hwnd),
                ID_SPLIT => do_split(hwnd),
                ID_DELETE => do_delete(hwnd),
                ID_MOVE => do_move(hwnd),
                ID_RERUN => do_rerun(hwnd),
                ID_ACCOUNT if code == CBN_SELCHANGE => DLG.with(|d| {
                    if let Some(d) = d.borrow_mut().as_mut() {
                        let i = SendMessageW(d.account_box, CB_GETCURSEL, 0, 0).max(0) as usize;
                        d.cur = d.accounts.get(i).map(|(id, _)| id.clone()).unwrap_or_default();
                        d.store = Store::load();
                        d.cur_batch = default_batch(&d.store, &d.cur);
                        fill_batches(d);
                        refill(d);
                    }
                }),
                ID_BATCH if code == CBN_SELCHANGE => DLG.with(|d| {
                    if let Some(d) = d.borrow_mut().as_mut() {
                        let i = SendMessageW(d.batch_box, CB_GETCURSEL, 0, 0).max(0) as usize;
                        d.cur_batch = i.checked_sub(1).and_then(|k| d.batch_names.get(k).cloned());
                        refill(d);
                    }
                }),
                ID_EXPORT => do_export(hwnd),
                ID_CAMPAIGN => {
                    // chép dữ liệu cần dùng rồi nhả RefCell trước khi mở hộp thoại lồng
                    let job = DLG.with(|d| {
                        d.borrow().as_ref().map(|d| {
                            let sample = d
                                .store
                                .of(&d.cur)
                                .find(|c| c.progress.is_empty())
                                .or(d.store.of(&d.cur).next())
                                .map(|c| (c.name.clone(), c.ai_note()))
                                .unwrap_or_else(|| ("Nguyễn Văn A".into(), String::new()));
                            let sel = if d.cur.is_empty() { d.selected.clone() } else { Some(d.cur.clone()) };
                            (d.accounts.clone(), sel, sample)
                        })
                    });
                    if let Some((accs, sel, sample)) = job {
                        crate::campaign_dialog::open(hwnd, accs, sel, sample);
                        // chiến dịch có thể đã đổi trạng thái: đọc lại
                        DLG.with(|d| {
                            if let Some(d) = d.borrow_mut().as_mut() {
                                d.store = Store::load();
                                fill_accounts(d);
                                refill(d);
                            }
                        });
                    }
                }
                ID_CLOSE => DLG.with(|d| {
                    if let Some(d) = d.borrow_mut().as_mut() {
                        d.done = true;
                    }
                }),
                ID_FILTER if code == EN_CHANGE => DLG.with(|d| {
                    if let Ok(mut b) = d.try_borrow_mut() {
                        if let Some(d) = b.as_mut() {
                            refill(d);
                        }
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
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Mở cửa sổ kho dữ liệu. `accounts`: (id, tên) các tài khoản Zalo. Trả về true nếu dữ liệu đã thay đổi.
pub fn open(owner: HWND, accounts: Vec<(String, String)>, selected: Option<String>) -> bool {
    let account_names: HashMap<String, String> = accounts.iter().cloned().collect();
    let oa: HashSet<String> = crate::config::Config::load().accounts.into_iter().filter(|a| a.is_oa()).map(|a| a.id).collect();
    let accounts: Vec<(String, String)> = accounts.into_iter().filter(|(id, _)| !oa.contains(id)).collect();
    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES,
        };
        InitCommonControlsEx(&icc);
        let hinst = GetModuleHandleW(null());
        let cls = w("MinhlandChatStoreDialog");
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
        let x = or.left + ((or.right - or.left) - ww) / 2;
        let y = (or.top + ((or.bottom - or.top) - wh) / 2).max(or.top);
        let title = w("Danh sách số điện thoại khách");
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
        let mk = |class: &str, text: &str, st: u32, ex: u32, x: i32, y: i32, wd: i32, ht: i32, id: i32| -> HWND {
            let c = w(class);
            let t = w(text);
            let h = CreateWindowExW(
                ex,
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
        let label = |t: &str, x: i32, y: i32, wd: i32| mk("STATIC", t, SS_LEFT | SS_NOPREFIX, 0, x, y + 4, wd, 22, -1);
        let btn = |t: &str, x: i32, y: i32, wd: i32, id: i32| mk("BUTTON", t, WS_TABSTOP | BS_PUSHBUTTON as u32, 0, x, y, wd, 32, id);

        // tài khoản (mỗi tài khoản một danh sách) + tìm kiếm + đếm
        label("Tài khoản", 24, 52, 80);
        let account_box = mk("COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32, 0, 104, 52, 200, 300, ID_ACCOUNT);
        label("Chiến dịch", 318, 52, 76);
        let batch_box = mk("COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32, 0, 396, 52, 330, 300, ID_BATCH);
        SendMessageW(batch_box, CB_SETDROPPEDWIDTH, s(sc, 460) as WPARAM, 0);
        label("Tìm", 740, 52, 36);
        let filter = mk("EDIT", "", WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32, 0, 776, 52, 170, 28, ID_FILTER);
        let cue = w("Tên, số hoặc ghi chú");
        SendMessageW(filter, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
        let count = mk("STATIC", "", SS_LEFT | SS_NOPREFIX, 0, 956, 56, 90, 22, -1);

        // bảng danh sách
        let list = mk(
            "SysListView32",
            "",
            WS_TABSTOP | WS_BORDER | LVS_REPORT | LVS_SHOWSELALWAYS,
            0,
            24,
            88,
            CW - 48,
            326,
            ID_LIST,
        );
        SendMessageW(
            list,
            LVM_SETEXTENDEDLISTVIEWSTYLE,
            0,
            (LVS_EX_FULLROWSELECT | LVS_EX_GRIDLINES | LVS_EX_DOUBLEBUFFER) as LPARAM,
        );
        let cols = [
            ("Tên", 160),
            ("Số điện thoại", 100),
            ("Trạng thái", 110),
            ("Chi tiết", 290),
            ("Chiến dịch", 130),
            ("Ghi chú", 100),
            ("Ngày thêm", 100),
        ];
        for (i, (t, cx)) in cols.iter().enumerate() {
            let mut tt = w(t);
            let mut col: LVCOLUMNW = std::mem::zeroed();
            col.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_SUBITEM;
            col.cx = s(sc, *cx);
            col.pszText = tt.as_mut_ptr();
            col.iSubItem = i as i32;
            SendMessageW(list, LVM_INSERTCOLUMNW, i, &col as *const _ as LPARAM);
        }
        btn("Xóa mục đã chọn", 24, 424, 140, ID_DELETE);
        btn("Xuất CSV…", 172, 424, 104, ID_EXPORT);
        btn("Chuyển sang tài khoản…", 284, 424, 184, ID_MOVE);
        btn("Chạy lại số lỗi…", 476, 424, 150, ID_RERUN);
        btn("Chiến dịch kết bạn && nhắn tin…", CW - 24 - 242, 424, 242, ID_CAMPAIGN);

        // dán danh sách
        label(
            "Dán danh sách cho CHIẾN DỊCH MỚI — mỗi dòng: Tên, Số điện thoại (dán từ Excel được) · danh sách lớn: \"Chia cho nhiều tài khoản…\"",
            24,
            480,
            CW - 48,
        );
        let paste = mk(
            "EDIT",
            "",
            WS_TABSTOP | WS_BORDER | WS_VSCROLL | ES_MULTILINE as u32 | ES_WANTRETURN as u32 | ES_AUTOVSCROLL as u32,
            0,
            24,
            506,
            CW - 48,
            112,
            ID_PASTE,
        );
        let pcue = w("Nguyễn Văn A, 0901234567");
        SendMessageW(paste, EM_SETCUEBANNER, 1, pcue.as_ptr() as LPARAM);
        label("Tên chiến dịch", 24, 628, 140);
        let note_edit = mk("EDIT", "", WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32, 0, 164, 628, 260, 28, ID_NOTE);
        let ncue = w("vd: Khách sự kiện 30/11 (trống: tự đặt)");
        SendMessageW(note_edit, EM_SETCUEBANNER, 1, ncue.as_ptr() as LPARAM);
        btn("Tạo chiến dịch mới", 436, 626, 170, ID_ADD);
        btn("Chia cho nhiều tài khoản…", 614, 626, 220, ID_SPLIT);
        let result = mk("STATIC", "", SS_LEFT | SS_NOPREFIX, 0, 24, 666, CW - 200, 44, -1);
        btn("Đóng", CW - 24 - 110, CH - 48, 110, ID_CLOSE);

        let store = Store::load();
        let heading = "Danh sách số điện thoại — mỗi lần dán là một chiến dịch, chạy lần lượt".to_string();
        // xem danh sách của tài khoản đang chọn; không có thì tài khoản đầu tiên
        let cur = selected
            .clone()
            .filter(|id| accounts.iter().any(|(a, _)| a == id))
            .or_else(|| accounts.first().map(|(id, _)| id.clone()))
            .unwrap_or_default();
        let cur_batch = default_batch(&store, &cur);
        DLG.with(|dd| {
            *dd.borrow_mut() = Some(Dlg {
                sc,
                done: false,
                font,
                font_b,
                heading,
                store,
                account_names,
                accounts,
                selected,
                cur,
                account_box,
                batch_box,
                batch_names: vec![],
                cur_batch,
                filter,
                list,
                paste,
                note_edit,
                result,
                count,
                grays: vec![count, result],
                changed: false,
            })
        });
        DLG.with(|dd| {
            if let Some(d) = dd.borrow_mut().as_mut() {
                fill_accounts(d);
                refill(d);
            }
        });

        crate::page::attach(dlg, owner);
        SetFocus(paste);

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
            if IsDialogMessageW(dlg, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        crate::page::detach(dlg, owner);
        DestroyWindow(dlg);
        DLG.with(|d| d.borrow_mut().take())
            .map(|d| {
                DeleteObject(d.font as _);
                DeleteObject(d.font_b as _);
                d.changed
            })
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    /// Mở hộp thoại thật để xem giao diện: `cargo test live_store_dialog -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_store_dialog() {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        crate::gfx::gdiplus_init();
        unsafe {
            windows_sys::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let cls = crate::util::w("STATIC");
            let t = crate::util::w("owner");
            let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            let owner = CreateWindowExW(0, cls.as_ptr(), t.as_ptr(), WS_POPUP, sw / 2 - 10, sh / 2 - 10, 20, 20, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
            let accounts: Vec<(String, String)> = crate::config::Config::load().accounts.into_iter().map(|a| (a.id, a.name)).collect();
            super::open(owner, accounts, Some("acc1a22b0d861b".into()));
        }
    }
}

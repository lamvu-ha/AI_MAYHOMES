//! Phân loại khách sau khi nhắn chủ động (gửi tin chủ động / chăm khách):
//!   - "Chưa trả lời": vừa được nhắn chủ động, khách chưa nhắn lại;
//!   - "Quan tâm": khách có nhắn lại (hỏi thêm, hỏi giá, hẹn xem, cảm ơn / gửi thêm…);
//!   - "Không quan tâm": khách từ chối / xin đừng nhắn -> không bao giờ nhắn chủ động nữa.
//!
//! Luồng trợ lý (bot.rs) đọc tin cuối của từng hội thoại trong bộ nhớ Zalo Web (không cần mở hội thoại,
//! không làm mất dấu "chưa đọc"), nhờ AI xếp loại tin trả lời, rồi gắn thẻ phân loại tương ứng trên Zalo
//! ("KH quan tâm" / "KH chưa trả lời" / "KH không quan tâm") để bạn lọc ngay trong Zalo.
//!
//! Zalo chỉ cho mỗi hội thoại MỘT thẻ: chỉ gắn khi hội thoại chưa có thẻ, đang mang thẻ của hệ thống,
//! hoặc thẻ chung chung ("Khách hàng", "Chưa xác định"); thẻ khác (Môi giới, Đồng nghiệp…) giữ nguyên.
//! Bạn tự đổi thẻ trên Zalo thì hệ thống theo thẻ của bạn và không tự đổi khách đó nữa.
//!
//! Lưu ở %LOCALAPPDATA%\MinhlandChat\classify\<id tài khoản>.json.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::ai::Connection;
use crate::util::{data_root, valid_id};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    #[default]
    NoReply,
    Interested,
    NotInterested,
}

impl Class {
    pub const ALL: [Class; 3] = [Class::Interested, Class::NoReply, Class::NotInterested];

    pub fn label(self) -> &'static str {
        match self {
            Class::NoReply => "Chưa trả lời",
            Class::Interested => "Quan tâm",
            Class::NotInterested => "Không quan tâm",
        }
    }
    /// tên thẻ phân loại trên Zalo (tối đa 30 ký tự)
    pub fn tag(self) -> &'static str {
        match self {
            Class::NoReply => "KH chưa trả lời",
            Class::Interested => "KH quan tâm",
            Class::NotInterested => "KH không quan tâm",
        }
    }
    pub fn color(self) -> &'static str {
        match self {
            Class::NoReply => "#fac000",
            Class::Interested => "#4bc377",
            Class::NotInterested => "#d91b1b",
        }
    }
    pub fn from_tag(s: &str) -> Option<Class> {
        Class::ALL.into_iter().find(|c| c.tag() == s.trim())
    }
}

/// thẻ chung chung được phép thay bằng thẻ phân loại (Zalo chỉ cho một thẻ / hội thoại)
pub const REPLACEABLE: [&str; 2] = ["Khách hàng", "Chưa xác định"];

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Entry {
    /// id người dùng Zalo (= id hội thoại cá nhân)
    pub user_id: String,
    pub name: String,
    pub class: Class,
    /// vì sao xếp như vậy (lời khách / lý do AI)
    pub reason: String,
    /// lúc đổi phân loại gần nhất (hiển thị)
    pub at: String,
    /// bạn tự đổi thẻ trên Zalo: hệ thống không tự đổi nữa
    pub manual: bool,
    /// lần nhắn chủ động gần nhất (giây unix) và nội dung
    pub last_out: u64,
    pub last_out_text: String,
    /// tin khách gần nhất đã xếp loại (mili giây, theo Zalo)
    pub last_in_ms: u64,
    /// thẻ hệ thống đã gắn trên Zalo (None = chưa gắn / không gắn được)
    pub tagged: Option<Class>,
    /// không gắn được thẻ: lý do (ví dụ hội thoại đang mang thẻ "Môi giới")
    pub tag_note: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Book {
    pub entries: Vec<Entry>,
}

impl Book {
    pub fn get(&self, uid: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.user_id == uid)
    }
    pub fn count(&self, c: Class) -> usize {
        self.entries.iter().filter(|e| e.class == c).count()
    }
    fn entry(&mut self, uid: &str, name: &str) -> &mut Entry {
        if let Some(i) = self.entries.iter().position(|e| e.user_id == uid) {
            let e = &mut self.entries[i];
            if !name.is_empty() {
                e.name = name.to_string();
            }
            return e;
        }
        self.entries.push(Entry { user_id: uid.to_string(), name: name.to_string(), ..Default::default() });
        self.entries.last_mut().unwrap()
    }
    /// các hội thoại cần gắn / sửa thẻ: (id, thẻ muốn có)
    pub fn tag_jobs(&self) -> Vec<(String, Class)> {
        self.entries
            .iter()
            .filter(|e| !e.manual && e.tagged != Some(e.class) && e.tag_note.is_empty())
            .map(|e| (e.user_id.clone(), e.class))
            .collect()
    }
}

fn path(acc: &str) -> Option<PathBuf> {
    valid_id(acc).then(|| data_root().join("classify").join(format!("{acc}.json")))
}

pub fn load(acc: &str) -> Book {
    path(acc).and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save(acc: &str, b: &Book) -> Result<(), String> {
    let p = path(acc).ok_or("id tài khoản không hợp lệ")?;
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(b).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &p).map_err(|e| e.to_string())
}

pub fn update<R>(acc: &str, f: impl FnOnce(&mut Book) -> R) -> R {
    let mut b = load(acc);
    let r = f(&mut b);
    let _ = save(acc, &b);
    r
}

/// Có khách nào đang được theo dõi phân loại không (để luồng trợ lý chạy cả khi AI trả lời đang tắt).
pub fn has_entries(acc: &str) -> bool {
    path(acc).map(|p| p.is_file()).unwrap_or(false) && !load(acc).entries.is_empty()
}

pub fn is_not_interested(acc: &str, uid: &str) -> bool {
    !uid.is_empty() && load(acc).get(uid).map(|e| e.class == Class::NotInterested).unwrap_or(false)
}

/// Vừa nhắn chủ động cho khách: khách chưa có phân loại thì thành "Chưa trả lời".
pub fn on_sent(acc: &str, uid: &str, name: &str, text: &str, now: u64) {
    if uid.is_empty() || uid.starts_with("open:") || uid.starts_with('g') {
        return;
    }
    update(acc, |b| {
        let fresh = b.get(uid).is_none();
        let e = b.entry(uid, name);
        e.last_out = now;
        e.last_out_text = text.chars().take(600).collect();
        if fresh {
            e.class = Class::NoReply;
            e.at = crate::memory::now_str();
            e.reason = "đã nhắn chủ động, khách chưa trả lời".into();
        }
    });
}

/// Ghi kết quả xếp loại tin trả lời. Trả về Some(phân loại mới) nếu phân loại đổi.
pub fn set_class(acc: &str, uid: &str, name: &str, class: Class, reason: &str, in_ms: u64) -> Option<Class> {
    update(acc, |b| {
        let e = b.entry(uid, name);
        e.last_in_ms = e.last_in_ms.max(in_ms);
        if e.manual || e.class == class {
            return None;
        }
        // đã "không quan tâm" thì chỉ đổi khi khách chủ động hỏi lại (AI xếp "quan tâm")
        e.class = class;
        e.reason = reason.chars().take(300).collect();
        e.at = crate::memory::now_str();
        Some(class)
    })
}

// ---------------- xếp loại tin trả lời ----------------

fn lower_ascii_vi(s: &str) -> String {
    s.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Câu từ chối rõ ràng: không cần hỏi AI.
/// (không dùng "block" / "chặn" / "không mua": dễ nhầm với "block A", "không mua được à?")
const REFUSALS: [&str; 17] = [
    "không quan tâm",
    "ko quan tâm",
    "k quan tâm",
    "hok quan tâm",
    "không có nhu cầu",
    "ko có nhu cầu",
    "không nhu cầu",
    "chưa có nhu cầu",
    "đừng nhắn",
    "dừng nhắn",
    "đừng gửi",
    "không cần gửi",
    "ko cần gửi",
    "đừng làm phiền",
    "spam",
    "xin đừng",
    "hủy kết bạn",
];

/// (phân loại, lý do) theo quy tắc cứng; None = để AI xét.
pub fn rule(reply: &str) -> Option<(Class, String)> {
    let r = lower_ascii_vi(reply);
    if r.is_empty() {
        return None;
    }
    if let Some(k) = REFUSALS.iter().find(|k| r.contains(*k)) {
        return Some((Class::NotInterested, format!("khách nhắn \"{k}\"")));
    }
    if r == "stop" || r == "no" {
        return Some((Class::NotInterested, format!("khách nhắn \"{r}\"")));
    }
    None
}

/// AI xếp loại tin trả lời của khách sau tin nhắn chủ động. Lỗi -> Quan tâm (khách đã nhắn lại).
pub fn judge(conn: &Connection, ours: &str, reply: &str) -> (Class, String) {
    if let Some(x) = rule(reply) {
        return x;
    }
    match judge_ai(conn, ours, reply) {
        Ok(x) => x,
        Err(e) => {
            crate::util::log(&format!("Phân loại khách: AI lỗi ({e}) — tạm xếp \"Quan tâm\" vì khách đã trả lời"));
            (Class::Interested, "khách đã trả lời".into())
        }
    }
}

fn judge_ai(conn: &Connection, ours: &str, reply: &str) -> Result<(Class, String), String> {
    let sys = "Bạn phân loại khách hàng bất động sản trên Zalo. Người bán đã nhắn chủ động cho khách (TIN CỦA NGƯỜI BÁN), \
         khách vừa trả lời (TIN CỦA KHÁCH). Xếp khách vào đúng một nhóm:\n\
         - \"quan_tam\": khách hỏi lại, hỏi giá / vị trí / pháp lý / chính sách, xin thêm thông tin hoặc ảnh, hẹn gặp / xem nhà mẫu, \
         nói \"để anh xem\", \"gửi anh thêm\", cảm ơn và mở lời tiếp, gửi sticker / thả tim / \"ok em\" (vẫn còn thiện cảm).\n\
         - \"khong_quan_tam\": khách từ chối, nói không có nhu cầu / đã mua rồi / không có tiền / bận đừng nhắn, khó chịu, \
         xin dừng gửi tin, mắng là spam, hoặc nói nhầm người và không muốn nghe.\n\
         Không chắc thì chọn \"quan_tam\". \"ly_do\" là một câu ngắn tiếng Việt, trích ý chính lời khách.\n\
         Chỉ trả về JSON {\"nhom\": \"quan_tam\" | \"khong_quan_tam\", \"ly_do\": \"...\"}.";
    let user = format!(
        "TIN CỦA NGƯỜI BÁN:\n{}\n\nTIN CỦA KHÁCH:\n{}",
        if ours.trim().is_empty() { "(tin giới thiệu dự án bất động sản)" } else { ours.trim() },
        reply.trim()
    );
    let is_gpt_oss = conn.model.contains("gpt-oss");
    let think = if conn.think.is_empty() && is_gpt_oss { "low".to_string() } else { conn.think.clone() };
    let mut body = json!({
        "model": conn.model,
        "messages": [ { "role": "system", "content": sys }, { "role": "user", "content": user } ],
        "stream": false,
        "format": {
            "type": "object",
            "properties": {
                "nhom": { "type": "string", "enum": ["quan_tam", "khong_quan_tam"] },
                "ly_do": { "type": "string" }
            },
            "required": ["nhom", "ly_do"]
        },
        "options": { "temperature": 0.1, "num_predict": 200 + if think.is_empty() { 0 } else { 800 } }
    });
    if !think.is_empty() {
        body["think"] = crate::ai::think_value(&think);
    }
    let _slot = crate::ai::ai_slot(crate::ai::Prio::Normal, "phân loại khách");
    let (status, resp) = crate::ai::chat_call(conn, &body, crate::ai::call_timeout(conn))?;
    if status != 200 {
        return Err(format!("Ollama trả về {status}"));
    }
    let v: Value = serde_json::from_str(&resp).map_err(|e| e.to_string())?;
    let content = v["message"]["content"].as_str().unwrap_or("");
    let start = content.find('{').ok_or("AI không trả về JSON")?;
    let end = content.rfind('}').ok_or("AI không trả về JSON")?;
    let out: Value = serde_json::from_str(&content[start..=end]).map_err(|e| format!("JSON hỏng: {e}"))?;
    let class = match out["nhom"].as_str().unwrap_or("") {
        "khong_quan_tam" => Class::NotInterested,
        "quan_tam" => Class::Interested,
        x => return Err(format!("nhóm lạ: {x}")),
    };
    let why = out["ly_do"].as_str().unwrap_or("").trim().to_string();
    Ok((class, if why.is_empty() { "khách đã trả lời".into() } else { why }))
}

// ---------------- đọc / gắn thẻ trên Zalo Web ----------------

/// Tìm các bộ phận của Zalo Web theo tên hàm (id module đổi theo phiên bản).
const FIND_JS: &str = r#"
  let req = null;
  const kid = 'mlc_cls_' + Date.now() + '_' + Math.random().toString(36).slice(2);
  window.webpackJsonp.push([[kid], { [kid]: (m, e, r) => { req = r; } }, [[kid]]]);
  let L = null, X = null, AB = null;
  for (const mod of Object.values(req.c)) {
    const ex = mod && mod.exports;
    if (!ex) continue;
    for (const o of [ex, ex.default, ex.a]) {
      if (!o || (typeof o !== 'object' && typeof o !== 'function')) continue;
      try {
        if (!L && typeof o.updateConversation === 'function' && typeof o.genId === 'function' && 'getLabelObjByConversaionId' in o) L = o;
        if (!X && o.convListController && typeof o.getChatLabels === 'function') X = o;
        if (!AB && o.ActionBuilder && typeof o.ActionBuilder.buildCreateActionData === 'function') AB = o.ActionBuilder;
      } catch (e) {}
    }
    if (L && X && AB) break;
  }
"#;

/// Tin cuối của các hội thoại `ids` + thẻ hiện tại; kèm mọi hội thoại đang mang thẻ của hệ thống.
pub fn watch_js(ids: &[String]) -> String {
    let ids = serde_json::to_string(ids).unwrap_or_else(|_| "[]".into());
    let ours = serde_json::to_string(&Class::ALL.map(|c| c.tag())).unwrap_or_default();
    format!(
        r#"(async (ids, ours) => {{
{FIND_JS}
  if (!L || !X) return JSON.stringify({{ ok: false, why: 'không tìm thấy bộ phận thẻ phân loại của Zalo Web' }});
  const want = new Set(ids);
  const me = String((X.convListController.currUser || {{}}).userId || '');
  const pm = X.convListController.previewManager;
  const previews = [];
  for (const p of (pm.getAllPreviewsSync() || [])) {{
    if (!p || !want.has(p.convId)) continue;
    const from = String(p.fromUid || '');
    let text = '';
    if (typeof p.message === 'string') text = p.message;
    else if (p.message && typeof p.message === 'object') text = p.message.title || p.message.description || '';
    if (!text) text = p.messageType === 2 || p.messageType === 32 ? '[Hình ảnh]' : (p.messageType === 36 || p.messageType === 37 ? '[Sticker]' : '');
    previews.push({{ id: p.convId, me: from === '0' || from === me, type: Number(p.messageType) || 0,
                     time: Number(p.messageTime) || 0, text: String(text).slice(0, 800) }});
  }}
  const labels = {{}};
  for (const id of ids) {{ const l = L.getLabelObjByConversaionId(id); labels[id] = l ? l.text : ''; }}
  const tagged = [];
  for (const l of (L._cache || [])) {{
    if (l && ours.includes(l.text)) for (const c of (l.conversations || [])) if (!want.has(c) && !String(c).startsWith('g')) tagged.push({{ id: c, tag: l.text }});
  }}
  return JSON.stringify({{ ok: true, previews, labels, tagged }});
}})({ids}, {ours})"#
    )
}

/// Gắn thẻ: jobs = [[id, tên thẻ, màu]]. Tạo thẻ còn thiếu, không đè thẻ khác ngoài `replaceable`.
pub fn tag_js(jobs: &[(String, Class)]) -> String {
    let jobs: Vec<Value> = jobs.iter().map(|(id, c)| json!([id, c.tag(), c.color()])).collect();
    let jobs = serde_json::to_string(&jobs).unwrap_or_else(|_| "[]".into());
    let ours = serde_json::to_string(&Class::ALL.map(|c| c.tag())).unwrap_or_default();
    let repl = serde_json::to_string(&REPLACEABLE).unwrap_or_default();
    format!(
        r#"(async (jobs, ours, repl) => {{
{FIND_JS}
  if (!L || !AB || !L._cache) return JSON.stringify({{ ok: false, why: 'không tìm thấy bộ phận thẻ phân loại của Zalo Web' }});
  const find = (t) => (L._cache || []).find(l => l && l.text === t);
  // lời gọi của Zalo đôi khi không trả về dù máy chủ đã nhận: chờ tối đa `ms` rồi kiểm tra lại
  const wait = (p, ms) => Promise.race([Promise.resolve(p).catch(e => {{ throw e; }}), new Promise(r => setTimeout(r, ms))]);
  const res = [];
  for (const [id, tag, color] of jobs) {{
    try {{
      let lab = find(tag);
      if (!lab) {{
        const max = 15;
        if ((L._cache || []).length >= max) {{ res.push({{ id, ok: false, why: 'Zalo đã đủ ' + max + ' thẻ phân loại, không tạo thêm được "' + tag + '"' }}); continue; }}
        const item = {{ id: L.genId(), text: tag, color, conversations: [], emoji: '', offset: L._cache.length, createTime: Date.now() }};
        await wait(L.update([...L._cache, item], true, true, AB.buildCreateActionData({{ label: item }})), 8000);
        lab = find(tag);
        if (!lab) {{ res.push({{ id, ok: false, why: 'không tạo được thẻ "' + tag + '"' }}); continue; }}
        // Zalo còn đang đồng bộ thẻ mới: gắn ở lượt sau
        res.push({{ id, ok: false, later: true }});
        continue;
      }}
      const cur = L.getLabelObjByConversaionId(id);
      if (cur && cur.id === lab.id) {{ res.push({{ id, ok: true }}); continue; }}
      if (cur && !ours.includes(cur.text) && !repl.includes(cur.text)) {{ res.push({{ id, ok: false, keep: cur.text }}); continue; }}
      await wait(L.updateConversation(id, lab.id, true, true), 8000);
      const now = L.getLabelObjByConversaionId(id);
      res.push(now && now.id === lab.id ? {{ id, ok: true }} : {{ id, ok: false, why: 'Zalo không nhận thẻ' }});
    }} catch (e) {{
      res.push({{ id, ok: false, why: String((e && (e.err_msg || e.message)) || e).slice(0, 120) }});
    }}
  }}
  return JSON.stringify({{ ok: true, res }});
}})({jobs}, {ours}, {repl})"#
    )
}

/// Gỡ thẻ của hệ thống khỏi các hội thoại `ids` (thẻ khác giữ nguyên).
pub fn untag_js(ids: &[String]) -> String {
    let ids = serde_json::to_string(ids).unwrap_or_else(|_| "[]".into());
    let ours = serde_json::to_string(&Class::ALL.map(|c| c.tag())).unwrap_or_default();
    format!(
        r#"(async (ids, ours) => {{
{FIND_JS}
  if (!L) return JSON.stringify({{ ok: false, why: 'không tìm thấy bộ phận thẻ phân loại của Zalo Web' }});
  let n = 0;
  for (const id of ids) {{
    const cur = L.getLabelObjByConversaionId(id);
    if (cur && ours.includes(cur.text)) {{ await Promise.race([L.removeConversation(id), new Promise(r => setTimeout(r, 8000))]); n++; }}
  }}
  return JSON.stringify({{ ok: true, removed: n }});
}})({ids}, {ours})"#
    )
}

#[derive(Deserialize, Debug)]
pub struct Preview {
    pub id: String,
    pub me: bool,
    #[serde(rename = "type")]
    pub kind: i64,
    pub time: u64,
    pub text: String,
}

/// loại tin hệ thống (không phải khách nhắn): đã kết bạn, tin hệ thống, thiệp…
pub fn is_system(kind: i64) -> bool {
    matches!(kind, 25 | 21 | 2511 | -4 | 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusal_rules() {
        assert_eq!(rule("Anh ko có nhu cầu em nhé").map(|x| x.0), Some(Class::NotInterested));
        assert_eq!(rule("Đừng nhắn nữa").map(|x| x.0), Some(Class::NotInterested));
        assert_eq!(rule("Căn góc giá bao nhiêu em?"), None);
        assert_eq!(rule("ok em"), None);
    }

    #[test]
    fn tags_roundtrip() {
        for c in Class::ALL {
            assert_eq!(Class::from_tag(c.tag()), Some(c));
            assert!(c.tag().chars().count() <= 30);
        }
    }

    /// Thử đọc / gắn / gỡ thẻ trên Zalo Web đang chạy:
    /// `$env:MLC_PORT="…"; $env:MLC_ID="<id hội thoại>"; $env:MLC_DO="watch|tag|untag"; cargo test live_tag -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_tag() {
        let port: u16 = std::env::var("MLC_PORT").unwrap().parse().unwrap();
        let id = std::env::var("MLC_ID").unwrap();
        let mut c = crate::cdp::Cdp::connect(port).unwrap();
        let ids = vec![id.clone()];
        let js = match std::env::var("MLC_DO").unwrap_or_default().as_str() {
            "tag" => tag_js(&[(id.clone(), Class::NoReply)]),
            "untag" => untag_js(&ids),
            _ => watch_js(&ids),
        };
        let v = c.eval_json(&js).unwrap();
        println!("{}", serde_json::to_string_pretty(&v).unwrap());
    }

    /// `cargo test live_judge -- --ignored --nocapture` (cần Ollama)
    #[test]
    #[ignore]
    fn live_judge() {
        let conn = crate::ai::AiConfig::load().connection;
        let ours = "Dạ chào anh Khoa, bên em vừa mở bán phân khu mới Vinhomes Green Paradise Cần Giờ, giá từ 14 tỷ, chiết khấu 7,5%. Anh cần em gửi thêm mặt bằng không ạ?";
        for r in [
            "Căn góc giá bao nhiêu em",
            "ok em",
            "Anh mua rồi em ơi, cảm ơn em",
            "Bận lắm, đừng nhắn nữa",
            "Gửi anh mặt bằng với chính sách nhé",
            "Hiện chưa tính em ạ, khi nào cần anh liên hệ",
            "👍",
        ] {
            let (c, why) = judge(&conn, ours, r);
            println!("{r:45} -> {:15} | {why}", c.label());
        }
    }
}

  // ---- phần chung cho mọi đoạn JS chạy trên web.whatsapp.com (Minhland Chat) ----
  const t = (e) => e ? (e.textContent || '').replace(/\s+/g, ' ').trim() : '';
  const clean = (s) => (s || '').replace(/[‪-‮‎‏]/g, '').replace(/\s+/g, ' ').trim();
  const sleep = (ms) => new Promise(r => setTimeout(r, ms));
  const pane = document.querySelector('#pane-side');
  const main = document.querySelector('#main');
  const vis = (e) => { if (!e) return false; const b = e.getBoundingClientRect(); return b.width > 0 && b.height > 0; };
  const center = (e) => { const b = e.getBoundingClientRect(); return { x: b.x + b.width / 2, y: b.y + b.height / 2 }; };
  // chữ của một phần tử: emoji (ảnh có alt) thành ký tự, <br> thành xuống dòng
  const textOf = (el) => {
    if (!el) return '';
    const c = el.cloneNode(true);
    c.querySelectorAll('img[alt]').forEach(i => i.replaceWith(document.createTextNode(i.alt)));
    c.querySelectorAll('br').forEach(b => b.replaceWith(document.createTextNode('\n')));
    return clean((c.textContent || '').replace(/\n/g, '\u0001')).replace(/\u0001/g, '\n').replace(/[ \t]*\n[ \t]*/g, '\n').trim();
  };
  const headerName = () => {
    const h = document.querySelector('#main header');
    if (!h) return '';
    const s = h.querySelector('span[dir="auto"]') || h.querySelector('span[title]');
    return clean(t(s));
  };
  const compose = () => document.querySelector('#main footer [contenteditable="true"][role="textbox"]')
    || document.querySelector('#main footer [contenteditable="true"]');
  const composeText = () => { const c = compose(); return c ? clean((c.innerText || '').replace(/\n/g, ' ')) : ''; };
  const rows = () => pane ? [...pane.querySelectorAll('[role="row"], [role="listitem"]')].filter(r => r.querySelector('span[title]')) : [];
  const rowName = (r) => clean(((r.querySelector('span[dir="auto"][title]') || r.querySelector('span[title]') || {}).title) || '');
  // mã hội thoại: số điện thoại -> "wa<chữ số>", tên danh bạ -> "open:<tên>"
  const convId = (name) => {
    const d = name.replace(/\D/g, '');
    return /^\+?[\d\s().\-]+$/.test(name) && d.length >= 8 ? 'wa' + d : 'open:' + name;
  };
  // tên các nhóm (đọc từ dữ liệu WhatsApp trong trình duyệt, làm mới mỗi phút, không chờ)
  if (!window.__mlcGroupsAt || Date.now() - window.__mlcGroupsAt > 60000) {
    window.__mlcGroupsAt = Date.now();
    (async () => {
      try {
        const db = await new Promise((res, rej) => { const r = indexedDB.open('model-storage'); r.onsuccess = () => res(r.result); r.onerror = () => rej(r.error); });
        const all = await new Promise(res => {
          try { const tx = db.transaction('chat', 'readonly'); const g = tx.objectStore('chat').getAll(); tx.oncomplete = () => res(g.result || []); tx.onerror = () => res([]); }
          catch (e) { res([]); }
        });
        db.close();
        window.__mlcGroups = new Set(all.filter(c => /@g\.us$|@newsletter$|@broadcast$/.test(String(c.id))).map(c => clean(c.name || '')).filter(Boolean));
      } catch (e) {}
    })();
  }
  const groups = () => window.__mlcGroups || new Set();
  const isGroupRow = (r) => groups().has(rowName(r)) || !!r.querySelector('[data-icon="default-group"], [data-icon="default-community"]');
  const isGroupOpen = () => {
    const h = document.querySelector('#main header');
    return groups().has(headerName()) || !!(h && h.querySelector('[data-icon="default-group"], [data-icon="default-community"]'))
      || /group info|thông tin nhóm|community|cộng đồng/i.test(t(h));
  };
  // tài khoản hệ thống / doanh nghiệp đã xác minh / chat với chính mình: AI không bao giờ trả lời
  const OFFICIAL = /^(WhatsApp|Meta AI|Meta|Facebook|Facebook Business|Instagram|Messenger|WhatsApp Business)$/i;
  const isOfficial = (name, el) => OFFICIAL.test(name)
    || !!(el && el.querySelector('[data-icon*="verified"], [aria-label*="erified"], [title*="erified"], [data-icon="psa-verified"]'))
    || !!(el && /\((You|Bạn)\)/.test(t(el)));
  // ---- tin nhắn của hội thoại đang mở ----
  const msgRows = () => main ? [...main.querySelectorAll('[role="row"]')].filter(r => r.querySelector('[data-id]')) : [];
  const isMe = (r) => {
    const labs = [...r.querySelectorAll('[aria-label]')].map(e => (e.getAttribute('aria-label') || '').trim());
    if (labs.some(l => /^(You|Bạn):?$/.test(l))) return true;
    if (r.querySelector('[data-icon="tail-out"], [data-icon="msg-check"], [data-icon="msg-dblcheck"], [data-icon="msg-time"], [data-icon*="ic-read"], [data-icon*="ic-delivered"], [data-icon*="ic-sent"]')) return true;
    if (r.querySelector('[data-icon="tail-in"]')) return false;
    if (labs.some(l => /^(Read|Delivered|Sent|Pending|Đã xem|Đã nhận|Đã gửi|Đang chờ)$/i.test(l))) return true;
    const el = r.querySelector('[data-testid="msg-container"]') || r.querySelector('[data-id]');
    const b = el.getBoundingClientRect(), m = main.getBoundingClientRect();
    return (b.left - m.left) > (m.right - b.right);
  };
  const dmOrder = (() => {
    try {
      const p = new Intl.DateTimeFormat(document.documentElement.lang || navigator.language).formatToParts(new Date(2026, 10, 23));
      const f = p.find(x => x.type === 'month' || x.type === 'day');
      return f ? f.type : 'month';
    } catch (e) { return 'month'; }
  })();
  const parseTime = (s) => {
    const m = (s || '').match(/(\d{1,2}):(\d{2})\s*([AaPp]\.?\s?[Mm]\.?|SA|CH)?/);
    if (!m) return null;
    let h = +m[1];
    const ap = (m[3] || '').replace(/[.\s]/g, '').toUpperCase();
    if ((ap === 'PM' || ap === 'CH') && h < 12) h += 12;
    if ((ap === 'AM' || ap === 'SA') && h === 12) h = 0;
    return [h, +m[2]];
  };
  // "[10:24, 11/13/2026] Tên: " -> { ms, sender }
  const parsePre = (pre) => {
    const m = (pre || '').match(/^\[([^\]]+)\]\s*([\s\S]*?):\s*$/);
    if (!m) return null;
    const sender = clean(m[2]);
    const tm = parseTime(m[1]);
    const d = m[1].match(/(\d{1,4})[\/.\-](\d{1,2})[\/.\-](\d{1,4})/);
    if (!tm || !d) return { ms: 0, sender };
    let a = +d[1], b = +d[2], c = +d[3], y, mo, da;
    if (a > 31) { y = a; mo = b; da = c; }
    else {
      y = c < 100 ? 2000 + c : c;
      if (a > 12) { da = a; mo = b; } else if (b > 12) { mo = a; da = b; }
      else if (dmOrder === 'day') { da = a; mo = b; } else { mo = a; da = b; }
    }
    return { ms: new Date(y, mo - 1, da, tm[0], tm[1]).getTime(), sender };
  };
  const kindText = (r) => {
    if (r.querySelector('[data-icon*="audio-play"], [data-icon*="ptt"], [data-icon*="audio-download"], [aria-label*="oice message"], [aria-label*="in nhắn thoại"]')) return '[Tin nhắn thoại]';
    if (r.querySelector('[data-icon*="sticker"], [aria-label*="ticker"], img[src*="sticker"]')) return '[Sticker]';
    if (r.querySelector('[data-icon*="document"], [data-icon*="audio-file"], [data-icon^="doc-"]')) return '[Tệp đính kèm]';
    if (r.querySelector('[data-icon*="media-play"], [data-icon*="video"], video')) return '[Video]';
    if (r.querySelector('img[src^="blob:"], img[src^="data:image"], [data-testid="image-thumb"], div[style*="background-image"]')) return '[Hình ảnh]';
    if (r.querySelector('[data-icon*="location"]')) return '[Vị trí]';
    if (r.querySelector('[data-icon*="contact"]')) return '[Danh thiếp]';
    return '[Tin nhắn không phải chữ]';
  };
  // các tin (cũ -> mới) đang hiện: { me, sender, text, frame, img }
  const readMsgs = () => {
    const out = [];
    let lastMs = 0;
    for (const r of msgRows()) {
      if (!r.querySelector('[data-testid="msg-container"], [data-pre-plain-text]')) continue; // dòng hệ thống (cuộc gọi, mã hóa…)
      const id = (r.querySelector('[data-id]').getAttribute('data-id') || '').replace(/[^\w]/g, '');
      const pe = r.querySelector('[data-pre-plain-text]');
      const p = pe ? parsePre(pe.getAttribute('data-pre-plain-text')) : null;
      let ms = p ? p.ms : 0;
      if (!ms) {
        const tm = parseTime(t(r.querySelector('[data-testid="msg-meta"]')));
        if (tm && lastMs) { const d = new Date(lastMs); d.setHours(tm[0], tm[1], 0, 0); ms = d.getTime(); } else ms = lastMs;
      }
      ms = Math.max(ms || 0, lastMs);
      lastMs = ms;
      const me = isMe(r);
      // trích dẫn (trả lời một tin trước)
      const qEl = r.querySelector('[aria-label^="Quoted"], [aria-label*="trích dẫn"], [data-testid="quoted-message"]');
      const qText = qEl ? textOf(qEl).slice(0, 160) : '';
      let body = '';
      if (pe) {
        const spans = [...pe.querySelectorAll('span.selectable-text')].filter(s => !(qEl && qEl.contains(s)));
        body = spans.length ? textOf(spans[spans.length - 1]) : '';
      }
      const img = !!r.querySelector('img[src^="blob:"], img[src^="data:image"], [data-testid="image-thumb"], div[style*="background-image"]');
      let text = body;
      if (!text) text = kindText(r);
      else if (img && !/^\[/.test(text)) text = '[Hình ảnh] ' + text;
      if (qText) text = '[trả lời tin của ?: "' + qText.replace(/"\] /g, '" ] ') + '"] ' + text;
      out.push({ me, sender: me ? '' : (p ? p.sender : ''), text, frame: 'wa_' + id + '_' + (ms || 0), img });
    }
    return out;
  };

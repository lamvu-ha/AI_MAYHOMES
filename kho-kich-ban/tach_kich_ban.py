"""Tách các file .docx trong trainingAI thành kho kịch bản cho trợ lý AI của Minhland Chat.

Chạy:   python tach_kich_ban.py [thư mục trainingAI] [thư mục ra]
        (mặc định: G:/ollama-models/trainingAI  ->  thư mục du-lieu/ cạnh script này)

Kết quả:
  kich_ban.jsonl      mỗi dòng một tình huống: hội thoại (có thể có nhiều nhánh kết cục) hoặc thẻ xử lý phản đối.
                      Số liệu giả định (giá, diện tích, %, năm) đã được che thành [SỐ TIỀN], [DIỆN TÍCH]...
                      để AI chỉ học cách nói, không chép số đi báo khách.
  mau_chao_ban.jsonl  10 mẫu chào bán (dùng cho chiến dịch), giữ nguyên các ô [..] cần điền.
  quy_tac.json        quy tắc huấn luyện, bảng "đặc điểm -> giá trị", phần giới thiệu của từng tài liệu.
  bao_cao.txt         thống kê, các số đã che, cảnh báo cần người xem lại.

Chỉ dùng thư viện chuẩn của Python.
"""
import html
import json
import re
import sys
import unicodedata
import zipfile
from collections import Counter, defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent

# ---------------------------------------------------------------- đọc .docx


def doc_paragraphs(path):
    """Các đoạn văn (đã bỏ đoạn trống) của một file .docx."""
    xml = zipfile.ZipFile(path).read("word/document.xml").decode("utf8")
    out = []
    for p in re.findall(r"<w:p[ >].*?</w:p>", xml, re.S):
        p = re.sub(r"<w:(?:tab|br)\b[^>]*/>", " ", p)
        t = html.unescape(re.sub(r"<[^>]+>", "", p))
        t = re.sub(r"\s+", " ", unicodedata.normalize("NFC", t)).strip()
        if t:
            out.append(t)
    return out


# ---------------------------------------------------------------- che số liệu

NUM = r"\d+(?:[.,]\d+)*"
RANGE = rf"{NUM}(?:\s*(?:–|-|—|đến|tới)\s*{NUM})?"
MASKS = [
    ("[ĐƠN GIÁ]", re.compile(rf"(?<![\w\[]){RANGE}\s*(?:đ|đồng|vnđ)?\s*/\s*(?:m²|m2\b|tháng)", re.I)),
    ("[SỐ TIỀN]", re.compile(rf"(?<![\w\[]){RANGE}\s*(?:tỷ|tỉ|triệu|tr\b|nghìn|ngàn|k\b|đồng|vnđ|vnd|usd|đô)", re.I)),
    ("[DIỆN TÍCH]", re.compile(rf"(?<![\w\[]){RANGE}\s*(?:m²|m2\b|mét vuông|ha\b)", re.I)),
    ("[TỶ LỆ]", re.compile(rf"(?<![\w\[]){RANGE}\s*%")),
    ("[NĂM]", re.compile(r"(?<![\d\w])(?:19|20)\d{2}(?![\d\w])")),
]

masked_counter = Counter()


def mask(text):
    """Che số liệu giả định; trả về (chữ đã che, danh sách số bị che)."""
    found = []
    for tag, rx in MASKS:
        def rep(m, tag=tag):
            found.append(m.group(0))
            masked_counter[m.group(0)] += 1
            return tag
        text = rx.sub(rep, text)
    # tên công ty bỏ trống trong tài liệu ("Em bên ..., chuyên tư vấn")
    text = re.sub(r"\bbên \.\.\.(?=[ ,.]|$)", "bên [CÔNG TY]", text)
    return text, found


# ---------------------------------------------------------------- phân loại kết cục

KET_CUC_NHAN = {
    "dong_y_buoc_tiep": "Khách đồng ý bước tiếp theo",
    "tu_choi": "Khách từ chối",
    "chua_quyet_dinh": "Khách chưa quyết định",
    "can_bang_chung": "Khách đòi bằng chứng",
    "chot_co_dieu_kien": "Khách muốn chốt (có điều kiện)",
}


def ket_cuc_tu_chu(s):
    s = s.lower()
    if "bằng chứng" in s or "xác minh" in s:
        return "can_bang_chung"
    if "chốt" in s:
        return "chot_co_dieu_kien"
    if "từ chối" in s or "dừng" in s or "không thành công" in s:
        return "tu_choi"
    if "chưa quyết" in s or "tạm hoãn" in s or "chờ" in s:
        return "chua_quyet_dinh"
    return "dong_y_buoc_tiep"


TURN = re.compile(r"^(Khách|Sale)\s*[:|]\s*(.*)$")


def turn(vai, text):
    return {"vai": "khach" if vai.startswith("Khách") else "em", "text": text.strip()}


# ---------------------------------------------------------------- các bộ đọc riêng từng tài liệu
# Mỗi bộ đọc trả về (danh sách tình huống thô, giới thiệu của tài liệu)


def parse_sale100(paras):
    """100_hoi_thoai_sale: 20 kiểu phản đối x 5 kết cục + phần 'Tra cứu nhanh' (thẻ xử lý)."""
    items, cards, intro = [], [], []
    cur, card, in_cards = None, None, False
    for s in paras:
        if s.startswith("Tra cứu nhanh"):
            in_cards = True
            continue
        if in_cards:
            if s.startswith("Bước tiếp theo:"):
                card["buoc_tiep"] = s.split(":", 1)[1].strip()
            elif s.startswith("Nếu từ chối:"):
                card["neu_tu_choi"] = s.split(":", 1)[1].strip()
            elif card is None or "neu_tu_choi" in card:
                card = {"nhom": s}
                cards.append(card)
            else:
                card["xu_ly"] = (card.get("xu_ly", "") + " " + s).strip()
            continue
        m = re.match(r"^(\d{2,3})\. (.+?) — (.+)$", s)
        if m:
            cur = {"so": int(m.group(1)), "nhom": m.group(2).strip(), "bien_the": m.group(3).strip(), "luot": []}
            cur["ket_cuc"] = ket_cuc_tu_chu(cur["bien_the"])
            items.append(cur)
            continue
        if s.startswith("Tình huống "):
            continue
        t = TURN.match(s)
        if t and cur:
            cur["luot"].append(turn(t.group(1), t.group(2)))
        elif cur and re.match(r"^(Tiến triển|Không thành công|Chờ|Chốt có điều kiện):", s):
            cur["ket_qua"] = s
        elif cur is None:
            intro.append(s)
    return items, cards, intro


def parse_chuyen_sau(paras):
    """50_hoi_thoai_chuyen_sau: 25 nhóm x 2 diễn biến (tiến triển / từ chối)."""
    items, intro, cur = [], [], None
    for s in paras:
        m = re.match(r"^(\d{2})\. (.+)$", s)
        if m:
            cur = {"so": int(m.group(1)), "nhom": m.group(2).strip(), "luot": []}
            items.append(cur)
            continue
        if cur is None:
            intro.append(s)
            continue
        if s.startswith("TIẾN TRIỂN"):
            cur["ket_cuc"], cur["bien_the"] = "dong_y_buoc_tiep", s
        elif s.startswith("KHÁCH TỪ CHỐI"):
            cur["ket_cuc"], cur["bien_the"] = "tu_choi", s
        elif s.startswith("Kết quả:"):
            cur["ket_qua"] = s
        elif (t := TURN.match(s)):
            cur["luot"].append(turn(t.group(1), t.group(2)))
    return items, [], intro


def parse_hoc_bua(paras):
    """50_hoi_thoai_hoc_bua: 50 tình huống khó, chia 8 danh mục."""
    items, intro, cur, cat = [], [], None, ""
    for s in paras:
        if s.startswith("/"):
            cat = s.lstrip("/ ").strip().capitalize()
            continue
        m = re.match(r"^(\d{2})\. (.+)$", s)
        if m:
            cur = {"so": int(m.group(1)), "nhom": cat, "chu_de": m.group(2).strip(), "luot": []}
            items.append(cur)
            continue
        if cur is None:
            intro.append(s)
            continue
        if s.startswith("Kết quả mô phỏng:"):
            cur["ket_qua"] = s
            cur["ket_cuc"] = ket_cuc_tu_chu(s.split(":", 1)[1])
        elif (t := TURN.match(s)):
            cur["luot"].append(turn(t.group(1), t.group(2)))
    return items, [], intro


def parse_phan_van(paras):
    """50_hoi_thoai_khach_phan_van: 50 khách phân vân, 10 nhóm."""
    items, intro, cur = [], [], None
    for s in paras:
        m = re.match(r"^(\d{2})\. (.+)$", s)
        if m:
            cur = {"so": int(m.group(1)), "chu_de": m.group(2).strip(), "luot": [], "ket_cuc": "dong_y_buoc_tiep"}
            items.append(cur)
            continue
        if cur is None:
            intro.append(s)
            continue
        if s.startswith("NHÓM "):
            cur["nhom"] = "Khách phân vân: " + s.split("/", 1)[1].strip().capitalize()
        elif s.startswith("Bước tiếp theo:"):
            cur["ket_qua"] = s
        elif (t := TURN.match(s)):
            cur["luot"].append(turn(t.group(1), t.group(2)))
    return items, [], intro


def parse_nhan_rieng(paras):
    """Một hội thoại dài: nhãn người nói ('Sale ...' / 'Khách hàng') nằm trên dòng riêng.
    Quá dài để làm một ví dụ, nên cắt thành từng đoạn: mỗi câu khách nói + các câu sale đáp ngay sau."""
    turns, vai = [], None
    for s in paras:
        if s.startswith("Sale"):
            vai = "Sale"
        elif s == "Khách hàng":
            vai = "Khách"
        elif vai:
            turns.append(turn(vai, s))
    items, cur = [], None
    for t in turns:
        if t["vai"] == "khach" or cur is None:
            chu_de = t["text"] if t["vai"] == "khach" else "Mở đầu: hỏi mục đích mua"
            cur = {"so": len(items) + 1, "nhom": "Chào bán căn hộ cao cấp (khách mua ở kết hợp giữ tài sản)",
                   "chu_de": chu_de if len(chu_de) <= 90 else chu_de[:87] + "…", "luot": [], "ket_cuc": "dong_y_buoc_tiep"}
            items.append(cur)
        cur["luot"].append(t)
    return items, [], []


# ---------------------------------------------------------------- mẫu chào bán + quy tắc


def parse_mau_chao_ban(paras):
    mau, rules, values, intro = [], [], [], []
    goal = ""
    part, cur = "intro", None
    for s in paras:
        m = re.match(r"^Mẫu (\d+) [–-] (.+)$", s)
        if m:
            cur = {"so": int(m.group(1)), "ten": m.group(2).strip(), "dong": []}
            mau.append(cur)
            part = "mau"
            continue
        if s.startswith("Quy tắc huấn luyện"):
            part = "rules"
            continue
        if s.startswith("Chuyển đặc điểm thành giá trị"):
            part = "values"
            continue
        if s.startswith("Mục tiêu cuối cùng:"):
            goal = s.split(":", 1)[1].strip()
            continue
        if part == "mau":
            cur["dong"].append(s)
        elif part == "rules":
            rules.append(s)
        elif part == "values" and ":" in s:
            k, v = s.split(":", 1)
            values.append({"dac_diem": k.strip(), "gia_tri": v.strip()})
        elif part == "intro":
            intro.append(s)
    out = []
    for m in mau:
        text = "\n".join(m["dong"])
        out.append({
            "id": f"mau-{m['so']:02d}",
            "so": m["so"],
            "ten": m["ten"],
            "noi_dung": text,
            "o_can_dien": sorted(set(re.findall(r"\[([^\]]+)\]", text))),
        })
    return out, {"quy_tac_huan_luyen": rules, "dac_diem_thanh_gia_tri": values, "muc_tieu_cuoi_cung": goal, "gioi_thieu": intro}


# ---------------------------------------------------------------- gộp nhánh + định dạng


def common_prefix(lists):
    n = 0
    while all(len(l) > n for l in lists) and all(l[n] == lists[0][n] for l in lists):
        n += 1
    return n


def fmt_turns(turns):
    return "\n".join(("Khách: " if t["vai"] == "khach" else "Em: ") + t["text"] for t in turns)


def render(rec):
    """Dựng lại các trường chữ (van_ban, truy_van, dien_bien) từ cấu trúc lượt nói của một bản ghi.
    Gọi lại sau khi sửa / viết lại lời thoại (viet_lai_zalo.py)."""
    nl = "\n"
    if rec["loai"] == "the_xu_ly":
        rec["van_ban"] = nl.join([
            f"Khách nói: \"{rec['nhom']}\"",
            f"Cách xử lý: {rec['xu_ly']}",
            f"Bước tiếp: {rec['buoc_tiep']}",
            f"Nếu khách từ chối: {rec['neu_tu_choi']}",
        ])
        rec["truy_van"] = rec["nhom"]
        return rec
    title = " — ".join(x for x in [rec["nhom"], rec["chu_de"]] if x)
    if rec["loai"] == "hoi_thoai_nhanh":
        # mỗi nhánh thành một hội thoại liền mạch (mở đầu + diễn biến riêng): app lấy đúng nhánh khớp khách,
        # mỗi nhóm chỉ một nhánh, để ví dụ đưa cho AI là một cuộc nói chuyện tự nhiên
        rec["dien_bien"] = []
        for b in rec["nhanh"]:
            full = rec["mo_dau"] + b["luot"]
            nhan = KET_CUC_NHAN.get(b["ket_cuc"], b["ket_cuc"]).lower()
            rec["dien_bien"].append({
                "ket_cuc": b["ket_cuc"],
                "van_ban": f"Tình huống: {title} ({nhan}){nl}" + fmt_turns(full) + ((nl + b["ket_qua"]) if b["ket_qua"] else ""),
                "truy_van": title + nl + nl.join(dict.fromkeys(t["text"] for t in full if t["vai"] == "khach")),
            })
        body = [fmt_turns(rec["mo_dau"])]
        for b in rec["nhanh"]:
            nhan = KET_CUC_NHAN.get(b["ket_cuc"], b["ket_cuc"]).lower()
            body.append(f"— Nếu {nhan}:{nl}{fmt_turns(b['luot'])}")
        khach = [t["text"] for t in rec["mo_dau"] if t["vai"] == "khach"]
        khach += [t["text"] for b in rec["nhanh"] for t in b["luot"] if t["vai"] == "khach"]
    else:
        body = [fmt_turns(rec["luot"])] + ([rec["ket_qua"]] if rec.get("ket_qua") else [])
        khach = [t["text"] for t in rec["luot"] if t["vai"] == "khach"]
    rec["van_ban"] = f"Tình huống: {title}{nl}" + nl.join(body)
    rec["truy_van"] = title + nl + nl.join(dict.fromkeys(khach))
    return rec


def build_records(source, prefix, items, merge):
    """Che số, gộp các biến thể có cùng phần mở đầu (merge=True) thành một tình huống nhiều nhánh."""
    recs = []
    for it in items:
        so_che = []
        for t in it["luot"]:
            t["text"], f = mask(t["text"])
            so_che += f
        for key in ("chu_de", "ket_qua"):
            if it.get(key):
                it[key], f = mask(it[key])
                so_che += f
        it["so_che"] = so_che
    groups = defaultdict(list)
    for it in items:
        groups[(it.get("nhom", ""), it.get("chu_de", "")) if merge else id(it)].append(it)
    for gi, g in enumerate(groups.values(), 1):
        n = common_prefix([x["luot"] for x in g]) if len(g) > 1 else 0
        if len(g) > 1 and n >= 1:
            base = g[0]
            rec = {
                "id": f"{prefix}-{gi:02d}", "nguon": source, "loai": "hoi_thoai_nhanh",
                "nhom": base.get("nhom", ""), "chu_de": base.get("chu_de", ""), "so_goc": [x["so"] for x in g],
                "mo_dau": base["luot"][:n],
                "nhanh": [{"ket_cuc": x.get("ket_cuc", ""), "ket_qua": x.get("ket_qua", ""), "luot": x["luot"][n:]} for x in g],
                "so_da_che": sorted(set(sum((x["so_che"] for x in g), []))),
            }
            recs.append(render(rec))
        else:  # một biến thể, hoặc các biến thể không chung mở đầu: mỗi cái một bản ghi
            recs.extend(render(_single(source, prefix, x)) for x in g)
    return recs


def _single(source, prefix, it):
    return {
        "id": f"{prefix}-{it['so']:02d}", "nguon": source, "loai": "hoi_thoai", "nhom": it.get("nhom", ""),
        "chu_de": it.get("chu_de", ""), "so_goc": [it["so"]], "luot": it["luot"], "ket_cuc": it.get("ket_cuc", ""),
        "ket_qua": it.get("ket_qua", ""), "so_da_che": sorted(set(it["so_che"])),
    }


def card_records(source, cards):
    recs = []
    for i, c in enumerate(cards, 1):
        xu_ly, f1 = mask(c.get("xu_ly", ""))
        buoc, f2 = mask(c.get("buoc_tiep", ""))
        tu_choi, f3 = mask(c.get("neu_tu_choi", ""))
        recs.append(render({
            "id": f"the-{i:02d}", "nguon": source, "loai": "the_xu_ly", "nhom": c["nhom"], "chu_de": "",
            "xu_ly": xu_ly, "buoc_tiep": buoc, "neu_tu_choi": tu_choi, "so_da_che": sorted(set(f1 + f2 + f3)),
        }))
    return recs


# ---------------------------------------------------------------- chạy

SOURCES = [
    # (tên file, tiền tố id, bộ đọc, gộp nhánh)
    ("100_hoi_thoai_sale.docx", "s100", parse_sale100, True),
    ("50_hoi_thoai_chuyen_sau.docx", "csau", parse_chuyen_sau, True),
    ("50_hoi_thoai_hoc_bua.docx", "hbua", parse_hoc_bua, False),
    ("50_hoi_thoai_khach_phan_van.docx", "pvan", parse_phan_van, False),
    ("New Microsoft Word Document.docx", "dai", parse_nhan_rieng, False),
]


def main():
    src = Path(sys.argv[1]) if len(sys.argv) > 1 else Path("G:/ollama-models/trainingAI")
    out = Path(sys.argv[2]) if len(sys.argv) > 2 else HERE / "du-lieu"
    out.mkdir(parents=True, exist_ok=True)
    report, warn = [], []
    records, intros = [], {}
    for fname, prefix, parser, merge in SOURCES:
        f = src / fname
        if not f.exists():
            warn.append(f"Thiếu file {fname}")
            continue
        items, cards, intro = parser(doc_paragraphs(f))
        intros[fname] = intro
        recs = build_records(fname, prefix, items, merge) + card_records(fname, cards)
        for it in items:
            if not any(t["vai"] == "em" for t in it["luot"]):
                warn.append(f"{fname} #{it['so']}: không có lượt nào của sale")
            if not it["luot"]:
                warn.append(f"{fname} #{it['so']}: không đọc được lượt nào")
        records += recs
        kinds = Counter(r["loai"] for r in recs)
        report.append(f"{fname}: {len(items)} hội thoại gốc + {len(cards)} thẻ -> {len(recs)} bản ghi {dict(kinds)}")
    # mẫu chào bán + quy tắc
    mau, rules = [], {}
    f = src / "10_mau_chao_ban_AI.docx"
    if f.exists():
        mau, rules = parse_mau_chao_ban(doc_paragraphs(f))
        report.append(f"10_mau_chao_ban_AI.docx: {len(mau)} mẫu, {len(rules['quy_tac_huan_luyen'])} quy tắc, "
                      f"{len(rules['dac_diem_thanh_gia_tri'])} cặp đặc điểm -> giá trị")
    else:
        warn.append("Thiếu file 10_mau_chao_ban_AI.docx")
    rules["gioi_thieu_tai_lieu"] = intros

    ids = Counter(r["id"] for r in records)
    warn += [f"Trùng id {k}" for k, v in ids.items() if v > 1]
    slash = sum(r["van_ban"].count("anh/chị") for r in records)
    if slash:
        warn.append(f"Còn {slash} chỗ viết \"anh/chị\" (app cấm kiểu gạch chéo) — sẽ sửa ở bước viết lại kiểu Zalo")

    with open(out / "kich_ban.jsonl", "w", encoding="utf8") as fh:
        for r in records:
            fh.write(json.dumps(r, ensure_ascii=False) + "\n")
    with open(out / "mau_chao_ban.jsonl", "w", encoding="utf8") as fh:
        for m in mau:
            fh.write(json.dumps(m, ensure_ascii=False) + "\n")
    (out / "quy_tac.json").write_text(json.dumps(rules, ensure_ascii=False, indent=1), encoding="utf8")

    lens = sorted(len(r["van_ban"]) for r in records)
    report.append(f"\nTổng: {len(records)} bản ghi kịch bản; độ dài van_ban (ký tự): ngắn nhất {lens[0]}, "
                  f"trung vị {lens[len(lens) // 2]}, dài nhất {lens[-1]}")
    report.append(f"Theo loại: {dict(Counter(r['loai'] for r in records))}")
    report.append(f"\nĐã che {sum(masked_counter.values())} chỗ số liệu ({len(masked_counter)} giá trị khác nhau):")
    report += [f"  {v:3d} × {k}" for k, v in masked_counter.most_common()]
    report.append("\nCảnh báo:" if warn else "\nKhông có cảnh báo.")
    report += [f"  - {w}" for w in warn]
    text = "\n".join(report)
    (out / "bao_cao.txt").write_text(text, encoding="utf8")
    print(text)
    print(f"\n=> {out}")


if __name__ == "__main__":
    main()

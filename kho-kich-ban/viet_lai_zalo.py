"""Viết lại lời sale trong kho kịch bản cho ngắn, tự nhiên như tin nhắn Zalo (dùng Ollama trên máy).

Chạy (sau tach_kich_ban.py):
  python viet_lai_zalo.py --limit 5        viết lại 5 tình huống chưa làm (chạy dần được, kết quả lưu trong cache)
  python viet_lai_zalo.py --chi s100-01,hbua-03
  python viet_lai_zalo.py                  làm hết các tình huống còn lại
  python viet_lai_zalo.py --ghi            không gọi AI: chỉ ghi lại file kết quả từ cache + file duyệt

Lưu ý: Ollama làm từng yêu cầu một. Khi chạy, bot Zalo trả lời khách sẽ phải chờ lâu hơn —
nên chạy lúc vắng khách (tối / đêm). Mặc định dùng đúng model của Minhland Chat (đọc từ ai.json) để
Ollama không phải gỡ model đang dùng ra rồi nạp lại.

Ra (thư mục du-lieu/):
  viet_lai_cache.jsonl   kết quả AI từng tình huống (không bị ghi đè khi chạy lại)
  kich_ban_zalo.jsonl    kho kịch bản đã thay lời sale bằng bản viết lại (mỗi lượt giữ "text_goc")
  duyet_kich_ban.csv     mở bằng Excel để duyệt: cột "duyet" = OK (hoặc để trống) / SUA / GOC;
                         SUA thì ghi câu mới vào cột "cau_sua". Chạy lại với --ghi để áp dụng.
"""
import argparse
import csv
import json
import os
import re
import sys
import time
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tach_kich_ban import render  # noqa: E402

DATA = HERE / "du-lieu"
CACHE = DATA / "viet_lai_cache.jsonl"
CSV_PATH = DATA / "duyet_kich_ban.csv"
MAX_CHARS = 230

# giống DEAL_CLAIMS trong bot.rs: lời sale không được nhận là đã / sẽ tự làm việc giao dịch
DEAL_CLAIMS = [
    "ghi nhận lock", "đã lock", "lock cho anh", "lock cho chị", "giữ căn cho", "giữ chỗ cho", "đã giữ căn",
    "chuẩn bị hợp đồng", "soạn hợp đồng", "gửi hợp đồng", "làm hợp đồng", "chuẩn bị chuyển khoản",
    "em chuyển khoản", "đã nhận cọc", "nhận được cọc", "đã nhận tiền", "nhận được tiền", "gửi mã qr", "mã qr mới",
]

SYSTEM = """Bạn biên tập lời thoại mẫu dùng để dạy trợ lý AI của một sale bất động sản nhắn tin Zalo với khách.
Viết lại TỪNG câu có nhãn [E…] (lời của "Em" — người sale) cho giống tin nhắn Zalo thật:
- Giữ đúng ý và chiến thuật của câu gốc: câu hỏi tìm hiểu nhu cầu, cách xử lý phản đối, giới hạn trung thực
  ("không cam kết", "chưa xác minh", "cần kiểm tra"), bước tiếp theo, tôn trọng khi khách từ chối.
- NGẮN HẲN câu gốc: 1–2 câu, thường 60–160 ký tự (câu gốc dài trên 120 ký tự thì bản mới phải ngắn hơn ít nhất một phần ba).
  Bỏ ý phụ, giải thích dài, từ nối kiểu văn viết ("tuy nhiên", "đồng thời", "nhằm"); giữ ý chính.
- Giữ mốc thời gian / việc cụ thể của câu gốc ("tối nay", "thứ Sáu", "bảng so sánh", "video call").
- Khẩu ngữ như người thật nhắn Zalo, lễ phép ("dạ", "ạ", "nha", "nhé" vừa phải). Không văn mẫu, không gạch đầu dòng,
  không biểu tượng cảm xúc. Người nhà khách gọi tự nhiên: "anh nhà", "chị nhà", "bà xã", "hai anh chị".
- Gọi khách là "{xung}", tự xưng "em". TUYỆT ĐỐI không viết "anh/chị" (kiểu gạch chéo).
- Không đổi nghĩa: không biến lời tôn trọng thành lời ép, không thêm điều câu gốc không nói.

Ví dụ (gốc -> viết lại):
- "Dạ, mức đó rất đáng xem xét anh ạ. Tuy nhiên, mình cần kiểm tra xem phần chênh lệch đến từ đâu: tầng thấp hơn, hướng nhìn
  khác, nội thất, tình trạng pháp lý hay đơn giản là chủ nhà đang cần bán nhanh."
  -> "Dạ mức đó đáng xem anh ạ. Để em check xem chênh do tầng, view, nội thất hay chủ cần bán gấp nha."
- "Em sẽ không cố thuyết phục riêng chị rồi để hai anh chị bất đồng. Mình cần thử đường giờ tan tầm, tính chi phí đi lại
  và xem phương án gần hơn để so công bằng."
  -> "Em không muốn chị phải thuyết phục anh nhà một mình đâu. Mình thử chạy giờ tan tầm rồi so thêm căn gần hơn cho công bằng nha chị."
- "Dạ em dừng phương án này. Nếu anh muốn, em lọc lại đúng mức ngân sách." -> giữ gần như nguyên (đã đủ ngắn).
- Các ô [SỐ TIỀN], [DIỆN TÍCH], [TỶ LỆ], [NĂM], [ĐƠN GIÁ], [CÔNG TY] giữ nguyên nếu cần dùng.
  KHÔNG thêm con số, tên dự án, tiện ích, ưu đãi hay lời hứa nào không có trong câu gốc.
- Không viết rằng em đã / sẽ tự lock, giữ căn, nhận cọc, soạn hay gửi hợp đồng, chuyển tiền.
- Câu viết lại phải nối tự nhiên với câu khách ngay trước nó; các câu liên tiếp không mở đầu giống nhau.
Chỉ trả về một đối tượng JSON có đủ các khóa E1, E2, … như trong đề, mỗi khóa là câu đã viết lại."""


# ---------------------------------------------------------------- các "ô" lời sale trong một bản ghi


def slots(rec):
    """Danh sách (nhãn, đường dẫn, câu khách ngay trước) cho mọi lời sale trong bản ghi."""
    out = []

    def walk(turns, path):
        prev = ""
        for i, t in enumerate(turns):
            if t["vai"] == "khach":
                prev = t["text"]
            else:
                out.append((path + [i], prev))

    if rec["loai"] == "the_xu_ly":
        for k in ("xu_ly", "buoc_tiep", "neu_tu_choi"):
            out.append(([k], rec["nhom"]))
    elif rec["loai"] == "hoi_thoai_nhanh":
        walk(rec["mo_dau"], ["mo_dau"])
        for bi, b in enumerate(rec["nhanh"]):
            walk(b["luot"], ["nhanh", bi, "luot"])
    else:
        walk(rec["luot"], ["luot"])
    return [(f"E{i + 1}", p, prev) for i, (p, prev) in enumerate(out)]


def get_text(rec, path):
    x = rec
    for k in path:
        x = x[k]
    return x["text"] if isinstance(x, dict) else x


def set_text(rec, path, text):
    x = rec
    for k in path[:-1]:
        x = x[k]
    last = path[-1]
    if isinstance(x[last], dict):
        x[last].setdefault("text_goc", x[last]["text"])
        x[last]["text"] = text
    else:
        rec.setdefault("goc", {})[last] = rec.get("goc", {}).get(last, x[last])
        x[last] = text


def all_turns(rec):
    if rec["loai"] == "hoi_thoai_nhanh":
        return rec["mo_dau"] + [t for b in rec["nhanh"] for t in b["luot"]]
    return rec.get("luot", [])


def customer_pronoun(rec):
    """Khách tự xưng anh hay chị (để AI gọi đúng, bỏ kiểu "anh/chị")."""
    for t in all_turns(rec):
        if t["vai"] == "khach":
            w = t["text"].strip().lower()
            if re.match(r"^(chị|c)\b", w) or re.search(r"\b(vợ chồng chị|chồng chị|chị đang|chị muốn|chị thích|chị sợ)\b", w):
                return "chị"
            if re.match(r"^(anh|a)\b", w) or re.search(r"\b(anh đang|anh muốn|anh thích|anh sợ|vợ anh)\b", w):
                return "anh"
    return "anh"


def prompt_text(rec, labels):
    """Đề đưa cho AI: hội thoại có đánh nhãn [E…] trước mỗi lời sale."""
    lab = {tuple(p): l for l, p, _ in labels}
    title = " — ".join(x for x in [rec["nhom"], rec.get("chu_de", "")] if x)
    lines = [f"Tình huống: {title}"]

    def dump(turns, path):
        for i, t in enumerate(turns):
            if t["vai"] == "khach":
                lines.append(f"Khách: {t['text']}")
            else:
                lines.append(f"[{lab[tuple(path + [i])]}] Em: {t['text']}")

    if rec["loai"] == "the_xu_ly":
        lines.append(f"Khách: {rec['nhom']}")
        for k, name in (("xu_ly", "cách xử lý"), ("buoc_tiep", "câu mời bước tiếp theo"), ("neu_tu_choi", "nếu khách từ chối")):
            lines.append(f"[{lab[(k,)]}] Em ({name}): {rec[k]}")
    elif rec["loai"] == "hoi_thoai_nhanh":
        lines.append("Mở đầu chung:")
        dump(rec["mo_dau"], ["mo_dau"])
        for bi, b in enumerate(rec["nhanh"]):
            lines.append(f"\nNhánh {bi + 1} (nối tiếp phần mở đầu — {b['ket_cuc']}):")
            dump(b["luot"], ["nhanh", bi, "luot"])
    else:
        dump(rec["luot"], ["luot"])
    return "\n".join(lines)


# ---------------------------------------------------------------- gọi Ollama + kiểm tra


def load_conn(args):
    url, model = "http://127.0.0.1:11434", "gpt-oss:120b-fast"
    cfg = Path(os.environ.get("LOCALAPPDATA", "")) / "MinhlandChat" / "ai.json"
    try:
        c = json.loads(cfg.read_text(encoding="utf8"))["connection"]
        url, model = c.get("ollama_url") or url, c.get("model") or model
    except Exception:
        pass
    return args.url or url, args.model or model


def ask(url, model, system, user, keys, timeout):
    schema = {"type": "object", "properties": {k: {"type": "string"} for k in keys}, "required": keys}
    body = {
        "model": model, "stream": False, "format": schema,
        "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}],
        "options": {"temperature": 0.4, "num_predict": 4000},
    }
    if "gpt-oss" in model:
        body["think"] = "low"
    req = urllib.request.Request(url.rstrip("/") + "/api/chat", data=json.dumps(body).encode("utf8"),
                                 headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=timeout) as r:
        v = json.loads(r.read().decode("utf8"))
    content = v.get("message", {}).get("content", "")
    a, b = content.find("{"), content.rfind("}")
    return json.loads(content[a:b + 1]) if a >= 0 and b > a else {}


def problems(new, old, context):
    """Lỗi của một câu viết lại (rỗng = đạt)."""
    p = []
    if not new.strip():
        return ["rỗng"]
    if len(new) > MAX_CHARS:
        p.append(f"dài {len(new)} ký tự")
    elif len(old) > 140 and len(new) > 0.8 * len(old):
        p.append(f"chưa ngắn đi ({len(old)} -> {len(new)} ký tự)")
    if "anh/chị" in new.lower():
        p.append("còn \"anh/chị\"")
    digits = set(re.findall(r"\d+(?:[.,]\d+)?", new)) - set(re.findall(r"\d+(?:[.,]\d+)?", old + " " + context))
    if digits:
        p.append(f"số mới: {', '.join(sorted(digits))}")
    tags = set(re.findall(r"\[[A-ZĐÀ-Ỹ ]+\]", new)) - set(re.findall(r"\[[A-ZĐÀ-Ỹ ]+\]", old))
    if tags:
        p.append(f"thêm ô {', '.join(sorted(tags))}")
    low = new.lower()
    hit = [c for c in DEAL_CLAIMS if c in low and c not in old.lower()]
    if hit:
        p.append(f"nhận làm giao dịch: {hit[0]}")
    return p


def rewrite(rec, url, model, timeout):
    labels = slots(rec)
    keys = [l for l, _, _ in labels]
    xung = customer_pronoun(rec)
    system = SYSTEM.replace("{xung}", xung)
    user = prompt_text(rec, labels)
    feedback, best = "", {}
    for attempt in range(2):
        out = ask(url, model, system, user + feedback, keys, timeout)
        result = {}
        bad = []
        for l, p, prev in labels:
            old = get_text(rec, p)
            new = re.sub(r"\s+", " ", str(out.get(l, ""))).strip()
            new = re.sub(r"(?i)\banh/chị\b", xung, new)
            pr = problems(new, old, prev)
            result[l] = {"moi": new, "loi": pr}
            if pr:
                bad.append(f"{l}: {'; '.join(pr)}")
        best = result
        if not bad:
            break
        feedback = "\n\nLẦN TRƯỚC CÓ LỖI, viết lại cho đúng:\n" + "\n".join(bad)
    return {"id": rec["id"], "xung": xung, "model": model, "luc": time.strftime("%Y-%m-%d %H:%M"), "em": best}


# ---------------------------------------------------------------- ghi kết quả


def read_cache():
    done = {}
    if CACHE.exists():
        for line in CACHE.read_text(encoding="utf8").splitlines():
            if line.strip():
                r = json.loads(line)
                done[r["id"]] = r
    return done


def read_review():
    rv = {}
    if CSV_PATH.exists():
        with open(CSV_PATH, encoding="utf-8-sig", newline="") as f:
            for row in csv.DictReader(f):
                rv[(row["id"], row["vi_tri"])] = (row.get("duyet", "").strip().upper(), row.get("cau_sua", "").strip())
    return rv


def write_outputs(records, cache):
    review = read_review()
    rows, out = [], []
    for rec in records:
        c = cache.get(rec["id"])
        rec = json.loads(json.dumps(rec))  # bản sao
        xung = c["xung"] if c else customer_pronoun(rec)
        # "anh/chị" (app cấm kiểu gạch chéo) -> cách khách tự xưng; câu sale chưa viết lại cũng được sửa
        for t in all_turns(rec):
            t["text"] = re.sub(r"(?i)\banh/chị\b", xung, t["text"])
        if c:
            for l, p, prev in slots(rec):
                old = get_text(rec, p)
                e = c["em"].get(l, {})
                moi, loi = e.get("moi", ""), e.get("loi", [])
                duyet, sua = review.get((rec["id"], l), ("", ""))
                if duyet == "GOC" or (not moi) or (loi and duyet not in ("OK", "SUA")):
                    use = old  # lỗi chưa được người duyệt chấp nhận -> giữ câu gốc
                elif duyet == "SUA" and sua:
                    use = sua
                else:
                    use = moi
                set_text(rec, p, use)
                rows.append({"id": rec["id"], "vi_tri": l, "nhom": rec["nhom"], "chu_de": rec.get("chu_de", ""),
                             "khach_truoc": prev, "cau_goc": old, "cau_moi": moi, "canh_bao": "; ".join(loi),
                             "duyet": duyet, "cau_sua": sua})
            rec["da_viet_lai"] = True
        out.append(render(rec))
    with open(DATA / "kich_ban_zalo.jsonl", "w", encoding="utf8") as f:
        for r in out:
            f.write(json.dumps(r, ensure_ascii=False) + "\n")
    cols = ["id", "vi_tri", "nhom", "chu_de", "khach_truoc", "cau_goc", "cau_moi", "canh_bao", "duyet", "cau_sua"]
    with open(CSV_PATH, "w", encoding="utf-8-sig", newline="") as f:
        w = csv.DictWriter(f, fieldnames=cols)
        w.writeheader()
        w.writerows(rows)
    return out, rows


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--limit", type=int, default=0, help="số tình huống tối đa lần này (0 = hết)")
    ap.add_argument("--chi", default="", help="chỉ các id này (cách nhau dấu phẩy), làm lại kể cả đã có")
    ap.add_argument("--ghi", action="store_true", help="không gọi AI, chỉ ghi lại kết quả từ cache")
    ap.add_argument("--model", default="", help="model Ollama (mặc định: model của Minhland Chat)")
    ap.add_argument("--url", default="", help="địa chỉ Ollama")
    ap.add_argument("--timeout", type=int, default=900)
    args = ap.parse_args()

    records = [json.loads(l) for l in (DATA / "kich_ban.jsonl").read_text(encoding="utf8").splitlines() if l.strip()]
    cache = read_cache()
    if not args.ghi:
        url, model = load_conn(args)
        only = [x.strip() for x in args.chi.split(",") if x.strip()]
        if only:
            todo = [r for r in records if r["id"] in only]
        else:
            todo = [r for r in records if r["id"] not in cache]
        if args.limit:
            todo = todo[: args.limit]
        print(f"Model {model} @ {url} — {len(todo)} tình huống cần viết lại ({len(cache)} đã có trong cache)")
        for i, rec in enumerate(todo, 1):
            t0 = time.time()
            try:
                r = rewrite(rec, url, model, args.timeout)
            except Exception as e:  # mất kết nối / quá giờ: bỏ qua, lần sau làm tiếp
                print(f"[{i}/{len(todo)}] {rec['id']}: LỖI {e}")
                continue
            cache[rec["id"]] = r
            with open(CACHE, "a", encoding="utf8") as f:
                f.write(json.dumps(r, ensure_ascii=False) + "\n")
            n_bad = sum(1 for e in r["em"].values() if e["loi"])
            print(f"[{i}/{len(todo)}] {rec['id']}: {len(r['em'])} câu, {n_bad} câu còn lỗi — {time.time() - t0:.0f} giây")
    out, rows = write_outputs(records, cache)
    n_done = sum(1 for r in out if r.get("da_viet_lai"))
    n_warn = sum(1 for r in rows if r["canh_bao"])
    print(f"\nĐã viết lại {n_done}/{len(out)} tình huống; {len(rows)} câu trong file duyệt, {n_warn} câu có cảnh báo (đang giữ câu gốc).")
    print(f"=> {DATA / 'kich_ban_zalo.jsonl'}\n=> {CSV_PATH}")


if __name__ == "__main__":
    main()

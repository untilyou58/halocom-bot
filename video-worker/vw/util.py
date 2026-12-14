"""Small shared helpers: errors, JSON files, Vietnamese text normalisation."""
import json
import os
import re
import unicodedata


class JobError(Exception):
    """A failure shown to the shop owner. `user` is short Vietnamese, `detail` is technical."""

    def __init__(self, user, detail=""):
        super().__init__(detail or user)
        self.user = user
        self.detail = detail or user


class Cancelled(Exception):
    pass


MSG_OVERLOADED = "AI dựng đang quá tải, vui lòng thử lại sau ít phút."
MSG_AI_BROKEN = "AI dựng đang gặp sự cố, vui lòng thử lại sau."
MSG_NO_CLIPS = "Chưa có đoạn video nào cho các cảnh."
MSG_INTERRUPTED = "Máy dựng bị gián đoạn, vui lòng thử lại."
MSG_INTERNAL = "Máy dựng gặp lỗi khi xử lý video, vui lòng thử lại hoặc báo cho chúng tôi."
MSG_TOO_LONG = "Tổng thời lượng các đoạn quay vượt quá 30 phút. Vui lòng bớt bớt đoạn quay rồi thử lại."


def msg_bad_file(name):
    return f"Không đọc được file {name}: có thể file bị lỗi hoặc định dạng không hỗ trợ."


def load_json(path, default=None):
    try:
        with open(path, encoding="utf-8") as f:
            return json.load(f)
    except (OSError, ValueError):
        return default


def dump_json(obj, path):
    tmp = path + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(obj, f, ensure_ascii=False, indent=1)
    os.replace(tmp, path)


def norm_text(s):
    """Lower-case, NFC, numbers spelled out, punctuation removed: for matching ASR to script."""
    from num2words import num2words
    s = unicodedata.normalize("NFC", (s or "").lower())
    s = re.sub(r"(\d+)\s*%", r"\1 phần trăm", s)
    s = re.sub(r"(?<=\d)[.,](?=\d{3}\b)", "", s)
    s = re.sub(r"(\d+)\s*k\b", r"\1 nghìn", s)
    s = re.sub(r"(\d+)\s*đ\b", r"\1 đồng", s)
    s = re.sub(r"\d+", lambda m: num2words(int(m.group()), lang="vi") if len(m.group()) < 13 else m.group(), s)
    s = s.replace("ngàn", "nghìn")
    s = re.sub(r"[^\w\s]", " ", s)
    return " ".join(s.split())


def clip_text(s, limit):
    """Shorten to `limit` characters at a word boundary."""
    s = " ".join(str(s or "").split())
    if len(s) <= limit:
        return s
    cut = s[:limit + 1]
    sp = cut.rfind(" ")
    out = cut[:sp] if sp > limit // 2 else s[:limit]
    return out.rstrip(" ,.;:-")


def fnum(x, default=None):
    try:
        v = float(x)
    except (TypeError, ValueError):
        return default
    if v != v or v in (float("inf"), float("-inf")):
        return default
    return v

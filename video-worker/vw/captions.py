"""ASS subtitles: karaoke captions aligned to ASR word times, hook text and CTA end card."""
import difflib

from . import config
from .util import norm_text


def align_tokens(tokens, asr_words):
    """Give each caption token a (start, end) from the ASR words (difflib alignment, interpolation
    for words the ASR got wrong). Returns [(token, start, end)]."""
    if not asr_words or not tokens:
        return []
    a = [norm_text(w[0]) for w in asr_words]
    b = [norm_text(t) for t in tokens]
    sm = difflib.SequenceMatcher(a=a, b=b, autojunk=False)
    out = [None] * len(tokens)
    for tag, i1, i2, j1, j2 in sm.get_opcodes():
        if tag == "equal":
            for k in range(i2 - i1):
                out[j1 + k] = (tokens[j1 + k], asr_words[i1 + k][1], asr_words[i1 + k][2])
        elif tag in ("replace", "insert"):
            if i2 > i1:
                s, e = asr_words[i1][1], asr_words[i2 - 1][2]
            else:
                s = asr_words[i1 - 1][2] if i1 > 0 else asr_words[0][1]
                e = asr_words[i1][1] if i1 < len(asr_words) else s + 0.25 * (j2 - j1)
            n = j2 - j1
            e = max(e, s + 0.12 * n)
            for k in range(n):
                out[j1 + k] = (tokens[j1 + k], s + k * (e - s) / n, s + (k + 1) * (e - s) / n)
    return [o for o in out if o]


def spread_tokens(tokens, a, b):
    """No usable speech timing: spread the caption evenly over [a, b]."""
    if not tokens or b <= a:
        return []
    a2, b2 = a + 0.1, max(a + 0.2, b - 0.15)
    step = (b2 - a2) / len(tokens)
    return [(t, a2 + i * step, a2 + (i + 1) * step) for i, t in enumerate(tokens)]


def ass_time(t):
    cs = int(round(max(0.0, t) * 100))
    return f"{cs // 360000}:{(cs // 6000) % 60:02d}:{(cs // 100) % 60:02d}.{cs % 100:02d}"


def ass_escape(s):
    return " ".join(str(s).replace("\\", "").replace("{", "(").replace("}", ")").split())


def caption_words(segs, clip_words):
    """Output-timeline words [(text, start, end)] for all segments."""
    words = []
    for s in segs:
        cap = " ".join(c["text"] for c in (s.get("caption_lines") or []) if c.get("text"))
        if not cap:
            continue
        toks = cap.split()
        dur = s["out"] - s["in"]
        inside = []
        if s.get("keep_audio", True):
            inside = [w for w in clip_words.get(s["clip_id"], []) if w[1] >= s["in"] - 0.08 and w[2] <= s["out"] + 0.08]
        aligned = align_tokens(toks, inside) if inside else spread_tokens(toks, s["in"], s["out"])
        for w, a, b in aligned:
            oa = s["out_start"] + (max(a, s["in"]) - s["in"])
            ob = s["out_start"] + (min(b, s["out"]) - s["in"])
            if ob > oa and oa < s["out_start"] + dur:
                words.append((w, oa, ob))
    return words


def chunk_words(words, max_chars=22, max_words=5, max_gap=0.6):
    chunks, cur = [], []
    for w in words:
        if cur and (len(" ".join(x[0] for x in cur + [w])) > max_chars or w[1] - cur[-1][2] > max_gap
                    or len(cur) >= max_words):
            chunks.append(cur)
            cur = []
        cur.append(w)
        if w[0][-1:] in ".?!,;:":
            chunks.append(cur)
            cur = []
    if cur:
        chunks.append(cur)
    return chunks


def build_ass(edl, segs, total, clip_words, captions=True):
    """Returns the ASS file text. Safe zones for 1080x1920 (TikTok/Reels/Shorts): text stays out of
    the top ~250 px, bottom ~480 px and right ~160 px; captions sit with their bottom at y=1340."""
    lines = []
    if captions:
        words = caption_words(segs, clip_words)
        bounds = [s["out_start"] + s["out"] - s["in"] for s in segs] or [total]

        def seg_end_at(t):
            return next((x for x in bounds if x > t + 1e-6), total)

        chunks = chunk_words(words)
        for i, ch in enumerate(chunks):
            start = ch[0][1]
            end = min(ch[-1][2] + 0.25, seg_end_at(ch[-1][1]), total)
            if i + 1 < len(chunks):
                end = min(end, chunks[i + 1][0][1])
            if end - start < 0.05:
                continue
            parts = []
            for k, (w, a, b) in enumerate(ch):
                nxt = ch[k + 1][1] if k + 1 < len(ch) else b
                parts.append(f"{{\\k{max(1, int(round((nxt - a) * 100)))}}}{ass_escape(w)} ")
            lines.append(f"Dialogue: 1,{ass_time(start)},{ass_time(end)},Cap,,0,0,0,,{''.join(parts).strip()}")
    hook = ass_escape(edl.get("hook_text") or "")[:config.HOOK_MAX + 12]
    cta = ass_escape(edl.get("cta_text") or "")[:config.CTA_MAX + 20]
    if hook:
        lines.append(f"Dialogue: 2,{ass_time(0.05)},{ass_time(min(3.0, total))},Hook,,0,0,0,,{{\\fad(120,200)}}{hook}")
    if cta:
        lines.append(f"Dialogue: 2,{ass_time(total)},{ass_time(total + config.END_CARD_S)},CTA,,0,0,0,,"
                     f"{{\\fad(200,0)}}{cta}")
    font = config.CAPTION_FONT
    head = f"""[Script Info]
ScriptType: v4.00+
PlayResX: 1080
PlayResY: 1920
WrapStyle: 0
ScaledBorderAndShadow: yes

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Cap,{font},78,&H0000E6FF,&H00FFFFFF,&H00000000,&H64000000,0,0,0,0,100,100,0,0,1,6,3,2,110,170,580,1
Style: Hook,{font},92,&H00FFFFFF,&H00FFFFFF,&H004B1EDC,&H004B1EDC,0,0,0,0,100,100,0,0,3,18,0,8,110,170,300,1
Style: CTA,{font},76,&H00FFFFFF,&H00FFFFFF,&H50101010,&H50101010,0,0,0,0,100,100,0,0,3,22,0,5,110,170,0,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
"""
    return head + "\n".join(lines) + "\n"


def caption_summary(segs, clip_words):
    """Per-segment caption text for the QA prompt."""
    return [" ".join(c["text"] for c in s.get("caption_lines") or []) for s in segs]

"""EDL: schema for the model, alias mapping, validation, deterministic fallback, timeline.

Stored EDL (video_renders.edl):
{"segments": [{"scene": int|null, "clip_id": uuid, "in": s, "out": s, "keep_audio": bool,
               "zooms": [{"at", "dur", "scale"}], "cutaways": [{"clip_id", "src_in", "at", "dur"}],
               "caption_lines": [{"text"}], "reason": str?}],
 "hook_text", "cta_text", "music_volume", "music", "captions", "cover": {"clip_id", "second"}, "notes", "source"}
Times `in`/`out`/`zooms.at`/`cutaways.at` are seconds inside the segment's own clip; `src_in` is
seconds inside the cutaway clip.

ctx (built by the pipeline):
{"clips": {id: {"alias", "duration", "scene", "has_audio", "words": [[w, s, e, p]], "look": {...}|None,
                "order": int, "filename"}},
 "scenes": [script scenes], "script": {...}, "title": str, "music_ids": [uuid of ready music clips]}
"""
import difflib
import re

from . import config
from .util import clip_text, fnum, norm_text

FPS = config.FPS
MAX_ZOOMS = 3


# ---------------------------------------------------------------------------
# Schema for structured output (aliases c1, c2... instead of uuids)
# ---------------------------------------------------------------------------
def _obj(props, **extra):
    return {"type": "object", "additionalProperties": False, "required": list(props), "properties": props, **extra}


def edl_schema(aliases):
    clip = {"type": "string", "enum": list(aliases)} if aliases else {"type": "string"}
    num = {"type": "number"}
    seg = _obj({
        "scene": {"type": "integer", "description": "chỉ số cảnh trong kịch bản (0 là cảnh đầu), -1 nếu không thuộc cảnh nào"},
        "clip": clip, "in": num, "out": num, "keep_audio": {"type": "boolean"},
        "zooms": {"type": "array", "items": _obj({"at": num, "dur": num, "scale": num})},
        "cutaways": {"type": "array", "items": _obj({"clip": clip, "src_in": num, "at": num, "dur": num})},
        "caption_lines": {"type": "array", "items": _obj({"text": {"type": "string"}})},
        "reason": {"type": "string"},
    })
    return _obj({
        "segments": {"type": "array", "items": seg},
        "hook_text": {"type": "string"}, "cta_text": {"type": "string"}, "music_volume": num,
        "cover": _obj({"clip": clip, "second": num}),
        "notes": {"type": "string"},
    })


LOOK_SCHEMA = _obj({"clips": {"type": "array", "items": _obj({
    "clip": {"type": "string"}, "sharpness": {"type": "integer"}, "stability": {"type": "integer"},
    "lighting": {"type": "integer"}, "framing": {"type": "integer"}, "description": {"type": "string"},
    "best_cover_second": {"type": "number"}, "usable_start": {"type": "number"}, "usable_end": {"type": "number"},
})}})

QA_SCHEMA = _obj({
    "pass": {"type": "boolean"},
    "items": {"type": "array", "items": _obj({"text": {"type": "string"}, "pass": {"type": "boolean"}})},
    "fixes": {"type": "array", "items": _obj({"segment": {"type": "integer"}, "action": {"type": "string"}})},
    "notes": {"type": "string"},
})


# ---------------------------------------------------------------------------
# Alias mapping
# ---------------------------------------------------------------------------
def alias_maps(ctx):
    a2i = {c["alias"]: cid for cid, c in ctx["clips"].items()}
    return a2i, {v: k for k, v in a2i.items()}


def from_model(m, ctx):
    """Model JSON (aliases, scene -1) -> stored EDL shape (uuids, scene null). Unknown aliases stay as-is
    so validation reports them."""
    a2i, _ = alias_maps(ctx)
    segs = []
    for s in m.get("segments") or []:
        sc = s.get("scene")
        segs.append({
            "scene": sc if isinstance(sc, int) and sc >= 0 else None,
            "clip_id": a2i.get(s.get("clip"), s.get("clip")), "in": s.get("in"), "out": s.get("out"),
            "keep_audio": s.get("keep_audio", True),
            "zooms": s.get("zooms") or [],
            "cutaways": [{"clip_id": a2i.get(c.get("clip"), c.get("clip")), "src_in": c.get("src_in"),
                          "at": c.get("at"), "dur": c.get("dur")} for c in s.get("cutaways") or []],
            "caption_lines": s.get("caption_lines") or [], "reason": s.get("reason", ""),
        })
    cov = m.get("cover") or {}
    return {"segments": segs, "hook_text": m.get("hook_text", ""), "cta_text": m.get("cta_text", ""),
            "music_volume": m.get("music_volume", 0.25),
            "cover": {"clip_id": a2i.get(cov.get("clip"), cov.get("clip")), "second": cov.get("second")},
            "notes": m.get("notes", "")}


def to_model(edl, ctx):
    """Stored EDL -> the alias form the model reads (segments on deleted clips are dropped)."""
    _, i2a = alias_maps(ctx)
    segs = []
    for s in edl.get("segments") or []:
        if s.get("clip_id") not in i2a:
            continue
        segs.append({
            "scene": s["scene"] if isinstance(s.get("scene"), int) else -1, "clip": i2a[s["clip_id"]],
            "in": s.get("in"), "out": s.get("out"), "keep_audio": bool(s.get("keep_audio", True)),
            "zooms": s.get("zooms") or [],
            "cutaways": [{"clip": i2a[c["clip_id"]], "src_in": c.get("src_in"), "at": c.get("at"), "dur": c.get("dur")}
                         for c in s.get("cutaways") or [] if c.get("clip_id") in i2a],
            "caption_lines": s.get("caption_lines") or [], "reason": s.get("reason", ""),
        })
    cov = edl.get("cover") or {}
    return {"segments": segs, "hook_text": edl.get("hook_text", ""), "cta_text": edl.get("cta_text", ""),
            "music_volume": edl.get("music_volume", 0.25),
            "cover": {"clip": i2a.get(cov.get("clip_id"), ""), "second": cov.get("second", 0)},
            "notes": edl.get("notes", "")}


# ---------------------------------------------------------------------------
# Validation
# ---------------------------------------------------------------------------
def _r(x):
    return round(float(x), 3)


def validate_edl(edl, ctx, strict=False):
    """Returns (clean_edl, errors). Errors are hard problems (Vietnamese, shown to the model or the
    shop); small issues (zoom ranges, text length, volume) are corrected silently.
    strict=True is for hand-edited EDLs: unknown music is an error instead of falling back."""
    errs = []
    clips = ctx["clips"]
    n_scenes = len(ctx.get("scenes") or [])
    if not isinstance(edl, dict):
        return {}, ["Bản dựng không đúng định dạng."]
    raw = edl.get("segments")
    if not isinstance(raw, list) or not raw:
        return {}, ["Bản dựng không có đoạn nào."]
    segs, total, zooms_left = [], 0.0, MAX_ZOOMS
    last_scene, last_clip = -1, None
    for k, s in enumerate(raw, 1):
        if not isinstance(s, dict):
            errs.append(f"Đoạn {k}: không đúng định dạng.")
            continue
        cid = s.get("clip_id")
        c = clips.get(cid)
        if c is None:
            errs.append(f"Đoạn {k}: clip {cid} không tồn tại (hoặc đã bị xoá).")
            continue
        dur = c["duration"]
        a, b = fnum(s.get("in")), fnum(s.get("out"))
        if a is None or b is None:
            errs.append(f"Đoạn {k}: thiếu thời điểm vào/ra.")
            continue
        if a < 0 and a > -0.3:
            a = 0.0
        if dur < b <= dur + 0.3:
            b = dur
        if a < 0 or b > dur or a >= dur:
            errs.append(f"Đoạn {k}: {a:.2f}-{b:.2f}s nằm ngoài độ dài clip {c['alias']} ({dur:.2f}s).")
            continue
        if b - a < 0.3:
            errs.append(f"Đoạn {k}: quá ngắn ({b - a:.2f}s), vào phải nhỏ hơn ra ít nhất 0.3s.")
            continue
        sc = s.get("scene")
        sc = sc if isinstance(sc, int) and not isinstance(sc, bool) and 0 <= sc < n_scenes else None
        if sc is not None:
            if sc < last_scene or (sc == last_scene and cid != last_clip):
                errs.append(f"Đoạn {k}: cảnh {sc + 1} sai thứ tự hoặc dùng hai take khác nhau cho cùng một cảnh.")
            last_scene, last_clip = sc, cid
        keep = s.get("keep_audio")
        keep = bool(keep) if isinstance(keep, bool) else bool(c.get("has_audio"))
        if not c.get("has_audio"):
            keep = False
        # zooms: clamp into the segment, at most MAX_ZOOMS in the whole video
        zs = []
        for z in s.get("zooms") or []:
            if not isinstance(z, dict) or zooms_left <= 0:
                continue
            at, zd, zsc = fnum(z.get("at")), fnum(z.get("dur"), 1.5), fnum(z.get("scale"), 1.15)
            if at is None or not (a <= at < b - 0.3):
                continue
            zd = max(0.5, min(zd, 3.0, b - at))
            zs.append({"at": _r(at), "dur": _r(zd), "scale": _r(max(1.05, min(zsc, 1.3)))})
            zooms_left -= 1
        zs.sort(key=lambda z: z["at"])
        zs2 = []
        for z in zs:
            if zs2 and z["at"] < zs2[-1]["at"] + zs2[-1]["dur"]:
                continue
            zs2.append(z)
        # cutaways: b-roll video laid over this segment, voice continues
        cws = []
        for cw in s.get("cutaways") or []:
            if not isinstance(cw, dict):
                continue
            bc = clips.get(cw.get("clip_id"))
            if bc is None:
                errs.append(f"Đoạn {k}: clip chèn {cw.get('clip_id')} không tồn tại.")
                continue
            if cw.get("clip_id") == cid:
                continue
            at, cd, si = fnum(cw.get("at")), fnum(cw.get("dur"), 2.0), fnum(cw.get("src_in"), 0.0)
            if at is None or not (a - 0.05 <= at < b - 0.5):
                continue
            at = max(at, a)
            cd = max(0.5, min(cd, 6.0, b - at, bc["duration"]))
            if bc["duration"] < 0.5:
                continue
            si = max(0.0, min(si, bc["duration"] - cd))
            cws.append({"clip_id": cw["clip_id"], "src_in": _r(si), "at": _r(at), "dur": _r(cd)})
        cws.sort(key=lambda x: x["at"])
        cws2 = []
        for cw in cws:
            if cws2 and cw["at"] < cws2[-1]["at"] + cws2[-1]["dur"]:
                continue
            cws2.append(cw)
        caps = []
        for ln in s.get("caption_lines") or []:
            t = ln.get("text") if isinstance(ln, dict) else ln if isinstance(ln, str) else None
            t = " ".join(str(t or "").split())[:160]
            if t:
                caps.append({"text": t})
        seg = {"scene": sc, "clip_id": cid, "in": _r(a), "out": _r(b), "keep_audio": keep, "zooms": zs2,
               "cutaways": cws2, "caption_lines": caps[:40]}
        if isinstance(s.get("reason"), str) and s["reason"]:
            seg["reason"] = s["reason"][:300]
        segs.append(seg)
        total += b - a
    if segs and total > config.MAX_OUTPUT_S:
        errs.append(f"Tổng thời lượng {total:.1f}s vượt quá {config.MAX_OUTPUT_S:.0f} giây.")
    if segs and total < 3:
        errs.append(f"Tổng thời lượng {total:.1f}s quá ngắn.")
    if not segs and not errs:
        errs.append("Bản dựng không có đoạn nào hợp lệ.")
    vol = fnum(edl.get("music_volume"), 0.25)
    music = edl.get("music", "none")
    allowed = {"none", "calm", "upbeat"} | set(ctx.get("music_ids") or [])
    if music not in allowed:
        if strict:
            errs.append("Nhạc nền đã chọn không còn tồn tại.")
        music = "none"
    cov = edl.get("cover") if isinstance(edl.get("cover"), dict) else {}
    cc = clips.get(cov.get("clip_id"))
    sec = fnum(cov.get("second"))
    if cc is None or sec is None or not (0 <= sec < cc["duration"]):
        if segs:
            s0 = segs[0]
            look = clips[s0["clip_id"]].get("look") or {}
            bc = fnum(look.get("best_cover_second"))
            sec = bc if bc is not None and s0["in"] <= bc < s0["out"] else min(s0["in"] + 1.0, (s0["in"] + s0["out"]) / 2)
            cov = {"clip_id": s0["clip_id"], "second": _r(sec)}
        else:
            cov = {}
    else:
        cov = {"clip_id": cov["clip_id"], "second": _r(sec)}
    clean = {
        "segments": segs,
        "hook_text": clip_text(edl.get("hook_text"), config.HOOK_MAX),
        "cta_text": clip_text(edl.get("cta_text"), config.CTA_MAX),
        "music_volume": round(max(0.05, min(vol, 0.6)), 3),
        "music": music,
        "captions": edl.get("captions") is not False,
        "cover": cov,
        "notes": str(edl.get("notes") or "")[:1500],
    }
    if edl.get("source"):
        clean["source"] = edl["source"]
    return clean, errs


def edl_duration(edl):
    return round(sum(s["out"] - s["in"] for s in edl.get("segments") or []), 3)


# ---------------------------------------------------------------------------
# Deterministic fallback
# ---------------------------------------------------------------------------
def _tokens(words):
    """Flattened normalized tokens with the index of the ASR word they came from."""
    out = []
    for i, w in enumerate(words):
        for t in norm_text(w[0]).split():
            out.append((t, i))
    return out


def best_read(words, line):
    """Best window of `words` that reads `line`: (score 0-1, start_s, end_s) or None."""
    target = norm_text(line).split()
    toks = _tokens(words)
    if not target or not toks:
        return None
    seq = [t for t, _ in toks]
    L = len(target)
    starts = [i for i, t in enumerate(seq) if t in target[:2]] or range(len(seq))
    best = None
    for i in starts:
        j = min(len(seq), i + L + 4)
        sm = difflib.SequenceMatcher(a=seq[i:j], b=target, autojunk=False)
        blocks = [bl for bl in sm.get_matching_blocks() if bl.size]
        if not blocks:
            continue
        matched = sum(bl.size for bl in blocks)
        # coverage of the line matters most; extra (repeated / stumbled) words inside lower the score
        span = blocks[-1].a + blocks[-1].size - blocks[0].a
        score = matched / L * (matched / max(span, 1)) ** 0.5
        first = toks[i + blocks[0].a][1]
        last = toks[i + blocks[-1].a + blocks[-1].size - 1][1]
        cand = (round(score, 4), -first, words[first][1], words[last][2])
        if best is None or cand[:2] > best[:2]:
            best = cand
    if best is None:
        return None
    return best[0], best[2], best[3]


def _look_score(c):
    lk = c.get("look") or {}
    vals = [fnum(lk.get(k)) for k in ("sharpness", "stability", "lighting", "framing")]
    vals = [v for v in vals if v is not None]
    return sum(vals) / len(vals) if vals else 3.0


def _usable(c):
    lk = c.get("look") or {}
    d = c["duration"]
    a, b = fnum(lk.get("usable_start")), fnum(lk.get("usable_end"))
    if a is None or b is None or not (0 <= a < b <= d + 0.1) or b - a < 0.8:
        a, b = (0.3, d - 0.3) if d > 1.5 else (0.0, d)
    return max(0.0, a), min(d, b)


def _speech_span(words, a=0.0, b=1e9):
    ws = [w for w in words if w[1] >= a - 0.05 and w[2] <= b + 0.05]
    if not ws:
        return None
    return ws[0][1], ws[-1][2], ws


def _sentences(line):
    parts = [p.strip() for p in re.split(r"(?<=[.!?…])\s+", line or "") if p.strip()]
    return [{"text": p} for p in parts]


def _seg_for_silent(c, seconds):
    ua, ub = _usable(c)
    seconds = max(1.5, min(float(seconds or 3), 8.0))
    b = min(ub, ua + seconds)
    return round(ua, 3), round(b, 3)


def deterministic_edl(ctx, options=None):
    """A sensible edit without AI: one take per scene in script order (best transcript match), or
    clips in upload order in free-form mode."""
    options = options or {}
    clips = ctx["clips"]
    scenes = ctx.get("scenes") or []
    script = ctx.get("script") or {}
    segs, notes, used = [], [], set()
    scripted = bool(scenes) and any(c.get("scene") is not None for c in clips.values())
    if scripted:
        for i, sc in enumerate(scenes):
            cands = [cid for cid, c in clips.items() if c.get("scene") == i]
            if not cands:
                notes.append(f"Cảnh {i + 1} chưa có đoạn quay nên được bỏ qua.")
                continue
            line = (sc.get("line") or "").strip()
            best = None
            for cid in cands:
                c = clips[cid]
                r = best_read(c.get("words") or [], line) if line else None
                if r:
                    cand = (r[0], _look_score(c), c.get("order", 0), cid, r[1], r[2], True)
                elif line and c.get("words"):
                    sp = _speech_span(c["words"])
                    cand = (0.1, _look_score(c), c.get("order", 0), cid, sp[0], sp[1], True)
                else:
                    a, b = _seg_for_silent(c, sc.get("seconds"))
                    cand = (0.0, _look_score(c), c.get("order", 0), cid, a, b, False)
                if best is None or cand[:3] > best[:3]:
                    best = cand
            _, _, _, cid, a, b, speech = best
            c = clips[cid]
            if speech:
                a, b = max(0.0, a - 0.12), min(c["duration"], b + 0.22)
            caps = _sentences(line) if line else []
            segs.append({"scene": i, "clip_id": cid, "in": round(a, 3), "out": round(b, 3),
                         "keep_audio": bool(speech and c.get("has_audio")), "zooms": [], "cutaways": [],
                         "caption_lines": caps})
            used.add(cid)
    else:
        for cid, c in sorted(clips.items(), key=lambda kv: kv[1].get("order", 0)):
            sp = _speech_span(c.get("words") or [])
            if sp:
                a, b, ws = sp
                text = " ".join(w[0] for w in ws)
                segs.append({"scene": None, "clip_id": cid, "in": round(max(0, a - 0.12), 3),
                             "out": round(min(c["duration"], b + 0.22), 3), "keep_audio": True, "zooms": [],
                             "cutaways": [], "caption_lines": [{"text": text}] if text else []})
                used.add(cid)
        if not segs:  # no speech at all: show every clip for a few seconds
            for cid, c in sorted(clips.items(), key=lambda kv: kv[1].get("order", 0)):
                a, b = _seg_for_silent(c, 4)
                segs.append({"scene": None, "clip_id": cid, "in": a, "out": b, "keep_audio": False, "zooms": [],
                             "cutaways": [], "caption_lines": []})
                used.add(cid)
    # unused b-roll -> cutaways over the longest talking segments
    broll = [cid for cid, c in sorted(clips.items(), key=lambda kv: kv[1].get("order", 0))
             if c.get("scene") is None and cid not in used and c["duration"] >= 1.0]
    for bid in broll[:2]:
        # keep the hook (first segment) on the speaker's face when there is any other choice
        free = [s for s in segs[1:] or segs if s["keep_audio"] and not s["cutaways"] and s["out"] - s["in"] >= 5.0]
        if not free:
            break
        s = max(free, key=lambda x: x["out"] - x["in"])
        ua, ub = _usable(clips[bid])
        d = round(min(2.5, ub - ua), 3)
        at = round(s["in"] + (s["out"] - s["in"]) / 2 - d / 2, 3)
        s["cutaways"].append({"clip_id": bid, "src_in": round(ua, 3), "at": at, "dur": d})
    # trim to 90 s
    while len(segs) > 1 and sum(s["out"] - s["in"] for s in segs) > config.MAX_OUTPUT_S:
        segs.pop()
        notes.append("Bớt đoạn cuối để video không quá 90 giây.")
    # punch zooms: the hook, and a line with a price or number
    if segs and segs[0]["out"] - segs[0]["in"] >= 2.5 and not segs[0]["cutaways"]:
        segs[0]["zooms"].append({"at": round(segs[0]["in"] + 0.15, 3), "dur": 1.6, "scale": 1.15})
    for s in segs[1:]:
        txt = " ".join(c["text"] for c in s["caption_lines"]).lower()
        if s["keep_audio"] and s["out"] - s["in"] >= 3 and re.search(r"\d|giá|nghìn|ngàn|đồng|ưu đãi", txt):
            s["zooms"].append({"at": round(s["in"] + 0.8, 3), "dur": 1.8, "scale": 1.12})
            break
    if not options.get("captions", True):
        for s in segs:
            s["caption_lines"] = []
    hook = script.get("hook") or ctx.get("title") or ""
    cta = script.get("cta") or "Nhắn tin cho shop để được tư vấn"
    first = segs[0] if segs else None
    cover = {}
    if first:
        lk = clips[first["clip_id"]].get("look") or {}
        bc = fnum(lk.get("best_cover_second"))
        sec = bc if bc is not None and first["in"] <= bc < first["out"] else first["in"] + min(1.0, (first["out"] - first["in"]) / 2)
        cover = {"clip_id": first["clip_id"], "second": round(sec, 3)}
    notes.insert(0, "Bản dựng tự động (không dùng AI): chọn take đọc đúng lời nhất cho mỗi cảnh."
                 if scripted else "Bản dựng tự động (không dùng AI): ghép các đoạn có lời nói theo thứ tự tải lên.")
    return {"segments": segs, "hook_text": clip_text(hook, config.HOOK_MAX), "cta_text": clip_text(cta, config.CTA_MAX),
            "music_volume": 0.25, "music": options.get("music", "none"), "captions": options.get("captions", True),
            "cover": cover, "notes": " ".join(notes), "source": "fallback"}


# ---------------------------------------------------------------------------
# Timeline: segments -> output offsets and video pieces (zoom / cutaway splits)
# ---------------------------------------------------------------------------
def snap(x):
    return round(round(float(x) * FPS) / FPS, 4)


def build_timeline(edl):
    """Returns (segments with snapped in/out and out_start, pieces, total_seconds).
    A piece is {"clip_id", "start" (seconds in that clip), "dur", "scale"}; the pieces' durations
    add up exactly to the audio timeline."""
    segs, pieces, tpos = [], [], 0.0
    eps = 1 / FPS - 1e-6
    for s in edl["segments"]:
        a, b = snap(s["in"]), snap(s["out"])
        if b - a < eps:
            continue
        overlays = []  # (start, end, kind, payload) in main-clip time
        for cw in s.get("cutaways") or []:
            ca, cb = snap(max(a, cw["at"])), snap(min(b, cw["at"] + cw["dur"]))
            overlays.append((ca, cb, "cut", cw))
        for z in s.get("zooms") or []:
            za, zb = snap(max(a, z["at"])), snap(min(b, z["at"] + z["dur"]))
            overlays.append((za, zb, "zoom", z))
        pts = {a, b}
        for oa, ob, _, _ in overlays:
            pts.update((oa, ob))
        # pull boundaries that would leave a sliver (< 0.25 s) next to the segment edges onto the edge
        fixed = set()
        for p in pts:
            if 0 < p - a < 0.25:
                p = a
            elif 0 < b - p < 0.25:
                p = b
            fixed.add(min(max(p, a), b))
        bounds = sorted(fixed)
        merged = []
        for p in bounds:
            if merged and p - merged[-1] < eps:
                continue
            merged.append(p)
        if merged[-1] != b:
            merged[-1] = b
        for p, q in zip(merged, merged[1:]):
            mid = (p + q) / 2
            cut = next((o for o in overlays if o[2] == "cut" and o[0] <= mid < o[1]), None)
            zoom = next((o for o in overlays if o[2] == "zoom" and o[0] <= mid < o[1]), None)
            if cut:
                cw = cut[3]
                st = snap(cw["src_in"] + (p - snap(max(a, cw["at"]))))
                piece = {"clip_id": cw["clip_id"], "start": max(0.0, st), "dur": round(q - p, 4), "scale": 1.0}
            else:
                piece = {"clip_id": s["clip_id"], "start": p, "dur": round(q - p, 4),
                         "scale": zoom[3]["scale"] if zoom else 1.0}
            prev = pieces[-1] if pieces else None
            if (prev and prev["clip_id"] == piece["clip_id"] and prev["scale"] == piece["scale"]
                    and abs(prev["start"] + prev["dur"] - piece["start"]) < 1e-3 and prev.get("_seg") == len(segs)):
                prev["dur"] = round(prev["dur"] + piece["dur"], 4)
            else:
                piece["_seg"] = len(segs)
                pieces.append(piece)
        segs.append({**s, "in": a, "out": b, "out_start": round(tpos, 4)})
        tpos = round(tpos + b - a, 4)
    for p in pieces:
        p.pop("_seg", None)
    return segs, pieces, round(tpos, 4)

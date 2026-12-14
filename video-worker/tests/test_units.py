"""Pure-function tests: EDL validation, timeline, ASS, deterministic fallback, normalize filter selection."""
import copy

import pytest

from vw import config, media, render
from vw.captions import align_tokens, build_ass, chunk_words
from vw.edl import (build_timeline, best_read, deterministic_edl, edl_duration, edl_schema, from_model, to_model,
                    validate_edl)


def words_of(text, start=1.0, step=0.4):
    out = []
    t = start
    for w in text.split():
        out.append([w, round(t, 2), round(t + step * 0.8, 2), 0.9])
        t += step
    return out


LINE0 = "Son lì mà không hề khô môi, có thật không mọi người?"
LINE1 = "Giá chỉ một trăm tám mươi chín nghìn thôi nha."


def make_ctx():
    stumble = "Son lì mà không ờ em nói lại nha " + LINE0
    clips = {
        "u-a": {"alias": "c1", "duration": 12.0, "scene": 0, "has_audio": True, "order": 0,
                "words": words_of(stumble), "look": None},
        "u-b": {"alias": "c2", "duration": 8.0, "scene": 0, "has_audio": True, "order": 1,
                "words": words_of(LINE0, 0.8), "look": None},
        "u-c": {"alias": "c3", "duration": 6.0, "scene": 1, "has_audio": False, "order": 2, "words": [],
                "look": {"usable_start": 1.0, "usable_end": 5.0, "best_cover_second": 2.0}},
        "u-d": {"alias": "c4", "duration": 9.0, "scene": 2, "has_audio": True, "order": 3,
                "words": words_of(LINE1, 0.5), "look": None},
        "u-r": {"alias": "c5", "duration": 7.0, "scene": None, "has_audio": True, "order": 4, "words": [],
                "look": {"usable_start": 0.5, "usable_end": 6.0}},
    }
    scenes = [{"shot": "talking", "line": LINE0, "seconds": 4},
              {"shot": "product", "line": "", "seconds": 3},
              {"shot": "talking", "line": LINE1, "seconds": 4}]
    return {"clips": clips, "scenes": scenes, "script": {"hook": "Son lì không khô môi?", "cta": "Nhắn shop ngay",
                                                         "scenes": scenes},
            "title": "Review son", "music_ids": ["m-1"]}


def seg(clip, a, b, scene=None, **kw):
    s = {"scene": scene, "clip_id": clip, "in": a, "out": b, "keep_audio": True, "zooms": [], "cutaways": [],
         "caption_lines": [{"text": "xin chào"}]}
    s.update(kw)
    return s


# --- validation ----------------------------------------------------------------
def test_validate_ok_and_soft_fixes():
    ctx = make_ctx()
    edl = {"segments": [seg("u-b", 0.5, 7.9, 0, zooms=[{"at": 1, "dur": 9, "scale": 2.0}, {"at": 50, "dur": 1, "scale": 1.1}]),
                        seg("u-c", 1.0, 4.0, 1, keep_audio=True),
                        seg("u-d", 0.3, 8.2, 2)],
           "hook_text": "Một câu mở đầu rất dài vượt quá hai mươi tám ký tự", "cta_text": "x" * 60,
           "music_volume": 5, "music": "upbeat", "cover": {"clip_id": "nope", "second": 3}}
    clean, errs = validate_edl(edl, ctx)
    assert errs == []
    z = clean["segments"][0]["zooms"]
    assert len(z) == 1 and z[0]["scale"] == 1.3 and z[0]["at"] + z[0]["dur"] <= 7.9 + 1e-6
    assert clean["segments"][1]["keep_audio"] is False  # clip has no audio
    assert len(clean["hook_text"]) <= config.HOOK_MAX and len(clean["cta_text"]) <= config.CTA_MAX
    assert clean["music_volume"] == 0.6 and clean["music"] == "upbeat"
    assert clean["cover"]["clip_id"] == "u-b"
    assert clean["captions"] is True


def test_validate_hard_errors():
    ctx = make_ctx()
    edl = {"segments": [seg("u-b", 0.5, 7.9, 0), seg("u-a", 1, 5, 0),  # two takes for one scene
                        seg("u-x", 0, 1, 1),                              # unknown clip
                        seg("u-d", 5, 20, 2),                             # out of range
                        seg("u-d", 3, 3.1, None)]}                        # too short
    _, errs = validate_edl(edl, ctx)
    text = " ".join(errs)
    assert "hai take" in text and "không tồn tại" in text and "ngoài độ dài" in text and "quá ngắn" in text


def test_validate_scene_order_and_same_take_split():
    ctx = make_ctx()
    ok = {"segments": [seg("u-a", 9.0, 10.0, 0), seg("u-a", 10.5, 11.5, 0), seg("u-d", 0, 5, 2)]}
    assert validate_edl(ok, ctx)[1] == []
    bad = {"segments": [seg("u-d", 0, 5, 2), seg("u-b", 0, 5, 0)]}
    assert any("thứ tự" in e for e in validate_edl(bad, ctx)[1])


def test_validate_total_limit_and_zoom_cap():
    ctx = make_ctx()
    for c in ctx["clips"].values():
        c["duration"] = 60.0
    segs = [seg("u-a", 0, 50, 0), seg("u-c", 0, 45, 1)]
    assert any("vượt quá 90" in e for e in validate_edl({"segments": segs}, ctx)[1])
    zs = [{"at": t, "dur": 1, "scale": 1.1} for t in (1, 5, 9, 13, 17)]
    clean, errs = validate_edl({"segments": [seg("u-a", 0, 20, 0, zooms=zs)]}, ctx)
    assert not errs and len(clean["segments"][0]["zooms"]) == 3


def test_validate_cutaways_clamped_and_overlap_dropped():
    ctx = make_ctx()
    edl = {"segments": [seg("u-a", 0.5, 11.5, 0, cutaways=[
        {"clip_id": "u-r", "src_in": 6.5, "at": 2.0, "dur": 3.0},
        {"clip_id": "u-r", "src_in": 0, "at": 3.0, "dur": 2.0},     # overlaps the first
        {"clip_id": "u-c", "src_in": 0, "at": 8.0, "dur": 10.0}])]}  # too long
    clean, errs = validate_edl(edl, ctx)
    assert not errs
    cws = clean["segments"][0]["cutaways"]
    assert [c["at"] for c in cws] == [2.0, 8.0]
    assert cws[0]["src_in"] + cws[0]["dur"] <= 7.0 + 1e-6
    assert cws[1]["at"] + cws[1]["dur"] <= 11.5 + 1e-6


def test_validate_strict_music():
    ctx = make_ctx()
    edl = {"segments": [seg("u-b", 0.5, 7.9, 0)], "music": "deleted-uuid"}
    assert validate_edl(edl, ctx)[1] == []
    assert validate_edl(edl, ctx, strict=True)[1]
    edl["music"] = "m-1"
    assert validate_edl(edl, ctx, strict=True)[0]["music"] == "m-1"


def test_alias_roundtrip_and_schema():
    ctx = make_ctx()
    m = {"segments": [{"scene": 0, "clip": "c2", "in": 0.5, "out": 7.9, "keep_audio": True, "zooms": [],
                       "cutaways": [{"clip": "c5", "src_in": 1, "at": 2, "dur": 2}], "caption_lines": [], "reason": "x"},
                      {"scene": -1, "clip": "c5", "in": 1, "out": 3, "keep_audio": False, "zooms": [], "cutaways": [],
                       "caption_lines": [], "reason": ""}],
         "hook_text": "h", "cta_text": "c", "music_volume": 0.2, "cover": {"clip": "c2", "second": 1}, "notes": "n"}
    edl = from_model(m, ctx)
    assert edl["segments"][0]["clip_id"] == "u-b" and edl["segments"][1]["scene"] is None
    assert edl["segments"][0]["cutaways"][0]["clip_id"] == "u-r"
    back = to_model(edl, ctx)
    assert back["segments"][0]["clip"] == "c2" and back["segments"][1]["scene"] == -1
    sch = edl_schema(["c1", "c2"])
    segp = sch["properties"]["segments"]["items"]
    assert segp["additionalProperties"] is False and set(segp["required"]) == set(segp["properties"])
    assert segp["properties"]["clip"]["enum"] == ["c1", "c2"]


# --- deterministic fallback ------------------------------------------------------
def test_best_read_prefers_clean_window():
    ctx = make_ctx()
    r_stumble = best_read(ctx["clips"]["u-a"]["words"], LINE0)
    r_clean = best_read(ctx["clips"]["u-b"]["words"], LINE0)
    assert r_clean[0] >= r_stumble[0]
    # the stumble take's best window starts at the full read, after "em nói lại nha"
    stumble_words = ctx["clips"]["u-a"]["words"]
    idx = next(i for i, w in enumerate(stumble_words) if w[0] == "nha")
    assert r_stumble[1] > stumble_words[idx][1]


def test_deterministic_scripted():
    ctx = make_ctx()
    edl = deterministic_edl(ctx, {"music": "calm", "captions": True})
    clean, errs = validate_edl(edl, ctx)
    assert errs == []
    segs = clean["segments"]
    assert [s["scene"] for s in segs] == [0, 1, 2]
    assert segs[0]["clip_id"] == "u-b"
    assert segs[1]["clip_id"] == "u-c" and segs[1]["keep_audio"] is False
    assert 1.0 <= segs[1]["in"] and segs[1]["out"] <= 5.0
    assert segs[0]["zooms"] and segs[2]["zooms"]  # hook + price line
    assert clean["hook_text"] == "Son lì không khô môi?" and clean["cta_text"] == "Nhắn shop ngay"
    assert clean["music"] == "calm"
    # unused b-roll becomes a cutaway over the longest talking segment (if one is >= 5 s)
    # but never over the hook segment while other segments exist
    assert not segs[0]["cutaways"]
    assert any(s["cutaways"] for s in segs[1:]) or all(s["out"] - s["in"] < 5 for s in segs[1:] if s["keep_audio"])
    ctx["clips"]["u-d"]["words"] = words_of(LINE1 + " " + LINE1, 0.5)
    ctx["scenes"][2]["line"] = LINE1 + " " + LINE1
    edl = deterministic_edl(ctx)
    assert edl["segments"][2]["cutaways"][0]["clip_id"] == "u-r"


def test_deterministic_skips_scene_without_footage_and_free_form():
    ctx = make_ctx()
    del ctx["clips"]["u-c"]
    edl = deterministic_edl(ctx)
    assert [s["scene"] for s in edl["segments"]] == [0, 2]
    assert "Cảnh 2" in edl["notes"]
    ctx2 = make_ctx()
    ctx2["scenes"] = []
    for c in ctx2["clips"].values():
        c["scene"] = None
    edl2 = deterministic_edl(ctx2, {"captions": False})
    clean, errs = validate_edl(edl2, ctx2)
    assert not errs
    assert [s["clip_id"] for s in clean["segments"]] == ["u-a", "u-b", "u-d"]
    assert all(not s["caption_lines"] for s in clean["segments"])


# --- timeline ---------------------------------------------------------------------
def test_timeline_zoom_and_cutaway_pieces():
    edl = {"segments": [
        {"clip_id": "A", "in": 1.0, "out": 9.0, "zooms": [{"at": 2.0, "dur": 1.5, "scale": 1.15}],
         "cutaways": [{"clip_id": "B", "src_in": 3.0, "at": 5.0, "dur": 2.0}]},
        {"clip_id": "C", "in": 0.0, "out": 3.0, "zooms": [], "cutaways": []},
    ]}
    segs, pieces, total = build_timeline(edl)
    assert total == pytest.approx(11.0)
    assert segs[1]["out_start"] == pytest.approx(8.0)
    assert sum(p["dur"] for p in pieces) == pytest.approx(total, abs=1e-3)
    desc = [(p["clip_id"], round(p["start"], 2), round(p["dur"], 2), p["scale"]) for p in pieces]
    assert desc == [("A", 1.0, 1.0, 1.0), ("A", 2.0, 1.5, 1.15), ("A", 3.5, 1.5, 1.0), ("B", 3.0, 2.0, 1.0),
                    ("A", 7.0, 2.0, 1.0), ("C", 0.0, 3.0, 1.0)]


def test_timeline_slivers_and_frame_snap():
    edl = {"segments": [{"clip_id": "A", "in": 0.013, "out": 4.0,
                         "zooms": [{"at": 0.1, "dur": 3.8, "scale": 1.2}], "cutaways": []}]}
    segs, pieces, total = build_timeline(edl)
    # zoom starting 0.09 s after the cut and ending 0.1 s before the end covers the whole segment
    assert len(pieces) == 1 and pieces[0]["scale"] == 1.2
    for p in pieces:
        assert abs(p["dur"] * config.FPS - round(p["dur"] * config.FPS)) < 1e-6
    assert total == pytest.approx(4.0 - 0.0)


def test_timeline_cutaway_overrides_zoom():
    edl = {"segments": [{"clip_id": "A", "in": 0, "out": 6,
                         "zooms": [{"at": 1.0, "dur": 3.0, "scale": 1.1}],
                         "cutaways": [{"clip_id": "B", "src_in": 0, "at": 2.0, "dur": 1.0}]}]}
    _, pieces, total = build_timeline(edl)
    assert [(p["clip_id"], p["scale"]) for p in pieces] == [("A", 1.0), ("A", 1.1), ("B", 1.0), ("A", 1.1), ("A", 1.0)]
    assert sum(p["dur"] for p in pieces) == pytest.approx(total)


# --- captions / ASS -------------------------------------------------------------------
def test_align_tokens_corrects_asr_spelling():
    asr = [["Hôm", 0.0, 0.3], ["nay", 0.3, 0.6], ["xong", 0.6, 0.9], ["Vết", 0.9, 1.2], ["rô", 1.2, 1.4], ["xế", 1.4, 1.6]]
    out = align_tokens("Hôm nay son Velvet Rosé".split(), asr)
    assert [o[0] for o in out] == ["Hôm", "nay", "son", "Velvet", "Rosé"]
    assert out[0][1] == 0.0 and out[-1][2] == pytest.approx(1.6)
    assert all(b > a for _, a, b in out)


def test_chunking_rules():
    ws = [(w, i * 0.3, i * 0.3 + 0.25) for i, w in enumerate("một hai ba bốn năm sáu bảy, tám".split())]
    ch = chunk_words(ws)
    assert all(len(c) <= 5 for c in ch)
    assert ch[1][-1][0] == "bảy,"


def test_build_ass_events_and_safe_zone():
    ctx = make_ctx()
    edl = {"segments": [seg("u-b", 0.5, 6.0, 0, caption_lines=[{"text": LINE0}]),
                        seg("u-c", 1.0, 4.0, 1, keep_audio=False, caption_lines=[{"text": "Cận cảnh son"}])],
           "hook_text": "Son {lì} \\N test", "cta_text": "Nhắn shop"}
    segs, _, total = build_timeline(edl)
    words = {cid: c["words"] for cid, c in ctx["clips"].items()}
    ass = build_ass(edl, segs, total, words)
    assert "PlayResX: 1080" in ass and "PlayResY: 1920" in ass and "Be Vietnam Pro" in ass
    caps = [l for l in ass.splitlines() if l.startswith("Dialogue: 1,")]
    assert caps and all("\\k" in l for l in caps)
    assert any("Cận" in l for l in caps)  # silent segment captions are spread over its duration
    hook = next(l for l in ass.splitlines() if ",Hook," in l)
    assert "{lì}" not in hook and "(lì)" in hook
    cta = next(l for l in ass.splitlines() if ",CTA," in l)
    assert cta.startswith(f"Dialogue: 2,0:00:{int(total):02d}")
    # caption style: bottom aligned (2) with MarginV 580 -> bottom of text at y = 1340, above the bottom UI
    assert "Style: Cap," in ass and ",2,110,170,580," in ass
    no_caps = build_ass(edl, segs, total, words, captions=False)
    assert not [l for l in no_caps.splitlines() if l.startswith("Dialogue: 1,")]
    assert ",Hook," in no_caps and ",CTA," in no_caps


def test_caption_events_do_not_cross_segment_boundary():
    edl = {"segments": [seg("u-b", 0.5, 3.0, 0, caption_lines=[{"text": LINE0}]),
                        seg("u-d", 0.4, 6.0, 2, caption_lines=[{"text": LINE1}])]}
    ctx = make_ctx()
    segs, _, total = build_timeline(edl)
    ass = build_ass(edl, segs, total, {cid: c["words"] for cid, c in ctx["clips"].items()})
    b = segs[1]["out_start"]

    def secs(t):
        h, m, s = t.split(":")
        return int(h) * 3600 + int(m) * 60 + float(s)
    for l in ass.splitlines():
        if l.startswith("Dialogue: 1,"):
            st, en = [secs(x) for x in l.split(",")[1:3]]
            assert not (st < b - 0.02 and en > b + 0.02)


# --- media filter selection ---------------------------------------------------------------
def probe(**kw):
    p = {"duration": 10.0, "has_video": True, "has_audio": True, "display_w": 1080, "display_h": 1920, "hdr": False}
    p.update(kw)
    return p


def test_parse_probe_rotation_hdr_vfr():
    j = {"format": {"duration": "12.5", "format_name": "mov,mp4", "size": "1000"},
         "streams": [{"codec_type": "video", "codec_name": "hevc", "width": 3840, "height": 2160,
                      "avg_frame_rate": "5994/100", "r_frame_rate": "120/1", "color_transfer": "arib-std-b67",
                      "side_data_list": [{"rotation": -90}]},
                     {"codec_type": "audio", "codec_name": "aac", "sample_rate": "48000", "channels": 2}]}
    p = media.parse_probe(j)
    assert (p["display_w"], p["display_h"]) == (2160, 3840) and p["rotation"] == 270
    assert p["hdr"] and p["vfr"] and p["has_audio"] and p["duration"] == 12.5
    assert media.layout_for(p) == "fill"
    j2 = {"format": {"duration": "3"}, "streams": [{"codec_type": "video", "width": 1920, "height": 1080,
                                                     "avg_frame_rate": "30/1", "r_frame_rate": "30/1"}]}
    p2 = media.parse_probe(j2)
    assert not p2["has_audio"] and not p2["hdr"] and media.layout_for(p2) == "blur"


def test_layout_selection():
    assert media.layout_for(probe(display_w=1080, display_h=1920)) == "fill"
    assert media.layout_for(probe(display_w=720, display_h=1280)) == "fill"
    assert media.layout_for(probe(display_w=1080, display_h=1440)) == "blur"  # 3:4 portrait
    assert media.layout_for(probe(display_w=1080, display_h=1080)) == "blur"
    assert media.layout_for(probe(display_w=1920, display_h=1080)) == "blur"


def test_video_filter_variants():
    f = media.video_filter(probe())
    assert "force_original_aspect_ratio=increase" in f and "crop=1080:1920" in f and "boxblur" not in f
    assert f.index("fps=30") < f.index("scale=")
    fb = media.video_filter(probe(display_w=1920, display_h=1080))
    assert "boxblur" in fb and "overlay=(W-w)/2:(H-h)/2" in fb and "force_original_aspect_ratio=decrease" in fb
    fh = media.video_filter(probe(hdr=True))
    assert "tonemap=tonemap=hable" in fh and fh.index("tonemap") < fh.index("fps=30")
    assert "tonemap" not in media.video_filter(probe(hdr=True), tonemap=False)


def test_normalize_cmd_audio_handling():
    with_audio = media.normalize_cmd("in.mov", "out.mp4", probe(), threads=4)
    assert "[a]" in with_audio and "anullsrc" not in " ".join(with_audio)
    assert with_audio[with_audio.index("-threads") + 1] == "4" and with_audio[-1] == "out.mp4"
    silent = media.normalize_cmd("in.mov", "out.mp4", probe(has_audio=False))
    j = " ".join(silent)
    assert "anullsrc=r=48000:cl=stereo" in j and "1:a" in silent and "-t" in silent


def test_render_cmds():
    edl = {"segments": [{"clip_id": "A", "in": 0, "out": 2, "keep_audio": True, "zooms": [{"at": 0.5, "dur": 1, "scale": 1.2}],
                         "cutaways": []},
                        {"clip_id": "B", "in": 1, "out": 3, "keep_audio": False, "zooms": [], "cutaways": []}]}
    segs, pieces, total = build_timeline(edl)
    cmd = render.render_cmd(pieces, total, "/w/x.ass", "/w/a.wav", "/o.mp4", 1080, 1920,
                            render.final_args("medium"), lambda c: f"/n/{c}.mp4")
    j = " ".join(cmd)
    assert "crop=trunc(iw/1.200/2)*2" in j and "tpad=stop_mode=clone" in j and "ass=filename=/w/x.ass" in j
    assert "-profile:v high" in j and "-b:v 9M" in j and "-maxrate 10M" in j and "+faststart" in j
    a = " ".join(render.audio_mix_cmd(segs, total, lambda c: f"/n/{c}.mp4", "/m.wav", 0.3, "/o.wav"))
    assert "anullsrc" in a and "sidechaincompress" in a and "-stream_loop -1" in a
    a2 = " ".join(render.audio_mix_cmd(segs, total, lambda c: f"/n/{c}.mp4", None, 0.3, "/o.wav"))
    assert "sidechaincompress" not in a2

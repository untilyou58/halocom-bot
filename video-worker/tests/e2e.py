#!/usr/bin/env python3
"""End-to-end test driver (runs inside the worker image on the test network; see e2e_worker.sh).

  python tests/e2e.py setup   -> synthesize phone-like footage (edge-tts voice), insert tenant/user/items/clips,
                                 insert two stale 'running' jobs
  python tests/e2e.py test    -> drive edit / revise / render / invalid render / cancel / no-clips jobs against a
                                 running worker and assert results; prints a metrics summary
"""
import asyncio
import hashlib
import json
import os
import subprocess
import sys
import time
import uuid
import wave

import numpy as np
import psycopg
from psycopg.rows import dict_row
from psycopg.types.json import Jsonb

MEDIA = os.environ.get("MEDIA_DIR", "/media")
DB_URL = os.environ["DATABASE_URL"]
STATE = os.path.join(MEDIA, "_e2e", "state.json")
TTS_CACHE = os.path.join(MEDIA, "_e2e", "tts")
FONT = "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf"
VOICE = "vi-VN-HoaiMyNeural"
AI = os.environ.get("E2E_AI", "0") == "1"

SCRIPT = {
    "hook": "Son lì mà không khô môi?",
    "scenes": [
        {"shot": "talking", "line": "Son lì mà không hề khô môi, có thật không mọi người? Hôm nay em thử luôn cây son kem Velvet Rosé cho mọi người xem nhé.",
         "visual": "Cầm son giơ lên cạnh mặt, nhìn thẳng camera", "seconds": 7, "tip": "Nói tự tin, cười nhẹ"},
        {"shot": "talking", "line": "Chắc nhiều chị em cũng giống em, cứ đánh son lì là một lúc sau môi khô căng. Nên trước giờ em khá ngại dùng son lì.",
         "visual": "Quay cận mặt, ánh sáng cửa sổ", "seconds": 7, "tip": ""},
        {"shot": "product", "line": "", "visual": "Cận cây son, xoay chậm vỏ nhung", "seconds": 4, "tip": "Quay ngang cũng được"},
        {"shot": "talking", "line": "Chất son mềm, lướt rất êm, một lớp là lên màu chuẩn. Sau bốn tiếng vẫn còn khoảng tám mươi phần trăm.",
         "visual": "Đánh son trước gương", "seconds": 7, "tip": ""},
        {"shot": "talking", "line": "Giá chỉ một trăm tám mươi chín nghìn, tuần này tặng kèm son dưỡng mini. Nhắn tin cho shop để em tư vấn màu nhé.",
         "visual": "Cầm son và hộp quà", "seconds": 7, "tip": "Nhấn mạnh giá"},
    ],
    "cta": "Nhắn tin shop để được tư vấn màu",
    "caption": "Son lì Velvet Rosé không khô môi", "hashtags": ["#son", "#review"], "music": "nhẹ nhàng",
    "duration_seconds": 35, "shooting_notes": "Quay dọc, đủ sáng",
}


# ---------------------------------------------------------------------------
# footage synthesis
# ---------------------------------------------------------------------------
def tts(text):
    os.makedirs(TTS_CACHE, exist_ok=True)
    mp3 = os.path.join(TTS_CACHE, hashlib.sha1((VOICE + text).encode()).hexdigest()[:16] + ".mp3")
    if os.path.exists(mp3) and os.path.getsize(mp3) > 1000:
        return mp3
    import edge_tts
    for attempt in range(5):
        try:
            asyncio.run(edge_tts.Communicate(text, VOICE, rate="+4%").save(mp3))
            return mp3
        except Exception as e:
            print("edge-tts retry:", e)
            time.sleep(3 * (attempt + 1))
    raise RuntimeError("edge-tts failed")


def pcm(mp3):
    out = subprocess.run(["ffmpeg", "-v", "error", "-i", mp3, "-f", "f32le", "-ac", "1", "-ar", "48000", "-"],
                         capture_output=True, check=True).stdout
    return np.frombuffer(out, dtype=np.float32)


def take_plan(line, stumble):
    parts = [p.strip() for p in line.replace("? ", "?|").replace(". ", ".|").split("|") if p.strip()]
    s1, s2 = parts[0], " ".join(parts[1:]) or parts[0]
    if not stumble:
        return [("pause", 1.2), ("say", s1), ("pause", 0.35), ("say", s2), ("pause", 1.5)]
    w1 = s1.split()
    partial = " ".join(w1[:max(3, min(6, len(w1) // 2))])
    rep = " ".join(s2.split()[:3]).rstrip(",.")
    return [("pause", 1.4), ("say", partial + "... ờ... em nói lại nha."), ("pause", 1.5), ("say", s1),
            ("pause", 1.2), ("say", rep + ", " + s2), ("pause", 1.6)]


def voice_wav(items, path):
    chunks = []
    for kind, val in items:
        chunks.append(np.zeros(int(val * 48000), np.float32) if kind == "pause" else pcm(tts(val)))
    v = np.concatenate(chunks)
    with wave.open(path, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(48000)
        w.writeframes((np.clip(v, -1, 1) * 32767).astype("<i2").tobytes())
    return len(v) / 48000


def run(cmd):
    p = subprocess.run(cmd, capture_output=True, text=True)
    if p.returncode:
        raise RuntimeError(f"{' '.join(cmd)[:300]}\n{p.stderr[-1500:]}")


def gen_clip(out, w, h, fps, dur, label, hue=0, voice=None, noise_audio=False, codec="h264", vfr=False,
             rotate=None, hdr=False):
    label = label.replace(":", " -").replace("'", "")
    sw, sh = (w // 4) // 2 * 2, (h // 4) // 2 * 2
    fs = max(18, sh // 14)
    vf = (f"testsrc2=s={sw}x{sh}:r={fps},hue=h={hue},"
          f"crop={sw}:{sh}:x='4*sin(t*2.1)':y='4*sin(t*1.7)',"
          f"drawtext=fontfile={FONT}:text='{label}':x=(w-tw)/2:y=h*0.42:fontsize={fs}:fontcolor=white:"
          f"box=1:boxcolor=black@0.4:boxborderw=8,scale={w}:{h}:flags=bicubic")
    if vfr:
        vf += ",select='not(eq(mod(n\\,5)\\,2))'"
    args = ["ffmpeg", "-y", "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-t", f"{dur:.3f}", "-i", vf]
    if voice:
        args += ["-i", voice, "-f", "lavfi", "-t", f"{dur:.3f}", "-i", "anoisesrc=color=pink:amplitude=0.015:sample_rate=48000",
                 "-filter_complex", "[1:a]highpass=f=90,volume=0.55[v];[2:a]lowpass=f=6000[n];"
                 "[v][n]amix=inputs=2:duration=first:normalize=0,aformat=channel_layouts=stereo[a]",
                 "-map", "0:v", "-map", "[a]"]
    elif noise_audio:
        args += ["-f", "lavfi", "-t", f"{dur:.3f}", "-i", "anoisesrc=color=brown:amplitude=0.05:sample_rate=44100",
                 "-map", "0:v", "-map", "1:a"]
    else:
        args += ["-map", "0:v"]
    if codec == "hevc":
        args += ["-c:v", "libx265", "-preset", "ultrafast", "-tag:v", "hvc1"]
        if hdr:
            args += ["-pix_fmt", "yuv420p10le", "-x265-params",
                     "log-level=error:colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc",
                     "-color_primaries", "bt2020", "-color_trc", "arib-std-b67", "-colorspace", "bt2020nc"]
        else:
            args += ["-pix_fmt", "yuv420p", "-x265-params", "log-level=error"]
    else:
        args += ["-c:v", "libx264", "-preset", "ultrafast", "-crf", "23", "-pix_fmt", "yuv420p"]
    if vfr:
        args += ["-fps_mode", "vfr"]
    if voice or noise_audio:
        args += ["-c:a", "aac", "-b:a", "160k"]
    args += ["-t", f"{dur:.3f}", out]
    run(args)
    if rotate is not None:
        set_rotation_90(out)


def set_rotation_90(path):
    """ffmpeg 5.1 cannot write a rotation tag, so patch the video track's tkhd display matrix like a phone
    that recorded in landscape sensor orientation and wants 90 degree display rotation."""
    import struct
    data = bytearray(open(path, "rb").read())
    pos = 0
    while True:
        i = data.find(b"tkhd", pos)
        if i < 0:
            raise RuntimeError("no video tkhd")
        start = i - 4
        ver = data[i + 4]
        m = start + (60 if ver == 1 else 48)
        w = struct.unpack(">I", data[m + 36:m + 40])[0]
        if w:
            data[m:m + 36] = struct.pack(">9i", 0, 0x10000, 0, -0x10000, 0, 0, 0, 0, 0x40000000)
            open(path, "wb").write(bytes(data))
            return
        pos = i + 4


def db():
    return psycopg.connect(DB_URL, autocommit=True, row_factory=dict_row)


def add_clip(conn, st, item, path_ext, scene, filename, kind="clip", make=None):
    cid = str(uuid.uuid4())
    d = os.path.join(MEDIA, st["tenant"], item, "clips")
    os.makedirs(d, exist_ok=True)
    path = os.path.join(d, f"{cid}.{path_ext}")
    make(path)
    size = os.path.getsize(path)
    conn.execute("""INSERT INTO video_clips (id, tenant_id, item_id, scene, kind, filename, ext, size_bytes, received,
                                             status) VALUES (%s,%s,%s,%s,%s,%s,%s,%s,%s,'ready')""",
                 (cid, st["tenant"], item, scene, kind, filename, path_ext, size, size))
    print(f"  clip {filename:28s} scene={scene} {size / 1e6:.1f} MB")
    return cid


def setup():
    t0 = time.time()
    conn = db()
    st = {"tenant": str(uuid.uuid4()), "user": str(uuid.uuid4()), "item": str(uuid.uuid4()),
          "empty_item": str(uuid.uuid4()), "cancel_item": str(uuid.uuid4()), "clips": {}}
    conn.execute("INSERT INTO tenants (id, name) VALUES (%s, 'Mộc Lan Cosmetics (test)')", (st["tenant"],))
    conn.execute("INSERT INTO users (id, tenant_id, username, password_hash) VALUES (%s,%s,%s,'x')",
                 (st["user"], st["tenant"], "e2e-" + st["user"][:8]))
    for key, title, script, status in ((st["item"], "Review son kem lì Velvet Rosé", SCRIPT, "shot"),
                                       (st["empty_item"], "Video chưa quay", {}, "planned"),
                                       (st["cancel_item"], "Video để thử huỷ", {}, "shot")):
        conn.execute("""INSERT INTO content_items (id, tenant_id, title, status, brief, script, created_by)
                        VALUES (%s,%s,%s,%s,%s,%s,%s)""",
                     (key, st["tenant"], title, status, "Son kem lì Velvet Rosé, giá 189.000đ, tặng son dưỡng mini.",
                      Jsonb(script), st["user"]))
    work = os.path.join(MEDIA, "_e2e", "voice")
    os.makedirs(work, exist_ok=True)
    item = st["item"]
    sc = SCRIPT["scenes"]
    C = st["clips"]

    def talking(scene, take, stumble, **kw):
        vw = os.path.join(work, f"s{scene}t{take}.wav")
        dur = voice_wav(take_plan(sc[scene]["line"], stumble), vw)
        label = f"Canh {scene + 1} - Take {take}"
        return lambda p: gen_clip(p, voice=vw, dur=dur, label=label, hue=scene * 50, **kw)

    print("generating footage...")
    C["s0t1"] = add_clip(conn, st, item, "mp4", 0, "IMG_1001.MP4", make=talking(0, 1, True, w=1080, h=1920, fps=30))
    C["s0t2"] = add_clip(conn, st, item, "mp4", 0, "IMG_1002.MP4", make=talking(0, 2, False, w=1080, h=1920, fps=30))
    C["s1t1"] = add_clip(conn, st, item, "mov", 1, "IMG_1003.MOV", make=talking(1, 1, False, w=1080, h=1920, fps=30))
    C["s1t2"] = add_clip(conn, st, item, "mp4", 1, "IMG_1004.MP4", make=talking(1, 2, True, w=1080, h=1920, fps=30))
    C["corrupt"] = add_clip(conn, st, item, "mov", 1, "IMG_1005.MOV",
                            make=lambda p: open(p, "wb").write(os.urandom(300_000)))
    C["s2_landscape_vfr"] = add_clip(conn, st, item, "mp4", 2, "product_ngang.mp4",
                                     make=lambda p: gen_clip(p, 1920, 1080, 30, 6.0, "San pham (quay ngang)", hue=200,
                                                             vfr=True))
    C["s3_4k_hevc_hdr"] = add_clip(conn, st, item, "mov", 3, "IMG_4K60.MOV",
                                   make=talking(3, 1, False, w=2160, h=3840, fps=60, codec="hevc", hdr=True))
    C["s4t1"] = add_clip(conn, st, item, "mp4", 4, "IMG_1007.MP4", make=talking(4, 1, True, w=720, h=1280, fps=30))
    C["s4t2_rotated"] = add_clip(conn, st, item, "mp4", 4, "IMG_1008.MP4",
                                 make=talking(4, 2, False, w=1280, h=720, fps=30, rotate=90))
    C["broll_portrait"] = add_clip(conn, st, item, "mp4", None, "broll_tay_cam_son.mp4",
                                   make=lambda p: gen_clip(p, 1080, 1920, 30, 6.0, "B-roll: tay cam son", hue=300,
                                                           noise_audio=True))
    C["broll_square"] = add_clip(conn, st, item, "mp4", None, "broll_hop_qua.mp4",
                                 make=lambda p: gen_clip(p, 1440, 1440, 24, 5.0, "B-roll: hop qua", hue=120))
    C["music"] = add_clip(conn, st, item, "mp3", None, "nhac_shop.mp3", kind="music", make=lambda p: run(
        ["ffmpeg", "-y", "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-t", "25", "-i",
         "aevalsrc='0.2*sin(2*PI*220*t)*(0.6+0.4*sin(2*PI*1.5*t))+0.15*sin(2*PI*277*t)+0.1*sin(2*PI*330*t)':s=44100",
         "-ac", "2", "-c:a", "libmp3lame", "-b:a", "128k", p]))
    C["cancel_4k"] = add_clip(conn, st, st["cancel_item"], "mov", None, "IMG_HUY.MOV",
                              make=lambda p: gen_clip(p, 2160, 3840, 60, 20.0, "Huy", codec="hevc", noise_audio=True))
    # two jobs that a crashed worker left 'running' 10 minutes ago
    st["stale_requeue"], st["stale_fail"] = str(uuid.uuid4()), str(uuid.uuid4())
    for jid, attempts in ((st["stale_requeue"], 1), (st["stale_fail"], 2)):
        conn.execute("""INSERT INTO video_jobs (id, tenant_id, item_id, kind, status, stage, attempts, started_at,
                                                heartbeat_at, created_at)
                        VALUES (%s,%s,%s,'edit','running','listen',%s, now()-interval '11 min',
                                now()-interval '10 min', now()-interval '12 min')""",
                     (jid, st["tenant"], st["empty_item"], attempts))
    os.makedirs(os.path.dirname(STATE), exist_ok=True)
    with open(STATE, "w") as f:
        json.dump(st, f, indent=1)
    print(f"setup done in {time.time() - t0:.0f}s")


# ---------------------------------------------------------------------------
# test driver
# ---------------------------------------------------------------------------
FAILS = []


def check(cond, msg):
    print(("  ok   " if cond else "  FAIL ") + msg)
    if not cond:
        FAILS.append(msg)


def new_job(conn, st, item, kind, options):
    jid = str(uuid.uuid4())
    conn.execute("""INSERT INTO video_jobs (id, tenant_id, item_id, kind, options, created_by)
                    VALUES (%s,%s,%s,%s,%s,%s)""", (jid, st["tenant"], item, kind, Jsonb(options), st["user"]))
    return jid


def wait(conn, jid, timeout=2400, until=("done", "failed", "cancelled")):
    t0, last = time.time(), None
    while time.time() - t0 < timeout:
        j = conn.execute("SELECT * FROM video_jobs WHERE id=%s", (jid,)).fetchone()
        cur = (j["status"], j["stage"], j["progress"])
        if cur != last:
            print(f"    [{time.time() - t0:6.1f}s] {cur}")
            last = cur
        if j["status"] in until:
            return j
        time.sleep(2)
    raise RuntimeError(f"timeout waiting for job {jid}")


def ffprobe(path):
    p = subprocess.run(["ffprobe", "-v", "error", "-print_format", "json", "-show_streams", "-show_format", path],
                       capture_output=True, text=True, check=True)
    return json.loads(p.stdout)


def verify_file(path):
    from vw.media import ebur128
    j = ffprobe(path)
    v = next(s for s in j["streams"] if s["codec_type"] == "video")
    a = next(s for s in j["streams"] if s["codec_type"] == "audio")
    n, d = v["avg_frame_rate"].split("/")
    se = subprocess.run(["ffmpeg", "-hide_banner", "-nostdin", "-i", path, "-af", "ebur128=peak=true", "-f", "null", "-"],
                        capture_output=True, text=True).stderr
    loud = ebur128(se)
    return {"w": v["width"], "h": v["height"], "fps": int(n) / int(d), "codec": v["codec_name"], "profile": v.get("profile"),
            "pix_fmt": v["pix_fmt"], "acodec": a["codec_name"], "sr": int(a["sample_rate"]),
            "lufs": loud["integrated_lufs"], "tp": loud["true_peak_dbfs"], "dur": float(j["format"]["duration"])}


def assert_render(conn, st, job, label):
    r = conn.execute("SELECT * FROM video_renders WHERE job_id=%s", (job["id"],)).fetchone()
    check(r is not None, f"{label}: video_renders row written")
    if not r:
        return None
    base = os.path.join(MEDIA, st["tenant"], str(job["item_id"]), "renders", str(r["id"]))
    check(os.path.exists(base + ".mp4") and os.path.exists(base + ".jpg"), f"{label}: mp4 + jpg exist")
    tmp = [f for f in os.listdir(os.path.dirname(base)) if ".tmp" in f]
    check(not tmp, f"{label}: no temp files left in renders/")
    f = verify_file(base + ".mp4")
    print(f"    file: {f}")
    check(f["w"] == 1080 and f["h"] == 1920, f"{label}: 1080x1920")
    check(abs(f["fps"] - 30) < 0.01, f"{label}: 30 fps")
    check(f["codec"] == "h264" and f["profile"] == "High" and f["pix_fmt"] == "yuv420p", f"{label}: h264 High yuv420p")
    check(f["acodec"] == "aac" and f["sr"] == 48000, f"{label}: aac 48k")
    check(f["lufs"] is not None and abs(f["lufs"] + 14) <= 1.0, f"{label}: loudness {f['lufs']} LUFS within -14±1")
    check(f["tp"] is not None and f["tp"] <= -1.0, f"{label}: true peak {f['tp']} <= -1 dBFS")
    check(f["dur"] <= 92.5, f"{label}: duration {f['dur']:.1f}s <= 92")
    cov = ffprobe(base + ".jpg")["streams"][0]
    check((cov["width"], cov["height"]) == (1080, 1920), f"{label}: cover 1080x1920")
    check(r["checks"].get("ok") is True, f"{label}: worker checks all pass")
    check(abs(r["size_bytes"] - os.path.getsize(base + ".mp4")) == 0, f"{label}: size_bytes matches")
    rv = r["review"]
    check(isinstance(rv, dict) and "notes" in rv and "fixes_applied" in rv, f"{label}: review shape")
    print(f"    edl: {len(r['edl']['segments'])} segments, {r['duration_s']:.1f}s, source={r['edl'].get('source')}, "
          f"music={r['edl'].get('music')}, hook={r['edl'].get('hook_text')!r}")
    print(f"    notes: {r['edl'].get('notes')}")
    print(f"    review: {json.dumps(rv, ensure_ascii=False)[:1200]}")
    return r


def summarize(label, job):
    m = job["metrics"] or {}
    print(f"  {label}: wall {m.get('totals', {}).get('wall_s')}s cpu {m.get('totals', {}).get('cpu_s')}s "
          f"claude ${m.get('claude_usd_total')} server ${m.get('est_server_usd')} footage {m.get('footage_seconds')}s "
          f"output {m.get('output_seconds')}s")
    for k, v in (m.get("stages") or {}).items():
        print(f"      {k:8s} wall {v['wall_s']:7.1f}s  cpu {v['cpu_s']:7.1f}s  rss {v['peak_rss_mb']:7.1f} MB")
    for c in m.get("claude") or []:
        print(f"      claude {c['step']:12s} {c['model']:18s} in {c['input_tokens']:6d} out {c['output_tokens']:6d} ${c['usd']}")


def test():
    st = json.load(open(STATE))
    conn = db()
    report = {}
    from vw.util import MSG_INTERRUPTED, MSG_NO_CLIPS

    print("== stale recovery")
    j1 = wait(conn, st["stale_requeue"], 300, until=("failed", "done"))
    j2 = wait(conn, st["stale_fail"], 300, until=("failed", "done"))
    check(j1["status"] == "failed" and j1["error"] == MSG_NO_CLIPS and j1["attempts"] == 2,
          f"stale job attempts<2 requeued then ran (error={j1['error']!r}, attempts={j1['attempts']})")
    check(j2["status"] == "failed" and j2["error"] == MSG_INTERRUPTED, f"stale job attempts>=2 failed ({j2['error']!r})")
    check(j1["notified_at"] is None, "worker does not set notified_at")

    print("== edit job")
    jid = new_job(conn, st, st["item"], "edit", {"music": "upbeat", "captions": True})
    job = wait(conn, jid)
    check(job["status"] == "done", f"edit done (error={job['error']!r}, detail={(job['metrics'] or {}).get('error_detail', '')[:300]!r})")
    check(job["stage"] == "final" and job["progress"] == 100 and job["finished_at"] is not None, "edit stage/progress/finished_at")
    summarize("edit", job)
    report["edit"] = job["metrics"]
    r1 = assert_render(conn, st, job, "edit")
    bad = conn.execute("SELECT status, probe FROM video_clips WHERE id=%s", (st["clips"]["corrupt"],)).fetchone()
    check(bad["status"] == "failed", "corrupt clip marked failed")
    probes = {k: conn.execute("SELECT status, probe FROM video_clips WHERE id=%s", (v,)).fetchone()
              for k, v in st["clips"].items()}
    p4k = probes["s3_4k_hevc_hdr"]["probe"] or {}
    check(p4k.get("codec") == "hevc" and p4k.get("hdr") is True and abs(p4k.get("fps", 0) - 60) < 1,
          f"4K HEVC HLG probe stored ({p4k.get('codec')}, hdr={p4k.get('hdr')}, fps={p4k.get('fps')})")
    prot = probes["s4t2_rotated"]["probe"] or {}
    check((prot.get("display_w"), prot.get("display_h")) == (720, 1280), f"rotated clip display dims {prot.get('display_w')}x{prot.get('display_h')}")
    check((probes["s2_landscape_vfr"]["probe"] or {}).get("has_audio") is False, "landscape clip has no audio (silence added)")
    check(all(p["status"] == "ready" for k, p in probes.items() if k not in ("corrupt", "music")), "other clips stay ready")
    item = conn.execute("SELECT status FROM content_items WHERE id=%s", (st["item"],)).fetchone()
    check(item["status"] == "edited", "content_items.status -> edited")
    if r1:
        check(r1["edl"]["music"] == "upbeat" and r1["edl"]["captions"] is True, "edit EDL keeps music/captions options")
        scenes = [s["scene"] for s in r1["edl"]["segments"] if s["scene"] is not None]
        check(scenes == sorted(scenes), f"scenes in script order {scenes}")
        used = {s["clip_id"] for s in r1["edl"]["segments"]}
        check(st["clips"]["corrupt"] not in used, "corrupt clip not used")
    n_usage = conn.execute("SELECT count(*) AS n FROM ai_usage WHERE turn_id=%s AND feature='video'", (jid,)).fetchone()["n"]
    if AI:
        check(n_usage >= 2, f"ai_usage rows for edit job: {n_usage}")
        check(r1 and r1["edl"].get("source") in ("ai", "ai_fixed"), f"edit used AI EDL ({r1 and r1['edl'].get('source')})")
    else:
        check(n_usage == 0, "no ai_usage rows when VIDEO_NO_AI=1")

    print("== revise job")
    jid = new_job(conn, st, st["item"], "revise",
                  {"feedback": "Bỏ phần zoom, đổi chữ mở đầu thành 'Son lì không khô môi'"})
    job = wait(conn, jid)
    check(job["status"] == "done", f"revise done (error={job['error']!r})")
    summarize("revise", job)
    report["revise"] = job["metrics"]
    r2 = assert_render(conn, st, job, "revise")
    st_m = (job["metrics"] or {}).get("stages", {})
    check("draft" not in st_m and "check" not in st_m and "look" not in st_m, "revise skips look/draft/check")
    if r2:
        check(r2["edl"]["music"] == "upbeat", "revise reuses previous music option")
        if AI:
            zooms = sum(len(s["zooms"]) for s in r2["edl"]["segments"])
            check(zooms == 0, f"revise removed zooms ({zooms} left)")
            check("không khô môi" in r2["edl"]["hook_text"].lower(), f"revise changed hook ({r2['edl']['hook_text']!r})")
            n_usage = conn.execute("SELECT count(*) AS n FROM ai_usage WHERE turn_id=%s", (jid,)).fetchone()["n"]
            check(n_usage >= 1, f"ai_usage rows for revise: {n_usage}")

    print("== render job (hand-edited EDL)")
    base = (r2 or r1)["edl"]
    edl = json.loads(json.dumps(base))
    if len(edl["segments"]) > 2:
        del edl["segments"][-2]
    edl["segments"][0]["caption_lines"] = [{"text": "Son lì mà không hề khô môi"}, {"text": "có thật không mọi người?"}]
    edl["hook_text"] = "Thử son Velvet Rosé"
    edl["cta_text"] = "Inbox shop ngay nhé"
    edl["music_volume"] = 0.12
    jid = new_job(conn, st, st["item"], "render", {"edl": edl, "music": st["clips"]["music"], "captions": True})
    job = wait(conn, jid)
    check(job["status"] == "done", f"render done (error={job['error']!r})")
    summarize("render", job)
    report["render"] = job["metrics"]
    r3 = assert_render(conn, st, job, "render")
    if r3:
        e3 = r3["edl"]
        check(e3["hook_text"] == "Thử son Velvet Rosé" and e3["cta_text"] == "Inbox shop ngay nhé", "render keeps edited texts")
        check(len(e3["segments"]) == len(edl["segments"]), "render keeps removed segment removed")
        check(e3["music"] == st["clips"]["music"] and abs(e3["music_volume"] - 0.12) < 1e-6, "render uses user music + volume")
        check(e3["segments"][0]["caption_lines"][0]["text"] == "Son lì mà không hề khô môi", "render keeps edited caption")
    check(conn.execute("SELECT count(*) AS n FROM ai_usage WHERE turn_id=%s", (jid,)).fetchone()["n"] == 0,
          "render job makes no Claude calls")

    print("== render job with invalid EDL")
    bad_edl = json.loads(json.dumps(edl))
    bad_edl["segments"][0]["clip_id"] = str(uuid.uuid4())
    bad_edl["segments"][0]["out"] = 9999
    jid = new_job(conn, st, st["item"], "render", {"edl": bad_edl})
    job = wait(conn, jid, 600)
    check(job["status"] == "failed" and (job["error"] or "").startswith("Bản dựng chỉnh tay chưa hợp lệ"),
          f"invalid EDL rejected ({job['error']!r})")
    check("error_detail" in (job["metrics"] or {}), "technical detail in metrics.error_detail")

    print("== cancellation")
    jid = new_job(conn, st, st["cancel_item"], "edit", {"music": "calm"})
    t0 = time.time()
    while time.time() - t0 < 300:
        j = conn.execute("SELECT status, stage FROM video_jobs WHERE id=%s", (jid,)).fetchone()
        if j["status"] == "running":
            break
        time.sleep(0.5)
    time.sleep(4)
    conn.execute("UPDATE video_jobs SET status='cancelled' WHERE id=%s", (jid,))
    tc = time.time()
    follow = new_job(conn, st, st["empty_item"], "edit", {})
    jf = wait(conn, follow, 600)
    j = conn.execute("SELECT * FROM video_jobs WHERE id=%s", (jid,)).fetchone()
    print(f"    cancel -> next job finished after {time.time() - tc:.1f}s; cancelled job stage={j['stage']}")
    check(j["status"] == "cancelled", "cancelled job stays cancelled")
    check(j["finished_at"] is not None, "cancelled job has finished_at")
    cs = conn.execute("SELECT status FROM video_clips WHERE id=%s", (st["clips"]["cancel_4k"],)).fetchone()["status"]
    check(cs == "ready", f"cancelling does not mark the clip failed ({cs})")
    check(conn.execute("SELECT count(*) AS n FROM video_renders WHERE item_id=%s", (st["cancel_item"],)).fetchone()["n"] == 0,
          "no render for cancelled job")
    check(jf["status"] == "failed" and jf["error"] == MSG_NO_CLIPS, f"no-clips job fails with {jf['error']!r}")
    check(time.time() - tc < 60, "worker stopped the cancelled job promptly")

    print("\n== summary")
    for k in ("edit", "revise", "render"):
        m = report.get(k) or {}
        print(f"{k}: " + json.dumps({"stages": m.get("stages"), "totals": m.get("totals"),
                                       "claude_usd_total": m.get("claude_usd_total"), "est_server_usd": m.get("est_server_usd"),
                                       "footage_seconds": m.get("footage_seconds"), "output_seconds": m.get("output_seconds"),
                                       "claude": m.get("claude")}, ensure_ascii=False))
    print(f"\n{len(FAILS)} failure(s)")
    for f in FAILS:
        print("  -", f)
    sys.exit(1 if FAILS else 0)


if __name__ == "__main__":
    sys.path.insert(0, "/app")
    {"setup": setup, "test": test}[sys.argv[1]]()

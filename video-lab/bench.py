#!/usr/bin/env python3
"""Resource/cost benchmark for the planned auto video editing pipeline.

Runs inside the videolab Docker image. Every heavy subprocess is wrapped in
/usr/bin/time -v so each step records wall time, CPU-seconds (user+sys) and
peak RSS. Steps are resumable: a finished step is skipped unless --force.

Layout:
  /lab/results/<run>/metrics.json      raw numbers (the source of truth)
  /lab/results/<run>/*.json            transcripts, EDL, LLM replies
  /lab/results/<run>/sample-*.mp4      draft + final render to watch
  /cache/work/<run>/                    heavy intermediates (raw, normalized, frames)
"""
import argparse
import asyncio
import base64
import difflib
import glob
import hashlib
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import unicodedata
from datetime import datetime, timezone

LAB = "/lab"
CACHE = "/cache"
SECRETS_ENV = "/secrets/.env"
FONT_FILE = "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf"
CAPTION_FONT = "Be Vietnam Pro ExtraBold"
FPS = 30
VOICE = "vi-VN-HoaiMyNeural"
LLM_MODEL = "claude-opus-5-5"
LLM_URL = "https://api.anthropic.com/v1/messages"
LLM_CALL_BUDGET = 6

# ---------------------------------------------------------------------------
# The script the shop owner "records". Two sentences per shot; the text is the
# ground truth for WER. Numbers are spelled out the way they are spoken.
# ---------------------------------------------------------------------------
PRODUCT_BRIEF = (
    "Shop: Mộc Lan Cosmetics (mỹ phẩm, bán online qua Facebook và TikTok). "
    "Sản phẩm: son kem lì Velvet Rosé, màu đỏ gạch, vỏ bọc nhung, đầu cọ thon. "
    "Giá 189.000đ. Khuyến mãi tuần này: tặng kèm 1 son dưỡng mini cho đơn đặt sớm. "
    "Điểm nổi bật theo kho tri thức của shop: chất son mềm, lên màu chuẩn sau 1 lớp, "
    "không lộ vân môi, giữ màu khoảng 4 tiếng khi ăn uống nhẹ, không gây khô môi. "
    "Yêu cầu: video review chân thật 45-60 giây, khổ dọc cho TikTok/Reels, chủ shop tự quay bằng điện thoại, "
    "có hook 3 giây đầu và CTA nhắn tin cho shop. Không hứa hẹn quá đà."
)

SCRIPT = [
    {"id": "S1", "type": "nói trước camera (hook)",
     "line": ["Son lì mà không hề khô môi, có thật không mọi người?",
              "Hôm nay em thử luôn cây son kem Velvet Rosé mới về của shop cho mọi người xem nhé."]},
    {"id": "S2", "type": "nói trước camera (vấn đề)",
     "line": ["Chắc nhiều chị em cũng giống em, cứ đánh son lì là một lúc sau môi khô căng, bong da.",
              "Nên trước giờ em khá ngại dùng son lì."]},
    {"id": "S3", "type": "cận sản phẩm",
     "line": ["Đây là cây son kem màu đỏ gạch, vỏ bọc nhung cầm rất chắc tay.",
              "Đầu cọ thon và mảnh, kẻ viền môi rất dễ, không bị lem ra ngoài."]},
    {"id": "S4", "type": "dùng thử",
     "line": ["Giờ em đánh thử một lớp nha.",
              "Chất son mềm, lướt rất êm, chỉ một lớp mỏng là lên màu chuẩn rồi, môi không hề bị lộ vân."]},
    {"id": "S5", "type": "kết quả sau 4 tiếng",
     "line": ["Còn đây là sau bốn tiếng em đi làm, ăn trưa và uống nước bình thường.",
              "Màu son vẫn còn khoảng tám mươi phần trăm, môi vẫn mềm, không thấy khô."]},
    {"id": "S6", "type": "giá và ưu đãi",
     "line": ["Giá của cây son này là một trăm tám mươi chín nghìn.",
              "Tuần này shop đang tặng kèm một cây son dưỡng mini cho mọi người đặt hàng sớm nha."]},
    {"id": "S7", "type": "kêu gọi hành động",
     "line": ["Mọi người muốn em tư vấn màu hợp với làn da của mình thì nhắn tin cho shop nhé.",
              "Cảm ơn mọi người đã xem video, hẹn gặp lại ở video sau."]},
]

# Video look per shot: (lavfi source, base colour for the text box)
SOURCES = [
    "testsrc2=s=1140x1990:r=30",
    "gradients=s=1140x1990:r=30:speed=0.015:c0=0xE0607E:c1=0x3A1C71:c2=0xFFAF7B:n=3",
    "life=s=570x995:r=30:mold=10:ratio=0.12:death_color=#401020:life_color=#F0A0B0,scale=1140:1990:flags=neighbor",
    "testsrc2=s=1140x1990:r=30,hue=h=60",
    "gradients=s=1140x1990:r=30:speed=0.02:c0=0x2193B0:c1=0x6DD5ED:c2=0xF7797D:n=3",
    "cellauto=s=1140x1990:r=30:rule=30:random_fill_ratio=0.5,colorchannelmixer=rr=0.9:gg=0.4:bb=0.5",
    "testsrc2=s=1140x1990:r=30,hue=h=200",
]

# ---------------------------------------------------------------------------
# Metrics bookkeeping
# ---------------------------------------------------------------------------
M = {}
RUN_DIR = WORK_DIR = None


def save_metrics():
    tmp = os.path.join(RUN_DIR, "metrics.json.tmp")
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(M, f, ensure_ascii=False, indent=1)
    os.replace(tmp, os.path.join(RUN_DIR, "metrics.json"))


def loadavg():
    with open("/proc/loadavg") as f:
        la = f.read().split()
    with open("/proc/uptime") as f:
        up = float(f.read().split()[0])
    return {"load1": float(la[0]), "load5": float(la[1]), "load15": float(la[2]),
            "uptime_s": round(up), "at": datetime.now(timezone.utc).isoformat(timespec="seconds")}


def parse_time_v(path):
    d = {}
    with open(path) as f:
        for line in f:
            line = line.strip()
            if line.startswith("User time (seconds):"):
                d["user"] = float(line.split(":")[-1])
            elif line.startswith("System time (seconds):"):
                d["sys"] = float(line.split(":")[-1])
            elif line.startswith("Maximum resident set size (kbytes):"):
                d["rss_kb"] = int(line.split(":")[-1])
            elif line.startswith("Elapsed (wall clock) time"):
                v = line.split("):")[-1].strip()
                parts = [float(x) for x in v.split(":")]
                s = 0.0
                for p in parts:
                    s = s * 60 + p
                d["wall"] = s
    return d


class Meter:
    """Accumulates /usr/bin/time -v numbers of all subprocesses of one step run."""

    def __init__(self, label=""):
        self.label = label
        self.procs = []
        self.t0 = time.monotonic()
        self.load0 = loadavg()

    def run(self, cmd, env=None, check=True, capture=True):
        fd, tf = tempfile.mkstemp(prefix="timev")
        os.close(fd)
        try:
            p = subprocess.run(["/usr/bin/time", "-v", "-o", tf] + [str(c) for c in cmd],
                               capture_output=capture, text=True, env=env)
            t = parse_time_v(tf)
        finally:
            os.unlink(tf)
        self.procs.append(t)
        if check and p.returncode != 0:
            tail = (p.stderr or "")[-3000:]
            raise RuntimeError(f"command failed ({p.returncode}): {' '.join(map(str, cmd))[:400]}\n{tail}")
        return p

    def result(self, **extra):
        user = sum(p.get("user", 0) for p in self.procs)
        sys_ = sum(p.get("sys", 0) for p in self.procs)
        r = {
            "wall_s": round(time.monotonic() - self.t0, 3),
            "cpu_s": round(user + sys_, 3),
            "user_s": round(user, 3),
            "sys_s": round(sys_, 3),
            "peak_rss_mb": round(max([p.get("rss_kb", 0) for p in self.procs] or [0]) / 1024, 1),
            "n_procs": len(self.procs),
            "load_start": self.load0,
            "load_end": loadavg(),
        }
        r.update(extra)
        return r


def summarize(runs):
    if not runs:
        return {}
    walls = [r["wall_s"] for r in runs]
    cpus = [r["cpu_s"] for r in runs]
    return {
        "n": len(runs),
        "wall_min": min(walls), "wall_median": round(statistics.median(walls), 3),
        "cpu_min": min(cpus), "cpu_median": round(statistics.median(cpus), 3),
        "peak_rss_mb": max(r["peak_rss_mb"] for r in runs),
    }


def step_rec(name):
    return M.setdefault("steps", {}).setdefault(name, {})


def ff(*args):
    return ["ffmpeg", "-y", "-hide_banner", "-nostdin", "-loglevel", "error", *args]


def ffprobe_json(path):
    p = subprocess.run(["ffprobe", "-v", "error", "-print_format", "json", "-show_format", "-show_streams", path],
                       capture_output=True, text=True, check=True)
    return json.loads(p.stdout)


def media_duration(path):
    return float(ffprobe_json(path)["format"]["duration"])


def dir_bytes(path):
    total = 0
    for root, _, files in os.walk(path):
        for f in files:
            fp = os.path.join(root, f)
            if os.path.isfile(fp):
                total += os.path.getsize(fp)
    return total


def wpath(*p):
    return os.path.join(WORK_DIR, *p)


def rpath(*p):
    return os.path.join(RUN_DIR, *p)


def load_json(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def dump_json(obj, path):
    with open(path, "w", encoding="utf-8") as f:
        json.dump(obj, f, ensure_ascii=False, indent=1)


def take_ids():
    return [f"{s['id']}-T{t}" for s in SCRIPT for t in (1, 2)]


# ---------------------------------------------------------------------------
# Text normalisation and WER
# ---------------------------------------------------------------------------
def norm_text(s):
    from num2words import num2words
    s = unicodedata.normalize("NFC", s.lower())
    s = re.sub(r"(\d+)\s*%", r"\1 phần trăm", s)
    s = re.sub(r"(?<=\d)[.,](?=\d{3}\b)", "", s)
    s = re.sub(r"(\d+)\s*k\b", r"\1 nghìn", s)
    s = re.sub(r"\d+", lambda m: num2words(int(m.group()), lang="vi"), s)
    s = s.replace("ngàn", "nghìn")
    s = re.sub(r"[^\w\s]", " ", s)
    return " ".join(s.split())


def wer_report(truth, hyps, ids):
    import jiwer
    refs = [norm_text(truth[i]) for i in ids]
    hs = [norm_text(hyps[i]) for i in ids]
    out = jiwer.process_words(refs, hs)
    return {"wer": round(out.wer, 4), "substitutions": out.substitutions, "deletions": out.deletions,
            "insertions": out.insertions, "ref_words": sum(len(r.split()) for r in refs),
            "cer": round(jiwer.cer(refs, hs), 4)}


# ---------------------------------------------------------------------------
# Step: synthetic phone footage
# ---------------------------------------------------------------------------
def tts_piece(text, out_mp3, engine_rec):
    if os.path.exists(out_mp3) and os.path.getsize(out_mp3) > 1000:
        return
    import edge_tts

    async def go():
        await edge_tts.Communicate(text, VOICE, rate="+4%").save(out_mp3)
    err = None
    for attempt in range(5):
        try:
            asyncio.run(go())
            engine_rec.add(f"edge-tts {VOICE}")
            return
        except Exception as e:
            err = e
            time.sleep(3 * (attempt + 1))
    if err:  # no network -> espeak-ng
        e = err
        print("edge-tts failed, falling back to espeak-ng:", e)
        wav = out_mp3 + ".wav"
        subprocess.run(["espeak-ng", "-v", "vi", "-s", "150", "-w", wav, text], check=True)
        subprocess.run(ff("-i", wav, out_mp3), check=True)
        engine_rec.add("espeak-ng vi (fallback)")


def take_plan(shot, take_no):
    """Returns a list of ('say', text) / ('pause', seconds) items and the spoken truth text."""
    s1, s2 = shot["line"]
    if take_no == 2:
        items = [("pause", 2.2), ("say", s1), ("pause", 0.35), ("say", s2), ("pause", 2.4)]
    else:
        w1 = s1.split()
        partial = " ".join(w1[: max(3, min(6, len(w1) // 2))])
        w2 = s2.split()
        rep = " ".join(w2[:3]).rstrip(",.")
        s2_rep = rep + ", " + s2  # repeated phrase, like a stumble
        items = [("pause", 2.6), ("say", partial + "... ờ... em nói lại nha."), ("pause", 2.0),
                 ("say", s1), ("pause", 1.8), ("say", s2_rep), ("pause", 2.8)]
    truth = " ".join(t for k, t in items if k == "say")
    return items, truth


def make_music(path, seconds=120, sr=48000):
    """Simple royalty-free stand-in music bed: 100 BPM chord pad + bass + hats."""
    import numpy as np
    t = np.arange(int(seconds * sr)) / sr
    beat = 60 / 100
    chords = [(220.0, 261.63, 329.63), (174.61, 220.0, 261.63), (261.63, 329.63, 392.0), (196.0, 246.94, 293.66)]
    out = np.zeros_like(t)
    bar = beat * 4
    for i in range(int(seconds / bar) + 1):
        c = chords[i % 4]
        a, b = int(i * bar * sr), int(min((i + 1) * bar, seconds) * sr)
        if a >= len(t):
            break
        tt = t[a:b] - t[a]
        env = np.minimum(1, tt / 0.3) * np.exp(-tt * 0.25)
        pad = sum(np.sin(2 * np.pi * f * tt) for f in c) / 3
        out[a:b] += 0.18 * env * pad
    for k in range(int(seconds / beat)):
        a = int(k * beat * sr)
        n = int(0.35 * sr)
        tt = np.arange(min(n, len(t) - a)) / sr
        chord = chords[(k // 4) % 4]
        out[a:a + len(tt)] += 0.35 * np.exp(-tt * 9) * np.sin(2 * np.pi * chord[0] / 2 * tt)
        h = int((k + 0.5) * beat * sr)
        hn = min(int(0.05 * sr), len(t) - h)
        if hn > 0:
            out[h:h + hn] += 0.06 * np.random.default_rng(k).standard_normal(hn) * np.exp(-np.arange(hn) / sr * 60)
    out /= np.max(np.abs(out)) * 1.6
    stereo = np.stack([out, out], axis=1)
    pcm = (stereo * 32767).astype("<i2").tobytes()
    import wave
    with wave.open(path, "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(sr)
        w.writeframes(pcm)


def wrap_text(s, width=22):
    words, lines, cur = s.split(), [], ""
    for w in words:
        if len(cur) + len(w) + 1 > width and cur:
            lines.append(cur)
            cur = w
        else:
            cur = (cur + " " + w).strip()
    if cur:
        lines.append(cur)
    return "\n".join(lines)


def step_synth(args):
    import numpy as np
    rec = step_rec("synth")
    os.makedirs(wpath("raw", "tts"), exist_ok=True)
    os.makedirs(wpath("raw", "voice"), exist_ok=True)
    dump_json(SCRIPT, rpath("script.json"))
    engines = set()
    truth = {}
    m = Meter("synth")
    for si, shot in enumerate(SCRIPT):
        for tn in (1, 2):
            tid = f"{shot['id']}-T{tn}"
            items, truth[tid] = take_plan(shot, tn)
            chunks = []
            for kind, val in items:
                if kind == "pause":
                    chunks.append(np.zeros(int(val * 48000), dtype=np.float32))
                    continue
                h = hashlib.sha1((VOICE + val).encode()).hexdigest()[:16]
                mp3 = wpath("raw", "tts", h + ".mp3")
                tts_piece(val, mp3, engines)
                pcm = subprocess.run(["ffmpeg", "-v", "error", "-i", mp3, "-f", "f32le", "-ac", "1", "-ar", "48000", "-"],
                                     capture_output=True, check=True).stdout
                chunks.append(np.frombuffer(pcm, dtype=np.float32))
            voice = np.concatenate(chunks)
            vwav = wpath("raw", "voice", tid + ".wav")
            import wave
            with wave.open(vwav, "wb") as w:
                w.setnchannels(1)
                w.setsampwidth(2)
                w.setframerate(48000)
                w.writeframes((np.clip(voice, -1, 1) * 32767).astype("<i2").tobytes())
            dur = len(voice) / 48000
            txt = wpath("raw", f"{tid}.txt")
            with open(txt, "w", encoding="utf-8") as f:
                f.write(wrap_text(" ".join(shot["line"]), 24))
            label = f"{shot['id']} · Take {tn} · {shot['type']}"
            src = SOURCES[si % len(SOURCES)]
            vf = (
                f"{src},format=yuv420p,"
                # handheld shake: wander the 1080x1920 window inside a larger frame
                f"crop=1080:1920:x='30+22*sin(t*2.1)+9*sin(t*7.3)':y='35+26*sin(t*1.7)+8*sin(t*6.1)',"
                f"noise=alls=9:allf=t,"
                f"drawbox=x=0:y=210:w=1080:h=130:color=black@0.45:t=fill,"
                f"drawtext=fontfile={FONT_FILE}:text='{label}':x=(w-tw)/2:y=250:fontsize=52:fontcolor=white,"
                f"drawtext=fontfile={FONT_FILE}:textfile={txt}:x=(w-tw)/2:y=760:fontsize=62:fontcolor=white:"
                f"box=1:boxcolor=black@0.35:boxborderw=24:line_spacing=18,"
                f"drawtext=fontfile={FONT_FILE}:text='REC %{{pts\\:hms}}':x=60:y=120:fontsize=40:fontcolor=red"
            )
            out = wpath("raw", tid + ".mp4")
            m.run(ff(
                "-f", "lavfi", "-t", f"{dur:.3f}", "-i", vf,
                "-i", vwav,
                "-f", "lavfi", "-t", f"{dur:.3f}", "-i", "anoisesrc=color=pink:amplitude=0.02:sample_rate=48000",
                "-filter_complex",
                "[1:a]highpass=f=90,volume=0.55[v];[2:a]lowpass=f=6000[n];"
                "[v][n]amix=inputs=2:duration=first:normalize=0,aformat=channel_layouts=stereo[a]",
                "-map", "0:v", "-map", "[a]",
                "-c:v", "libx264", "-preset", "faster", "-profile:v", "high", "-pix_fmt", "yuv420p",
                "-b:v", "12M", "-maxrate", "14M", "-bufsize", "24M", "-g", "30",
                "-c:a", "aac", "-b:a", "192k", "-ar", "48000", "-t", f"{dur:.3f}", out))
            print(f"  synth {tid} {dur:.1f}s")
    dump_json(truth, rpath("truth.json"))
    music = wpath("music.wav")
    make_music(music)
    durs = {t: media_duration(wpath("raw", t + ".mp4")) for t in take_ids()}
    # rough SNR: first 1.5 s of each take is pure room noise
    noise_db = []
    for t in take_ids()[:4]:
        p = subprocess.run(["ffmpeg", "-hide_banner", "-t", "1.5", "-i", wpath("raw", t + ".mp4"), "-af", "volumedetect",
                            "-f", "null", "-"], capture_output=True, text=True)
        mm = re.search(r"mean_volume: ([-\d.]+)", p.stderr)
        p2 = subprocess.run(["ffmpeg", "-hide_banner", "-i", wpath("raw", t + ".mp4"), "-af", "volumedetect",
                             "-f", "null", "-"], capture_output=True, text=True)
        m2 = re.search(r"mean_volume: ([-\d.]+)", p2.stderr)
        if mm and m2:
            noise_db.append((float(mm.group(1)), float(m2.group(1))))
    rec.update({
        "runs": [m.result()],
        "note": "Generation of the synthetic input itself (not a pipeline cost).",
        "tts_engine": sorted(engines) or ["cached"],
        "takes": len(durs), "take_durations_s": {k: round(v, 2) for k, v in durs.items()},
        "raw_total_s": round(sum(durs.values()), 2),
        "raw_bytes": sum(os.path.getsize(wpath("raw", t + ".mp4")) for t in take_ids()),
        "raw_bitrate_mbps": round(sum(os.path.getsize(wpath("raw", t + ".mp4")) for t in take_ids()) * 8
                                  / sum(durs.values()) / 1e6, 2),
        "noise_vs_overall_mean_db": noise_db,
        "done": True,
    })


# ---------------------------------------------------------------------------
# Step: normalize each take
# ---------------------------------------------------------------------------
def normalize_cmd(src, dst):
    return ff("-i", src,
              "-vf", "scale=1080:1920:force_original_aspect_ratio=decrease,pad=1080:1920:(ow-iw)/2:(oh-ih)/2,"
                     "fps=30,format=yuv420p,setsar=1",
              "-af", "aformat=channel_layouts=stereo,loudnorm=I=-16:TP=-1.5:LRA=11,aresample=48000,"
                     "aformat=sample_rates=48000:channel_layouts=stereo",
              "-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-g", "30",
              "-c:a", "aac", "-b:a", "160k", "-ar", "48000", "-movflags", "+faststart", dst)


def step_normalize(args):
    rec = step_rec("normalize")
    runs = []
    for rep in range(args.reps):
        out_dir = wpath("norm") if rep == 0 else wpath("scratch", "norm")
        os.makedirs(out_dir, exist_ok=True)
        m = Meter("normalize")
        for t in take_ids():
            m.run(normalize_cmd(wpath("raw", t + ".mp4"), os.path.join(out_dir, t + ".mp4")))
        runs.append(m.result(rep=rep))
        print(f"  normalize rep{rep}: wall {runs[-1]['wall_s']}s cpu {runs[-1]['cpu_s']}s")
    shutil.rmtree(wpath("scratch"), ignore_errors=True)
    rec.update({"runs": runs, "summary": summarize(runs),
                "settings": "x264 veryfast CRF20, AAC 160k 48k, single-pass loudnorm -16 LUFS",
                "norm_bytes": dir_bytes(wpath("norm")), "done": True})


# ---------------------------------------------------------------------------
# Step: 16 kHz WAV + silence detection
# ---------------------------------------------------------------------------
def step_audio(args):
    rec = step_rec("audio")
    os.makedirs(wpath("wav"), exist_ok=True)
    runs, silences = [], {}
    for rep in range(args.reps):
        m = Meter("audio")
        for t in take_ids():
            wav = wpath("wav", t + ".wav")
            m.run(ff("-i", wpath("norm", t + ".mp4"), "-vn", "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le", wav))
            p = m.run(["ffmpeg", "-hide_banner", "-nostdin", "-i", wav, "-af", "silencedetect=noise=-32dB:d=0.35",
                       "-f", "null", "-"])
            starts = [float(x) for x in re.findall(r"silence_start: ([\d.]+)", p.stderr)]
            ends = [float(x) for x in re.findall(r"silence_end: ([\d.]+)", p.stderr)]
            dur = media_duration(wav)
            sil = []
            for i, s in enumerate(starts):
                e = ends[i] if i < len(ends) else dur
                sil.append([round(s, 2), round(e, 2)])
            silences[t] = {"duration": round(dur, 3), "silences": sil}
        runs.append(m.result(rep=rep))
    dump_json(silences, rpath("silences.json"))
    rec.update({"runs": runs, "summary": summarize(runs), "wav_bytes": dir_bytes(wpath("wav")),
                "audio_total_s": round(sum(v["duration"] for v in silences.values()), 2), "done": True})


# ---------------------------------------------------------------------------
# Step: ASR with faster-whisper (each run in its own measured process)
# ---------------------------------------------------------------------------
def asr_worker(argv):
    ap = argparse.ArgumentParser()
    ap.add_argument("--model")
    ap.add_argument("--device", default="cpu")
    ap.add_argument("--compute", default="int8")
    ap.add_argument("--out")
    ap.add_argument("--download-only", action="store_true")
    ap.add_argument("--vad", action="store_true")
    ap.add_argument("--prompts", help="json {take_id: initial_prompt}")
    ap.add_argument("wavs", nargs="*")
    a = ap.parse_args(argv)
    prompts = load_json(a.prompts) if a.prompts else {}
    from faster_whisper.utils import download_model
    t0 = time.time()
    path = download_model(a.model, cache_dir=os.path.join(CACHE, "hf", "fw"))
    if a.download_only:
        size = 0
        for root, _, files in os.walk(path):
            for f in files:
                size += os.path.getsize(os.path.realpath(os.path.join(root, f)))
        dump_json({"path": path, "bytes": size, "seconds": round(time.time() - t0, 2)}, a.out)
        return
    vram = {"max_used_mb": None}
    stop = False
    if a.device == "cuda" and shutil.which("nvidia-smi"):
        import threading

        def poll():
            while not stop:
                try:
                    v = subprocess.run(["nvidia-smi", "--query-gpu=memory.used", "--format=csv,noheader,nounits"],
                                       capture_output=True, text=True).stdout.split()[0]
                    vram["max_used_mb"] = max(vram["max_used_mb"] or 0, int(v))
                except Exception:
                    pass
                time.sleep(0.3)
        try:
            vram["before_mb"] = int(subprocess.run(["nvidia-smi", "--query-gpu=memory.used", "--format=csv,noheader,nounits"],
                                                   capture_output=True, text=True).stdout.split()[0])
        except Exception:
            pass
        threading.Thread(target=poll, daemon=True).start()
    from faster_whisper import WhisperModel
    t0 = time.time()
    model = WhisperModel(path, device=a.device, compute_type=a.compute, cpu_threads=os.cpu_count())
    load_s = time.time() - t0
    takes, audio_s = {}, 0.0
    t1 = time.time()
    for w in a.wavs:
        tid = os.path.basename(w)[:-4]
        segs, info = model.transcribe(w, language="vi", word_timestamps=True, beam_size=5, vad_filter=a.vad,
                                      initial_prompt=prompts.get(tid))
        words, texts = [], []
        for s in segs:
            texts.append(s.text.strip())
            for wd in (s.words or []):
                words.append([wd.word.strip(), round(wd.start, 2), round(wd.end, 2), round(wd.probability, 3)])
        audio_s += info.duration
        takes[os.path.basename(w)[:-4]] = {"text": " ".join(texts), "words": words, "duration": round(info.duration, 3)}
    tr_s = time.time() - t1
    stop = True
    dump_json({"model": a.model, "vad": a.vad, "prompted": bool(prompts), "device": a.device, "compute": a.compute, "load_s": round(load_s, 2),
               "transcribe_s": round(tr_s, 2), "audio_s": round(audio_s, 2), "vram": vram, "takes": takes}, a.out)


def run_asr(args, models, device, compute, env=None, tag=""):
    rec = step_rec("asr" + tag)
    truth = load_json(rpath("truth.json"))
    ids = take_ids()
    wavs = [wpath("wav", t + ".wav") for t in ids]
    os.makedirs(rpath("asr"), exist_ok=True)
    res = rec.setdefault("models", {})
    prompt_file = os.path.join(WORK_DIR, "asr_prompts.json")
    dump_json({f"{s['id']}-T{t}": " ".join(s["line"]) for s in SCRIPT for t in (1, 2)}, prompt_file)
    for model in models:
        key = f"{model}/{device}/{compute}"
        base, *flags = model.split("+")
        extra = (["--vad"] if "vad" in flags else []) + (["--prompts", prompt_file] if "prompt" in flags else [])
        if res.get(key, {}).get("done") and model not in args.force:
            print("  skip", key)
            continue
        print("  ASR", key)
        dl_json = os.path.join(WORK_DIR, f"dl-{model}.json")
        md = Meter("download")
        md.run([sys.executable, "/lab/bench.py", "_asr", "--model", base, "--download-only", "--out", dl_json], env=env)
        dl = load_json(dl_json)
        runs = []
        for rep in range(args.reps):
            out = rpath("asr", f"{model}-{device}-{compute}.json")
            m = Meter("asr")
            m.run([sys.executable, "/lab/bench.py", "_asr", "--model", base, "--device", device,
                   "--compute", compute, "--out", out, *extra, *wavs], env=env)
            j = load_json(out)
            r = m.result(rep=rep, load_s=j["load_s"], transcribe_s=j["transcribe_s"], audio_s=j["audio_s"],
                         vram=j.get("vram"))
            r["cpu_s_per_audio_min"] = round(r["cpu_s"] / (j["audio_s"] / 60), 2)
            r["rtf_transcribe"] = round(j["transcribe_s"] / j["audio_s"], 4)
            runs.append(r)
            print(f"    rep{rep}: wall {r['wall_s']}s cpu {r['cpu_s']}s rss {r['peak_rss_mb']}MB "
                  f"load {j['load_s']}s transcribe {j['transcribe_s']}s")
        j = load_json(out)
        hyps = {t: j["takes"][t]["text"] for t in ids}
        res[key] = {
            "download": {"bytes": dl["bytes"], "first_fetch_wall_s": md.result()["wall_s"]},
            "runs": runs, "summary": summarize(runs),
            "cpu_s_per_audio_min_min": min(r["cpu_s_per_audio_min"] for r in runs),
            "cpu_s_per_audio_min_median": round(statistics.median(r["cpu_s_per_audio_min"] for r in runs), 2),
            "load_s_min": min(r["load_s"] for r in runs),
            "rtf_min": min(r["rtf_transcribe"] for r in runs),
            "wer_all": wer_report(truth, hyps, ids),
            "wer_clean_takes": wer_report(truth, hyps, [t for t in ids if t.endswith("T2")]),
            "wer_flub_takes": wer_report(truth, hyps, [t for t in ids if t.endswith("T1")]),
            "sample": {t: hyps[t] for t in ids[:2]},
            "done": True,
        }
        print("    WER", res[key]["wer_all"])
        save_metrics()
    rec["done"] = True


def step_asr(args):
    run_asr(args, args.asr_models, "cpu", "int8")


def step_asr_gpu(args):
    rec = step_rec("asr_gpu")
    libdir = os.path.join(CACHE, "gpulibs")
    if not os.path.isdir(os.path.join(libdir, "nvidia", "cublas")):
        subprocess.run([sys.executable, "-m", "pip", "install", "--quiet", "--target", libdir,
                        "nvidia-cublas-cu12==12.4.5.8", "nvidia-cudnn-cu12==9.1.0.70"], check=True)
    libs = ":".join(glob.glob(os.path.join(libdir, "nvidia", "*", "lib")))
    env = dict(os.environ, LD_LIBRARY_PATH=libs + ":" + os.environ.get("LD_LIBRARY_PATH", ""))
    try:
        run_asr(args, ["large-v3-turbo"], "cuda", "float16", env=env, tag="_gpu")
    except Exception as e:
        rec.update({"error": str(e)[-1500:], "done": True})
        print("GPU ASR failed:", str(e)[-800:])


# ---------------------------------------------------------------------------
# Step: frame sampling for AI vision
# ---------------------------------------------------------------------------
def step_frames(args):
    rec = step_rec("frames")
    raw_s = step_rec("synth")["raw_total_s"]
    variants = {}
    for h in (512, 768):
        runs = []
        for rep in range(args.reps):
            base = wpath("frames", f"h{h}")
            shutil.rmtree(base, ignore_errors=True)
            m = Meter(f"frames{h}")
            for t in take_ids():
                os.makedirs(os.path.join(base, t), exist_ok=True)
                m.run(ff("-i", wpath("norm", t + ".mp4"), "-vf", f"fps=1,scale=-2:{h}", "-q:v", "4",
                         os.path.join(base, t, "%04d.jpg")))
            runs.append(m.result(rep=rep))
        files = sorted(glob.glob(os.path.join(wpath("frames", f"h{h}"), "*", "*.jpg")))
        w = h * 1080 // 1920
        w -= w % 2
        tok = round(w * h / 750)
        n = len(files)
        variants[f"h{h}"] = {
            "runs": runs, "summary": summarize(runs), "frame_w": w, "frame_h": h, "frames": n,
            "bytes": sum(os.path.getsize(f) for f in files),
            "est_tokens_per_frame": tok, "est_tokens_total": tok * n,
            "frames_per_raw_min": round(n / (raw_s / 60), 1),
            "est_cost_usd_opus": round(tok * n * 4 / 1e6, 4),
            "est_cost_usd_sonnet": round(tok * n * 2 / 1e6, 4),
            "est_cost_usd_haiku": round(tok * n * 0.10 / 1e6, 4),
        }
    rec.update({"variants": variants, "raw_total_s": raw_s, "done": True})


# ---------------------------------------------------------------------------
# Claude API (raw HTTP, budgeted)
# ---------------------------------------------------------------------------
def api_key():
    with open(SECRETS_ENV, encoding="utf-8") as f:
        for line in f:
            if line.startswith("ANTHROPIC_API_KEY="):
                return line.split("=", 1)[1].strip().strip('"').strip("'")
    raise RuntimeError("ANTHROPIC_API_KEY not found")


def claude(label, system, content, max_tokens=16000):
    import requests
    calls = M.setdefault("llm_calls", [])
    if len(calls) >= LLM_CALL_BUDGET:
        raise RuntimeError("LLM call budget exhausted")
    entry = {"label": label, "at": datetime.now(timezone.utc).isoformat(timespec="seconds"), "model": LLM_MODEL}
    calls.append(entry)
    save_metrics()
    body = {"model": LLM_MODEL, "max_tokens": max_tokens, "system": system,
            "messages": [{"role": "user", "content": content}], "output_config": {"effort": "medium"}}
    raw = json.dumps(body, ensure_ascii=False).encode()
    entry["request_bytes"] = len(raw)
    headers = {"x-api-key": api_key(), "anthropic-version": "2026-10-21", "content-type": "application/json"}
    t0 = time.time()
    r = requests.post(LLM_URL, data=raw, headers=headers, timeout=900)
    entry["latency_s"] = round(time.time() - t0, 2)
    entry["http_status"] = r.status_code
    if r.status_code != 200:
        entry["error"] = r.text[:1500]
        save_metrics()
        raise RuntimeError(f"Claude API {r.status_code}: {r.text[:500]}")
    j = r.json()
    u = j.get("usage", {})
    entry.update({"input_tokens": u.get("input_tokens"), "output_tokens": u.get("output_tokens"),
                  "stop_reason": j.get("stop_reason"),
                  "cost_usd_opus": round(u.get("input_tokens", 0) * 4e-6 + u.get("output_tokens", 0) * 20e-6, 5)})
    save_metrics()
    if j.get("stop_reason") == "refusal":
        raise RuntimeError("refusal: " + json.dumps(j.get("stop_details")))
    text = "".join(b.get("text", "") for b in j.get("content", []) if b.get("type") == "text")
    with open(rpath(f"llm-{label}.txt"), "w", encoding="utf-8") as f:
        f.write(text)
    return text, entry


def extract_json(text):
    m = re.search(r"```(?:json)?\s*(\{.*\})\s*```", text, re.S)
    s = m.group(1) if m else text[text.find("{"): text.rfind("}") + 1]
    return json.loads(s)


def step_llm_script(args):
    rec = step_rec("llm_script")
    system = ("Bạn là biên kịch video ngắn cho các shop bán hàng online ở Việt Nam. Chỉ dùng thông tin trong brief "
              "(không bịa công dụng, không hứa hẹn quá đà). Trả lời bằng đúng một khối JSON.")
    user = (f"BRIEF:\n{PRODUCT_BRIEF}\n\nHãy viết kịch bản dạng JSON với các khóa: "
            '"title", "hook" (câu nói 3 giây đầu), "shots" (6-8 cảnh, mỗi cảnh có "id" như S1, "type" '
            '(talking_head|product_closeup|broll), "line" (lời thoại tự nhiên, dễ nói), "duration_s", '
            '"camera_note" (hướng dẫn quay cụ thể cho người không chuyên)), "post_caption", "hashtags".')
    text, entry = claude("script", system, [{"type": "text", "text": user}], max_tokens=8000)
    try:
        js = extract_json(text)
        dump_json(js, rpath("llm-script.json"))
        ok = len(js.get("shots", [])) >= 5
    except Exception as e:
        ok = False
        rec["parse_error"] = str(e)
    rec.update({"call": entry, "valid_json": ok, "done": True,
                "note": "Footage uses the fixed SCRIPT in bench.py so WER has stable ground truth."})


def step_llm_vision(args):
    """Take scoring from sampled frames (512 px tall, 1 fps, all takes) in one request."""
    rec = step_rec("llm_vision")
    content = [{"type": "text", "text":
                "Dưới đây là khung hình lấy mẫu 1 giây/khung của từng take (footage tổng hợp để thử nghiệm). "
                "Với mỗi take, chấm điểm 1-5 cho: độ nét, độ ổn định (rung), ánh sáng, chữ/sản phẩm có rõ không; "
                "và nêu giây nào có khung hình tốt nhất để làm ảnh bìa."}]
    n_img = 0
    for t in take_ids():
        files = sorted(glob.glob(os.path.join(wpath("frames", "h512", t), "*.jpg")))
        content.append({"type": "text", "text": f"TAKE {t}: {len(files)} khung, khung thứ k là giây k-1."})
        for fp in files:
            with open(fp, "rb") as f:
                content.append({"type": "image", "source": {"type": "base64", "media_type": "image/jpeg",
                                                             "data": base64.b64encode(f.read()).decode()}})
            n_img += 1
    content.append({"type": "text", "text":
                    'Trả về đúng một khối JSON: {"takes": {"S1-T1": {"sharpness":n,"stability":n,"lighting":n,'
                    '"legibility":n,"best_cover_second":n,"note":"..."}, ...}}. Ngắn gọn.'})
    system = "Bạn là trợ lý dựng video, đánh giá chất lượng hình ảnh footage quay bằng điện thoại."
    text, entry = claude("vision", system, content, max_tokens=8000)
    est = step_rec("frames")["variants"]["h512"]["est_tokens_per_frame"] * n_img
    try:
        dump_json(extract_json(text), rpath("llm-vision.json"))
        ok = True
    except Exception:
        ok = False
    rec.update({"call": entry, "images": n_img, "est_image_tokens": est,
                "actual_input_tokens": entry["input_tokens"],
                "tokens_per_image_actual": round(entry["input_tokens"] / n_img, 1),
                "valid_json": ok, "done": True})


def best_asr_model():
    res = step_rec("asr").get("models", {})
    pref = ["large-v3-turbo/cpu/int8", "large-v3/cpu/int8", "medium/cpu/int8", "small/cpu/int8"]
    done = {k: v for k, v in res.items() if v.get("done")}
    if not done:
        raise RuntimeError("run asr first")
    best = min(done, key=lambda k: (done[k]["wer_all"]["wer"], pref.index(k) if k in pref else 9))
    return best, load_json(rpath("asr", best.replace("/", "-") + ".json"))


def asr_words_compact(words):
    return " ".join(f"{w}@{s:.2f}" for w, s, e, p in words)


def deterministic_edl(asr):
    """Fallback: per shot pick the take whose transcript contains the cleanest full read of the script line."""
    segs = []
    for shot in SCRIPT:
        target = norm_text(" ".join(shot["line"])).split()
        best = None
        for tn in (2, 1):
            tid = f"{shot['id']}-T{tn}"
            words = asr["takes"][tid]["words"]
            toks = [norm_text(w[0]) for w in words]
            for i in range(len(words)):
                if toks[i] != target[0]:
                    continue
                j = min(len(words), i + len(target) + 3)
                sm = difflib.SequenceMatcher(a=toks[i:j], b=target, autojunk=False)
                score = sm.ratio()
                blocks = [b for b in sm.get_matching_blocks() if b.size]
                if not blocks:
                    continue
                last = i + blocks[-1].a + blocks[-1].size - 1
                cand = (score, tn == 2, tid, words[i][1], words[last][2])
                if best is None or cand > best:
                    best = cand
        if best is None:
            tid = f"{shot['id']}-T2"
            words = asr["takes"][tid]["words"]
            best = (0, True, tid, words[0][1], words[-1][2])
        _, _, tid, s, e = best
        segs.append({"shot_id": shot["id"], "take_id": tid, "in": round(max(0, s - 0.12), 2),
                     "out": round(e + 0.22, 2), "zooms": [],
                     "caption_lines": [{"text": l} for l in shot["line"]]})
    # zoom on the hook question and on the price
    s1 = segs[0]
    segs[0]["zooms"] = [{"at": round(s1["in"] + 0.15, 2), "dur": 1.6, "scale": 1.15}]
    segs[5]["zooms"] = [{"at": round(segs[5]["in"] + 1.0, 2), "dur": 2.0, "scale": 1.12}]
    return {"segments": segs, "hook_text": "Son lì mà không khô môi?",
            "cta_text": "Nhắn tin shop để được tư vấn màu", "music_volume": 0.25}


def validate_edl(edl, asr):
    errs = []
    segs = edl.get("segments") or []
    ids = [s.get("shot_id") for s in segs]
    if ids != [s["id"] for s in SCRIPT]:
        errs.append(f"shot order/ids {ids}")
    total = 0
    for s in segs:
        t = s.get("take_id")
        if t not in asr["takes"]:
            errs.append(f"unknown take {t}")
            continue
        dur = asr["takes"][t]["duration"]
        try:
            a, b = float(s["in"]), float(s["out"])
        except Exception:
            errs.append(f"bad in/out {s}")
            continue
        if not (0 <= a < b <= dur + 0.05):
            errs.append(f"{t} in/out {a}-{b} outside 0-{dur}")
        s["out"] = min(b, dur)
        total += b - a
        z2 = []
        for z in s.get("zooms") or []:
            try:
                at, d, sc = float(z["at"]), float(z.get("dur", 1.5)), float(z.get("scale", 1.15))
            except Exception:
                continue
            if a <= at < b:
                z2.append({"at": at, "dur": max(0.5, min(d, 3.0)), "scale": max(1.05, min(sc, 1.3))})
        s["zooms"] = z2
    if not (20 <= total <= 100):
        errs.append(f"total {total:.1f}s")
    return errs, round(total, 2)


def step_llm_edl(args):
    rec = step_rec("llm_edl")
    model_key, asr = best_asr_model()
    sil = load_json(rpath("silences.json"))
    lines = []
    for shot in SCRIPT:
        lines.append(f"{shot['id']} [{shot['type']}]: {' '.join(shot['line'])}")
    takes = []
    for t in take_ids():
        tk = asr["takes"][t]
        takes.append(f"TAKE {t} (dài {tk['duration']:.2f}s; khoảng lặng: "
                     f"{', '.join(f'{a}-{b}' for a, b in sil[t]['silences'])})\n{asr_words_compact(tk['words'])}")
    system = ("Bạn là biên tập viên dựng video ngắn tự động. Bạn nhận kịch bản (shot list) và transcript có mốc "
              "thời gian từng từ của mọi take, rồi xuất ra bản dựng (EDL) dạng JSON. Chỉ dùng hiệu ứng có trong danh sách. "
              "Trả lời bằng đúng một khối JSON, không giải thích thêm.")
    user = (
        "KỊCH BẢN:\n" + "\n".join(lines) + "\n\nTRANSCRIPT (định dạng từ@giây_bắt_đầu, tính theo giây trong take):\n"
        + "\n\n".join(takes)
        + "\n\nYÊU CẦU:\n"
        "- Mỗi cảnh chọn đúng 1 take: take đọc đủ và đúng lời, không vấp, không lặp từ. Có thể lấy đoạn sạch trong take có vấp.\n"
        "- in/out (giây, trong take đó): cắt bỏ khoảng lặng đầu/cuối và phần nói vấp, chừa ~0.1-0.2s trước từ đầu và ~0.2s sau từ cuối.\n"
        "- Tổng thời lượng 45-60 giây. Giữ nguyên thứ tự cảnh S1..S7.\n"
        "- caption_lines: phụ đề tiếng Việt đúng chính tả theo lời thoại thật trong đoạn đã chọn (sửa lỗi nhận dạng giọng nói "
        "dựa vào kịch bản, viết số như lời nói), mỗi dòng 3-7 từ.\n"
        "- Hiệu ứng duy nhất được dùng: punch_zoom (phóng to tức thì rồi trả lại), tối đa 3 lần cả video, ở các ý quan trọng "
        "(hook, kết quả, giá). at = giây trong take, dur 1-2.5s, scale 1.08-1.2.\n"
        "- hook_text: chữ nổi 3 giây đầu, tối đa 28 ký tự. cta_text: chữ màn kết, tối đa 40 ký tự.\n"
        'JSON: {"segments":[{"shot_id":"S1","take_id":"S1-T2","in":1.23,"out":7.89,"reason":"...",'
        '"zooms":[{"at":2.0,"dur":1.5,"scale":1.15}],"caption_lines":[{"text":"..."}]}],'
        '"hook_text":"...","cta_text":"...","music_volume":0.25}'
    )
    text, entry = claude("edl", system, [{"type": "text", "text": user}], max_tokens=16000)
    used, errs, total = "llm", [], None
    try:
        edl = extract_json(text)
        dump_json(edl, rpath("edl-llm.json"))
        errs, total = validate_edl(edl, asr)
    except Exception as e:
        errs = [f"parse: {e}"]
    if errs:
        used = "deterministic"
        edl = deterministic_edl(asr)
        _, total = validate_edl(edl, asr)
    edl["_source"] = used
    edl["_asr_model"] = model_key
    dump_json(edl, rpath("edl-used.json"))
    rec.update({"call": entry, "asr_model_used": model_key, "validation_errors": errs, "edl_used": used,
                "output_duration_s": total, "done": True})


def step_edl_fallback_only(args):
    """Used if the LLM step is skipped: deterministic EDL."""
    model_key, asr = best_asr_model()
    edl = deterministic_edl(asr)
    validate_edl(edl, asr)
    edl["_source"] = "deterministic"
    edl["_asr_model"] = model_key
    dump_json(edl, rpath("edl-used.json"))


# ---------------------------------------------------------------------------
# Render helpers (EDL -> pieces, ASS captions, audio mix, video render)
# ---------------------------------------------------------------------------
def copy_retry(src, dst):
    # Windows bind mounts sometimes refuse to overwrite a file that a scanner has open
    for i in range(10):
        try:
            if os.path.exists(dst):
                os.unlink(dst)
            shutil.copy(src, dst)
            return
        except OSError:
            time.sleep(2)
    shutil.copy(src, dst)


def snap(x):
    return round(round(x * FPS) / FPS, 4)


def build_timeline(edl):
    """Returns segments with snapped in/out, output offsets, and video pieces (zoom splits)."""
    segs, pieces, tpos = [], [], 0.0
    for s in edl["segments"]:
        a, b = snap(float(s["in"])), snap(float(s["out"]))
        zs = sorted(s.get("zooms") or [], key=lambda z: z["at"])
        cuts = [(a, 1.0)]
        for z in zs:
            za, zb = snap(max(a, z["at"])), snap(min(b, z["at"] + z["dur"]))
            if za - a < 0.25:  # avoid a sliver before the punch-in
                za = a
            if b - zb < 0.25:
                zb = b
            if zb - za < 0.3 or za < cuts[-1][0]:
                continue
            if za == cuts[-1][0]:
                cuts.pop()
            cuts.append((za, z["scale"]))
            cuts.append((zb, 1.0))
        cuts.append((b, None))
        for (ca, sc), (cb, _) in zip(cuts, cuts[1:]):
            if cb - ca >= 1 / FPS - 1e-6:
                pieces.append({"take": s["take_id"], "start": ca, "dur": round(cb - ca, 4), "scale": sc})
        segs.append({**s, "in": a, "out": b, "out_start": round(tpos, 4)})
        tpos += b - a
    return segs, pieces, round(tpos, 4)


def align_tokens(tokens, asr_words):
    if not asr_words:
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


def ass_time(t):
    t = max(0, t)
    cs = int(round(t * 100))
    return f"{cs // 360000}:{(cs // 6000) % 60:02d}:{(cs // 100) % 60:02d}.{cs % 100:02d}"


def ass_escape(s):
    return s.replace("\\", "").replace("{", "(").replace("}", ")")


def build_ass(edl, segs, total, asr, path):
    words = []
    for s in segs:
        tk = asr["takes"][s["take_id"]]["words"]
        inside = [w for w in tk if w[1] >= s["in"] - 0.08 and w[2] <= s["out"] + 0.08]
        cap = " ".join(c["text"] for c in (s.get("caption_lines") or []) if c.get("text"))
        aligned = align_tokens(cap.split(), inside) if cap else [(w[0], w[1], w[2]) for w in inside]
        for w, a, b in aligned:
            oa = s["out_start"] + (max(a, s["in"]) - s["in"])
            ob = s["out_start"] + (min(b, s["out"]) - s["in"])
            if ob > oa:
                words.append((w, oa, ob))
    bounds = [s["out_start"] + s["out"] - s["in"] for s in segs]

    def seg_end_at(t):
        return next((x for x in bounds if x > t + 1e-6), bounds[-1] + 2.0)

    chunks, cur = [], []
    for w in words:
        if cur and (len(" ".join(x[0] for x in cur + [w])) > 22 or w[1] - cur[-1][2] > 0.6 or len(cur) >= 5):
            chunks.append(cur)
            cur = []
        cur.append(w)
        if w[0][-1:] in ".?!,":
            chunks.append(cur)
            cur = []
    if cur:
        chunks.append(cur)
    lines = []
    for i, ch in enumerate(chunks):
        start = ch[0][1]
        end = min(ch[-1][2] + 0.25, seg_end_at(ch[-1][1]))
        if i + 1 < len(chunks):
            end = min(end, chunks[i + 1][0][1])
        parts = []
        for k, (w, a, b) in enumerate(ch):
            nxt = ch[k + 1][1] if k + 1 < len(ch) else b
            parts.append(f"{{\\k{max(1, int(round((nxt - a) * 100)))}}}{ass_escape(w)} ")
        lines.append(f"Dialogue: 1,{ass_time(start)},{ass_time(end)},Cap,,0,0,0,,{''.join(parts).strip()}")
    hook = ass_escape(edl.get("hook_text") or "")[:40]
    cta = ass_escape(edl.get("cta_text") or "")[:60]
    if hook:
        lines.append(f"Dialogue: 2,{ass_time(0.05)},{ass_time(min(3.0, total))},Hook,,0,0,0,,{{\\fad(120,200)}}{hook}")
    if cta:
        lines.append(f"Dialogue: 2,{ass_time(total)},{ass_time(total + 2.0)},CTA,,0,0,0,,{{\\fad(200,0)}}{cta}")
    # Safe zones for 1080x1920 (TikTok/Reels/Shorts): keep text out of top ~250 px,
    # bottom ~480 px and right ~160 px. Captions sit with their bottom at y=1340.
    head = f"""[Script Info]
ScriptType: v4.00+
PlayResX: 1080
PlayResY: 1920
WrapStyle: 0
ScaledBorderAndShadow: yes

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Cap,{CAPTION_FONT},78,&H0000E6FF,&H00FFFFFF,&H00000000,&H64000000,0,0,0,0,100,100,0,0,1,6,3,2,110,170,580,1
Style: Hook,{CAPTION_FONT},92,&H00FFFFFF,&H00FFFFFF,&H004B1EDC,&H004B1EDC,0,0,0,0,100,100,0,0,3,18,0,8,110,170,300,1
Style: CTA,{CAPTION_FONT},76,&H00FFFFFF,&H00FFFFFF,&H00000000,&H96000000,0,0,0,0,100,100,0,0,1,6,4,5,110,170,0,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
"""
    with open(path, "w", encoding="utf-8") as f:
        f.write(head + "\n".join(lines) + "\n")
    return [{"start": round(c[0][1], 3),
             "end": round(min(c[-1][2] + 0.25, seg_end_at(c[-1][1]),
                              chunks[i + 1][0][1] if i + 1 < len(chunks) else 1e9), 3),
             "words": [{"w": w, "s": round(x, 3), "e": round(y, 3)} for w, x, y in c]}
            for i, c in enumerate(chunks)], len(words)


def audio_mix(m, edl, segs, total, out_wav):
    T = total + 2.0
    args, fl = [], []
    for i, s in enumerate(segs):
        d = round(s["out"] - s["in"], 4)
        args += ["-ss", f"{s['in']:.4f}", "-t", f"{d:.4f}", "-i", wpath("norm", s["take_id"] + ".mp4")]
        fl.append(f"[{i}:a]atrim=0:{d:.4f},asetpts=PTS-STARTPTS,aformat=sample_rates=48000:channel_layouts=stereo,"
                  f"afade=t=in:d=0.015,afade=t=out:st={max(0, d - 0.03):.4f}:d=0.03[s{i}]")
    n = len(segs)
    args += ["-stream_loop", "-1", "-i", wpath("music.wav")]
    vol = float(edl.get("music_volume") or 0.25)
    vol = max(0.08, min(vol, 0.5))
    fl.append("".join(f"[s{i}]" for i in range(n)) + f"concat=n={n}:v=0:a=1,apad=whole_dur={T:.4f},asplit=2[v1][v2]")
    fl.append(f"[{n}:a]atrim=0:{T:.4f},asetpts=PTS-STARTPTS,volume={vol:.3f},aformat=sample_rates=48000:channel_layouts=stereo[m]")
    fl.append("[m][v2]sidechaincompress=threshold=0.02:ratio=10:attack=15:release=350[duck]")
    fl.append("[v1][duck]amix=inputs=2:duration=first:normalize=0[mix]")
    premix = out_wav + ".premix.wav"
    m.run(ff(*args, "-filter_complex", ";".join(fl), "-map", "[mix]", "-t", f"{T:.4f}",
             "-c:a", "pcm_s16le", "-ar", "48000", premix))
    p = m.run(["ffmpeg", "-hide_banner", "-nostdin", "-i", premix, "-af",
               "loudnorm=I=-14:TP=-1.5:LRA=11:print_format=json", "-f", "null", "-"])
    js = json.loads(p.stderr[p.stderr.rfind("{"): p.stderr.rfind("}") + 1])
    ln = (f"loudnorm=I=-14:TP=-1.5:LRA=11:measured_I={js['input_i']}:measured_TP={js['input_tp']}:"
          f"measured_LRA={js['input_lra']}:measured_thresh={js['input_thresh']}:offset={js['target_offset']}:linear=true")
    m.run(ff("-i", premix, "-af", ln + ",aresample=48000,aformat=sample_rates=48000:channel_layouts=stereo", "-c:a", "pcm_s16le", "-ar", "48000", out_wav))
    os.unlink(premix)
    return js


def render_video(m, pieces, total, ass, audio_wav, out, w, h, vargs):
    T = total + 2.0
    args, fl = [], []
    for i, p in enumerate(pieces):
        args += ["-ss", f"{p['start']:.4f}", "-t", f"{p['dur']:.4f}", "-i", wpath("norm", p["take"] + ".mp4")]
        crop = ""
        if p["scale"] and p["scale"] > 1.0:
            z = p["scale"]
            crop = f"crop=trunc(iw/{z:.3f}/2)*2:trunc(ih/{z:.3f}/2)*2,"
        fl.append(f"[{i}:v]trim=duration={p['dur']:.4f},setpts=PTS-STARTPTS,{crop}scale={w}:{h}:flags=bicubic,"
                  f"setsar=1,fps={FPS},format=yuv420p[p{i}]")
    n = len(pieces)
    fl.append("".join(f"[p{i}]" for i in range(n)) + f"concat=n={n}:v=1:a=0,tpad=stop_mode=clone:stop_duration=2,"
              f"ass=filename={ass}[vout]")
    args += ["-i", audio_wav]
    m.run(ff(*args, "-filter_complex", ";".join(fl), "-map", "[vout]", "-map", f"{n}:a",
             *vargs, "-t", f"{T:.4f}", "-movflags", "+faststart", out))


def load_render_inputs():
    edl = load_json(rpath("edl-used.json"))
    asr = load_json(rpath("asr", edl["_asr_model"].replace("/", "-") + ".json"))
    segs, pieces, total = build_timeline(edl)
    return edl, asr, segs, pieces, total


def step_audio_mix(args):
    rec = step_rec("audio_mix")
    edl, asr, segs, pieces, total = load_render_inputs()
    os.makedirs(wpath("render"), exist_ok=True)
    runs = []
    for rep in range(args.reps):
        m = Meter("audio_mix")
        ln = audio_mix(m, edl, segs, total, wpath("render", "final_audio.wav"))
        runs.append(m.result(rep=rep))
    chunks, n_words = build_ass(edl, segs, total, asr, rpath("captions.ass"))
    n_chunks = len(chunks)
    dump_json({"segments": segs, "pieces": pieces, "total_s": total, "chunks": chunks}, rpath("timeline.json"))
    rec.update({"runs": runs, "summary": summarize(runs), "loudnorm_pass1": ln, "caption_events": n_chunks,
                "caption_words": n_words, "output_duration_s": round(total + 2.0, 2), "pieces": len(pieces),
                "done": True})


def step_render_draft(args):
    rec = step_rec("render_draft")
    edl, asr, segs, pieces, total = load_render_inputs()
    runs = []
    out = wpath("render", "draft.mp4")
    for rep in range(args.reps):
        m = Meter("draft")
        render_video(m, pieces, total, rpath("captions.ass"), wpath("render", "final_audio.wav"), out, 540, 960,
                     ["-c:v", "libx264", "-preset", "veryfast", "-crf", "28", "-pix_fmt", "yuv420p",
                      "-c:a", "aac", "-b:a", "128k", "-ar", "48000"])
        runs.append(m.result(rep=rep))
        print(f"  draft rep{rep}: wall {runs[-1]['wall_s']} cpu {runs[-1]['cpu_s']}")
    copy_retry(out, rpath("sample-draft.mp4"))
    rec.update({"runs": runs, "summary": summarize(runs), "bytes": os.path.getsize(out),
                "settings": "540x960 x264 veryfast CRF28, AAC 128k", "output_s": round(total + 2, 2), "done": True})


def step_render_final(args):
    rec = step_rec("render_final")
    edl, asr, segs, pieces, total = load_render_inputs()
    presets = rec.setdefault("presets", {})
    for preset in args.presets:
        if presets.get(preset, {}).get("done") and "render_final" not in args.force:
            continue
        out = wpath("render", f"final-{preset}.mp4")
        runs = []
        for rep in range(args.reps):
            m = Meter("final")
            render_video(m, pieces, total, rpath("captions.ass"), wpath("render", "final_audio.wav"), out, 1080, 1920,
                         ["-c:v", "libx264", "-preset", preset, "-profile:v", "high", "-pix_fmt", "yuv420p",
                          "-b:v", "9M", "-maxrate", "10M", "-bufsize", "18M", "-g", "60",
                          "-c:a", "aac", "-b:a", "192k", "-ar", "48000"])
            runs.append(m.result(rep=rep))
            print(f"  final {preset} rep{rep}: wall {runs[-1]['wall_s']} cpu {runs[-1]['cpu_s']}")
        presets[preset] = {"runs": runs, "summary": summarize(runs), "bytes": os.path.getsize(out), "done": True}
        save_metrics()
    keep = "medium" if "medium" in args.presets else args.presets[0]
    copy_retry(wpath("render", f"final-{keep}.mp4"), rpath("sample-final.mp4"))
    rec.update({"kept_preset": keep, "output_s": round(total + 2, 2), "done": True,
                "settings": "1080x1920 30fps x264 High, ABR 9M (maxrate 10M), AAC 192k 48k"})


def ebur128(path):
    p = subprocess.run(["ffmpeg", "-hide_banner", "-nostdin", "-i", path, "-af", "ebur128=peak=true", "-f", "null", "-"],
                       capture_output=True, text=True)
    s = p.stderr[p.stderr.rfind("Summary:"):]
    g = lambda pat: float(re.search(pat, s, re.S).group(1))
    return {"integrated_lufs": g(r"I:\s+([-\d.]+) LUFS"), "lra_lu": g(r"LRA:\s+([-\d.]+) LU"),
            "true_peak_dbfs": g(r"Peak:\s+([-\d.]+) dBFS")}


def step_verify(args):
    rec = step_rec("verify")
    out = {}
    for name in ("sample-final.mp4", "sample-draft.mp4"):
        pth = rpath(name)
        j = ffprobe_json(pth)
        v = next(s for s in j["streams"] if s["codec_type"] == "video")
        a = next(s for s in j["streams"] if s["codec_type"] == "audio")
        fr = v["avg_frame_rate"].split("/")
        info = {
            "container": j["format"]["format_name"], "duration_s": round(float(j["format"]["duration"]), 3),
            "bytes": int(j["format"]["size"]), "total_bitrate_mbps": round(int(j["format"]["bit_rate"]) / 1e6, 2),
            "video": {"codec": v["codec_name"], "profile": v.get("profile"), "w": v["width"], "h": v["height"],
                      "fps": round(int(fr[0]) / int(fr[1]), 3), "pix_fmt": v.get("pix_fmt"),
                      "bitrate_mbps": round(int(v.get("bit_rate", 0)) / 1e6, 2)},
            "audio": {"codec": a["codec_name"], "sample_rate": int(a["sample_rate"]), "channels": a["channels"],
                      "bitrate_kbps": round(int(a.get("bit_rate", 0)) / 1e3)},
            "loudness": ebur128(pth),
        }
        if name == "sample-final.mp4":
            info["checks"] = {
                "1080x1920": v["width"] == 1080 and v["height"] == 1920,
                "30fps": abs(info["video"]["fps"] - 30) < 0.01,
                "h264_high": v["codec_name"] == "h264" and v.get("profile") == "High",
                "aac_48k": a["codec_name"] == "aac" and int(a["sample_rate"]) == 48000,
                "bitrate_8_12mbps": 7.5 <= info["video"]["bitrate_mbps"] <= 12.5,
                "loudness_-14_pm1": abs(info["loudness"]["integrated_lufs"] + 14) <= 1.0,
                "true_peak_le_-1": info["loudness"]["true_peak_dbfs"] <= -1.0,
            }
        out[name] = info
    rec.update({"files": out, "done": True})


def step_llm_qa(args):
    rec = step_rec("llm_qa")
    edl, asr, segs, pieces, total = load_render_inputs()
    draft = rpath("sample-draft.mp4")
    T = total + 2.0
    ts = [0.8, 2.0] + [round(3 + k * (T - 5) / 8, 2) for k in range(9)] + [round(T - 0.8, 2)]
    os.makedirs(wpath("qa"), exist_ok=True)
    m = Meter("qa_frames")
    content = []
    for k, t in enumerate(ts):
        fp = wpath("qa", f"{k:02d}.jpg")
        m.run(ff("-ss", f"{t:.2f}", "-i", draft, "-frames:v", "1", "-q:v", "3", fp))
        with open(fp, "rb") as f:
            content.append({"type": "text", "text": f"Khung tại {t:.1f}s:"})
            content.append({"type": "image", "source": {"type": "base64", "media_type": "image/jpeg",
                                                         "data": base64.b64encode(f.read()).decode()}})
    cap = "\n".join(f"{s['shot_id']}: " + " ".join(c["text"] for c in s.get("caption_lines") or []) for s in segs)
    script = "\n".join(f"{s['id']}: {' '.join(s['line'])}" for s in SCRIPT)
    content.append({"type": "text", "text":
                    f"Đây là 12 khung hình của bản nháp (540x960) dài {T:.1f}s, footage tổng hợp để thử nghiệm.\n"
                    f"KỊCH BẢN:\n{script}\n\nPHỤ ĐỀ TRONG BẢN DỰNG:\n{cap}\n\nHook: {edl.get('hook_text')} | CTA: {edl.get('cta_text')}\n\n"
                    "Kiểm tra theo checklist: (1) 3 giây đầu có hook rõ; (2) đúng thứ tự và đủ ý kịch bản; (3) phụ đề khớp lời, "
                    "đúng chính tả, đúng tên sản phẩm và giá; (4) chữ không che chủ thể, nằm trong vùng an toàn (tránh mép dưới "
                    "~25%, mép phải ~15%, mép trên ~13%); (5) có CTA cuối; (6) nhịp không lê thê; (7) không có lời hứa quá đà.\n"
                    'Trả về đúng một khối JSON: {"items":[{"id":1,"pass":true,"note":"..."}],"overall_pass":true,'
                    '"fixes":[{"segment":"S3","action":"..."}]}'})
    system = "Bạn là người kiểm duyệt chất lượng video ngắn bán hàng trước khi giao cho shop."
    text, entry = claude("qa", system, content, max_tokens=8000)
    try:
        verdict = extract_json(text)
        dump_json(verdict, rpath("llm-qa.json"))
        ok = True
    except Exception:
        verdict, ok = None, False
    rec.update({"call": entry, "frames": len(ts), "frame_size": "540x960", "frame_extract": m.result(),
                "est_image_tokens": round(len(ts) * 540 * 960 / 750), "valid_json": ok,
                "overall_pass": (verdict or {}).get("overall_pass"), "done": True})


def step_disk(args):
    rec = step_rec("disk")
    d = {
        "raw_footage": sum(os.path.getsize(wpath("raw", t + ".mp4")) for t in take_ids()),
        "tts_and_voice_inputs": dir_bytes(wpath("raw", "tts")) + dir_bytes(wpath("raw", "voice")),
        "normalized": dir_bytes(wpath("norm")),
        "wav16k": dir_bytes(wpath("wav")),
        "frames_512": dir_bytes(wpath("frames", "h512")),
        "frames_768": dir_bytes(wpath("frames", "h768")),
        "render_intermediates": dir_bytes(wpath("render")) - sum(
            os.path.getsize(f) for f in glob.glob(wpath("render", "final-*.mp4"))),
        "final_all_presets": sum(os.path.getsize(f) for f in glob.glob(wpath("render", "final-*.mp4"))),
        "sample_final": os.path.getsize(rpath("sample-final.mp4")),
        "sample_draft": os.path.getsize(rpath("sample-draft.mp4")),
        "asr_json": dir_bytes(rpath("asr")),
    }
    hf = os.path.join(CACHE, "hf", "fw")
    d["whisper_models_cache"] = dir_bytes(hf) if os.path.isdir(hf) else 0
    rec.update({"bytes": d, "done": True})


STEPS = [
    ("synth", step_synth), ("normalize", step_normalize), ("audio", step_audio), ("asr", step_asr),
    ("frames", step_frames), ("llm_script", step_llm_script), ("llm_vision", step_llm_vision),
    ("llm_edl", step_llm_edl), ("audio_mix", step_audio_mix), ("render_draft", step_render_draft),
    ("llm_qa", step_llm_qa), ("render_final", step_render_final), ("verify", step_verify), ("disk", step_disk),
]
OPTIONAL = {"asr_gpu": step_asr_gpu, "edl_fallback": step_edl_fallback_only}


def meta():
    cpu = ""
    with open("/proc/cpuinfo") as f:
        for line in f:
            if line.startswith("model name"):
                cpu = line.split(":", 1)[1].strip()
                break
    with open("/proc/meminfo") as f:
        mem = int(f.readline().split()[1]) // 1024
    ffv = subprocess.run(["ffmpeg", "-version"], capture_output=True, text=True).stdout.splitlines()[0]
    import faster_whisper
    import ctranslate2
    return {"cpu_model": cpu, "nproc": os.cpu_count(), "mem_mb": mem, "ffmpeg": ffv,
            "faster_whisper": faster_whisper.__version__, "ctranslate2": ctranslate2.__version__,
            "python": sys.version.split()[0], "host_note": os.environ.get("HOST_NOTE", "")}


def main():
    global RUN_DIR, WORK_DIR, M
    if len(sys.argv) > 1 and sys.argv[1] == "_asr":
        return asr_worker(sys.argv[2:])
    ap = argparse.ArgumentParser()
    ap.add_argument("--run", help="run id (folder under results/); default: latest or new")
    ap.add_argument("--new", action="store_true")
    ap.add_argument("--steps", default="all", help="comma list, 'all', or optional: asr_gpu, edl_fallback")
    ap.add_argument("--force", default="", help="comma list of steps (or whisper model names) to redo")
    ap.add_argument("--reps", type=int, default=2)
    ap.add_argument("--asr-models", default="small,medium,large-v3-turbo,large-v3")
    ap.add_argument("--presets", default="veryfast,medium,slow")
    args = ap.parse_args()
    args.force = [x for x in args.force.split(",") if x]
    args.asr_models = [x for x in args.asr_models.split(",") if x]
    args.presets = [x for x in args.presets.split(",") if x]
    results = os.path.join(LAB, "results")
    os.makedirs(results, exist_ok=True)
    latest = os.path.join(results, "LATEST")
    if args.run:
        run_id = args.run
    elif not args.new and os.path.exists(latest):
        run_id = open(latest).read().strip()
    else:
        run_id = datetime.now().strftime("%Y%m%d-%H%M%S")
    RUN_DIR = os.path.join(results, run_id)
    WORK_DIR = os.path.join(CACHE, "work", run_id)
    os.makedirs(RUN_DIR, exist_ok=True)
    os.makedirs(WORK_DIR, exist_ok=True)
    with open(latest, "w") as f:
        f.write(run_id)
    mp = os.path.join(RUN_DIR, "metrics.json")
    M = load_json(mp) if os.path.exists(mp) else {"run_id": run_id}
    M["meta"] = meta()
    save_metrics()
    print("run", run_id)
    wanted = [s for s, _ in STEPS] if args.steps == "all" else args.steps.split(",")
    table = dict(STEPS, **OPTIONAL)
    for name in wanted:
        fn = table[name]
        if step_rec(name).get("done") and name not in args.force and name != "asr":
            print("skip", name)
            continue
        if name.startswith("llm_") and step_rec(name).get("call") and name not in args.force:
            print("skip (already called)", name)
            continue
        print("==", name)
        t0 = time.time()
        try:
            fn(args)
        except Exception as e:
            step_rec(name)["error"] = str(e)[-2000:]
            save_metrics()
            print(f"!! step {name} failed: {e}")
            if name in ("llm_edl",):
                print("   using deterministic EDL")
                step_edl_fallback_only(args)
            elif not name.startswith("llm_"):
                raise
        step_rec(name)["step_wall_s"] = round(time.time() - t0, 1)
        save_metrics()
    print("done", run_id)


if __name__ == "__main__":
    main()

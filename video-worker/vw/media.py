"""ffprobe parsing, normalize filter selection, and ffmpeg helpers for one clip."""
import json
import os
import re
import subprocess

from . import config
from .util import fnum

HDR_TRANSFERS = {"smpte2084", "arib-std-b67"}


def ff(*args, threads=None):
    t = ["-threads", str(threads)] if threads else []
    return ["ffmpeg", "-y", "-hide_banner", "-nostdin", "-loglevel", "error", *args[:-1], *t, args[-1]]


def ffprobe_raw(path, timeout=60):
    p = subprocess.run(["ffprobe", "-v", "error", "-print_format", "json", "-show_format", "-show_streams", path],
                       capture_output=True, text=True, timeout=timeout)
    if p.returncode != 0:
        raise RuntimeError(f"ffprobe failed: {p.stderr[-800:]}")
    return json.loads(p.stdout or "{}")


def _rate(s):
    try:
        a, b = str(s).split("/")
        return float(a) / float(b) if float(b) else 0.0
    except (ValueError, ZeroDivisionError):
        return fnum(s, 0.0)


def _rotation(v):
    rot = 0
    for sd in v.get("side_data_list") or []:
        if "rotation" in sd:
            rot = int(fnum(sd["rotation"], 0))
    tag = (v.get("tags") or {}).get("rotate")
    if tag is not None:
        rot = int(fnum(tag, 0))
    return rot % 360


def parse_probe(j):
    """ffprobe JSON -> compact dict stored in video_clips.probe. Raises ValueError if unusable."""
    streams = j.get("streams") or []
    fmt = j.get("format") or {}
    v = next((s for s in streams if s.get("codec_type") == "video"
              and (s.get("disposition") or {}).get("attached_pic") != 1), None)
    a = next((s for s in streams if s.get("codec_type") == "audio"), None)
    dur = fnum(fmt.get("duration")) or fnum((v or {}).get("duration")) or fnum((a or {}).get("duration")) or 0.0
    out = {"duration": round(dur, 3), "format": fmt.get("format_name", ""),
           "size": int(fnum(fmt.get("size"), 0) or 0), "has_video": v is not None, "has_audio": a is not None}
    if a is not None:
        out["audio_codec"] = a.get("codec_name", "")
        out["sample_rate"] = int(fnum(a.get("sample_rate"), 0) or 0)
        out["channels"] = int(a.get("channels") or 0)
    if v is not None:
        w, h = int(v.get("width") or 0), int(v.get("height") or 0)
        rot = _rotation(v)
        dw, dh = (h, w) if rot in (90, 270) else (w, h)
        sar = v.get("sample_aspect_ratio") or "1:1"
        try:
            sn, sd = [int(x) for x in sar.split(":")]
            if sn > 0 and sd > 0 and sn != sd:
                dw = int(round(dw * sn / sd))
        except ValueError:
            pass
        afr, rfr = _rate(v.get("avg_frame_rate")), _rate(v.get("r_frame_rate"))
        transfer = v.get("color_transfer") or ""
        out.update({
            "codec": v.get("codec_name", ""), "profile": v.get("profile", ""), "pix_fmt": v.get("pix_fmt", ""),
            "width": w, "height": h, "rotation": rot, "display_w": dw, "display_h": dh,
            "fps": round(afr or rfr, 3), "vfr": bool(afr and rfr and abs(afr - rfr) > 0.5),
            "color_transfer": transfer, "color_primaries": v.get("color_primaries") or "",
            "hdr": transfer in HDR_TRANSFERS,
        })
    return out


def layout_for(probe):
    """'fill' (crop to 9:16) for portrait close to 9:16, otherwise 'blur' (fit over blurred copy)."""
    w, h = probe.get("display_w") or 0, probe.get("display_h") or 0
    if not w or not h:
        return "fill"
    return "fill" if w / h <= 0.65 else "blur"


TONEMAP = ("zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=tonemap=hable:desat=0,"
           "zscale=t=bt709:m=bt709:r=tv,format=yuv420p")


def video_filter(probe, w=config.OUT_W, h=config.OUT_H, tonemap=True):
    """filter_complex string from [0:v] to [v] for normalizing one clip (pure; unit tested)."""
    pre = []
    if probe.get("hdr") and tonemap:
        pre.append(TONEMAP)
    # Drop frames first (60 -> 30 fps) so the scalers do half the work; also makes VFR constant.
    pre.append(f"fps={config.FPS}")
    head = "[0:v]" + ",".join(pre)
    if layout_for(probe) == "fill":
        return (f"{head},scale={w}:{h}:force_original_aspect_ratio=increase:flags=bicubic,"
                f"crop={w}:{h},setsar=1,format=yuv420p[v]")
    bw, bh = w // 4, h // 4
    return (f"{head},split=2[bg][fg];"
            f"[bg]scale={bw}:{bh}:force_original_aspect_ratio=increase,crop={bw}:{bh},"
            f"boxblur=luma_radius=12:luma_power=2,eq=brightness=-0.12:saturation=0.85,"
            f"scale={w}:{h}:flags=bilinear,setsar=1[bgb];"
            f"[fg]scale={w}:{h}:force_original_aspect_ratio=decrease:flags=bicubic,setsar=1[fgs];"
            f"[bgb][fgs]overlay=(W-w)/2:(H-h)/2,format=yuv420p[v]")


def normalize_cmd(src, dst, probe, threads=None, tonemap=True):
    """Clip -> 1080x1920 30 fps H.264 + AAC 48k stereo (silence when the clip has none)."""
    dur = probe.get("duration") or 0
    args = ["-i", src]
    fl = video_filter(probe, tonemap=tonemap)
    if probe.get("has_audio"):
        fl += (";[0:a]aresample=48000:async=1:first_pts=0,aformat=sample_rates=48000:channel_layouts=stereo,"
               "loudnorm=I=-16:TP=-1.5:LRA=11,aresample=48000,aformat=sample_rates=48000:channel_layouts=stereo[a]")
        amap = "[a]"
    else:
        args += ["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo"]
        amap = "1:a"
    t = ["-t", f"{dur:.3f}"] if dur > 0 else []
    return ff(*args, "-filter_complex", fl, "-map", "[v]", "-map", amap, *t,
              "-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-g", "30", "-pix_fmt", "yuv420p",
              "-c:a", "aac", "-b:a", "160k", "-ar", "48000", "-ac", "2", "-movflags", "+faststart", dst,
              threads=threads)


def wav16k_cmd(src, dst, threads=None):
    return ff("-i", src, "-vn", "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le", dst, threads=threads)


def parse_silences(stderr, duration):
    starts = [float(x) for x in re.findall(r"silence_start: (-?[\d.]+)", stderr)]
    ends = [float(x) for x in re.findall(r"silence_end: ([\d.]+)", stderr)]
    out = []
    for i, s in enumerate(starts):
        e = ends[i] if i < len(ends) else duration
        out.append([round(max(0.0, s), 2), round(e, 2)])
    return out


def frames_cmd(src, out_dir, threads=None):
    return ff("-i", src, "-vf", f"fps=1,scale=-2:{config.LOOK_FRAME_H}", "-q:v", "5",
              os.path.join(out_dir, "%04d.jpg"), threads=threads)


def music_cmd(src, dst):
    return ff("-i", src, "-vn", "-ac", "2", "-ar", "48000", "-c:a", "pcm_s16le", dst)


def ebur128(stderr):
    s = stderr[stderr.rfind("Summary:"):]

    def g(pat):
        m = re.search(pat, s, re.S)
        return fnum(m.group(1)) if m else None
    return {"integrated_lufs": g(r"I:\s+([-\d.inf]+) LUFS"), "lra_lu": g(r"LRA:\s+([-\d.]+) LU"),
            "true_peak_dbfs": g(r"Peak:\s+([-\d.inf]+) dBFS")}


def verify(path, runner):
    """Technical checks of the final file: dict of name -> bool plus measured values."""
    j = ffprobe_raw(path)
    v = next((s for s in j["streams"] if s["codec_type"] == "video"), {})
    a = next((s for s in j["streams"] if s["codec_type"] == "audio"), {})
    _, _, se = runner.run(["ffmpeg", "-hide_banner", "-nostdin", "-i", path, "-af", "ebur128=peak=true",
                           "-f", "null", "-"])
    loud = ebur128(se)
    fps = _rate(v.get("avg_frame_rate"))
    vb = fnum(v.get("bit_rate"), 0) / 1e6
    lufs, tp = loud["integrated_lufs"], loud["true_peak_dbfs"]
    measured = {
        "duration_s": round(fnum(j["format"].get("duration"), 0), 3), "bytes": int(j["format"].get("size", 0)),
        "width": v.get("width"), "height": v.get("height"), "fps": round(fps, 3), "video_codec": v.get("codec_name"),
        "profile": v.get("profile"), "pix_fmt": v.get("pix_fmt"), "video_mbps": round(vb, 2),
        "audio_codec": a.get("codec_name"), "sample_rate": int(fnum(a.get("sample_rate"), 0) or 0),
        "channels": a.get("channels"), "lufs": lufs, "true_peak_dbfs": tp, "lra_lu": loud["lra_lu"],
    }
    checks = {
        "1080x1920": v.get("width") == 1080 and v.get("height") == 1920,
        "30fps": abs(fps - 30) < 0.01,
        "h264_high": v.get("codec_name") == "h264" and v.get("profile") == "High",
        "yuv420p": v.get("pix_fmt") == "yuv420p",
        "aac_48k": a.get("codec_name") == "aac" and measured["sample_rate"] == 48000,
        "loudness_-14_pm1": lufs is not None and abs(lufs + 14) <= 1.0,
        "true_peak_le_-1": tp is not None and tp <= -1.0,
    }
    return {"ok": all(checks.values()), **checks, "measured": measured}

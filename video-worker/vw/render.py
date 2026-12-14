"""Audio mix (voice + ducked music, 2-pass loudnorm) and video render (pieces, zooms, ASS, end card)."""
import json
import os

from . import config
from .media import ff


def audio_mix_cmd(segs, total, norm_path, music_wav, music_volume, out_wav):
    """Pure: ffmpeg command building the premix (before loudness normalization)."""
    T = total + config.END_CARD_S
    args, fl = [], []
    for i, s in enumerate(segs):
        d = round(s["out"] - s["in"], 4)
        if s.get("keep_audio", True):
            args += ["-ss", f"{s['in']:.4f}", "-t", f"{d:.4f}", "-i", norm_path(s["clip_id"])]
            fl.append(f"[{i}:a]atrim=0:{d:.4f},asetpts=PTS-STARTPTS,aformat=sample_rates=48000:channel_layouts=stereo,"
                      f"apad=whole_dur={d:.4f},afade=t=in:d=0.015,afade=t=out:st={max(0, d - 0.03):.4f}:d=0.03[s{i}]")
        else:
            args += ["-f", "lavfi", "-t", f"{d:.4f}", "-i", "anullsrc=r=48000:cl=stereo"]
            fl.append(f"[{i}:a]atrim=0:{d:.4f},asetpts=PTS-STARTPTS,aformat=sample_rates=48000:channel_layouts=stereo[s{i}]")
    n = len(segs)
    concat = "".join(f"[s{i}]" for i in range(n)) + f"concat=n={n}:v=0:a=1,apad=whole_dur={T:.4f}"
    if music_wav:
        args += ["-stream_loop", "-1", "-i", music_wav]
        vol = max(0.05, min(float(music_volume or 0.25), 0.6))
        fl.append(concat + ",asplit=2[v1][v2]")
        fl.append(f"[{n}:a]atrim=0:{T:.4f},asetpts=PTS-STARTPTS,volume={vol:.3f},"
                  f"afade=t=out:st={max(0, T - 1.2):.3f}:d=1.2,aformat=sample_rates=48000:channel_layouts=stereo[m]")
        fl.append("[m][v2]sidechaincompress=threshold=0.02:ratio=10:attack=15:release=350[duck]")
        fl.append("[v1][duck]amix=inputs=2:duration=first:normalize=0[mix]")
    else:
        fl.append(concat + "[mix]")
    return ff(*args, "-filter_complex", ";".join(fl), "-map", "[mix]", "-t", f"{T:.4f}",
              "-c:a", "pcm_s16le", "-ar", "48000", out_wav)


def _num(v):
    try:
        x = float(v)
        return x if x == x and abs(x) != float("inf") else None
    except (TypeError, ValueError):
        return None


def audio_mix(runner, segs, total, norm_path, music_wav, music_volume, out_wav):
    premix = out_wav + ".premix.wav"
    runner.run(audio_mix_cmd(segs, total, norm_path, music_wav, music_volume, premix))
    _, _, se = runner.run(["ffmpeg", "-hide_banner", "-nostdin", "-i", premix, "-af",
                           "loudnorm=I=-14:TP=-1.5:LRA=11:print_format=json", "-f", "null", "-"])
    try:
        js = json.loads(se[se.rfind("{"): se.rfind("}") + 1])
    except ValueError:
        js = {}
    ii = _num(js.get("input_i"))
    if ii is None or ii < -60:  # silence: nothing to normalize
        os.replace(premix, out_wav)
        return {"silent": True}
    ln = (f"loudnorm=I=-14:TP=-1.5:LRA=11:measured_I={js['input_i']}:measured_TP={js['input_tp']}:"
          f"measured_LRA={js['input_lra']}:measured_thresh={js['input_thresh']}:offset={js['target_offset']}:linear=true")
    runner.run(ff("-i", premix, "-af", ln + ",aresample=48000,aformat=sample_rates=48000:channel_layouts=stereo",
                  "-c:a", "pcm_s16le", "-ar", "48000", out_wav))
    os.unlink(premix)
    return js


def render_cmd(pieces, total, ass_path, audio_wav, out, w, h, vargs, norm_path, threads=None):
    """Pure: ffmpeg command for the video render."""
    T = total + config.END_CARD_S
    args, fl = [], []
    for i, p in enumerate(pieces):
        args += ["-ss", f"{p['start']:.4f}", "-t", f"{p['dur'] + 0.05:.4f}", "-i", norm_path(p["clip_id"])]
        crop = ""
        if p.get("scale") and p["scale"] > 1.0:
            z = p["scale"]
            crop = f"crop=trunc(iw/{z:.3f}/2)*2:trunc(ih/{z:.3f}/2)*2,"
        # tpad guarantees the piece is long enough even when it ends exactly at the clip end
        fl.append(f"[{i}:v]setpts=PTS-STARTPTS,tpad=stop_mode=clone:stop_duration=0.2,"
                  f"trim=duration={p['dur']:.4f},setpts=PTS-STARTPTS,{crop}scale={w}:{h}:flags=bicubic,"
                  f"setsar=1,fps={config.FPS},format=yuv420p[p{i}]")
    n = len(pieces)
    tail = f",ass=filename={ass_path}" if ass_path else ""
    fl.append("".join(f"[p{i}]" for i in range(n)) + f"concat=n={n}:v=1:a=0,"
              f"tpad=stop_mode=clone:stop_duration={config.END_CARD_S + 0.5}{tail}[vout]")
    args += ["-i", audio_wav]
    return ff(*args, "-filter_complex", ";".join(fl), "-map", "[vout]", "-map", f"{n}:a",
              *vargs, "-r", str(config.FPS), "-t", f"{T:.4f}", "-movflags", "+faststart", out, threads=threads)


DRAFT_ARGS = ["-c:v", "libx264", "-preset", "veryfast", "-crf", "28", "-pix_fmt", "yuv420p",
              "-c:a", "aac", "-b:a", "128k", "-ar", "48000"]


def final_args(preset):
    return ["-c:v", "libx264", "-preset", preset, "-profile:v", "high", "-pix_fmt", "yuv420p",
            "-b:v", "9M", "-maxrate", "10M", "-bufsize", "18M", "-g", "60",
            "-c:a", "aac", "-b:a", "192k", "-ar", "48000", "-ac", "2"]


def cover_cmd(norm_mp4, second, out_jpg):
    return ff("-ss", f"{max(0.0, second):.3f}", "-i", norm_mp4, "-frames:v", "1",
              "-vf", f"scale={config.OUT_W}:{config.OUT_H}", "-q:v", "2", "-f", "image2", out_jpg)

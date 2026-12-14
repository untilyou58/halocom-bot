"""One job: prepare -> listen -> look -> edit -> draft -> check -> final (subset per job kind)."""
import base64
import fcntl
import glob
import json
import logging
import math
import os
import shutil
import sys
import threading
import time
import uuid

from . import config, media, prompts, render
from .captions import build_ass, caption_summary
from .claude import Claude, image_block
from .db import DB
from .edl import (LOOK_SCHEMA, QA_SCHEMA, build_timeline, deterministic_edl, edl_duration, edl_schema, from_model,
                  to_model, validate_edl)
from .proc import Meter, Runner
from .util import (Cancelled, JobError, MSG_INTERNAL, MSG_NO_CLIPS, MSG_TOO_LONG, dump_json, fnum, load_json,
                   msg_bad_file)

log = logging.getLogger("vw")

# Progress (start %) of each stage per job kind, roughly proportional to measured wall time.
PLAN = {
    "edit": [("prepare", 1), ("listen", 20), ("look", 45), ("edit", 52), ("draft", 62), ("check", 72), ("final", 78)],
    "revise": [("prepare", 1), ("listen", 15), ("edit", 25), ("final", 40)],
    "render": [("prepare", 1), ("listen", 15), ("final", 20)],
}


def read_secret_file(path):
    try:
        with open(path, encoding="utf-8") as f:
            for line in f:
                if line.startswith("ANTHROPIC_API_KEY="):
                    return line.split("=", 1)[1].strip().strip('"').strip("'")
    except OSError:
        pass
    return ""


def load_settings(db):
    s = db.settings()
    out = {}
    for key, (env, default) in config.DEFAULT_MODELS.items():
        out[key] = (s.get(key) or os.environ.get(env) or default).strip()
    key = s.get("anthropic_api_key") or os.environ.get("ANTHROPIC_API_KEY") or ""
    if not key and config.SECRETS_ENV_FILE:
        key = read_secret_file(config.SECRETS_ENV_FILE)
    out["anthropic_api_key"] = key.strip()
    return out


class Heartbeat(threading.Thread):
    """Own DB connection: writes heartbeat/stage/progress every 15 s, watches for cancellation every 3 s."""

    def __init__(self, job_id):
        super().__init__(daemon=True, name="heartbeat")
        self.job_id = job_id
        self.cancel = threading.Event()
        self.done = threading.Event()
        self.stage, self.progress = "prepare", 1
        self.db = DB()

    def run(self):
        last = time.monotonic()
        while not self.done.wait(3):
            try:
                st = self.db.job_status(self.job_id)
                if st != "running":
                    log.info("job %s is now %s: stopping", self.job_id, st)
                    self.cancel.set()
                if time.monotonic() - last >= config.HEARTBEAT_S:
                    last = time.monotonic()
                    self.db.set_stage(self.job_id, self.stage, self.progress)
            except Exception as e:
                log.warning("heartbeat: %s", e)
        try:
            self.db.conn.close()
        except Exception:
            pass


class Pipeline:
    def __init__(self, db, job, hb):
        self.db, self.job, self.hb = db, job, hb
        self.kind = job["kind"]
        self.opts = job["options"] if isinstance(job["options"], dict) else {}
        self.runner = Runner(hb.cancel)
        self.meter = Meter(self.runner)
        self.settings = load_settings(db)
        tenant, item = str(job["tenant_id"]), str(job["item_id"])
        self.claude = Claude(self.settings["anthropic_api_key"], hb.cancel,
                             lambda step, model, rec: db.ai_usage(tenant, str(job["id"]), model, rec))
        self.item_dir = os.path.join(config.MEDIA_DIR, tenant, item)
        self.work = os.path.join(config.MEDIA_DIR, "work", item)
        self.jobdir = os.path.join(self.work, "jobs", str(job["id"]))
        self.notes = []
        self.extra = {}
        self.ctx = None
        self.footage_s = 0.0
        self.music_wav = None
        self.base_edl = None
        self.review = {}
        self.no_ai = config.NO_AI or not self.settings["anthropic_api_key"]
        self._plan = dict(PLAN[self.kind])
        self._lock = None

    # -- bookkeeping ----------------------------------------------------------
    def stage(self, name):
        self.runner.check()
        self.meter.start(name)
        self.hb.stage, self.hb.progress = name, self._plan[name]
        self.db.set_stage(self.job["id"], name, self._plan[name])
        log.info("job %s: %s", self.job["id"], name)

    def progress_in(self, name, frac):
        names = [n for n, _ in PLAN[self.kind]]
        i = names.index(name)
        p0 = self._plan[name]
        p1 = self._plan[names[i + 1]] if i + 1 < len(names) else 99
        self.hb.progress = int(p0 + (p1 - p0) * max(0.0, min(frac, 1.0)))
        self.meter.sample()

    def cpath(self, cid, *p):
        return os.path.join(self.work, "clips", str(cid), *p)

    def norm(self, cid):
        return self.cpath(cid, "norm.mp4")

    def metrics(self, error_detail=None):
        tot = self.meter.totals()
        # jsonb reorders object keys, so keep the run order explicitly
        m = {"kind": self.kind, "stages": self.meter.stages, "stage_order": list(self.meter.stages), "totals": tot,
             "footage_seconds": round(self.footage_s, 2), "claude": self.claude.summary(),
             "claude_usd_total": self.claude.total_usd(),
             "est_server_usd": round(tot["cpu_s"] * config.SERVER_USD_PER_CPU_S, 5),
             "threads": config.THREADS, "final_preset": config.FINAL_PRESET, "no_ai": self.no_ai,
             "host": os.uname().nodename, **self.extra}
        if error_detail:
            m["error_detail"] = str(error_detail)[-3000:]
        return m

    def lock(self):
        os.makedirs(self.work, exist_ok=True)
        self._lock = open(os.path.join(self.work, ".lock"), "w")
        while True:
            try:
                fcntl.flock(self._lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                self.runner.check()
                time.sleep(1)
        touch = os.path.join(self.work, ".touch")
        with open(touch, "a"):
            pass
        os.utime(touch)

    def close(self):
        self.meter.stop()
        shutil.rmtree(self.jobdir, ignore_errors=True)
        if self._lock:
            try:
                fcntl.flock(self._lock, fcntl.LOCK_UN)
                self._lock.close()
            except OSError:
                pass

    # -- run ------------------------------------------------------------------
    def run(self):
        self.lock()
        os.makedirs(self.jobdir, exist_ok=True)
        self.stage("prepare")
        self.prepare()
        self.stage("listen")
        self.listen()
        if self.kind == "edit":
            self.stage("look")
            self.look()
            self.stage("edit")
            edl = self.edit()
            self.stage("draft")
            draft_inputs = self.draft(edl)
            self.stage("check")
            edl = self.check(edl, draft_inputs)
        elif self.kind == "revise":
            self.stage("edit")
            edl = self.revise()
        else:
            edl = self.manual()
        self.stage("final")
        return self.final(edl)

    # -- prepare ----------------------------------------------------------------
    def prepare(self):
        item = self.db.item(self.job["item_id"])
        if not item:
            raise JobError("Không tìm thấy video này trong lịch nội dung.")
        script = item["script"] if isinstance(item["script"], dict) else {}
        scenes = [s for s in script.get("scenes") or [] if isinstance(s, dict)]
        rows = self.db.clips(self.job["item_id"])
        footage = [r for r in rows if r["kind"] == "clip"]
        musics = {str(r["id"]): r for r in rows if r["kind"] == "music"}
        bad = []
        probes = {}
        for r in footage:
            cid = str(r["id"])
            p = self.probe_clip(r)
            if p is None:
                bad.append(r)
            else:
                probes[cid] = p
        self.footage_s = sum(p["duration"] for p in probes.values())
        if self.footage_s > config.MAX_FOOTAGE_S:
            raise JobError(MSG_TOO_LONG, f"footage {self.footage_s:.0f}s")
        done = 0.0
        ok_rows = []
        for r in footage:
            cid = str(r["id"])
            if cid not in probes:
                continue
            if self.normalize_clip(r, probes[cid]):
                ok_rows.append(r)
            else:
                bad.append(r)
                self.footage_s -= probes.pop(cid)["duration"]
            done += probes.get(cid, {}).get("duration", 0)
            self.progress_in("prepare", done / max(self.footage_s, 1))
        for r in bad:
            self.notes.append(f"Bỏ qua file {r['filename'] or r['id']} vì không đọc được.")
        if not ok_rows:
            if bad:
                raise JobError(msg_bad_file(bad[0]["filename"] or str(bad[0]["id"])), "no decodable clips")
            raise JobError(MSG_NO_CLIPS, "no ready clips")
        if self.kind in ("revise", "render"):
            prev = self.db.latest_render(self.job["item_id"])
            self.base_edl = prev["edl"] if prev and isinstance(prev["edl"], dict) else None
            if self.kind == "render" and not isinstance(self.opts.get("edl"), dict):
                raise JobError("Thiếu bản dựng chỉnh tay để xuất lại.", "options.edl missing")
            if self.kind == "revise" and not self.base_edl:
                raise JobError("Chưa có bản dựng nào để sửa. Hãy dựng video trước.", "no previous render")
        music = self.option("music", "calm")
        self.music_choice = self.resolve_music(music, musics)
        clips = {}
        for k, r in enumerate(ok_rows):
            cid = str(r["id"])
            sc = r["scene"]
            clips[cid] = {"alias": f"c{k + 1}", "duration": probes[cid]["duration"],
                          "scene": sc if isinstance(sc, int) and 0 <= sc < len(scenes) else None,
                          "has_audio": bool(probes[cid].get("has_audio")), "order": k,
                          "filename": r["filename"], "words": [], "silences": [], "look": None}
        self.ctx = {"clips": clips, "scenes": scenes, "script": script, "title": item["title"] or "",
                    "brief": item["brief"] or "", "music_ids": list(musics)}
        self.extra["clips"] = len(clips)
        self.extra["clips_failed"] = len(bad)

    def option(self, key, default):
        if key in self.opts:
            return self.opts[key]
        for src in (self.opts.get("edl") if self.kind == "render" else None, self.base_edl):
            if isinstance(src, dict) and key in src:
                return src[key]
        return default

    def probe_clip(self, r):
        cid = str(r["id"])
        src = os.path.join(self.item_dir, "clips", f"{cid}.{r['ext']}")
        cdir = self.cpath(cid)
        try:
            st = os.stat(src)
        except OSError:
            self.db.clip_failed(cid, {"error": "file missing"})
            return None
        sig = f"{st.st_size}:{st.st_mtime_ns}"
        meta = load_json(os.path.join(cdir, "meta.json"), {}) or {}
        if meta.get("sig") != sig:
            shutil.rmtree(cdir, ignore_errors=True)
            meta = {"sig": sig}
        os.makedirs(cdir, exist_ok=True)
        if "probe" not in meta:
            try:
                p = media.parse_probe(media.ffprobe_raw(src))
            except Exception as e:
                self.db.clip_failed(cid, {"error": f"ffprobe: {str(e)[:300]}"})
                return None
            meta["probe"] = p
            dump_json(meta, os.path.join(cdir, "meta.json"))
            self.db.clip_probe(cid, p)
        p = meta["probe"]
        if not p.get("has_video") or p.get("duration", 0) < 0.3:
            self.db.clip_failed(cid, {**p, "error": "no video stream or too short"})
            return None
        return p

    def normalize_clip(self, r, probe):
        cid = str(r["id"])
        mp = os.path.join(self.cpath(cid), "meta.json")
        meta = load_json(mp, {}) or {}
        if meta.get("norm_ok") and os.path.exists(self.norm(cid)):
            return True
        src = os.path.join(self.item_dir, "clips", f"{cid}.{r['ext']}")
        tmp = self.cpath(cid, "norm.tmp.mp4")
        err = None
        for tonemap in ([True, False] if probe.get("hdr") else [True]):
            try:
                self.runner.run(media.normalize_cmd(src, tmp, probe, threads=config.THREADS, tonemap=tonemap),
                                tick=self.meter.sample)
                meta.update({"norm_ok": True, "tonemap": bool(probe.get("hdr") and tonemap)})
                os.replace(tmp, self.norm(cid))
                # the normalized file is the timeline source: use its real duration
                nd = fnum(media.ffprobe_raw(self.norm(cid))["format"].get("duration"))
                if nd:
                    probe["duration"] = round(min(probe["duration"], nd) if probe["duration"] else nd, 3)
                meta["probe"] = probe
                dump_json(meta, mp)
                return True
            except Cancelled:
                raise
            except Exception as e:
                self.runner.check()
                err = e
                log.warning("normalize %s (tonemap=%s) failed: %s", cid, tonemap, str(e)[-400:])
        self.db.clip_failed(cid, {**probe, "error": f"normalize: {str(err)[-300:]}"})
        return False

    def resolve_music(self, music, musics):
        if music in ("none", "calm", "upbeat"):
            if music != "none":
                path = os.path.join(config.MUSIC_DIR, f"{music}.wav")
                if os.path.exists(path):
                    self.music_wav = path
                else:
                    self.notes.append("Không tìm thấy nhạc nền mặc định.")
                    return "none"
            return music
        r = musics.get(str(music))
        if not r:
            self.notes.append("Nhạc nền đã chọn không còn, video được dựng không có nhạc.")
            return "none"
        cid = str(r["id"])
        src = os.path.join(self.item_dir, "clips", f"{cid}.{r['ext']}")
        dst = os.path.join(self.work, "music", f"{cid}.wav")
        if not os.path.exists(dst):
            os.makedirs(os.path.dirname(dst), exist_ok=True)
            try:
                p = media.parse_probe(media.ffprobe_raw(src))
                if not p.get("has_audio"):
                    raise RuntimeError("no audio stream")
                self.db.clip_probe(cid, p)
                self.runner.run(media.music_cmd(src, dst + ".tmp.wav"))
                os.replace(dst + ".tmp.wav", dst)
            except Cancelled:
                raise
            except Exception as e:
                self.runner.check()
                self.db.clip_failed(cid, {"error": f"music: {str(e)[-300:]}"})
                self.notes.append(f"Không đọc được file nhạc {r['filename'] or cid}, video được dựng không có nhạc.")
                return "none"
        self.music_wav = dst
        return cid

    # -- listen -----------------------------------------------------------------
    def listen(self):
        clips = self.ctx["clips"]
        jobs = []
        for cid, c in clips.items():
            tr = self.cpath(cid, "transcript.json")
            if not c["has_audio"]:
                continue
            wav = self.cpath(cid, "a16k.wav")
            if not os.path.exists(self.cpath(cid, "silences.json")):
                if not os.path.exists(wav):
                    self.runner.run(media.wav16k_cmd(self.norm(cid), wav + ".tmp.wav"))
                    os.replace(wav + ".tmp.wav", wav)
                _, _, se = self.runner.run(["ffmpeg", "-hide_banner", "-nostdin", "-i", wav, "-af",
                                            "silencedetect=noise=-32dB:d=0.35", "-f", "null", "-"])
                dump_json(media.parse_silences(se, c["duration"]), self.cpath(cid, "silences.json"))
            if not os.path.exists(tr):
                if not os.path.exists(wav):
                    self.runner.run(media.wav16k_cmd(self.norm(cid), wav + ".tmp.wav"))
                    os.replace(wav + ".tmp.wav", wav)
                jobs.append({"wav": wav, "out": tr})
        if jobs:
            jf = os.path.join(self.jobdir, "asr-jobs.json")
            dump_json(jobs, jf)
            n = len(jobs)

            def tick():
                self.progress_in("listen", sum(os.path.exists(j["out"]) for j in jobs) / n)
            cmd = [sys.executable, "-m", "vw.asr", "--model", config.WHISPER_MODEL, "--cache", config.WHISPER_CACHE,
                   "--threads", config.THREADS, "--prompt", (self.ctx["title"] or "")[:100], "--jobs", jf]
            try:
                self.runner.run(cmd, tick=tick, env=dict(os.environ, PYTHONPATH=os.path.dirname(os.path.dirname(__file__))))
            except Cancelled:
                raise
            except Exception as e:
                self.runner.check()
                raise JobError(MSG_INTERNAL, f"asr: {e}")
        for cid, c in clips.items():
            tr = load_json(self.cpath(cid, "transcript.json"), {}) or {}
            c["words"] = [w for w in tr.get("words") or [] if w[1] < c["duration"] + 0.1]
            c["silences"] = load_json(self.cpath(cid, "silences.json"), []) or []
            c["look"] = load_json(self.cpath(cid, "look.json"))

    # -- look -------------------------------------------------------------------
    def frames(self, cid):
        d = self.cpath(cid, "frames")
        if not os.path.exists(os.path.join(d, ".done")):
            shutil.rmtree(d, ignore_errors=True)
            os.makedirs(d)
            self.runner.run(media.frames_cmd(self.norm(cid), d, threads=config.THREADS))
            open(os.path.join(d, ".done"), "w").close()
        return sorted(glob.glob(os.path.join(d, "*.jpg")))

    def look(self):
        clips = self.ctx["clips"]
        need = [cid for cid, c in clips.items() if not c["look"]]
        if not need or self.no_ai:
            return
        frames = {}
        for k, cid in enumerate(need):
            frames[cid] = self.frames(cid)
            self.progress_in("look", 0.4 * (k + 1) / len(need))
        total = sum(len(v) for v in frames.values())
        step = max(1, math.ceil(total / config.LOOK_MAX_IMAGES))
        content = [{"type": "text", "text": prompts.look_intro(len(need))}]
        n_img = 0
        for cid in need:
            fs = frames[cid]
            idx = list(range(0, len(fs), step)) or [0]
            if len(fs) > 1 and len(idx) < 2:
                idx.append(len(fs) // 2)
            idx = [i for i in idx if i < len(fs)]
            if not idx:
                continue
            c = clips[cid]
            content.append({"type": "text", "text": prompts.look_clip_header(c["alias"], c, [i for i in idx])})
            for i in idx:
                with open(fs[i], "rb") as f:
                    content.append(image_block(base64.b64encode(f.read()).decode()))
                n_img += 1
        content.append({"type": "text", "text": "Trả về JSON theo schema, một mục cho mỗi clip, clip = mã clip (ví dụ c1)."})
        self.extra["look_images"] = n_img
        try:
            res = self.claude.json("look", self.settings["video_look_model"], prompts.SYS_LOOK, content, LOOK_SCHEMA,
                                   effort="low", max_tokens=8000)
        except JobError as e:  # scores are a nice-to-have: carry on without them
            self.extra["look_error"] = e.detail[:500]
            return
        by_alias = {c["alias"]: cid for cid, c in clips.items()}
        for r in res.get("clips") or []:
            cid = by_alias.get(r.get("clip"))
            if cid not in need:
                continue
            c = clips[cid]
            d = c["duration"]

            def sc(k):
                return int(max(1, min(5, round(fnum(r.get(k), 3)))))
            ua, ub = fnum(r.get("usable_start"), 0.0), fnum(r.get("usable_end"), d)
            ua, ub = max(0.0, min(ua, d)), max(0.0, min(ub, d))
            if ub - ua < 0.5:
                ua, ub = 0.0, d
            lk = {"sharpness": sc("sharpness"), "stability": sc("stability"), "lighting": sc("lighting"),
                  "framing": sc("framing"), "description": str(r.get("description") or "")[:240],
                  "best_cover_second": round(max(0.0, min(fnum(r.get("best_cover_second"), 1.0), d - 0.1)), 2),
                  "usable_start": round(ua, 2), "usable_end": round(ub, 2)}
            c["look"] = lk
            dump_json(lk, self.cpath(cid, "look.json"))

    # -- edit / revise / manual ---------------------------------------------------
    def captions_on(self):
        return self.option("captions", True) is not False

    def finish_edl(self, edl, source):
        edl["music"] = self.music_choice
        edl["captions"] = self.captions_on()
        edl["source"] = source
        return edl

    def ask_edl(self, step, prompt_text, effort="medium"):
        """Call the edit model, validate, retry once with the errors. Returns (clean_edl, errors)."""
        ctx = self.ctx
        aliases = [c["alias"] for c in ctx["clips"].values()]
        schema = edl_schema(aliases)
        model = self.settings["video_edit_model"]
        m = self.claude.json(step, model, prompts.SYS_EDIT, [{"type": "text", "text": prompt_text}], schema,
                             effort=effort, max_tokens=32000)
        clean, errs = validate_edl(self.finish_edl(from_model(m, ctx), "ai"), ctx)
        if errs:
            self.extra.setdefault("validation_errors", {})[step] = errs[:10]
            m2 = self.claude.json(step + "_retry", model, prompts.SYS_EDIT,
                                  [{"type": "text", "text": prompt_text + prompts.retry_suffix(errs, m)}], schema,
                                  effort=effort, max_tokens=32000)
            clean, errs = validate_edl(self.finish_edl(from_model(m2, ctx), "ai"), ctx)
            if errs:
                self.extra["validation_errors"][step + "_retry"] = errs[:10]
        return clean, errs

    def fallback(self):
        edl = deterministic_edl(self.ctx, {"music": self.music_choice, "captions": self.captions_on()})
        clean, errs = validate_edl(edl, self.ctx)
        if errs:
            raise JobError(MSG_NO_CLIPS if not clean.get("segments") else MSG_INTERNAL, f"fallback EDL invalid: {errs}")
        return self.finish_edl(clean, "fallback")

    def edit(self):
        if self.no_ai:
            self.extra["edl_source"] = "fallback"
            return self.fallback()
        clean, errs = self.ask_edl("edit", prompts.edit_prompt(self.ctx, self.captions_on()))
        self.progress_in("edit", 0.9)
        if errs:
            edl = self.fallback()
            edl["notes"] = "AI dựng chưa đạt yêu cầu kỹ thuật nên dùng bản dựng tự động. " + edl["notes"]
            self.extra["edl_source"] = "fallback"
            return edl
        self.extra["edl_source"] = "ai"
        return clean

    def revise(self):
        base, _ = validate_edl(dict(self.base_edl), self.ctx)
        feedback = str(self.opts.get("feedback") or "").strip()
        if not feedback:
            raise JobError("Bạn chưa nhập góp ý để AI sửa.", "options.feedback empty")
        self.review = {"pass": True, "items": [], "fixes_applied": [feedback[:500]], "notes": ""}
        if not base.get("segments"):
            raise JobError("Bản dựng trước dùng các đoạn quay đã bị xoá. Hãy dựng lại video.", "base EDL empty")
        if self.no_ai:
            self.extra["edl_source"] = "previous"
            self.review["fixes_applied"] = []
            self.review["notes"] = "AI đang tắt nên chưa sửa theo góp ý; video được xuất lại với tuỳ chọn mới."
            return self.finish_edl(base, base.get("source", "ai"))
        prompt = prompts.revise_prompt(self.ctx, self.captions_on(), to_model(base, self.ctx), feedback[:2000])
        clean, errs = self.ask_edl("revise", prompt)
        if errs:
            raise JobError("AI chưa sửa được bản dựng theo góp ý này, vui lòng diễn đạt lại cụ thể hơn.",
                           f"revise invalid: {errs}")
        self.extra["edl_source"] = "ai_revise"
        self.review["notes"] = clean.get("notes", "")
        return clean

    def manual(self):
        edl = dict(self.opts["edl"])
        edl["music"] = self.music_choice
        edl["captions"] = self.captions_on()
        clean, errs = validate_edl(edl, self.ctx, strict=True)
        if errs:
            raise JobError("Bản dựng chỉnh tay chưa hợp lệ: " + "; ".join(errs[:3]), f"manual EDL invalid: {errs}")
        clean["source"] = "manual"
        self.review = {"pass": True, "items": [], "fixes_applied": [], "notes": "Xuất lại theo bản chỉnh tay."}
        self.extra["edl_source"] = "manual"
        return clean

    # -- rendering ----------------------------------------------------------------
    def make_audio_and_ass(self, edl, tag):
        segs, pieces, total = build_timeline(edl)
        if not pieces:
            raise JobError(MSG_INTERNAL, "empty timeline")
        wav = os.path.join(self.jobdir, f"{tag}-audio.wav")
        render.audio_mix(self.runner, segs, total, self.norm, self.music_wav if edl.get("music") != "none" else None,
                         edl.get("music_volume"), wav)
        words = {cid: c["words"] for cid, c in self.ctx["clips"].items()}
        ass = os.path.join(self.jobdir, f"{tag}.ass")
        with open(ass, "w", encoding="utf-8") as f:
            f.write(build_ass(edl, segs, total, words, captions=edl.get("captions", True)))
        return {"edl_key": json.dumps(edl, sort_keys=True), "segs": segs, "pieces": pieces, "total": total,
                "wav": wav, "ass": ass}

    def draft(self, edl):
        d = self.make_audio_and_ass(edl, "draft")
        self.progress_in("draft", 0.3)
        out = os.path.join(self.jobdir, "draft.mp4")
        self.runner.run(render.render_cmd(d["pieces"], d["total"], d["ass"], d["wav"], out, config.DRAFT_W,
                                          config.DRAFT_H, render.DRAFT_ARGS, self.norm, threads=config.THREADS),
                        tick=self.meter.sample)
        d["draft"] = out
        self._last_audio = d
        return d

    def check(self, edl, d):
        if self.no_ai:
            self.review = {"pass": None, "items": [], "fixes_applied": [],
                           "notes": "Chưa kiểm tra tự động (AI đang tắt)."}
            return edl
        T = d["total"] + config.END_CARD_S
        ts = [0.8, 2.0] + [round(3 + k * (T - 5) / 8, 2) for k in range(9)] + [round(T - 0.8, 2)]
        ts = [t for t in ts if 0 <= t < T]
        content = []
        for k, t in enumerate(ts):
            fp = os.path.join(self.jobdir, f"qa{k:02d}.jpg")
            self.runner.run(media.ff("-ss", f"{t:.2f}", "-i", d["draft"], "-frames:v", "1", "-q:v", "4", fp))
            with open(fp, "rb") as f:
                content.append({"type": "text", "text": f"Khung tại {t:.1f}s:"})
                content.append(image_block(base64.b64encode(f.read()).decode()))
        caps = caption_summary(d["segs"], None)
        content.append({"type": "text", "text": prompts.check_prompt(self.ctx, edl, d["segs"], caps, d["total"], len(ts))})
        try:
            qa = self.claude.json("check", self.settings["video_check_model"], prompts.SYS_CHECK, content, QA_SCHEMA,
                                  effort="low", max_tokens=8000)
        except JobError as e:
            self.extra["check_error"] = e.detail[:500]
            self.review = {"pass": None, "items": [], "fixes_applied": [],
                           "notes": "Chưa kiểm tra tự động được (AI kiểm tra đang bận)."}
            return edl
        items = [{"text": str(i.get("text", ""))[:300], "pass": bool(i.get("pass"))} for i in qa.get("items") or []]
        fixes = [f for f in qa.get("fixes") or [] if str(f.get("action", "")).strip()]
        self.review = {"pass": bool(qa.get("pass")), "items": items, "fixes_applied": [],
                       "notes": str(qa.get("notes", ""))[:1000]}
        self.extra["qa_fixes"] = len(fixes)
        if not fixes:
            return edl
        self.progress_in("check", 0.4)
        req = "\n".join(f"- Đoạn {f.get('segment')}: {f['action']}" for f in fixes[:10])
        try:
            clean, errs = self.ask_edl("fix", prompts.revise_prompt(self.ctx, edl.get("captions", True),
                                                                    to_model(edl, self.ctx), req,
                                                                    header="CÁC LỖI KIỂM DUYỆT CẦN SỬA"))
        except JobError as e:
            self.extra["fix_error"] = e.detail[:500]
            return edl
        if errs:
            self.review["notes"] = (self.review["notes"] + " Chưa áp dụng được các sửa đổi tự động.").strip()
            return edl
        self.review["fixes_applied"] = [str(f["action"])[:300] for f in fixes[:10]]
        # the shop reads edl.notes as "what the editor chose"; the fix summary belongs to the review
        fix_notes = clean.get("notes", "")
        clean["notes"] = edl.get("notes", "")
        if fix_notes:
            self.review["notes"] = (self.review["notes"] + " Đã tự sửa sau kiểm tra: " + fix_notes).strip()[:2000]
        self.extra["edl_source"] = "ai_fixed"
        return clean

    def final(self, edl):
        if self.notes:
            edl["notes"] = (edl.get("notes", "") + " " + " ".join(self.notes)).strip()[:2000]
        d = getattr(self, "_last_audio", None)
        key = json.dumps({k: v for k, v in edl.items() if k != "notes"}, sort_keys=True)
        if not d or json.dumps({k: v for k, v in json.loads(d["edl_key"]).items() if k != "notes"}, sort_keys=True) != key:
            d = self.make_audio_and_ass(edl, "final")
        self.progress_in("final", 0.1)
        rid = str(uuid.uuid4())
        out_dir = os.path.join(self.item_dir, "renders")
        os.makedirs(out_dir, exist_ok=True)
        tmp_mp4 = os.path.join(out_dir, f".{rid}.tmp.mp4")
        tmp_jpg = os.path.join(out_dir, f".{rid}.tmp.jpg")
        mp4, jpg = os.path.join(out_dir, f"{rid}.mp4"), os.path.join(out_dir, f"{rid}.jpg")
        try:
            self.runner.run(render.render_cmd(d["pieces"], d["total"], d["ass"], d["wav"], tmp_mp4, config.OUT_W,
                                              config.OUT_H, render.final_args(config.FINAL_PRESET), self.norm,
                                              threads=config.THREADS), tick=self.meter.sample)
            self.progress_in("final", 0.85)
            cov = edl.get("cover") or {}
            cid = cov.get("clip_id") or d["segs"][0]["clip_id"]
            self.runner.run(render.cover_cmd(self.norm(cid), fnum(cov.get("second"), 0.5), tmp_jpg))
            checks = media.verify(tmp_mp4, self.runner)
            self.runner.check()
            os.replace(tmp_jpg, jpg)
            os.replace(tmp_mp4, mp4)
        except BaseException:
            for p in (tmp_mp4, tmp_jpg):
                if os.path.exists(p):
                    os.unlink(p)
            raise
        if not checks["ok"]:
            log.warning("render %s failed technical checks: %s", rid, checks)
        out_s = d["total"] + config.END_CARD_S
        self.extra["output_seconds"] = round(out_s, 2)
        return {"id": rid, "edl": edl, "duration_s": round(checks["measured"]["duration_s"] or out_s, 3),
                "size_bytes": os.path.getsize(mp4), "checks": checks, "review": self.review,
                "files": [mp4, jpg]}


def cleanup_work(max_age_days=config.WORK_TTL_DAYS):
    """Delete work dirs of items untouched for `max_age_days`."""
    root = os.path.join(config.MEDIA_DIR, "work")
    cutoff = time.time() - max_age_days * 86400
    removed = 0
    for d in glob.glob(os.path.join(root, "*")):
        if not os.path.isdir(d):
            continue
        touch = os.path.join(d, ".touch")
        try:
            mt = os.path.getmtime(touch if os.path.exists(touch) else d)
        except OSError:
            continue
        if mt >= cutoff:
            continue
        try:
            with open(os.path.join(d, ".lock"), "w") as lk:
                fcntl.flock(lk, fcntl.LOCK_EX | fcntl.LOCK_NB)
                shutil.rmtree(d, ignore_errors=True)
                removed += 1
        except (BlockingIOError, OSError):
            continue
    if removed:
        log.info("cleanup: removed %d work dirs", removed)
    return removed

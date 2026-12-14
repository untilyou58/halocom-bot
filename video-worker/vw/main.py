"""Worker loop: claim one queued video job at a time, run it, record the result."""
import logging
import os
import signal
import threading
import time
import traceback

from . import asr, config
from .db import DB
from .pipeline import Heartbeat, Pipeline, cleanup_work
from .util import Cancelled, JobError, MSG_INTERNAL

log = logging.getLogger("vw")


class Worker:
    def __init__(self):
        self.db = DB()
        self.stop = threading.Event()
        self.current = None  # (pipeline, heartbeat)

    def on_signal(self, signum, _frame):
        log.info("signal %s: stopping", signum)
        self.stop.set()
        cur = self.current
        if cur:
            cur[1].cancel.set()
            cur[0].runner.kill_current()

    def run_job(self, job):
        jid = job["id"]
        log.info("job %s claimed: %s item %s (attempt %s)", jid, job["kind"], job["item_id"], job["attempts"])
        hb = Heartbeat(jid)
        hb.start()
        pl = None
        try:
            pl = Pipeline(self.db, job, hb)
            self.current = (pl, hb)
            render = pl.run()
            pl.meter.stop()
            if not self.db.succeed(job, render, pl.metrics()):
                for f in render["files"]:
                    try:
                        os.unlink(f)
                    except OSError:
                        pass
                log.info("job %s was cancelled at the end; render discarded", jid)
                self.db.cancelled(jid, pl.metrics())
            else:
                m = pl.metrics()
                log.info("job %s done: render %s %.1fs, cpu %.0fs, wall %.0fs, claude $%.3f", jid, render["id"],
                         render["duration_s"], m["totals"]["cpu_s"], m["totals"]["wall_s"], m["claude_usd_total"])
        except Cancelled:
            self.on_cancel(job, pl)
        except JobError as e:
            if hb.cancel.is_set():
                return self.on_cancel(job, pl)
            log.warning("job %s failed: %s | %s", jid, e.user, e.detail[:500])
            self.db.fail(jid, e.user, pl.metrics(e.detail) if pl else {"error_detail": e.detail})
        except Exception as e:
            if hb.cancel.is_set():
                return self.on_cancel(job, pl)
            detail = f"{type(e).__name__}: {e}\n{traceback.format_exc()[-2000:]}"
            log.error("job %s crashed: %s", jid, detail)
            self.db.fail(jid, MSG_INTERNAL, pl.metrics(detail) if pl else {"error_detail": detail})
        finally:
            self.current = None
            hb.done.set()
            if pl:
                pl.close()

    def on_cancel(self, job, pl):
        jid = job["id"]
        metrics = pl.metrics() if pl else {}
        if self.stop.is_set() and self.db.job_status(jid) == "running":
            log.info("job %s interrupted by shutdown", jid)
            self.db.requeue_or_fail(jid, job["attempts"])
        else:
            log.info("job %s cancelled", jid)
            self.db.cancelled(jid, metrics)

    def loop(self, max_jobs=None, exit_when_idle=False):
        try:
            self.db.recover_stale()
        except Exception as e:
            log.warning("stale recovery: %s", e)
        cleanup_work()
        last_stale, last_clean, n = time.monotonic(), time.monotonic(), 0
        while not self.stop.is_set():
            now = time.monotonic()
            try:
                if now - last_stale >= 60:
                    last_stale = now
                    self.db.recover_stale()
                if now - last_clean >= 3600:
                    last_clean = now
                    cleanup_work()
                job = self.db.claim()
            except Exception as e:
                log.warning("db: %s", e)
                self.stop.wait(config.POLL_S)
                continue
            if not job:
                if exit_when_idle:
                    break
                self.stop.wait(config.POLL_S)
                continue
            self.run_job(job)
            n += 1
            if max_jobs and n >= max_jobs:
                break


def main():
    logging.basicConfig(level=os.environ.get("LOG_LEVEL", "INFO"),
                        format="%(asctime)s %(levelname)s %(message)s")
    if not config.DATABASE_URL:
        raise SystemExit("DATABASE_URL is required")
    w = Worker()
    signal.signal(signal.SIGTERM, w.on_signal)
    signal.signal(signal.SIGINT, w.on_signal)
    threading.Thread(target=asr.prefetch, args=(config.WHISPER_MODEL, config.WHISPER_CACHE), daemon=True).start()
    log.info("video worker started: media=%s threads=%s preset=%s no_ai=%s", config.MEDIA_DIR, config.THREADS,
             config.FINAL_PRESET, config.NO_AI)
    w.loop(max_jobs=config.env_int("WORKER_MAX_JOBS", 0) or None,
           exit_when_idle=os.environ.get("WORKER_EXIT_WHEN_IDLE") == "1")
    log.info("video worker stopped")

"""Postgres access (psycopg 3, autocommit, plain SQL)."""
import logging
import time

import psycopg
from psycopg.rows import dict_row
from psycopg.types.json import Jsonb

from . import config
from .util import MSG_INTERRUPTED

log = logging.getLogger("vw")


def connect(retry_s=60):
    t0 = time.monotonic()
    while True:
        try:
            return psycopg.connect(config.DATABASE_URL, autocommit=True, row_factory=dict_row, connect_timeout=10)
        except psycopg.OperationalError as e:
            if time.monotonic() - t0 > retry_s:
                raise
            log.warning("database not reachable yet: %s", str(e).splitlines()[0][:200])
            time.sleep(3)


class DB:
    def __init__(self):
        self.conn = connect()

    def _ok(self):
        if self.conn.closed or self.conn.broken:
            self.conn = connect()

    def q(self, sql, params=(), one=False):
        for attempt in range(2):
            self._ok()
            try:
                cur = self.conn.execute(sql, params)
                if cur.description is None:
                    return cur.rowcount
                return cur.fetchone() if one else cur.fetchall()
            except psycopg.OperationalError:
                if attempt:
                    raise
                time.sleep(1)

    # -- jobs ---------------------------------------------------------------
    def claim(self):
        return self.q("""
            UPDATE video_jobs SET status='running', started_at=now(), heartbeat_at=now(), attempts=attempts+1,
                   stage='prepare', progress=1, error=NULL
             WHERE id = (SELECT id FROM video_jobs WHERE status='queued' ORDER BY created_at
                         FOR UPDATE SKIP LOCKED LIMIT 1)
            RETURNING id, tenant_id, item_id, kind, options, attempts, created_by""", one=True)

    def recover_stale(self):
        stale = "COALESCE(heartbeat_at, started_at, created_at) < now() - make_interval(mins => %s)"
        n1 = self.q(f"""UPDATE video_jobs SET status='queued', stage='', progress=0
                         WHERE status='running' AND {stale} AND attempts < 2""", (config.STALE_MIN,))
        n2 = self.q(f"""UPDATE video_jobs SET status='failed', error=%s, finished_at=now()
                         WHERE status='running' AND {stale} AND attempts >= 2""", (MSG_INTERRUPTED, config.STALE_MIN))
        if n1 or n2:
            log.info("stale jobs: %s requeued, %s failed", n1, n2)

    def set_stage(self, job_id, stage, progress):
        return self.q("""UPDATE video_jobs SET stage=%s, progress=%s, heartbeat_at=now()
                          WHERE id=%s AND status='running'""", (stage, int(progress), job_id))

    def job_status(self, job_id):
        r = self.q("SELECT status FROM video_jobs WHERE id=%s", (job_id,), one=True)
        return r["status"] if r else None

    def fail(self, job_id, msg, metrics):
        return self.q("""UPDATE video_jobs SET status='failed', error=%s, finished_at=now(), metrics=%s
                          WHERE id=%s AND status='running'""", (msg, Jsonb(metrics), job_id))

    def cancelled(self, job_id, metrics):
        self.q("""UPDATE video_jobs SET finished_at=COALESCE(finished_at, now()), metrics=%s
                   WHERE id=%s AND status='cancelled'""", (Jsonb(metrics), job_id))

    def requeue_or_fail(self, job_id, attempts):
        if attempts < 2:
            self.q("UPDATE video_jobs SET status='queued', stage='', progress=0 WHERE id=%s AND status='running'", (job_id,))
        else:
            self.q("""UPDATE video_jobs SET status='failed', error=%s, finished_at=now()
                       WHERE id=%s AND status='running'""", (MSG_INTERRUPTED, job_id))

    def succeed(self, job, render, metrics):
        """Insert the render and finish the job atomically. False if the job was cancelled meanwhile."""
        self._ok()
        with self.conn.transaction():
            r = self.conn.execute("""UPDATE video_jobs SET status='done', stage='final', progress=100, finished_at=now(),
                                            metrics=%s, error=NULL
                                      WHERE id=%s AND status='running' RETURNING id""",
                                  (Jsonb(metrics), job["id"])).fetchone()
            if not r:
                return False
            self.conn.execute("""INSERT INTO video_renders (id, tenant_id, item_id, job_id, edl, duration_s, size_bytes,
                                                            checks, review)
                                 VALUES (%s, %s, %s, %s, %s, %s, %s, %s, %s)""",
                              (render["id"], job["tenant_id"], job["item_id"], job["id"], Jsonb(render["edl"]),
                               render["duration_s"], render["size_bytes"], Jsonb(render["checks"]), Jsonb(render["review"])))
            self.conn.execute("""UPDATE content_items SET status='edited', updated_at=now()
                                  WHERE id=%s AND status IN ('idea','planned','shot')""", (job["item_id"],))
        return True

    # -- data ---------------------------------------------------------------
    def item(self, item_id):
        return self.q("SELECT id, tenant_id, title, brief, script FROM content_items WHERE id=%s", (item_id,), one=True)

    def clips(self, item_id):
        return self.q("""SELECT id, scene, kind, filename, ext, size_bytes, probe, created_at FROM video_clips
                          WHERE item_id=%s AND status='ready' ORDER BY created_at, id""", (item_id,))

    def clip_probe(self, clip_id, probe):
        self.q("UPDATE video_clips SET probe=%s, updated_at=now() WHERE id=%s", (Jsonb(probe), clip_id))

    def clip_failed(self, clip_id, probe):
        self.q("UPDATE video_clips SET status='failed', probe=%s, updated_at=now() WHERE id=%s",
               (Jsonb(probe), clip_id))

    def latest_render(self, item_id):
        return self.q("""SELECT id, edl FROM video_renders WHERE item_id=%s ORDER BY created_at DESC LIMIT 1""",
                      (item_id,), one=True)

    def settings(self):
        try:
            rows = self.q("SELECT key, value FROM platform_settings")
        except psycopg.errors.UndefinedTable:
            return {}
        return {r["key"]: r["value"] for r in rows}

    def ai_usage(self, tenant_id, job_id, model, rec):
        self.q("""INSERT INTO ai_usage (tenant_id, feature, turn_id, model, input_tokens, output_tokens,
                                        cache_read_tokens, duration_ms)
                  VALUES (%s, 'video', %s, %s, %s, %s, %s, %s)""",
               (tenant_id, job_id, model, rec["input_tokens"], rec["output_tokens"], rec["cache_read_tokens"],
                rec["duration_ms"]))

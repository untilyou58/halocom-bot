"""Subprocesses that can be cancelled, and per-stage resource metering."""
import logging
import os
import resource
import signal
import subprocess
import tempfile
import threading
import time

from .util import Cancelled

log = logging.getLogger("vw")


class Runner:
    """Runs child processes, kills them when `cancel` is set, and sums their rusage."""

    def __init__(self, cancel=None):
        self.cancel = cancel or threading.Event()
        self.child_cpu = 0.0
        self.child_peak_kb = 0
        self.current = None

    def check(self):
        if self.cancel.is_set():
            raise Cancelled()

    def run(self, cmd, check=True, timeout=None, env=None, tick=None):
        """Returns (returncode, stdout, stderr). stdout/stderr go through temp files (no pipe deadlocks)."""
        self.check()
        cmd = [str(c) for c in cmd]
        with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
            p = subprocess.Popen(cmd, stdout=out, stderr=err, stdin=subprocess.DEVNULL,
                                 env=env, start_new_session=True)
            self.current = p
            t0 = time.monotonic()
            status = ru = None
            last_tick = t0
            try:
                while True:
                    pid, status, ru = os.wait4(p.pid, os.WNOHANG)
                    if pid:
                        break
                    if self.cancel.is_set() or (timeout and time.monotonic() - t0 > timeout):
                        status, ru = self._kill_and_reap(p)
                        if self.cancel.is_set():
                            raise Cancelled()
                        raise RuntimeError(f"timeout after {timeout}s: {' '.join(cmd)[:300]}")
                    if tick and time.monotonic() - last_tick >= 1.0:
                        last_tick = time.monotonic()
                        tick()
                    time.sleep(0.2)
            finally:
                self.current = None
                if ru is not None:
                    self.child_cpu += ru.ru_utime + ru.ru_stime
                    self.child_peak_kb = max(self.child_peak_kb, ru.ru_maxrss)
            p.returncode = os.waitstatus_to_exitcode(status)
            out.seek(0)
            err.seek(0)
            so = out.read().decode("utf-8", "replace")
            se = err.read().decode("utf-8", "replace")
        if p.returncode != 0 and self.cancel.is_set():
            raise Cancelled()  # killed by a shutdown signal before the loop saw the flag
        if check and p.returncode != 0:
            raise RuntimeError(f"command failed ({p.returncode}): {' '.join(cmd)[:500]}\n{se[-2500:]}")
        return p.returncode, so, se

    @staticmethod
    def _signal(p, sig):
        try:
            os.killpg(p.pid, sig)
        except OSError:
            pass

    def _kill_and_reap(self, p):
        """SIGTERM the process group, SIGKILL after 2 s; reaps the child here (never via Popen.poll,
        which would steal the exit status and the rusage)."""
        self._signal(p, signal.SIGTERM)
        for _ in range(20):
            pid, status, ru = os.wait4(p.pid, os.WNOHANG)
            if pid:
                return status, ru
            time.sleep(0.1)
        self._signal(p, signal.SIGKILL)
        _, status, ru = os.wait4(p.pid, 0)
        return status, ru

    def kill_current(self):
        # only signals; the thread inside run() notices and reaps
        p = self.current
        if p is not None:
            self._signal(p, signal.SIGTERM)


def self_cpu():
    r = resource.getrusage(resource.RUSAGE_SELF)
    return r.ru_utime + r.ru_stime


def self_rss_mb():
    try:
        with open("/proc/self/status") as f:
            for line in f:
                if line.startswith("VmRSS:"):
                    return int(line.split()[1]) / 1024
    except OSError:
        pass
    return 0.0


class Meter:
    """Per-stage wall time, CPU seconds (self + children) and peak RSS."""

    def __init__(self, runner):
        self.runner = runner
        self.stages = {}
        self._cur = None

    def start(self, name):
        self.stop()
        self._cur = (name, time.monotonic(), self_cpu(), self.runner.child_cpu)
        self.runner.child_peak_kb = 0
        self._peak_self = self_rss_mb()

    def sample(self):
        self._peak_self = max(getattr(self, "_peak_self", 0), self_rss_mb())

    def stop(self):
        if not self._cur:
            return
        name, t0, c0, k0 = self._cur
        self.sample()
        rec = self.stages.setdefault(name, {"wall_s": 0.0, "cpu_s": 0.0, "peak_rss_mb": 0.0})
        rec["wall_s"] = round(rec["wall_s"] + time.monotonic() - t0, 2)
        rec["cpu_s"] = round(rec["cpu_s"] + (self_cpu() - c0) + (self.runner.child_cpu - k0), 2)
        rec["peak_rss_mb"] = round(max(rec["peak_rss_mb"], self.runner.child_peak_kb / 1024, self._peak_self), 1)
        self._cur = None

    def totals(self):
        return {"wall_s": round(sum(s["wall_s"] for s in self.stages.values()), 2),
                "cpu_s": round(sum(s["cpu_s"] for s in self.stages.values()), 2),
                "peak_rss_mb": max([s["peak_rss_mb"] for s in self.stages.values()] or [0])}

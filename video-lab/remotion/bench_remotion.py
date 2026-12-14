#!/usr/bin/env python3
"""Optional step i: render the same edit (timeline.json from bench.py) with Remotion.

Runs in the videolab-remotion image. Measures CPU from the container cgroup (Chrome
spawns many processes, so per-process /usr/bin/time numbers undercount) and peak
memory from cgroup memory.peak. Run one container per repetition so memory.peak is
per run. Results are merged into results/<run>/metrics.json under steps.remotion.
"""
import json
import os
import shutil
import subprocess
import sys
import time
from datetime import datetime, timezone

LAB, CACHE, APP = "/lab", "/cache", "/app"


def cg(name):
    try:
        with open(f"/sys/fs/cgroup/{name}") as f:
            return f.read()
    except OSError:
        return ""


def cpu_usec():
    for line in cg("cpu.stat").splitlines():
        if line.startswith("usage_usec"):
            return int(line.split()[1])
    return 0


def loadavg():
    return open("/proc/loadavg").read().split()[:3]


def main():
    concurrency = sys.argv[1] if len(sys.argv) > 1 else "4"
    run = open(os.path.join(LAB, "results", "LATEST")).read().strip()
    rdir = os.path.join(LAB, "results", run)
    work = os.path.join(CACHE, "work", run)
    tl = json.load(open(os.path.join(rdir, "timeline.json"), encoding="utf-8"))
    edl = json.load(open(os.path.join(rdir, "edl-used.json"), encoding="utf-8"))
    pub = os.path.join(APP, "public")
    os.makedirs(pub, exist_ok=True)
    if not os.path.exists(os.path.join(pub, "norm")):
        os.symlink(os.path.join(work, "norm"), os.path.join(pub, "norm"))
    shutil.copy(os.path.join(work, "render", "final_audio.wav"), os.path.join(pub, "final_audio.wav"))
    shutil.copy("/app/fonts/BeVietnamPro-ExtraBold.ttf", os.path.join(pub, "BeVietnamPro-ExtraBold.ttf"))
    props = {"pieces": tl["pieces"], "chunks": tl["chunks"], "hook": edl.get("hook_text", ""),
             "cta": edl.get("cta_text", ""), "total": tl["total_s"]}
    with open("/tmp/props.json", "w", encoding="utf-8") as f:
        json.dump(props, f, ensure_ascii=False)

    res = {"load_start": loadavg(), "at": datetime.now(timezone.utc).isoformat(timespec="seconds"),
           "concurrency": int(concurrency)}
    c0, t0 = cpu_usec(), time.monotonic()
    subprocess.run(["npx", "remotion", "bundle", "src/index.ts", "--out-dir", "/tmp/bundle"], cwd=APP, check=True,
                   capture_output=True)
    res["bundle_wall_s"] = round(time.monotonic() - t0, 2)
    res["bundle_cpu_s"] = round((cpu_usec() - c0) / 1e6, 2)
    out = os.path.join(work, "render", "remotion.mp4")
    # memory.peak includes page cache; also sample anonymous memory (process RAM) every 0.5 s
    import threading
    anon = {"max": 0, "stop": False}

    def poll():
        while not anon["stop"]:
            for line in cg("memory.stat").splitlines():
                if line.startswith("anon "):
                    anon["max"] = max(anon["max"], int(line.split()[1]))
            time.sleep(0.5)
    threading.Thread(target=poll, daemon=True).start()
    c0, t0 = cpu_usec(), time.monotonic()
    p = subprocess.run(["/usr/bin/time", "-v", "-o", "/tmp/timev", "npx", "remotion", "render", "/tmp/bundle", "Edit", out,
                        "--props=/tmp/props.json", "--codec=h264", "--x264-preset=medium", "--video-bitrate=9M",
                        "--audio-bitrate=192k", f"--concurrency={concurrency}", "--log=error"],
                       cwd=APP, capture_output=True, text=True)
    res["render_wall_s"] = round(time.monotonic() - t0, 2)
    res["render_cpu_s_cgroup"] = round((cpu_usec() - c0) / 1e6, 2)
    tv = open("/tmp/timev").read()
    for line in tv.splitlines():
        line = line.strip()
        if line.startswith("User time"):
            res["timev_user_s"] = float(line.split(":")[-1])
        if line.startswith("System time"):
            res["timev_sys_s"] = float(line.split(":")[-1])
        if line.startswith("Maximum resident"):
            res["timev_max_single_proc_rss_mb"] = round(int(line.split(":")[-1]) / 1024, 1)
    anon["stop"] = True
    res["container_memory_peak_mb"] = round(int(cg("memory.peak").strip() or 0) / 2**20, 1)
    res["anon_memory_peak_mb"] = round(anon["max"] / 2**20, 1)
    res["load_end"] = loadavg()
    res["returncode"] = p.returncode
    if p.returncode != 0:
        res["error"] = (p.stderr or p.stdout)[-2000:]
    else:
        res["bytes"] = os.path.getsize(out)
        shutil.copy(out, os.path.join(rdir, "sample-remotion.mp4"))
    res["output_s"] = round(tl["total_s"] + 2, 2)
    mp = os.path.join(rdir, "metrics.json")
    M = json.load(open(mp, encoding="utf-8"))
    st = M["steps"].setdefault("remotion", {"runs": []})
    st["runs"].append({"wall_s": res["render_wall_s"], "cpu_s": res["render_cpu_s_cgroup"],
                       "peak_rss_mb": res.get("anon_memory_peak_mb") or res["container_memory_peak_mb"], **res})
    ok = [r for r in st["runs"] if r.get("returncode") == 0]
    st.update({"output_s": res["output_s"], "done": len(ok) >= 1,
               "settings": "Remotion 4.0.545, h264 x264 medium 9M, Chrome headless shell"})
    # cost model uses only successful runs
    st["runs_ok"] = ok
    with open(mp + ".tmp", "w", encoding="utf-8") as f:
        json.dump(M, f, ensure_ascii=False, indent=1)
    os.replace(mp + ".tmp", mp)
    print(json.dumps({k: v for k, v in res.items() if k != "error"}, indent=1))
    if p.returncode != 0:
        print(res["error"])


if __name__ == "__main__":
    main()

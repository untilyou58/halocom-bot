"""faster-whisper transcription, run as a child process so it can be killed and metered.

python -m vw.asr --model large-v3-turbo --cache /models --threads 8 --prompt "..." --jobs jobs.json
jobs.json: [{"wav": ".../audio16k.wav", "out": ".../transcript.json"}, ...]
"""
import argparse
import json
import logging
import os
import time

log = logging.getLogger("vw")


def model_path(name, cache):
    from faster_whisper.utils import download_model
    try:
        return download_model(name, local_files_only=True, cache_dir=cache)
    except Exception:
        return download_model(name, cache_dir=cache)


def prefetch(name, cache):
    """Called in a background thread at startup so the first job does not wait on a 1.6 GB download."""
    t0 = time.time()
    try:
        p = model_path(name, cache)
        log.info("whisper model ready at %s (%.1fs)", p, time.time() - t0)
    except Exception as e:  # the job will retry the download and fail clearly if it must
        log.warning("whisper prefetch failed: %s", e)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", required=True)
    ap.add_argument("--cache", required=True)
    ap.add_argument("--threads", type=int, default=os.cpu_count())
    ap.add_argument("--prompt", default="")
    ap.add_argument("--jobs", required=True)
    a = ap.parse_args()
    with open(a.jobs, encoding="utf-8") as f:
        jobs = json.load(f)
    from faster_whisper import WhisperModel
    model = WhisperModel(model_path(a.model, a.cache), device="cpu", compute_type="int8", cpu_threads=a.threads)
    for jb in jobs:
        t0 = time.time()
        segs, info = model.transcribe(jb["wav"], language="vi", word_timestamps=True, beam_size=5,
                                      vad_filter=True, initial_prompt=a.prompt or None,
                                      condition_on_previous_text=False)
        words, texts = [], []
        for s in segs:
            texts.append(s.text.strip())
            for w in s.words or []:
                t = w.word.strip()
                if t:
                    words.append([t, round(w.start, 2), round(w.end, 2), round(w.probability, 3)])
        out = {"model": a.model, "text": " ".join(texts), "words": words, "duration": round(info.duration, 3),
               "transcribe_s": round(time.time() - t0, 2)}
        tmp = jb["out"] + ".tmp"
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(out, f, ensure_ascii=False)
        os.replace(tmp, jb["out"])
        print(json.dumps({"done": jb["out"]}), flush=True)


if __name__ == "__main__":
    main()

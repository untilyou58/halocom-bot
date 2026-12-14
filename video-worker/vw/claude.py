"""Claude Messages API over raw HTTP with structured JSON output, retries and usage logging."""
import concurrent.futures
import json
import logging
import random
import time

import requests

from . import config
from .util import Cancelled, JobError, MSG_AI_BROKEN, MSG_OVERLOADED

log = logging.getLogger("vw")
_pool = concurrent.futures.ThreadPoolExecutor(max_workers=2, thread_name_prefix="claude")


def price(model, inp, out, cache_read=0):
    pi, po, pc = config.PRICES.get(model, config.DEFAULT_PRICE)
    if model == "claude-haiku-5-5" and inp + cache_read > 100_000:
        pi, po = 0.5, 2.5
    return round((inp * pi + out * po + cache_read * pc) / 1e6, 6)


class Claude:
    """One instance per job: knows the key, logs to ai_usage and collects per-call metrics."""

    def __init__(self, api_key, cancel, usage_sink, tries=3, timeout=(15, 600)):
        self.key = api_key
        self.cancel = cancel
        self.usage_sink = usage_sink  # fn(step, model, usage_dict, duration_ms)
        self.tries = tries
        self.timeout = timeout
        self.calls = []

    def _post(self, body):
        headers = {"x-api-key": self.key, "anthropic-version": config.ANTHROPIC_VERSION,
                   "content-type": "application/json"}
        return requests.post(config.ANTHROPIC_URL, data=json.dumps(body, ensure_ascii=False).encode(),
                             headers=headers, timeout=self.timeout)

    def _wait(self, fut):
        while True:
            try:
                return fut.result(timeout=1.0)
            except concurrent.futures.TimeoutError:
                if self.cancel.is_set():
                    raise Cancelled()

    def json(self, step, model, system, content, schema, effort="medium", max_tokens=16000):
        """Returns the parsed JSON object. Raises JobError (overloaded/broken) after retries."""
        if not self.key:
            raise JobError(MSG_AI_BROKEN, "no anthropic_api_key configured")
        body = {"model": model, "max_tokens": max_tokens, "system": system,
                "messages": [{"role": "user", "content": content}],
                "output_config": {"effort": effort, "format": {"type": "json_schema", "schema": schema}}}
        last = ""
        overloaded = False
        for attempt in range(self.tries):
            if self.cancel.is_set():
                raise Cancelled()
            t0 = time.monotonic()
            try:
                r = self._wait(_pool.submit(self._post, body))
            except Cancelled:
                raise
            except requests.RequestException as e:
                last, overloaded = f"network: {type(e).__name__}: {str(e)[:300]}", True
                self._backoff(attempt, None)
                continue
            ms = int((time.monotonic() - t0) * 1000)
            if r.status_code == 200:
                j = r.json()
                u = j.get("usage") or {}
                inp, out = int(u.get("input_tokens") or 0), int(u.get("output_tokens") or 0)
                cr = int(u.get("cache_read_input_tokens") or 0)
                rec = {"step": step, "model": model, "input_tokens": inp, "output_tokens": out,
                       "cache_read_tokens": cr, "duration_ms": ms, "usd": price(model, inp, out, cr),
                       "stop_reason": j.get("stop_reason")}
                self.calls.append(rec)
                try:
                    self.usage_sink(step, model, rec)
                except Exception as e:  # usage logging must never break a render
                    log.warning("ai_usage insert failed: %s", e)
                sr = j.get("stop_reason")
                if sr == "refusal":
                    raise JobError(MSG_AI_BROKEN, f"{step}: refusal {json.dumps(j.get('stop_details'))[:300]}")
                text = "".join(b.get("text", "") for b in j.get("content") or [] if b.get("type") == "text")
                if sr == "max_tokens":
                    last = f"{step}: max_tokens reached"
                    body["max_tokens"] = min(64000, int(body["max_tokens"] * 1.5))
                    continue
                try:
                    return json.loads(text)
                except ValueError:
                    last = f"{step}: invalid JSON: {text[:200]}"
                    continue
            last = f"{step}: HTTP {r.status_code}: {r.text[:400]}"
            if r.status_code in (408, 409, 429, 500, 502, 503, 504, 529):
                overloaded = True
                self._backoff(attempt, r.headers.get("retry-after"))
                continue
            raise JobError(MSG_AI_BROKEN, last)
        raise JobError(MSG_OVERLOADED if overloaded else MSG_AI_BROKEN, last)

    def _backoff(self, attempt, retry_after):
        if attempt >= self.tries - 1:
            return
        try:
            wait = float(retry_after)
        except (TypeError, ValueError):
            wait = 5 * 3 ** attempt + random.random() * 2
        wait = min(wait, 60)
        t_end = time.monotonic() + wait
        while time.monotonic() < t_end:
            if self.cancel.is_set():
                raise Cancelled()
            time.sleep(0.5)

    def summary(self):
        return [{k: c[k] for k in ("step", "model", "input_tokens", "output_tokens", "usd")} for c in self.calls]

    def total_usd(self):
        return round(sum(c["usd"] for c in self.calls), 5)


def image_block(data_b64):
    return {"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": data_b64}}

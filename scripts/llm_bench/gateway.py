"""OpenAI-compatible chat client for the benchmarks. Never prints the key.

The endpoint is LLM_BENCH_BASE_URL / LLM_BENCH_API_KEY when both are set,
otherwise the Magpie connection file (~/.config/wisp-science/magpie.json).
"""
import json
import os
import time
import urllib.error
import urllib.request


def _endpoint():
    base, key = os.environ.get("LLM_BENCH_BASE_URL"), os.environ.get("LLM_BENCH_API_KEY")
    if base and key:
        return base.rstrip("/"), key
    with open(os.path.expanduser("~/.config/wisp-science/magpie.json"), encoding="utf-8") as f:
        cfg = json.load(f)
    return cfg["baseURL"].rstrip("/"), cfg["apiKey"]


BASE, _KEY = _endpoint()


def chat(body, session=None, timeout=300):
    """POST /chat/completions. Returns (status, json, seconds); status 0 is a transport error."""
    headers = {"Authorization": "Bearer " + _KEY, "Content-Type": "application/json",
               "User-Agent": "wisp-science"}
    if session:
        headers["X-Session-Id"] = session
    req = urllib.request.Request(BASE + "/chat/completions", data=json.dumps(body).encode(), headers=headers)
    t0 = time.time()
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            return r.status, json.load(r), time.time() - t0
    except urllib.error.HTTPError as e:
        text = e.read().decode("utf-8", "replace")
        try:
            return e.code, json.loads(text), time.time() - t0
        except ValueError:
            return e.code, {"raw": text[:2000]}, time.time() - t0
    except Exception as e:  # timeouts, refused connections
        return 0, {"raw": repr(e)}, time.time() - t0


def cached_tokens(usage):
    """Cache-read tokens across providers (OpenAI/Kimi details, DeepSeek root field)."""
    details = usage.get("prompt_tokens_details") or {}
    if details.get("cached_tokens") is not None:
        return details["cached_tokens"]
    return usage.get("prompt_cache_hit_tokens", usage.get("cached_tokens", 0)) or 0

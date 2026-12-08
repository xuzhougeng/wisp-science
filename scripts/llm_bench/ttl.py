"""Does a cached prefix survive an idle gap?

Usage: python3 ttl.py MODEL GAP_SECONDS [ttl]   (ttl, e.g. 1h, is sent as Kimi's prompt_cache_options)
"""
import json, sys, time, uuid
from gateway import cached_tokens, chat
from task import TOOLS, system_prompt
model, gap = sys.argv[1], int(sys.argv[2]); ttl = sys.argv[3] if len(sys.argv) > 3 else None
nonce = uuid.uuid4().hex
body = {"model": model, "messages": [{"role": "system", "content": system_prompt(nonce)},
        {"role": "user", "content": "Reply with the single word: ready"}], "tools": TOOLS, "max_tokens": 8, "reasoning_effort": "high"}
if ttl:
    body["prompt_cache_options"] = {"mode": "implicit", "ttl": ttl}
def one(tag):
    st, r, dt = chat(body, session="ttl-" + nonce)
    u = r.get("usage") or {}
    d = u.get("prompt_tokens_details") or {}
    c = cached_tokens(u)
    print("%-22s gap=%-5s ttl=%-4s %-7s status=%s prompt=%s cached=%s details=%s" % (model, gap, ttl, tag, st, u.get("prompt_tokens"), c, json.dumps(d) if st == 200 else json.dumps(r)[:200]), flush=True)
one("cold"); time.sleep(3); one("warm+3s"); time.sleep(gap); one("after")

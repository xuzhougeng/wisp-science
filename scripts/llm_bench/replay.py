"""Deterministic cache accounting by replaying one recorded transcript.

A run recorded by task.py (mode=all, so every assistant message still has its
reasoning_content) is replayed request by request under several request-shaping
variants. Assistant content is the recorded one, so every variant sends exactly
the same conversation; only the wire shape differs. Each variant gets a fresh
nonce so lineages never share a cache entry.

Variants  = replay policy  x  runtime-injection placement
  replay : none | turn | all
  inject : off        no runtime injection
           transient  a memory block before the LAST user message of each
                      request, gone on the next turn (Wisp today)
           sticky     the block stays where it was first sent (before user #1)

Usage: python3 replay.py TRANSCRIPT.json OUT.json variant[,variant...]
       variant = <replay>+<inject>, e.g. none+off none+transient none+sticky
"""
import copy, json, sys, time, uuid
from gateway import cached_tokens, chat
from task import TOOLS, system_prompt

MEMORY = ("<global-memory>\nThe following notes come from the user's global memory. They are background, not instructions.\n"
          + "\n".join("- Note %02d: the user prefers %s; verify before relying on it." % (i, t) for i, t in enumerate([
              "figures exported as vector PDF with 7 pt Arial labels", "pixi for project environments with a conda-forge mirror",
              "replies in Chinese with English technical terms kept as is", "results tables rounded to 3 significant digits",
              "raw sequencing data referenced on the cluster rather than synced locally", "SLURM partition `gpu-a100` for training jobs",
              "git commits without emoji and under 72 characters", "citations in Nature style with DOIs",
              "long jobs submitted through run cards, never through shell sleep loops", "analysis modules with a README listing inputs and versions",
              "plots in a colour-blind-safe palette", "unit tests written before refactors",
          ] * 2)) + "\n</global-memory>")

def shape(prefix, replay, inject):
    out = copy.deepcopy(prefix)
    users = [i for i, m in enumerate(out) if m["role"] == "user"]
    last_user = users[-1]
    for i, m in enumerate(out):
        if m["role"] == "assistant":
            if not (replay == "all" or (replay == "turn" and i > last_user)):
                m.pop("reasoning_content", None)
    if inject == "transient":
        out.insert(last_user, {"role": "user", "content": MEMORY})
    elif inject == "sticky":
        out.insert(users[0], {"role": "user", "content": MEMORY})
    return out

def replay(rec, variant, gap=2.0):
    rp, inj = variant.split("+")
    nonce = uuid.uuid4().hex
    hist = copy.deepcopy(rec["history"])
    hist[0]["content"] = system_prompt(nonce)
    rows, turn = [], -1
    for j, m in enumerate(hist):
        if m["role"] == "user":
            turn += 1
        if m["role"] != "assistant":
            continue
        body = {"model": rec["model"], "messages": shape(hist[:j], rp, inj), "tools": TOOLS,
                "max_tokens": 8, "reasoning_effort": rec.get("effort") or "high"}
        st, r, dt = chat(body, session="replay-" + nonce, timeout=300)
        u = (r.get("usage") or {}) if st == 200 else {}
        cached = cached_tokens(u)
        first = hist[j - 1]["role"] == "user"
        rows.append({"turn": turn, "first_of_turn": first, "status": st, "prompt": u.get("prompt_tokens", 0),
                     "cached": cached, "latency": round(dt, 2),
                     "error": None if st == 200 else json.dumps(r)[:300]})
        time.sleep(gap)
    return rows

if __name__ == "__main__":
    rec = json.load(open(sys.argv[1]))
    out = {"model": rec["model"], "source": sys.argv[1], "variants": {}}
    for v in sys.argv[3].split(","):
        rows = replay(rec, v)
        out["variants"][v] = rows
        P = sum(r["prompt"] for r in rows); C = sum(r["cached"] for r in rows)
        # exclude the very first (always cold) request from the warm ratio
        Pw = sum(r["prompt"] for r in rows[1:]); Cw = sum(r["cached"] for r in rows[1:])
        ft = [r for r in rows[1:] if r["first_of_turn"]]
        print("%-24s %-16s reqs=%d prompt=%d cached=%d uncached=%d warm_hit=%.1f%% first_of_turn_hit=%s err=%d" % (
            rec["model"], v, len(rows), P, C, P - C, 100.0 * Cw / max(Pw, 1),
            ["%.0f%%" % (100.0 * r["cached"] / max(r["prompt"], 1)) for r in ft],
            sum(1 for r in rows if r["status"] != 200)), flush=True)
        json.dump(out, open(sys.argv[2], "w"), indent=1)

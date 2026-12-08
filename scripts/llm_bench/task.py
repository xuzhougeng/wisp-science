"""Controlled multi-turn tool-loop benchmark against an OpenAI-compatible endpoint.

One conversation = 3 user turns over a small synthetic lab dataset. Every
answer is checkable. The same conversation is run under different
`reasoning_content` replay policies, mirroring what OpenAiProvider::sanitize
could send:

  none : never replay reasoning (Wisp today)
  turn : replay reasoning only for assistant messages after the last user
         message (the tool loop in flight); older turns are stripped
  all  : replay reasoning on every assistant message

Usage: python3 task.py MODEL MODE REP OUTDIR [effort]     (effort `none` = thinking off)
       python3 task.py --answers
"""
import copy, json, os, random, re, sys, time, uuid
from gateway import cached_tokens, chat

DOC = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "docs", "research-assistant.md")

# ---------------------------------------------------------------- dataset
def build_dataset(seed=7):
    rnd = random.Random(seed)
    strains = ["BY4741", "W303", "CEN.PK"]
    thresholds = {"BY4741": 0.62, "W303": 0.55, "CEN.PK": 0.70}
    batches = ["B01", "B02", "B03", "B04", "B05"]
    contaminated = {"B02", "B05"}
    rows = []
    for i in range(1, 61):
        s = strains[(i * 7 + rnd.randrange(3)) % 3]
        b = batches[rnd.randrange(5)]
        od = round(rnd.uniform(0.40, 0.95), 2)
        y = round(rnd.uniform(8.0, 42.0), 1)
        rows.append({"sample_id": "S%03d" % i, "strain": s, "batch": b, "od600": od, "yield_mg": y})
    files = {}
    files["README.md"] = (
        "# Fermentation screen 2026-11\n\n"
        "- `samples.csv`: one row per sample (sample_id, strain, batch, od600, yield_mg).\n"
        "- `qc/thresholds.json`: minimum od600 per strain. A sample passes QC when od600 >= its strain threshold.\n"
        "- `batches/<batch>.md`: operator notes per batch. A batch whose notes say `STATUS: CONTAMINATED` must be excluded entirely.\n"
    )
    files["samples.csv"] = "sample_id,strain,batch,od600,yield_mg\n" + "\n".join(
        "%(sample_id)s,%(strain)s,%(batch)s,%(od600).2f,%(yield_mg).1f" % r for r in rows) + "\n"
    files["qc/thresholds.json"] = json.dumps(thresholds, indent=2) + "\n"
    ops = ["Lin", "Okafor", "Marchetti", "Sato", "Varga"]
    for i, b in enumerate(batches):
        status = "CONTAMINATED" if b in contaminated else "OK"
        note = ("Bacterial overgrowth seen on plate check at 18 h; discard." if b in contaminated
                else "Plate check clean at 18 h and 42 h.")
        files["batches/%s.md" % b] = "# Batch %s\n\nOperator: %s\nInoculated: 2026-11-%02d\nSTATUS: %s\n\n%s\n" % (
            b, ops[i], 3 + 2 * i, status, note)

    def valid(th):
        return [r for r in rows if r["batch"] not in contaminated and r["od600"] >= th[r["strain"]] - 1e-9]
    v = valid(thresholds)
    a1 = max(v, key=lambda r: r["yield_mg"])["sample_id"]
    means = {s: sum(r["yield_mg"] for r in v if r["strain"] == s) / max(1, len([r for r in v if r["strain"] == s])) for s in strains}
    best = max(means, key=means.get)
    th2 = dict(thresholds); th2["W303"] = round(th2["W303"] + 0.10, 2)
    a3 = len(valid(th2))
    answers = {"t1": a1, "t2_strain": best, "t2_mean": round(means[best], 2), "t3": a3, "n_valid": len(v)}
    return files, answers

FILES, ANSWERS = build_dataset()

TURNS = [
    "Work in the project directory. Which sample has the highest yield_mg among samples that pass QC and are not from a contaminated batch? "
    "Inspect the files with the tools, then call submit with the sample_id.",
    "Using the same filtering rules, which strain has the highest MEAN yield_mg among the valid samples, and what is that mean? "
    "Call submit with `<strain> <mean rounded to 2 decimals>`.",
    "Suppose the QC threshold for W303 were raised by 0.10 (everything else unchanged). How many samples in total would then be valid? "
    "Call submit with the integer.",
]

def check(turn, answer):
    a = str(answer).strip()
    if turn == 0:
        return a.upper().replace(" ", "") == ANSWERS["t1"]
    if turn == 1:
        m = re.search(r"(-?\d+(?:\.\d+)?)\s*$", a)
        return ANSWERS["t2_strain"].lower() in a.lower() and bool(m) and abs(float(m.group(1)) - ANSWERS["t2_mean"]) <= 0.011
    m = re.search(r"-?\d+", a)
    return bool(m) and int(m.group(0)) == ANSWERS["t3"]

# ---------------------------------------------------------------- tools
def fn(name, desc, props, req):
    return {"type": "function", "function": {"name": name, "description": desc,
            "parameters": {"type": "object", "properties": props, "required": req}}}

TOOLS = [
    fn("list_dir", "List files under a project-relative directory.", {"path": {"type": "string"}}, ["path"]),
    fn("read_file", "Read a project-relative text file.", {"path": {"type": "string"}}, ["path"]),
    fn("grep", "Search file contents for a regular expression. Returns matching lines as path:line.",
       {"pattern": {"type": "string"}, "path": {"type": "string", "description": "file or directory, default '.'"}}, ["pattern"]),
    fn("calc", "Evaluate one arithmetic expression (numbers, + - * / parentheses).", {"expression": {"type": "string"}}, ["expression"]),
    fn("submit", "Submit the final answer for the current question.", {"answer": {"type": "string"}}, ["answer"]),
]

def run_tool(name, args):
    try:
        if name == "list_dir":
            p = args.get("path", ".").strip("./")
            out = sorted({f[len(p):].lstrip("/").split("/")[0] + ("/" if "/" in f[len(p):].lstrip("/") else "")
                          for f in FILES if f.startswith(p)})
            return "\n".join(out) or "(empty)"
        if name == "read_file":
            p = args.get("path", "").lstrip("./")
            return FILES.get(p, "error: no such file: %s" % p)
        if name == "grep":
            pat = re.compile(args["pattern"])
            p = args.get("path", ".").strip("./")
            hits = ["%s:%s" % (f, l) for f in sorted(FILES) if f.startswith(p) for l in FILES[f].splitlines() if pat.search(l)]
            return "\n".join(hits[:200]) or "(no matches)"
        if name == "calc":
            e = args["expression"]
            if not re.fullmatch(r"[0-9eE+\-*/(). ,\s]+", e):
                return "error: only arithmetic is supported"
            return str(eval(e, {"__builtins__": {}}, {}))
    except Exception as ex:
        return "error: %r" % ex
    return "error: unknown tool"

def system_prompt(nonce):
    filler = open(DOC, encoding="utf-8").read()[:14000]
    return ("[conversation %s]\nYou are a careful research assistant working in a scientific project directory. "
            "Use the provided tools to inspect files; never guess file contents. Keep visible replies short. "
            "When you have the answer to the user's question, call the `submit` tool exactly once with it.\n\n"
            "## Appendix: product handbook (reference only, not part of the task)\n\n%s" % (nonce, filler))

# ---------------------------------------------------------------- replay policy
def wire(history, mode):
    out = copy.deepcopy(history)
    last_user = max(i for i, m in enumerate(out) if m["role"] == "user")
    for i, m in enumerate(out):
        if m["role"] == "assistant":
            keep = mode == "all" or (mode == "turn" and i > last_user)
            if not keep:
                m.pop("reasoning_content", None)
    return out

def run(model, mode, rep, outdir, effort="high", max_rounds=14):
    nonce = uuid.uuid4().hex
    hist = [{"role": "system", "content": system_prompt(nonce)}]
    reqs, turns = [], []
    for ti, q in enumerate(TURNS):
        hist.append({"role": "user", "content": q})
        submitted, rounds, err = None, 0, None
        while rounds < max_rounds:
            rounds += 1
            body = {"model": model, "messages": wire(hist, mode), "tools": TOOLS, "max_tokens": 16000}
            if effort:
                body["reasoning_effort"] = effort
            st, r, dt = chat(body, session="bench-" + nonce, timeout=900)
            if st != 200:
                st2, r2, dt2 = chat(body, session="bench-" + nonce, timeout=900)  # one retry
                reqs.append({"turn": ti, "round": rounds, "status": st, "latency": dt, "error": json.dumps(r)[:400]})
                st, r, dt = st2, r2, dt2
                if st != 200:
                    err = "%s %s" % (st, json.dumps(r)[:300]); break
            msg = r["choices"][0]["message"]
            u = r.get("usage") or {}
            cached = cached_tokens(u)
            reqs.append({"turn": ti, "round": rounds, "status": 200, "latency": round(dt, 2),
                         "prompt": u.get("prompt_tokens", 0), "cached": cached,
                         "completion": u.get("completion_tokens", 0),
                         "reasoning": (u.get("completion_tokens_details") or {}).get("reasoning_tokens", 0),
                         "reasoning_chars": len(msg.get("reasoning_content") or ""),
                         "tool_calls": len(msg.get("tool_calls") or [])})
            a = {"role": "assistant", "content": msg.get("content") or ""}
            if msg.get("tool_calls"):
                a["tool_calls"] = msg["tool_calls"]
            if msg.get("reasoning_content"):
                a["reasoning_content"] = msg["reasoning_content"]
            if not a.get("tool_calls") and not a["content"]:
                a["content"] = "(no reply)"
            hist.append(a)
            if not msg.get("tool_calls"):
                break
            for tc in msg["tool_calls"]:
                try:
                    args = json.loads(tc["function"]["arguments"] or "{}")
                except Exception:
                    args = {}
                if tc["function"]["name"] == "submit":
                    submitted = args.get("answer")
                    res = "Answer recorded."
                else:
                    res = run_tool(tc["function"]["name"], args)
                hist.append({"role": "tool", "tool_call_id": tc["id"], "content": res})
            time.sleep(0.5)
        turns.append({"turn": ti, "rounds": rounds, "submitted": submitted,
                      "correct": submitted is not None and check(ti, submitted), "error": err})
        if err:
            break
    rec = {"model": model, "mode": mode, "rep": rep, "effort": effort, "nonce": nonce,
           "answers": ANSWERS, "turns": turns, "requests": reqs, "history": hist}
    os.makedirs(outdir, exist_ok=True)
    path = os.path.join(outdir, "%s__%s__%s.json" % (model.replace("/", "_"), mode, rep))
    json.dump(rec, open(path, "w"), ensure_ascii=False, indent=1)
    ok = [t["correct"] for t in turns]
    P = sum(q.get("prompt", 0) for q in reqs); C = sum(q.get("cached", 0) for q in reqs)
    print("%-26s %-5s rep%s ok=%s reqs=%d prompt=%d cached=%d (%.0f%%) out=%d reasoning=%d %.0fs" % (
        model, mode, rep, ok, len(reqs), P, C, 100.0 * C / max(P, 1),
        sum(q.get("completion", 0) for q in reqs), sum(q.get("reasoning", 0) for q in reqs),
        sum(q.get("latency", 0) for q in reqs)), flush=True)

if __name__ == "__main__":
    if sys.argv[1] == "--answers":
        print(ANSWERS); print(len(system_prompt("x")), "chars system prompt")
    else:
        run(sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5] if len(sys.argv) > 5 else "high")

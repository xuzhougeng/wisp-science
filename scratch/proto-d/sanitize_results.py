"""Re-apply common.sanitize() to every results/*.json (idempotent)."""
import json, os
from common import RESULTS, sanitize
for f in sorted(os.listdir(RESULTS)):
    if f.endswith(".json"):
        p = RESULTS / f
        p.write_text(json.dumps(sanitize(json.load(open(p))), indent=2, ensure_ascii=False) + "\n")
        print("sanitized", f)

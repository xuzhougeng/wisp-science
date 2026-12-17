"""Run the tests that belong to the files you changed.

    python3 scripts/affected_tests.py            print the plan, run nothing
    python3 scripts/affected_tests.py --run      run it
    python3 scripts/affected_tests.py --full     the same for every module

(`python` instead of `python3` on Windows.) "Changed" means different from the
merge base with origin/main, uncommitted and untracked files included. CI
selects with the same rules; see scripts/ci_scope.py.
"""

import argparse
import importlib.util
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import time

from ci_scope import (
    ROOT, Crates, everything, git_paths, needs_dto_contract, package_arguments, plan_for,
)


# The page tests need `pip install -r docs/requirements-pages.txt`.
PAGE_GENERATOR = importlib.util.find_spec("markdown_it") is not None


def local_changes(base, root=ROOT):
    merge_base = subprocess.run(["git", "merge-base", base, "HEAD"], cwd=root, check=True,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE).stdout.decode().strip()
    tracked = git_paths(["diff", "--no-ext-diff", "--no-renames", "--name-only", merge_base], root)
    return sorted({*tracked, *git_paths(["ls-files", "--others", "--exclude-standard"], root)})


def commands(plan, crates, full=False):
    """(directory, argv) in the order to run: cheapest first."""
    python = [sys.executable, "-m", "unittest", "discover"]
    steps = []
    if full or any(path.startswith((".github/workflows/", "scripts/")) for path in plan.shared):
        steps.append((".", [*python, "-s", "scripts", "-p", "test_*.py"]))
    if "python" in plan.checks:
        steps.append((".", [*python, "-s", "python", "-p", "test_*.py"]))
    if "release_notes" in plan.checks and os.name != "nt":
        steps.append((".", ["bash", "scripts/github_release_notes.sh", "--self-test"]))
    if "frontend_assets" in plan.checks:
        steps.append((".", ["node", "--test", "ui/build-fast.test.mjs"]))
    if "relay_worker" in plan.checks:
        steps.append((".", ["node", "--test", "crates/wisp-sync/cloudflare/relay.test.mjs"]))
    if "website" in plan.checks:
        steps.append((".", ["npm", "test", "--prefix", "docs"]))
        if PAGE_GENERATOR:
            steps.append((".", [*python, "-s", "docs", "-p", "test_build_*.py"]))
    if "ui_check" in plan.checks:
        steps.append(("ui", ["cargo", "test", "--locked"]))
        steps.append(("ui", ["cargo", "check", "--locked", "--target", "wasm32-unknown-unknown"]))
    if plan.test:
        steps.append((".", ["cargo", "test", "--locked", *package_arguments(plan.test, crates).split()]))
    if needs_dto_contract(plan):
        steps.append((".", ["cargo", "test", "--locked", "-p", "wisp-tauri", "--lib", "dto_contract_tests"]))
    if plan.compile:
        steps.append((".", ["cargo", "check", "--locked", "--tests",
                            *package_arguments(plan.compile, crates).split()]))
    return steps


def left_to_ci(plan, paths):
    notes = []
    if plan.shared:
        notes.append("every module, because these affect all of them: " + ", ".join(plan.shared[:10]))
    if "ui" in plan.checks:
        notes.append("the Playwright suite (cd ui-tests && npx playwright test)")
        specs = [path[len("ui-tests/"):] for path in paths
                 if path.startswith("ui-tests/tests/") and path.endswith(".spec.ts")]
        if specs:
            notes.append("  only the specs you changed: cd ui-tests && npx playwright test " + " ".join(specs))
    if "website" in plan.checks and not PAGE_GENERATOR:
        notes.append("the page generator tests (pip install -r docs/requirements-pages.txt)")
    if "desktop" in plan.checks:
        notes.append("the native window regressions on Windows and macOS")
    if any(path.startswith(("apps/", "contracts/")) for path in paths):
        notes.append("the iOS and Android workflows")
    return notes


def main(arguments=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--run", action="store_true", help="run the plan instead of printing it")
    parser.add_argument("--full", action="store_true", help="select every module (slow)")
    parser.add_argument("--base", default="origin/main", help="compare with this commit (default: origin/main)")
    options = parser.parse_args(arguments)

    crates = Crates()
    paths = []
    if options.full:
        plan = everything(crates, "--full")
    else:
        try:
            paths = local_changes(options.base)
        except (OSError, subprocess.CalledProcessError):
            print(f"Cannot compare with {options.base}, so every module could be affected.\n"
                  "Fetch it, name another commit with --base, or use --full.", file=sys.stderr)
            return 2
        plan = plan_for(paths, crates)
        print(f"{len(paths)} files differ from {options.base}.")

    steps = commands(plan, crates, options.full)
    if not steps:
        print("Nothing to run locally.")
    for directory, argv in steps:
        shown = ["python3" if part == sys.executable else part for part in argv]
        print(("  " if directory == "." else f"  cd {directory} && ") + " ".join(map(shlex.quote, shown)))
    notes = [] if options.full else left_to_ci(plan, paths)
    if notes:
        print("Left to CI:", *notes, sep="\n  ")
    if not options.run:
        return 0

    environment = {**os.environ, "WISP_CATALOG_OFFLINE": "1"}
    failed = []
    for directory, argv in steps:
        print("\n> " + " ".join(argv), flush=True)
        start = time.monotonic()
        # npm is npm.cmd on Windows, which only `which` resolves.
        program = shutil.which(argv[0])
        code = 127 if program is None else subprocess.run(
            [program, *argv[1:]], cwd=Path(ROOT, directory), env=environment).returncode
        if program is None:
            print(f"{argv[0]} is not installed")
        print(f"> {'ok' if code == 0 else 'FAILED'} in {time.monotonic() - start:.0f} s", flush=True)
        if code:
            failed.append(" ".join(argv))
    if failed:
        print("\nFailed:", *failed, sep="\n  ")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())

"""Decide what a set of changed files has to build and test.

CI (`.github/workflows/ci-changes.yml`) and the local `scripts/affected_tests.py`
both use this module, so they cannot disagree. The rule, in one sentence: a
module is tested when one of its own files, or a file its code reads, changes;
modules that only depend on it are compiled, not tested.

Files nobody claims, shared build inputs, and a missing diff select everything.
So does every push to main, which is where untouched modules are covered.
"""

from collections import namedtuple
import json
import os
from pathlib import Path
import posixpath
import re
import subprocess


ROOT = Path(__file__).resolve().parents[1]

# Job groups other than the Rust crates, which `Plan.test` names one by one.
# `website` has its own workflow and is only used by affected_tests.py.
CHECKS = ("ui_check", "ui", "desktop", "python", "release_notes", "frontend_assets",
          "relay_worker", "website")

# Inputs of every build, or of this selection itself.
SHARED = {
    "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "scripts/ci_scope.py",
    "scripts/test_ci_scope.py", "scripts/affected_tests.py",
    ".github/workflows/ci-changes.yml", ".github/workflows/test.yml",
}
# Workflows that no job in test.yml builds, runs or reads.
STANDALONE_WORKFLOWS = frozenset(f".github/workflows/{name}.yml" for name in (
    "android", "android-icons", "docs-cloudflare-deploy", "docs-downloads-r2-sync",
    "ios", "relay-image", "release-android", "release-create", "server",
    "spam-guard", "website",
))
# ui-tests/tests/build-config.spec.ts checks the text of these.
PACKAGING_WORKFLOWS = frozenset(f".github/workflows/{name}.yml" for name in (
    "build-macos", "build-windows", "pages", "release-linux", "release-macos",
    "release-windows", "test-windows-signing",
))
# Directories that crates open at run time. Files named by `include_str!`,
# `include_bytes!` or `#[path]` are found by `included_files` instead.
READ_AT_RUN_TIME = {
    "browser-extension/": {"wisp-runs", "wisp-server", "wisp-tauri"},
    "community-skills/": {"wisp-skills"},
    "python/": {"wisp-runtime"},
    "r/": {"wisp-runtime"},
    "seed/": {"wisp-server", "wisp-tauri"},
    "skills/": {"wisp-skills"},
}
# Files outside ui/ and ui-tests/ that the Playwright suite serves or reads.
READ_BY_PLAYWRIGHT = re.compile(
    r"crates/wisp-sync/src/remote\.(rs|html|js)|src-tauri/tauri\.[a-z.]*conf\.json"
    r"|docs/assets/wordmark-(light|dark)\.svg"
    r"|vendor/leptos_(reactive|dom)/.*|scripts/(wasm-bindgen-wrapper\.sh|strip_reference_types\.py)"
)
# Crates with a regression of their own in the three-OS headless job.
HEADLESS = {"wisp-mcp", "wisp-acp", "wisp-dev", "wisp-store", "wisp-runtime"}

# `shared` lists the changed files that select everything.
Plan = namedtuple("Plan", "test compile checks shared")


class Crates:
    """The workspace crates, who depends on whom, and who includes which file."""

    def __init__(self, root=ROOT):
        self.directories, normal, development = {}, {}, {}
        for manifest in sorted([*root.glob("crates/*/Cargo.toml"), root / "src-tauri/Cargo.toml",
                                root / "ui/Cargo.toml"]):
            text = manifest.read_text(encoding="utf-8")
            name = re.search(r'^name = "([^"]+)"', text, re.M).group(1)
            self.directories[manifest.parent.relative_to(root).as_posix() + "/"] = name
            section = ""
            for line in text.splitlines():
                if line.startswith("["):
                    section = line
                dependency = re.match(r"(wisp-[a-z]+)\s*[.=]", line)
                if dependency and section.endswith("dependencies]"):
                    graph = development if "dev-dependencies" in section else normal
                    graph.setdefault(name, set()).add(dependency.group(1))
        self.normal, self.development = normal, development
        self.ui = self.directories["ui/"]
        self.workspace = frozenset(self.directories.values()) - {self.ui}
        self.readers = self.included_files(root)

    def included_files(self, root):
        readers = {}
        for directory, name in self.directories.items():
            for source in (root / directory).rglob("*.rs"):
                relative = source.relative_to(root).as_posix()
                if relative.startswith(directory + "target/"):
                    continue
                for path in re.findall(r'(?:include_(?:str|bytes)!\(\s*|#\[path\s*=\s*)"(\.\./[^"]+)"',
                                       source.read_text(encoding="utf-8")):
                    target = posixpath.normpath(posixpath.join(posixpath.dirname(relative), path))
                    if not target.startswith(directory):
                        readers.setdefault(target, set()).add(name)
        return readers

    def owner(self, path):
        return next((name for directory, name in self.directories.items()
                     if path.startswith(directory)), None)

    def dependents(self, changed):
        """Everything that has to be recompiled, the changed crates excluded."""
        found = set(changed)
        while True:
            more = {name for name, needs in self.normal.items() if needs & found} - found
            if not more:
                break
            found |= more
        # A dev-dependency reaches that crate's tests but nothing beyond it.
        found |= {name for name, needs in self.development.items() if needs & found}
        return found - set(changed)


def classify(path, crates):
    """The crates and checks one file belongs to, or None when it affects all."""
    if path in SHARED or path.startswith(".cargo/"):
        return None
    test = set(crates.readers.get(path, ()))
    checks = set()
    known = bool(test)

    owner = crates.owner(path)
    if path.startswith("crates/wisp-sync/cloudflare/"):
        return test, {"relay_worker"}
    if owner:
        test.add(owner)
        known = True
    for directory, names in READ_AT_RUN_TIME.items():
        if path.startswith(directory):
            test |= names
            known = True
    # The R worker's tests are Python tests that start `Rscript`.
    if path.startswith(("python/", "r/")) or (
        path.startswith("skills/") and path.endswith(".py")
    ):
        checks.add("python")
    if owner == "wisp-tauri":
        checks.add("desktop")
    if path.startswith(("ui/", "ui-tests/")) or READ_BY_PLAYWRIGHT.fullmatch(path):
        known = True
        checks.add("ui")
    if path.startswith("ui-tests/website-tests/") or path == "ui-tests/playwright.website.config.ts":
        checks = {"website"}
    if path in PACKAGING_WORKFLOWS:
        return test, {"ui"}
    if path in {"ui/build-fast.mjs", "ui/build-fast.test.mjs"}:
        checks.add("frontend_assets")
    if crates.ui in test:
        test.discard(crates.ui)
        checks.add("ui_check")
    if path.startswith("vendor/tao/"):
        return test, {"desktop"}
    if path.startswith("vendor/leptos_"):
        checks.add("ui_check")
    if path == "scripts/github_release_notes.sh" or path.startswith(".github/release-notes/"):
        return test, {"release_notes"}
    if re.fullmatch(r"docs/.+/.+|docs/[^/]+(?<!\.md)|skills/[^/]+/SKILL\.md|README(_zh)?\.md"
                    r"|ui-tests/package(-lock)?\.json|\.github/workflows/website\.yml", path):
        checks.add("website")
        known = True
    if (known or path in STANDALONE_WORKFLOWS
            # ios.yml and android.yml have their own path filters.
            or path.startswith(("apps/", "docs/", "contracts/", "deploy/server/", "LICENSES/",
                                ".github/ISSUE_TEMPLATE/", ".github/actions/wait-for-release/"))
            or path in {"AGENTS.md", "LICENSE", "LICENSE.md", ".gitignore", ".github/CI.md",
                        ".github/PULL_REQUEST_TEMPLATE.md"}):
        return test, checks
    return None  # New build inputs must not silently lose coverage.


def plan_for(paths, crates):
    test, checks, shared = set(), set(), []
    for path in paths:
        result = classify(path, crates)
        if result is None:
            shared.append(path)
        else:
            test |= result[0]
            checks |= result[1]
    dependents = crates.dependents(test)
    if crates.ui in dependents:
        checks.add("ui_check")
    if "desktop" in checks:
        dependents |= {"wisp-tauri"} - test
    return Plan(frozenset(test), frozenset(dependents - {crates.ui}), frozenset(checks), shared)


def everything(crates, reason="everything"):
    return Plan(crates.workspace, frozenset(), frozenset(CHECKS), [reason])


def package_arguments(names, crates):
    if names >= crates.workspace:
        return "--workspace"
    return " ".join(f"-p {name}" for name in sorted(names))


def needs_dto_contract(plan):
    """wisp-dto's serde contract with the backend is tested inside wisp-tauri."""
    return "wisp-dto" in plan.test and "wisp-tauri" not in plan.test


def ci_outputs(plan, crates):
    if plan.shared:
        plan = everything(crates)
    built = plan.test | plan.compile
    evaluate = "wisp-cli" in built  # The agent suite runs the assembled CLI.
    flags = {check: check in plan.checks for check in CHECKS if check != "website"}
    flags.update(
        rust=bool(built), eval=evaluate, dto_contract=needs_dto_contract(plan),
        headless=evaluate or "python" in plan.checks or bool(plan.test & HEADLESS),
    )
    outputs = {name: "true" if value else "false" for name, value in flags.items()}
    outputs["modules"] = json.dumps(sorted(plan.test))
    outputs["rust_test"] = package_arguments(plan.test, crates)
    outputs["rust_check"] = package_arguments(built, crates)
    return outputs


def git_paths(arguments, cwd=None):
    # NUL delimiters preserve filenames with spaces/newlines; no filename
    # becomes shell code.
    result = subprocess.run(["git", *arguments, "-z"], cwd=cwd, check=True,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    return [os.fsdecode(path) for path in result.stdout.split(b"\0") if path]


def changed_paths(event, cwd=None):
    """Every file of a pull request, from its merge base."""
    pr = event["pull_request"]
    commits = [pr["base"]["sha"], pr["head"]["sha"]]
    for sha in commits:
        if not isinstance(sha, str) or not re.fullmatch(r"[0-9a-fA-F]{40}", sha) or sha == "0" * 40:
            raise ValueError("Missing or invalid commit in event")
    # Disabling rename detection includes both old and new paths.
    return git_paths(["diff", "--no-ext-diff", "--no-renames", "--name-only", "...".join(commits)], cwd)


def detect(event_name, event, crates, cwd=None):
    if event_name != "pull_request":
        return everything(crates), f"Complete run for {event_name or 'an unknown event'}."
    try:
        paths = changed_paths(event, cwd)
    except (KeyError, TypeError, ValueError, OSError, subprocess.CalledProcessError):
        return everything(crates), "Diff unavailable; conservatively selected everything."
    plan = plan_for(paths, crates)
    reason = f"Classified {len(paths)} changed files."
    if plan.shared:
        reason += " Everything runs because of: " + ", ".join(plan.shared[:10])
    return plan, reason


def main():
    crates = Crates()
    try:
        event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text(encoding="utf-8"))
        plan, reason = detect(os.environ["GITHUB_EVENT_NAME"], event, crates)
    except (KeyError, ValueError, OSError):
        plan, reason = everything(crates), "Event unavailable; conservatively selected everything."
    outputs = ci_outputs(plan, crates)
    text = "".join(f"{name}={value}\n" for name, value in outputs.items())
    print(reason.encode("ascii", "backslashreplace").decode())
    print(text, end="")
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        output.write(text)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
            summary.write("## CI scope\n\n" + reason.replace("\n", " ") + "\n\n| Output | Value |\n| --- | --- |\n")
            for name, value in outputs.items():
                summary.write(f"| {name} | {value or 'none'} |\n")


if __name__ == "__main__":
    main()

"""Offline regression coverage for module selection, CI wiring and Git diffs."""

import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import affected_tests
from ci_scope import (
    CHECKS, PACKAGING_WORKFLOWS, ROOT, SHARED, STANDALONE_WORKFLOWS, Crates, changed_paths,
    ci_outputs, classify, detect, everything, git_paths, plan_for,
)

CRATES = Crates()


def plan(*paths):
    return plan_for(paths, CRATES)


def outputs(*paths):
    return ci_outputs(plan(*paths), CRATES)


def local(*paths):
    return [" ".join(["python3" if part == sys.executable else part for part in argv])
            for _, argv in affected_tests.commands(plan(*paths), CRATES)]


class SelectionTests(unittest.TestCase):
    def assert_selects(self, path, test=(), checks=()):
        with self.subTest(path=path):
            selected = plan(path)
            self.assertEqual(selected.shared, [])
            self.assertEqual(selected.test, set(test))
            self.assertEqual(selected.checks, set(checks))

    def test_one_crate_is_tested_and_its_dependents_are_only_compiled(self):
        store = plan("crates/wisp-store/src/lib.rs")
        self.assertEqual(store.test, {"wisp-store"})
        self.assertEqual(store.compile, {"wisp-app", "wisp-cli", "wisp-runs", "wisp-server",
                                         "wisp-service", "wisp-tauri"})
        self.assertEqual(store.checks, set())
        ci = outputs("crates/wisp-store/src/lib.rs")
        self.assertEqual(ci["rust_test"], "-p wisp-store")
        self.assertIn("-p wisp-tauri", ci["rust_check"])
        self.assertEqual(json.loads(ci["modules"]), ["wisp-store"])
        self.assertEqual((ci["eval"], ci["ui"], ci["ui_check"], ci["desktop"], ci["python"]),
                         ("true", "false", "false", "false", "false"))

    def test_wisp_bio_is_tested_only_when_its_own_files_change(self):
        self.assertEqual(plan("crates/wisp-bio/src/http.rs").test, {"wisp-bio"})
        for path in ["crates/wisp-llm/src/lib.rs", "crates/wisp-tools/src/lib.rs", "src-tauri/src/lib.rs"]:
            with self.subTest(path=path):
                self.assertNotIn("wisp-bio", plan(path).test)
        self.assertIn("wisp-bio", plan("crates/wisp-tools/src/lib.rs").compile)

    def test_the_desktop_shell_needs_neither_playwright_nor_other_crates(self):
        self.assert_selects("src-tauri/src/agent_turn.rs", {"wisp-tauri"}, {"desktop"})
        self.assertEqual(outputs("src-tauri/src/agent_turn.rs")["headless"], "false")
        self.assertEqual(plan("vendor/tao/src/lib.rs").compile, {"wisp-tauri"})

    def test_the_ui_needs_no_backend(self):
        for path in ["ui/src/app.rs", "ui/Cargo.lock", "vendor/leptos_reactive/src/lib.rs",
                     "vendor/leptos_dom/src/lib.rs"]:
            self.assert_selects(path, checks={"ui", "ui_check"})
        self.assert_selects("ui-tests/tests/ui.spec.ts", checks={"ui"})
        self.assert_selects("ui/build-fast.mjs", checks={"ui", "ui_check", "frontend_assets"})
        self.assertEqual(outputs("ui/src/app.rs")["rust"], "false")

    def test_documentation_needs_nothing_and_the_website_only_its_own_tests(self):
        for path in ["docs/hooks.md", "AGENTS.md", "LICENSE", ".github/CI.md", "apps/ios/README.md"]:
            self.assert_selects(path)
        for path in ["docs/index.html", "README.md", "docs/wechat/en/skills.md",
                     "ui-tests/website-tests/downloads.spec.ts"]:
            self.assert_selects(path, checks={"website"})
        for value in outputs("docs/hooks.md", "docs/index.html").values():
            self.assertIn(value, {"false", "", "[]"})

    def test_mobile_apps_run_only_their_own_workflows(self):
        self.assert_selects("apps/ios/WispScience/ChecklistModel.swift")
        self.assert_selects("apps/android/gradle/libs.versions.toml")
        self.assertEqual(plan("apps/ios/Package.swift", "crates/wisp-runs/src/lib.rs").test, {"wisp-runs"})

    def test_the_shared_dto_crate_compiles_everything_and_checks_its_contract(self):
        ci = outputs("crates/wisp-dto/src/lib.rs")
        self.assertEqual(ci["rust_test"], "-p wisp-dto")
        self.assertEqual((ci["dto_contract"], ci["ui_check"], ci["ui"]), ("true", "true", "false"))
        for name in CRATES.workspace - {"wisp-dev", "wisp-paths"}:
            self.assertIn(f"-p {name}", ci["rust_check"])
        # The complete wisp-tauri suite already contains the contract tests.
        self.assertEqual(outputs("crates/wisp-dto/src/lib.rs", "src-tauri/src/lib.rs")["dto_contract"],
                         "false")

    def test_files_outside_a_crate_belong_to_the_crates_that_read_them(self):
        self.assert_selects("docs/skill-authoring.md", {"wisp-skills"})
        self.assert_selects("contracts/project-browser/v1/sessions.json", {"wisp-dto", "wisp-service"},
                            {"ui_check"})
        self.assert_selects("ui-tests/fixtures/docx-review.docx", {"wisp-tauri"}, {"ui"})
        self.assert_selects("ui/src/styles/share-export.css", {"wisp-tauri"}, {"ui", "ui_check"})
        self.assert_selects("src-tauri/model_catalog.snapshot.json",
                            {"wisp-cli", "wisp-server", "wisp-tauri"}, {"desktop"})
        self.assert_selects("src-tauri/tauri.conf.json", {"wisp-tauri"}, {"desktop", "ui"})
        self.assert_selects("crates/wisp-sync/src/remote.html", {"wisp-sync"}, {"ui"})
        self.assert_selects("docs/assets/wordmark-dark.svg", checks={"ui", "website"})
        self.assert_selects("python/kernel_worker.py", {"wisp-runtime"}, {"python"})
        self.assert_selects("r/kernel_worker.R", {"wisp-runtime"}, {"python"})
        self.assert_selects("seed/new-demo/session.json", {"wisp-server", "wisp-tauri"})
        self.assert_selects("browser-extension/background.js", {"wisp-runs", "wisp-server", "wisp-tauri"})
        self.assert_selects("skills/paper-narrative/runtime.py", {"wisp-skills"}, {"python"})
        self.assert_selects("crates/wisp-sync/cloudflare/relay.mjs", checks={"relay_worker"})
        self.assert_selects("scripts/github_release_notes.sh", checks={"release_notes"})

    def test_every_crate_is_known_and_selects_itself(self):
        members = re.findall(r'^    "((?:crates/[a-z-]+|src-tauri))",$',
                             (ROOT / "Cargo.toml").read_text(encoding="utf-8"), re.M)
        self.assertEqual({member + "/" for member in members}, set(CRATES.directories) - {"ui/"})
        for member in members:
            with self.subTest(member=member):
                self.assertEqual(plan(member + "/src/new.rs").test, {CRATES.directories[member + "/"]})

    def test_a_development_dependency_does_not_spread_further(self):
        core = plan("crates/wisp-core/src/lib.rs")
        self.assertIn("wisp-runs", core.compile)  # Its tests use wisp-core.
        self.assertNotIn("wisp-service", core.compile)  # It only uses wisp-app.

    def test_shared_and_unknown_files_select_everything(self):
        complete = ci_outputs(everything(CRATES), CRATES)
        self.assertEqual(complete["rust_test"], "--workspace")
        self.assertNotIn("false", {value for name, value in complete.items() if name != "dto_contract"})
        for path in [*SHARED, ".cargo/config.toml", "new-component/build.toml", "scripts/new_build.py",
                     ".github/workflows/new.yml", "crates/removed-crate/src/lib.rs"]:
            with self.subTest(path=path):
                self.assertEqual(plan("docs/hooks.md", path).shared, [path])
                self.assertEqual(outputs("docs/hooks.md", path), complete)

    def test_only_a_readable_pull_request_diff_narrows_the_run(self):
        sha = "a" * 40
        pull = {"pull_request": {"base": {"sha": sha}, "head": {"sha": "b" * 40}}}
        for name, event in [("push", {"before": sha, "after": "b" * 40}), ("workflow_dispatch", {}),
                            ("pull_request", {}),
                            ("pull_request", {"pull_request": {"base": {"sha": "--option"},
                                                               "head": {"sha": sha}}})]:
            with self.subTest(name=name, event=event):
                self.assertTrue(detect(name, event, CRATES)[0].shared)
        with patch("ci_scope.subprocess.run", side_effect=subprocess.CalledProcessError(128, "git")):
            self.assertTrue(detect("pull_request", pull, CRATES)[0].shared)
        with patch("ci_scope.changed_paths", return_value=[]):
            self.assertEqual(detect("pull_request", pull, CRATES)[0], plan())


class LocalCommandTests(unittest.TestCase):
    def test_local_commands_match_the_selection(self):
        self.assertEqual(local("crates/wisp-bio/src/lib.rs"), [
            "cargo test --locked -p wisp-bio",
            "cargo check --locked --tests -p wisp-cli -p wisp-server -p wisp-tauri",
        ])
        self.assertEqual(local("ui/src/app.rs"), [
            "cargo test --locked", "cargo check --locked --target wasm32-unknown-unknown"])
        self.assertEqual(local("docs/hooks.md"), [])
        self.assertIn("npm test --prefix docs", local("docs/index.html"))
        self.assertIn("python3 -m unittest discover -s python -p test_*.py", local("python/kernel_worker.py"))
        self.assertIn("cargo test --locked -p wisp-tauri --lib dto_contract_tests",
                      local("crates/wisp-dto/src/lib.rs"))

    def test_a_shared_file_never_starts_the_complete_suite_by_itself(self):
        selected = plan("Cargo.lock", "crates/wisp-bio/src/lib.rs")
        self.assertNotIn("--workspace", " ".join(local("Cargo.lock", "crates/wisp-bio/src/lib.rs")))
        self.assertIn("Cargo.lock", affected_tests.left_to_ci(selected, [])[0])

    def test_printing_runs_nothing_and_an_unknown_base_stops(self):
        with patch("affected_tests.local_changes", return_value=["crates/wisp-bio/src/lib.rs"]), \
                patch("affected_tests.subprocess.run") as run, patch("builtins.print"):
            self.assertEqual(affected_tests.main([]), 0)
            self.assertEqual(affected_tests.main(["--full"]), 0)
            run.assert_not_called()
        with patch("affected_tests.local_changes", side_effect=subprocess.CalledProcessError(128, "git")), \
                patch("builtins.print"):
            self.assertEqual(affected_tests.main(["--run"]), 2)


class WorkflowTriggerTests(unittest.TestCase):
    def triggers(self, name):
        text = (ROOT / ".github/workflows" / name).read_text()
        return text[text.index("\non:\n"):text.index("\npermissions:")]

    def test_every_selection_output_reaches_the_jobs(self):
        declared = (ROOT / ".github/workflows/ci-changes.yml").read_text(encoding="utf-8")
        jobs = (ROOT / ".github/workflows/test.yml").read_text(encoding="utf-8")
        used = set(re.findall(r"needs\.changes\.outputs\.([a-z_]+)", jobs))
        self.assertEqual(used, set(outputs()))
        for name in used:
            self.assertIn(f"jobs.detect.outputs.{name} ", declared)
            self.assertIn(f"steps.scope.outputs.{name} ", declared)

    def test_the_required_check_waits_for_every_job(self):
        jobs = (ROOT / ".github/workflows/test.yml").read_text(encoding="utf-8")
        names = set(re.findall(r"^  ([a-z0-9-]+):$", jobs[jobs.index("\njobs:\n"):], re.M))
        gate = jobs[jobs.index("\n  tests-passed:\n"):]
        self.assertEqual(set(re.findall(r"^      - ([a-z0-9-]+)$", gate, re.M)), names - {"tests-passed"})
        # A job that no runner picked up ends as "abandoned".
        self.assertIn("success|skipped) ;;\n              *) exit 1 ;;", gate)

    def test_a_push_that_changes_a_tested_file_starts_the_complete_run(self):
        patterns = re.findall(r'^      - "?([^"\n]+)"?$', self.triggers("test.yml"), re.M)
        self.assertEqual(patterns[0], "**")
        rules = []
        for pattern in patterns:
            expression = re.escape(pattern.lstrip("!")).replace(r"\*\*", ".*").replace(r"\*", "[^/]*")
            rules.append((not pattern.startswith("!"), re.compile(expression)))
        for path in git_paths(["ls-files"], ROOT):
            starts = [include for include, rule in rules if rule.fullmatch(path)][-1]
            result = classify(path, CRATES)
            needed = result is None or bool(result[0] or result[1] - {"website"})
            # Only mobile apps may read a contract; a few of those still start it.
            if starts != needed and not path.startswith("contracts/"):
                self.fail(f"{path}: push starts test.yml: {starts}; selected: {needed}")

    def test_workflows_outside_the_test_suite_do_not_run_it(self):
        for path in STANDALONE_WORKFLOWS | PACKAGING_WORKFLOWS:
            self.assertTrue((ROOT / path).is_file(), path)
        self.assertEqual(plan(*STANDALONE_WORKFLOWS).checks, {"website"})
        read_by_ui_tests = set(re.findall(
            r"\.github/workflows/[a-z-]+\.yml",
            (ROOT / "ui-tests/tests/build-config.spec.ts").read_text(encoding="utf-8")))
        self.assertEqual(read_by_ui_tests, PACKAGING_WORKFLOWS)
        self.assertEqual(plan(*PACKAGING_WORKFLOWS).checks, {"ui"})

    def test_pull_request_and_push_filters_match(self):
        for name in ["android.yml", "android-icons.yml", "ios.yml", "relay-image.yml",
                     "website.yml"]:
            with self.subTest(name=name):
                lists = re.findall(r"    paths:\n((?:      - .*\n)+)", self.triggers(name))
                self.assertEqual(len(lists), 2)
                self.assertEqual(lists[0], lists[1])

    def test_mobile_workflows_do_not_start_each_other(self):
        self.assertNotIn("apps/android", self.triggers("ios.yml"))
        ios_inputs = set(re.findall(r"apps/ios/[^']*", self.triggers("android.yml")))
        self.assertEqual(ios_inputs, {"apps/ios/WispScience/DemoData/**"})

    def test_android_and_desktop_release_tags_are_separate(self):
        self.assertIn('tags: ["android-v*"]', self.triggers("release-android.yml"))
        for name in ["release-create.yml", "release-windows.yml", "release-macos.yml",
                     "release-linux.yml", "relay-image.yml"]:
            with self.subTest(name=name):
                self.assertIn('tags: ["v*"]', self.triggers(name))
        android = (ROOT / ".github/workflows/release-android.yml").read_text()
        # Desktop updaters follow releases/latest.
        self.assertIn("--latest=false", android)


class GitDiffTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.git("init", "--initial-branch=main")
        self.base = self.commit({"README.md": "initial"})

    def git(self, *args):
        # Auto maintenance detaches into the background (Git >= 2.47) and can
        # still be writing objects/pack while the temp directory is removed.
        return subprocess.run(
            ["git", "-c", "user.name=CI scope test", "-c", "user.email=ci@example.test",
             "-c", "commit.gpgsign=false", "-c", "gc.auto=0", "-c", "maintenance.auto=false",
             *args],
            cwd=self.root, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        ).stdout.decode().strip()

    def commit(self, files):
        for name, contents in files.items():
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(contents)
        self.git("add", "--all")
        self.git("commit", "-m", "fixture change")
        return self.git("rev-parse", "HEAD")

    def pull_request(self, base, head):
        return {"pull_request": {"base": {"sha": base}, "head": {"sha": head}}}

    def test_pr_uses_all_branch_commits_and_excludes_unmerged_base_changes(self):
        main = self.commit({"crates/core/src/lib.rs": "main only"})
        self.git("switch", "-c", "feature", self.base)
        self.commit({"ui/src/app.rs": "first PR commit"})
        head = self.commit({"apps/ios/App.swift": "second PR commit"})
        self.assertEqual(set(changed_paths(self.pull_request(main, head), self.root)),
                         {"ui/src/app.rs", "apps/ios/App.swift"})

    def test_deletions_and_both_sides_of_renames_are_included(self):
        before = self.commit({"src-tauri/old file": "same content"})
        new_name = "apps/ios/file with\na newline.swift"
        destination = self.root / new_name
        destination.parent.mkdir(parents=True)
        (self.root / "src-tauri/old file").rename(destination)
        (self.root / "README.md").unlink()
        head = self.commit({})
        event = self.pull_request(before, head)
        self.assertEqual(set(changed_paths(event, self.root)),
                         {"src-tauri/old file", "README.md", new_name})
        self.assertEqual(detect("pull_request", event, CRATES, self.root)[0].test, {"wisp-tauri"})

    def test_large_diff_does_not_truncate_late_backend_changes(self):
        files = {f"apps/ios/fixture-{i:04}.swift": "fixture" for i in range(3001)}
        files["src-tauri/src/lib.rs"] = "must not be missed"
        event = self.pull_request(self.base, self.commit(files))
        self.assertEqual(len(changed_paths(event, self.root)), 3002)
        self.assertEqual(detect("pull_request", event, CRATES, self.root)[0].test, {"wisp-tauri"})

    def test_local_changes_include_uncommitted_and_untracked_files(self):
        self.git("switch", "-c", "feature")
        self.commit({"ui/src/app.rs": "committed"})
        (self.root / "README.md").write_text("edited")
        (self.root / "new file.py").write_text("untracked")
        self.assertEqual(affected_tests.local_changes("main", self.root),
                         ["README.md", "new file.py", "ui/src/app.rs"])


if __name__ == "__main__":
    unittest.main()

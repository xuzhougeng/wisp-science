"""Offline regression coverage for CI routing and Git event ranges."""

from pathlib import Path
import re
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from ci_scope import (
    ALL, APPLICATIONS, BACKEND, PACKAGING_WORKFLOWS, STANDALONE_WORKFLOWS,
    changed_paths, detect, diff_range, select_scopes,
)

ROOT = Path(__file__).resolve().parents[1]


class ScopeTests(unittest.TestCase):
    def test_ios_only_runs_only_the_ios_workflow(self):
        self.assertEqual(select_scopes([
            "apps/ios/WispScience/ChecklistModel.swift",
            "apps/ios/WispScienceTests/OfflineResearchTests.swift",
            "apps/ios/WispScience.xcodeproj/project.pbxproj",
            "apps/ios/Package.swift", ".github/workflows/ios.yml",
        ]), set())

    def test_ios_with_shared_backend_keeps_integration_coverage(self):
        for shared in ["crates/wisp-dto/src/checklist.rs",
                       "src-tauri/src/channels/remote.rs", "contracts/research-checklist/v1/sync.json",
                       "Cargo.lock", ".cargo/config.toml"]:
            with self.subTest(shared=shared):
                self.assertEqual(select_scopes(["apps/ios/Package.swift", shared]), APPLICATIONS)
        self.assertEqual(select_scopes(["apps/ios/Package.swift", "crates/wisp-store/src/lib.rs"]),
                         BACKEND)

    def test_android_only_runs_only_the_android_workflow(self):
        self.assertEqual(select_scopes([
            "apps/android/app/src/main/java/science/wisp/android/WorkspaceModel.kt",
            "apps/android/remote/src/test/kotlin/science/wisp/remote/DemoServiceTest.kt",
            "apps/android/scripts/export_icons.py", "apps/android/gradle/libs.versions.toml",
            ".github/workflows/android.yml",
        ]), set())
        self.assertEqual(select_scopes(["apps/android/README.md", "contracts/research-checklist/v1/sync.json"]),
                         APPLICATIONS)
        self.assertEqual(select_scopes(["apps/android/README.md", "apps/ios/README.md"]), set())

    def test_website_only_does_not_build_apps(self):
        self.assertEqual(select_scopes([
            "docs/index.html", "README.md", "ui-tests/website-tests/downloads.spec.ts",
            "ui-tests/playwright.website.config.ts", ".github/workflows/website.yml",
        ]), set())
        self.assertEqual(select_scopes(["ui-tests/package-lock.json"]), {"ui"})

    def test_webview_ui_is_independent_of_mobile(self):
        self.assertEqual(select_scopes(["ui/vendor-src/scientific-preview.mjs"]), {"ui"})
        self.assertEqual(select_scopes(["crates/wisp-server/src/lib.rs"]), BACKEND)
        self.assertFalse({"gpui", "macos", "windows", "shared_assets", "ios", "android"} & ALL)

    def test_web_ui_dependencies_and_shared_icons(self):
        for path in ["ui/src/app.rs", "ui/Cargo.lock", "vendor/leptos_reactive/src/lib.rs", "vendor/leptos_dom/src/lib.rs"]:
            with self.subTest(path=path):
                self.assertEqual(select_scopes([path]), {"ui"})
        self.assertEqual(select_scopes(["ui/build-fast.mjs"]), {"ui", "frontend_assets"})
        self.assertEqual(select_scopes(["crates/wisp-sync/cloudflare/relay.mjs"]), {"relay_worker"})
        self.assertIn("rust", select_scopes(["crates/wisp-sync/src/remote.rs"]))
        self.assertEqual(select_scopes(["ui/src/app_support/messages.rs"]), {"ui"})
        self.assertEqual(select_scopes(["ui/logo.svg"]), {"ui"})
        self.assertEqual(select_scopes(["vendor/tao/src/lib.rs"]), {"rust", "desktop"})

    def test_runtime_skills_are_not_documentation(self):
        self.assertIn("headless", select_scopes(["skills/example/SKILL.md"]))
        self.assertIn("rust", select_scopes(["python/test_worker.py"]))
        # Compiled into a wisp-skills test, unlike every other page in docs/.
        self.assertEqual(select_scopes(["docs/skill-authoring.md"]), {"rust"})

    def test_unknown_inputs_and_routing_changes_run_everything(self):
        for path in ["new-component/build.toml", "scripts/new_build.py", "scripts/ci_scope.py",
                     "scripts/test_ci_scope.py", ".github/workflows/ci-changes.yml",
                     ".github/workflows/test.yml", ".github/workflows/new.yml"]:
            with self.subTest(path=path):
                self.assertEqual(select_scopes([path]), ALL)
        self.assertEqual(select_scopes(["scripts/github_release_notes.sh"]), {"release_notes"})

    def test_workflows_outside_the_test_suite_do_not_run_it(self):
        for path in STANDALONE_WORKFLOWS | PACKAGING_WORKFLOWS:
            self.assertTrue((ROOT / path).is_file(), path)
        self.assertEqual(select_scopes(STANDALONE_WORKFLOWS), set())
        self.assertEqual(select_scopes([".github/actions/wait-for-release/action.yml"]), set())
        read_by_ui_tests = set(re.findall(r"\.github/workflows/[a-z-]+\.yml",
                                          (ROOT / "ui-tests/tests/build-config.spec.ts").read_text()))
        self.assertEqual(read_by_ui_tests, PACKAGING_WORKFLOWS)
        self.assertEqual(select_scopes(PACKAGING_WORKFLOWS), {"ui"})

    def test_no_changes_skip_jobs_but_invalid_or_missing_diffs_run_all(self):
        self.assertEqual(select_scopes([]), set())
        sha = "a" * 40
        for name, event in [("workflow_dispatch", {}), ("pull_request", {}),
                            ("push", {"before": "0" * 40, "after": sha}),
                            ("push", {"before": "--option", "after": sha})]:
            with self.subTest(name=name, event=event):
                self.assertEqual(detect(name, event)[0], ALL)
        with patch("ci_scope.subprocess.run", side_effect=subprocess.CalledProcessError(128, "git")):
            self.assertEqual(detect("push", {"before": sha, "after": "b" * 40})[0], ALL)


class WorkflowTriggerTests(unittest.TestCase):
    def triggers(self, name):
        text = (ROOT / ".github/workflows" / name).read_text()
        return text[text.index("\non:\n"):text.index("\npermissions:")]

    def test_pull_request_and_push_filters_match(self):
        for name in ["android.yml", "android-icons.yml", "ios.yml", "relay-image.yml",
                     "server.yml", "website.yml"]:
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

    def test_pr_uses_all_branch_commits_and_excludes_unmerged_base_changes(self):
        main = self.commit({"crates/core/src/lib.rs": "main only"})
        self.git("switch", "-c", "feature", self.base)
        self.commit({"ui/src/app.rs": "first PR commit"})
        head = self.commit({"apps/ios/App.swift": "second PR commit"})
        event = {"pull_request": {"base": {"sha": main}, "head": {"sha": head}}}
        self.assertEqual(diff_range("pull_request", event), f"{main}...{head}")
        self.assertEqual(set(changed_paths("pull_request", event, self.root)),
                         {"ui/src/app.rs", "apps/ios/App.swift"})

    def test_push_includes_every_commit_and_deleted_paths(self):
        self.commit({"apps/ios/App.swift": "first commit"})
        (self.root / "README.md").unlink()
        head = self.commit({"src-tauri/src/lib.rs": "second commit"})
        event = {"before": self.base, "after": head}
        self.assertEqual(diff_range("push", event), f"{self.base}..{head}")
        self.assertEqual(set(changed_paths("push", event, self.root)),
                         {"README.md", "apps/ios/App.swift", "src-tauri/src/lib.rs"})

    def test_rename_keeps_original_component_and_unusual_filenames(self):
        before = self.commit({"src-tauri/old file": "same content"})
        new_name = "apps/ios/file with\na newline.swift"
        destination = self.root / new_name
        destination.parent.mkdir(parents=True)
        (self.root / "src-tauri/old file").rename(destination)
        head = self.commit({})
        event = {"before": before, "after": head}
        self.assertEqual(set(changed_paths("push", event, self.root)), {"src-tauri/old file", new_name})
        self.assertEqual(detect("push", event, self.root)[0], APPLICATIONS)

    def test_large_diff_does_not_truncate_late_backend_changes(self):
        files = {f"apps/ios/fixture-{i:04}.swift": "fixture" for i in range(3001)}
        files["src-tauri/src/lib.rs"] = "must not be missed"
        head = self.commit(files)
        event = {"before": self.base, "after": head}
        self.assertEqual(len(changed_paths("push", event, self.root)), 3002)
        self.assertEqual(detect("push", event, self.root)[0], APPLICATIONS)


if __name__ == "__main__":
    unittest.main()

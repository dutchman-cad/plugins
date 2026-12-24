"""Which CI jobs a pull request runs."""

import importlib.util
import os
from pathlib import Path
import unittest
from unittest import mock


def load(name: str):
    path = Path(__file__).resolve().parents[1] / f"{name}.py"
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


scope = load("ci-scope")


class Scope(unittest.TestCase):
    def full(self, files="src/a.rs", diff="", labels="", event="pull_request"):
        answers = {"gh": labels, "--name-only": files, "--function-context": diff}

        def out(*command):
            return answers["gh" if command[0] == "gh" else command[2]]

        env = {"GITHUB_EVENT_NAME": event, "GITHUB_REPOSITORY": "o/r", "PR": "1"}
        with mock.patch.dict(os.environ, env), mock.patch.object(scope, "out", out):
            return scope.everything()

    def test_an_ordinary_pull_request_runs_the_short_list(self):
        self.assertFalse(self.full(diff="+    let a = 1;"))
        self.assertFalse(self.full(diff="+#[cfg(test)]"))

    def test_the_packaging_scripts_run_everything(self):
        self.assertTrue(self.full(files="scripts/package-bundle.sh"))
        self.assertTrue(self.full(files="scripts/build-binaries.sh"))

    def test_main_runs_everything(self):
        self.assertTrue(self.full(event="push"))

    def test_the_label_runs_everything(self):
        self.assertTrue(self.full(labels="bug\nfull-ci\n"))
        self.assertFalse(self.full(labels="not-full-ci\n"))

    def test_platform_code_runs_everything(self):
        for line in ("+#[cfg(windows)]", " #[cfg(not(unix))]", "+use std::os::unix::fs::PermissionsExt;", '-    let name = "a.exe";'):
            self.assertTrue(self.full(diff=line), line)

    def test_build_and_ci_files_run_everything(self):
        for name in ("Cargo.lock", "crates/a/Cargo.toml", ".github/workflows/ci.yml"):
            self.assertTrue(self.full(files=name), name)

    def test_an_unreadable_change_runs_everything(self):
        env = {"GITHUB_EVENT_NAME": "pull_request", "GITHUB_REPOSITORY": "o/r", "PR": "1"}
        with mock.patch.dict(os.environ, env), mock.patch.object(scope, "out", side_effect=OSError):
            self.assertTrue(scope.everything())


if __name__ == "__main__":
    unittest.main()

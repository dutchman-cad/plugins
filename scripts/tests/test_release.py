"""The release checks, against a fake gh and synthetic packages; no network or builds."""

import importlib.util
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("release", REPO / "scripts/release.py")
release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release)

# Answers from the file GH_ANSWERS names and records every call in GH_CALLS.
FAKE_GH = """
import json, os, sys
answers = json.load(open(os.environ["GH_ANSWERS"]))
with open(os.environ["GH_CALLS"], "a") as calls:
    calls.write(json.dumps(sys.argv[1:]) + "\\n")
if sys.argv[1] == "release":
    print("https://example.invalid/draft")
elif "/jobs?" in sys.argv[2]:
    print(json.dumps({"jobs": answers["jobs"]}))
elif "/runs?" in sys.argv[2]:
    print(json.dumps({"workflow_runs": answers["runs"]}))
else:
    print("\\n".join(answers["tags"]))
"""
GREEN_RUN = {"id": 1, "status": "completed", "conclusion": "success", "html_url": "u"}
GREEN_JOB = {"name": "test", "conclusion": "success"}


class Release(unittest.TestCase):
    def setUp(self):
        # Keep synthetic files in the checkout, including on shared machines.
        folder = tempfile.TemporaryDirectory(prefix=".release-test-", dir=REPO)
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        gh = self.root / "bin/gh"
        gh.parent.mkdir()
        gh.write_text(f"#!{sys.executable}\n{FAKE_GH}")
        gh.chmod(0o755)
        self.answers = {"runs": [GREEN_RUN], "jobs": [GREEN_JOB], "tags": ["v0.0.9"]}
        environment = mock.patch.dict(os.environ, {
            "PATH": f"{gh.parent}{os.pathsep}{os.environ['PATH']}",
            "GH_ANSWERS": str(self.root / "answers.json"),
            "GH_CALLS": str(self.root / "calls"),
            "GITHUB_REPOSITORY": "o/r",
            "GITHUB_SHA": "a" * 40,
        })
        environment.start()
        self.addCleanup(environment.stop)
        self.answer()
        manifest = self.root / "examples/print/plugin.json"
        manifest.parent.mkdir(parents=True)
        manifest.write_text('{"component": "print.wasm"}')

    def answer(self, **changes):
        self.answers |= changes
        (self.root / "answers.json").write_text(json.dumps(self.answers))

    def created(self):
        path = self.root / "calls"
        calls = [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []
        return [call for call in calls if call[:2] == ["release", "create"]]

    def pack(self, platform, version="0.1.0", without=(), mode=0o755):
        archive = self.root / "dist" / release.archive_name(version, platform)
        archive.parent.mkdir(exist_ok=True)
        files, programs = release.package_files(platform, self.root)
        with tarfile.open(archive, "w:gz") as output:
            for name in sorted(files - set(without)):
                info = tarfile.TarInfo(f"./{name}")
                info.size = 1
                info.mode = mode if name in programs else 0o644
                output.addfile(info, io.BytesIO(b"x"))
        release.write_checksum(archive)
        return archive

    def pack_all(self, version="0.1.0"):
        return [self.pack(platform, version) for platform in release.PLATFORMS]

    def refuses_draft(self, message, version="0.1.0"):
        with self.assertRaisesRegex(release.Refused, message):
            release.draft(version, self.root)
        self.assertEqual(self.created(), [])

    def test_a_tag_is_exactly_the_package_version(self):
        self.assertEqual(release.release_version("0.1.0", "refs/tags/v0.1.0"), "0.1.0")
        self.assertEqual(release.release_version("0.1.0-rc.1", "refs/tags/v0.1.0-rc.1"), "0.1.0-rc.1")
        self.assertEqual(release.release_version("0.1.0", "refs/heads/main"), "0.1.0")

    def test_tag_and_version_differ(self):
        for package, tag in (("0.1.0", "v0.2.0"), ("0.1.0", "v0.1.0-rc.1"),
                             ("0.1.0-rc.1", "v0.1.0-rc.2"), ("0.1.0-rc.1", "v0.1.0")):
            with self.subTest(tag=tag), self.assertRaisesRegex(release.Refused, "does not match"):
                release.release_version(package, f"refs/tags/{tag}")

    def test_malformed_tags(self):
        for tag in ("v0.1.0-rc", "v0.1.0-rc.0", "v0.1.0-rc.01", "v0.1.0-rc.1x", "v0.1.0-beta.1",
                    "v0.1.0-rc.1\n", "v0.1", "v00.1.0", "vnext"):
            with self.subTest(tag=tag), self.assertRaisesRegex(release.Refused, "not supported yet"):
                release.release_version("0.1.0", f"refs/tags/{tag}")

    def test_green_ci(self):
        release.require_green()

    def test_ci_not_green(self):
        cases = {
            "never ran": {"runs": []},
            "still in_progress": {"runs": [GREEN_RUN | {"status": "in_progress"}]},
            "not green \\(failure\\)": {"runs": [GREEN_RUN | {"conclusion": "failure"}]},
            "not green \\(test\\)": {"jobs": [GREEN_JOB | {"conclusion": "skipped"}]},
        }
        for message, answers in cases.items():
            self.answer(runs=[GREEN_RUN], jobs=[GREEN_JOB])
            self.answer(**answers)
            with self.subTest(message), self.assertRaisesRegex(release.Refused, message):
                release.require_green()

    def test_a_draft_holds_every_archive_and_is_never_published(self):
        self.pack_all()
        release.draft("0.1.0", self.root)
        [call] = self.created()
        self.assertEqual(call[2], "v0.1.0")
        self.assertLessEqual({"--draft", "--latest=false", "--verify-tag", "--prerelease=false"},
                             set(call))
        self.assertEqual(sum(item.endswith((".tar.gz", ".sha256")) for item in call), 6)

    def test_a_candidate_is_a_pre_release(self):
        self.pack_all("0.1.0-rc.1")
        release.draft("0.1.0-rc.1", self.root)
        self.assertIn("--prerelease=true", self.created()[0])

    def test_a_missing_archive(self):
        self.refuses_draft("is missing")
        self.pack_all()[1].unlink()
        self.refuses_draft("macOS-ARM64")

    def test_a_wrong_checksum(self):
        archive = self.pack_all()[0]
        archive.with_name(archive.name + ".sha256").write_text(f"{'0' * 64}  {archive.name}\n")
        self.refuses_draft("does not match its .sha256")

    def test_an_incomplete_or_unrunnable_package(self):
        self.pack_all()
        self.pack("Linux-X64", without=["examples/print/print.wasm"])
        self.refuses_draft("print.wasm")
        self.pack("Linux-X64", mode=0o644)
        self.refuses_draft("cannot be run")

    def test_a_package_without_its_notices(self):
        self.pack_all()
        self.pack("Linux-X64", without=["THIRD-PARTY-NOTICES.txt"])
        self.refuses_draft("THIRD-PARTY-NOTICES.txt")
        for name in ("licenses/bridge/LICENSE-MIT", "licenses/bridge/LICENSE-APACHE"):
            with self.subTest(name=name):
                self.pack("Linux-X64", without=[name])
                self.refuses_draft(name)

    def test_a_release_that_already_exists(self):
        self.pack_all()
        self.answer(tags=["v0.1.0"])
        self.refuses_draft("already exists")

    def test_the_packaging_script_makes_what_the_check_expects(self):
        for name in ("scripts/package-bundle.sh", "README.md", "LICENSE-MIT", "LICENSE-APACHE",
                     "ATTRIBUTION.md"):
            (self.root / name).parent.mkdir(exist_ok=True)
            shutil.copy(REPO / name, self.root / name)
        built = self.root / "component-artifact/examples/print"
        built.mkdir(parents=True)
        shutil.copy(self.root / "examples/print/plugin.json", built)
        (built / "print.wasm").write_bytes(b"x")
        for program in ("dutchman-plugins", "dutchman-print"):
            path = self.root / "target/release" / program
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("#!/bin/sh\n")
            path.chmod(0o755)
        (self.root / "dist").mkdir()
        env = {k: v for k, v in os.environ.items()
               if k not in ("CARGO_TARGET_DIR", "RUNNER_OS", "EXE_SUFFIX")}
        # A stand-in for Python: it writes the notice files (test_license_notices.py covers the
        # real script) and starts no terminal session.
        python = self.root / "bin/python"
        python.write_text("#!/bin/sh\n[ \"$1\" = scripts/license-notices.py ] || exit 0\n" + "".join(
            f'mkdir -p "$2/{Path(name).parent}" && echo x > "$2/{name}"\n'
            for name in release.NOTICES))
        python.chmod(0o755)
        env["PYTHON"] = str(python)
        for platform in ("Linux-X64", "macOS-ARM64"):
            env["ARCHIVE"] = f"dist/{release.archive_name('0.1.0', platform)}"
            subprocess.run(["bash", "scripts/package-bundle.sh"], cwd=self.root, env=env,
                           check=True, capture_output=True)
            release.write_checksum(self.root / env["ARCHIVE"])
        self.pack("Windows-X64")
        release.verify("0.1.0", self.root)

    def test_sibling_revisions_come_from_ci(self):
        workflow = (REPO / ".github/workflows/ci.yml").read_text()
        self.assertEqual(set(release.sibling_pins(workflow)),
                         {"bridge_rev", "dutchman_rev", "print_rev"})
        with self.assertRaisesRegex(release.Refused, "BRIDGE_REV"):
            release.sibling_pins("env:\n  BRIDGE_REV: main\n")

    def test_the_workflow_pins_actions_and_writes_only_to_draft(self):
        text = (REPO / ".github/workflows/release.yml").read_text()
        for action in re.findall(r"uses: (\S+)", text):
            self.assertRegex(action, r"@[0-9a-f]{40}$")
        # Print builds from its own checkout, so its program must be sent to this folder.
        binaries = text.split("\n  binaries:\n")[1].split("\n  draft-release:\n")[0]
        self.assertIn("CARGO_TARGET_DIR: ${{ github.workspace }}/plugins/target", binaries)
        self.assertEqual(text.count("contents: write"), 1)
        self.assertIn("contents: write", text.split("\n  draft-release:\n")[1])
        self.assertNotIn("gh release", text)
        self.assertNotIn("continue-on-error", text)


if __name__ == "__main__":
    unittest.main()

"""The license notices, from synthetic cargo metadata and crate folders."""

import importlib.util
from pathlib import Path
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("license_notices", REPO / "scripts/license-notices.py")
notices = importlib.util.module_from_spec(spec)
spec.loader.exec_module(notices)

MIT = "Synthetic MIT text.\n"


class Notices(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix=".notices-test-", dir=REPO)
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def crate(self, name, license="MIT", files=None, version="1.0.0", folder=None, source="registry+x"):
        folder = self.root / (folder or f"registry/{name}-{version}")
        folder.mkdir(parents=True, exist_ok=True)
        for file_name, text in ({"LICENSE": MIT} if files is None else files).items():
            (folder / file_name).write_bytes(text.encode())
        return {"id": f"{name}@{version}", "name": name, "version": version, "license": license,
                "license_file": None, "source": source, "repository": None,
                "manifest_path": str(folder / "Cargo.toml")}

    def refused(self, *packages):
        with self.assertRaises(notices.Refused) as raised:
            notices.notices(list(packages))
        return str(raised.exception)

    def test_identical_texts_appear_once(self):
        text, _ = notices.notices([self.crate("a"), self.crate("b", files={"LICENSE": "Synthetic MIT text.  \r\n"})])
        self.assertEqual(text.count("Synthetic MIT text."), 1)
        self.assertIn("[1] a 1.0.0 (LICENSE), b 1.0.0 (LICENSE)", text)

    def test_every_missing_text_is_named(self):
        message = self.refused(self.crate("a", files={}), self.crate("b", files={"NOTICE": "n"}),
                               self.crate("c", license=None))
        self.assertIn("a 1.0.0: no license text", message)
        self.assertIn("b 1.0.0: no license text", message)
        self.assertIn("c 1.0.0: no license expression", message)

    def test_a_forbidden_license_is_named(self):
        for expression in ("GPL-3.0-only", "LGPL-2.1-or-later", "AGPL-3.0", "MIT AND GPL-2.0"):
            message = self.refused(self.crate("bad", license=expression))
            self.assertIn("bad 1.0.0", message)
            self.assertIn("never allowed", message)
        self.assertIn("not allowed", self.refused(self.crate("odd", license="SSPL-1.0")))
        self.assertIn("cannot be read", self.refused(self.crate("broken", license="(MIT OR")))

    def test_a_reviewed_exception_holds_only_for_its_license(self):
        text, _ = notices.notices([self.crate("option-ext", license="MPL-2.0"),
                                   self.crate("rumqttc", license="Apache-2.0", files={})])
        self.assertIn("Allowed by exception", text)
        self.assertIn("No license text in the crate", text)
        for expression in ("GPL-3.0", "SSPL-1.0"):
            self.assertIn("option-ext", self.refused(self.crate("option-ext", license=expression)))

    def test_a_text_from_the_same_project_needs_the_same_version_and_license(self):
        license = "Apache-2.0 WITH LLVM-exception"
        bare = self.crate("wasmtime-wasi-io", license=license, files={}, version="2.0.0")

        def donor(**changes):
            return self.crate("wasmtime", **{"license": license, "version": "2.0.0",
                                             "files": {"LICENSE": "project text"}, **changes})

        text, _ = notices.notices([bare, donor()])
        self.assertIn("[1] wasmtime 2.0.0 (LICENSE), wasmtime-wasi-io 2.0.0 (LICENSE)", text)
        self.assertIn("the text of wasmtime 2.0.0, from the same project, is used", text)
        self.assertEqual(text.count("project text"), 1)
        for other in ([], [donor(version="2.0.1")], [donor(license="MIT")]):
            self.assertIn("wasmtime-wasi-io 2.0.0: no license text", self.refused(bare, *other))
        (self.root / "registry/wasmtime-2.0.0/LICENSE").unlink()
        self.assertIn("wasmtime-wasi-io 2.0.0: no license text",
                      self.refused(bare, donor(files={"NOTICE": "n"})))

    def test_either_license_may_satisfy_a_choice(self):
        for expression in ("MIT OR Apache-2.0", "MIT/Apache-2.0", "Apache-2.0 WITH LLVM-exception OR MIT",
                           "(MIT OR Apache-2.0) AND Unicode-3.0"):
            self.assertEqual(notices.evaluate(expression), (True, set()), expression)
        _, remarks = notices.notices([self.crate("r", license="MIT OR LGPL-2.1-or-later")])
        self.assertIn("LGPL-2.1-or-later", remarks[0])
        self.assertFalse(notices.evaluate("Unicode-3.0 AND (GPL-2.0 OR SSPL-1.0)")[0])

    def test_only_normal_dependencies_are_followed(self):
        def node(name, *dependencies):
            return {"id": name, "deps": [{"pkg": pkg, "dep_kinds": [{"kind": kind}]}
                                         for pkg, kind in dependencies]}

        names = ("app", "used", "deep", "tested", "built")
        metadata = {
            "workspace_members": ["app"],
            "packages": [{"id": name, "name": name} for name in names],
            "resolve": {"nodes": [node("app", ("used", None), ("tested", "dev"), ("built", "build")),
                                  node("used", ("deep", None)), node("deep"), node("tested"),
                                  node("built")]},
        }
        found = notices.shipped(metadata, ("app",))
        self.assertEqual(sorted(package["name"] for package in found), ["deep", "used"])
        with self.assertRaises(notices.Refused):
            notices.shipped(metadata, ("gone",))

    def test_the_order_does_not_depend_on_the_input(self):
        packages = [self.crate("b", files={"LICENSE": "two"}), self.crate("a"),
                    self.crate("a", version="0.9.0", files={"LICENSE-APACHE": "three"})]
        self.assertEqual(notices.notices(packages), notices.notices(packages[::-1]))

    def test_a_git_crate_uses_its_repository_texts_and_siblings_are_shipped(self):
        checkout = self.root / "checkouts/pilot"
        (checkout / ".git").mkdir(parents=True)
        (checkout / "LICENSE").write_text("pilot license")
        (checkout / "NOTICE").write_text("pilot notice")
        package = self.crate("dutchman-pilot", files={}, folder="checkouts/pilot/crates/core",
                             source="git+https://github.com/dutchman-cad/pilot?rev=1#1")
        text, _ = notices.notices([package])
        self.assertIn("pilot license", text)
        (self.root / "print").mkdir()
        (self.root / "print/NOTICE").write_text("print notice")
        files = notices.sibling_files(self.root / "plugins", [package])
        self.assertEqual(files, {"licenses/pilot/LICENSE": "pilot license\n",
                                 "licenses/pilot/NOTICE": "pilot notice\n",
                                 "licenses/print/NOTICE": "print notice\n"})

    def test_the_standard_library_page_is_carried_unchanged(self):
        page = self.root / "share/doc/rust/COPYRIGHT-library.html"
        with self.assertRaisesRegex(notices.Refused, "no standard library notices"):
            notices.library_notices(self.root)
        page.parent.mkdir(parents=True)
        page.write_bytes(b"<p>Library words</p>\r\n")
        self.assertEqual(notices.library_notices(self.root), "<p>Library words</p>\r\n")


if __name__ == "__main__":
    unittest.main()

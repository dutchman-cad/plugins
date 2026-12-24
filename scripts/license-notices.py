#!/usr/bin/env python3
"""Write the license notices a package carries, into the folder given.

THIRD-PARTY-NOTICES.txt lists every crate the packaged programs and components depend on,
with its license texts. RUST-LIBRARY-NOTICES.html is the Rust standard library's notices page,
as the toolchain ships it, because Cargo does not list that library. licenses/<project>/ holds the license and NOTICE files of the
first-party siblings. Build and dev dependencies are left out. Crates for every platform are
listed, so all packages carry the same file.

It stops, naming the crates, on a missing or unreadable license expression, a missing license
text, or a license that is not allowed. It decides no legal questions.
"""

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
COMPONENTS = ("pilot", "hello-panel", "print", "importer-fusion", "importer-inventor",
              "importer-solidworks", "importer-freecad")
# Each workspace that goes into a package, and the packages in it that are shipped.
WORKSPACES = (
    (".", ("dutchman-plugins", *(f"dutchman-{name}-plugin" for name in COMPONENTS))),
    ("../print", ("dutchman-print",)),
)
# Siblings checked out beside this repository, and siblings Cargo fetches with git.
SIBLING_FOLDERS = {"print": "../print", "dutchman": "../dutchman", "bridge": "../dutchman-bridge"}
SIBLING_URLS = {"pilot": "https://github.com/dutchman-cad/pilot",
                "cadmpeg": "https://github.com/cadmpeg/cadmpeg"}

ALLOWED = frozenset({
    "0BSD", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-2-Clause", "BSD-3-Clause",
    "BSL-1.0", "CC0-1.0", "CDLA-Permissive-2.0", "ISC", "MIT", "MIT-0", "Unicode-3.0",
    "Unicode-DFS-2016", "Unlicense", "Zlib",
})
COPYLEFT = re.compile(r"^(A|L)?GPL", re.IGNORECASE)
# Reviewed exceptions. Keep these short, and say why in words that can ship with the package.
# Crates that publish no license file.
WITHOUT_TEXT = {
    "asn1-rs-impl": "a procedural macro that runs at build time.",
    "r-efi": "only used when building for UEFI, which no package is built for.",
    "rumqttc": "published without one. It is Apache-2.0, whose text is in LICENSE-APACHE; "
               "its copyright notice is not reproduced.",
}
# Crates that publish no license file, and the crate of the same project whose text covers them.
# Used only while both have the same version and license expression.
TEXT_FROM = {
    **dict.fromkeys(("cranelift-assembler-x64", "cranelift-bitset"), "cranelift-codegen"),
    **dict.fromkeys((
        "pulley-interpreter", "pulley-macros", "wasmtime-internal-component-macro",
        "wasmtime-internal-component-util", "wasmtime-internal-core",
        "wasmtime-internal-jit-debug", "wasmtime-internal-jit-icache-coherence",
        "wasmtime-internal-versioned-export-macros", "wasmtime-internal-wit-bindgen",
        "wasmtime-wasi-io"), "wasmtime"),
}
# Crates allowed under a license outside ALLOWED, only while their expression stays the same.
EXCEPTIONS = {
    "option-ext": ("MPL-2.0", "used unmodified; its source is at the repository above."),
}

NOTICE_FILE = re.compile(r"^(licen[cs]e|copying|copyright|notice|unlicense)", re.IGNORECASE)
LICENSE_TEXT = re.compile(r"^(licen[cs]e|copying|unlicense)", re.IGNORECASE)
CODE = {".rs", ".py", ".sh", ".toml", ".json", ".yml", ".yaml"}
SIZE_LIMIT = 1024 * 1024
RULE = "=" * 78


class Refused(Exception):
    pass


def evaluate(expression: str) -> tuple[bool, set[str]]:
    """Whether the allowed licenses satisfy an SPDX expression, and the GPL family names in it."""
    if len(expression) > 500:
        raise ValueError("too long")
    tokens = re.findall(r"\(|\)|/|[^\s()/]+", expression)
    copyleft: set[str] = set()

    def take() -> str:
        if not tokens:
            raise ValueError("ends early")
        return tokens.pop(0)

    def name() -> str:
        token = take()
        if token in ("(", ")", "/", "AND", "OR", "WITH"):
            raise ValueError(f"unexpected {token}")
        if COPYLEFT.match(token):
            copyleft.add(token)
        return token

    def term() -> bool:
        if tokens[:1] == ["("]:
            take()
            value = either()
            if take() != ")":
                raise ValueError("unclosed bracket")
            return value
        license_name = name()
        if tokens[:1] == ["WITH"]:
            take()
            license_name += f" WITH {name()}"
        return license_name in ALLOWED

    def both() -> bool:
        value = term()
        while tokens[:1] == ["AND"]:
            take()
            value = term() and value
        return value

    def either() -> bool:
        value = both()
        # Old manifests write "MIT/Apache-2.0" for OR.
        while tokens[:1] in (["OR"], ["/"]):
            take()
            value = both() or value
        return value

    value = either()
    if tokens:
        raise ValueError(f"unexpected {tokens[0]}")
    return value, copyleft


def read_text(path: Path) -> str:
    with path.open("rb") as source:
        data = source.read(SIZE_LIMIT + 1)
    if len(data) > SIZE_LIMIT:
        raise Refused(f"{path} is larger than {SIZE_LIMIT} bytes, which is not supported yet. "
                      "Check what it is.")
    lines = data.decode("utf-8-sig", errors="replace").splitlines()
    return "\n".join(line.rstrip() for line in lines).strip("\n")


def notice_files(folder: Path) -> list[Path]:
    """The license and NOTICE files directly in a folder or in its LICENSES folder."""
    found = []
    for path in folder.iterdir():
        if path.is_dir() and path.name.lower() in ("licenses", "licences"):
            found += [inner for inner in path.iterdir() if inner.is_file()]
        elif path.is_file() and NOTICE_FILE.match(path.name) and path.suffix.lower() not in CODE:
            found.append(path)
    return sorted(found, key=lambda path: path.relative_to(folder).as_posix())


def is_license_text(path: Path) -> bool:
    in_folder = path.parent.name.lower() in ("licenses", "licences")
    return in_folder or LICENSE_TEXT.match(path.name) is not None


def repository_root(folder: Path) -> Path | None:
    """The checkout holding a path or git crate."""
    for parent in (folder, *folder.parents):
        if (parent / ".git").exists() or (parent / ".cargo-ok").exists():
            return parent
    return None


def crate_texts(package: dict) -> list[tuple[str, str, bool]]:
    """(file name, text, whether it is a license text) for one crate."""
    folder = Path(package["manifest_path"]).parent
    files = notice_files(folder)
    declared = []
    if package.get("license_file"):
        declared = [folder / package["license_file"]]
        files += [path for path in declared if path.is_file() and path not in files]
    source = package.get("source")
    # A git or path crate often leaves its texts at the top of its repository.
    if not any(map(is_license_text, files)) and not declared and \
            (source is None or source.startswith("git+")):
        root = repository_root(folder)
        if root is not None and root != folder:
            for parent in folder.parents:
                files += [path for path in notice_files(parent) if path not in files]
                if parent == root or any(map(is_license_text, files)):
                    break
    texts = []
    for path in files:
        text = read_text(path)
        if text:
            texts.append((path.name, text, path in declared or is_license_text(path)))
    return texts


def shipped(metadata: dict, roots: tuple[str, ...]) -> list[dict]:
    """The dependencies the shipped packages reach through normal dependencies."""
    packages = {package["id"]: package for package in metadata["packages"]}
    members = set(metadata["workspace_members"])
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    names = {packages[member]["name"]: member for member in members}
    missing = sorted(set(roots) - set(names))
    if missing:
        raise Refused(f"cargo metadata does not list {', '.join(missing)}. "
                      "Update WORKSPACES in scripts/license-notices.py.")
    waiting = [names[root] for root in roots]
    seen = set(waiting)
    while waiting:
        for dependency in nodes[waiting.pop()]["deps"]:
            normal = any(kind["kind"] is None for kind in dependency["dep_kinds"])
            if normal and dependency["pkg"] not in seen:
                seen.add(dependency["pkg"])
                waiting.append(dependency["pkg"])
    return [packages[identifier] for identifier in seen - members]


def notices(packages: list[dict]) -> tuple[str, list[str]]:
    """The notices file, and remarks for the log. Refuses with every problem at once."""
    unique = {}
    for package in sorted(packages, key=lambda p: (p["name"], p["version"], p.get("source") or "",
                                                   p["manifest_path"])):
        unique.setdefault((package["name"], package["version"]), package)
    problems, remarks, listing = [], [], []
    texts: dict[str, list[str]] = {}
    for (name, version), package in unique.items():
        crate = f"{name} {version}"
        expression = package.get("license")
        if not expression:
            problems.append(f"{crate}: no license expression in its Cargo.toml.")
            continue
        try:
            allowed, copyleft = evaluate(expression)
        except ValueError as error:
            problems.append(f"{crate}: license {expression!r} cannot be read ({error}).")
            continue
        exception = EXCEPTIONS.get(name)
        excepted = not allowed and not copyleft and exception is not None \
            and exception[0] == expression
        if not allowed and not excepted:
            why = "GPL, LGPL and AGPL are never allowed" if copyleft else "it is not allowed"
            problems.append(f"{crate}: license {expression!r}: {why}.")
            continue
        if copyleft:
            remarks.append(f"{crate}: {expression!r} offers {', '.join(sorted(copyleft))} as a "
                           "choice; an allowed choice satisfies it.")
        found = crate_texts(package)
        reason = None
        if not any(is_license for _, _, is_license in found):
            reason = WITHOUT_TEXT.get(name)
            donor = unique.get((TEXT_FROM.get(name), version))
            if donor is not None and donor.get("license") == expression:
                lent = [text for text in crate_texts(donor) if text[2]]
                if lent:
                    found += lent
                    reason = f"the text of {donor['name']} {version}, from the same project, is used."
            if reason is None:
                problems.append(f"{crate}: no license text in its source folder ({expression}).")
                continue
        numbers = []
        for file_name, text, _ in found:
            users = texts.setdefault(text, [])
            users.append(f"{crate} ({file_name})")
            number = f"[{list(texts).index(text) + 1}]"
            if number not in numbers:
                numbers.append(number)
        entry = [crate, f"  License: {expression}",
                 f"  Repository: {package.get('repository') or 'not stated'}",
                 f"  Texts: {' '.join(numbers) or 'none'}"]
        if reason is not None:
            entry.append(f"  No license text in the crate: {reason}")
        if excepted:
            entry.append(f"  Allowed by exception: {exception[1]}")
        listing.append("\n".join(entry))
    if problems:
        raise Refused("License notices cannot be written:\n" + "\n".join(problems) +
                      "\nChange the dependency, or review it and update "
                      "scripts/license-notices.py.")
    sections = ["Third-party notices\n\nCrates used by the programs and components in this "
                "package, then their license\nand NOTICE files. Identical texts appear once.",
                *listing]
    for number, (text, users) in enumerate(texts.items(), 1):
        sections.append(f"{RULE}\n[{number}] {', '.join(users)}\n{RULE}\n\n{text}")
    return "\n\n".join(sections) + "\n", remarks


def sibling_files(root: Path, packages: list[dict]) -> dict[str, str]:
    """{path in the package: text} for the first-party license and NOTICE files that exist."""
    folders = [(name, (root / folder).resolve()) for name, folder in SIBLING_FOLDERS.items()]
    for name, url in SIBLING_URLS.items():
        checkouts = set()
        for package in packages:
            source = (package.get("source") or "").removeprefix("git+")
            if re.match(re.escape(url) + r"(\.git)?([?#]|$)", source):
                checkouts.add(repository_root(Path(package["manifest_path"]).parent))
        folders += [(name, checkout) for checkout in sorted(checkouts - {None})]
    files: dict[str, str] = {}
    for name, folder in folders:
        if not folder.is_dir():
            continue
        for path in notice_files(folder):
            text = read_text(path) + "\n"
            target, count = f"licenses/{name}/{path.name}", 1
            # Two revisions of one sibling can differ; keep both.
            while files.get(target, text) != text:
                count += 1
                target = f"licenses/{name}/{path.name}-{count}"
            files[target] = text
    return files


def cargo_metadata(workspace: Path) -> dict:
    command = [os.environ.get("CARGO", "cargo"), "metadata", "--locked", "--format-version", "1"]
    result = subprocess.run(command, cwd=workspace, capture_output=True, encoding="utf-8")
    if result.returncode:
        raise Refused(f"cargo metadata failed in {workspace}:\n{result.stderr.strip()}\n"
                      "Check the sibling checkouts and Cargo.lock, then run this again.")
    return json.loads(result.stdout)


def library_notices(sysroot: Path | None = None) -> str:
    """The standard library's copyright page from the Rust toolchain, unchanged."""
    if sysroot is None:
        result = subprocess.run([os.environ.get("RUSTC", "rustc"), "--print", "sysroot"], cwd=ROOT,
                                capture_output=True, encoding="utf-8")
        if result.returncode:
            raise Refused(f"rustc --print sysroot failed:\n{result.stderr.strip()}")
        sysroot = Path(result.stdout.strip())
    path = sysroot / "share/doc/rust/COPYRIGHT-library.html"
    text = path.read_bytes().decode("utf-8") if path.is_file() else ""
    if not text.strip():
        raise Refused(f"The Rust toolchain has no standard library notices at {path}. "
                      "Install a toolchain with rustup, then run this again.")
    return text


def write(output: Path, root: Path = ROOT, metadata=cargo_metadata, library=library_notices) -> list[str]:
    everything, third_party = [], []
    for folder, roots in WORKSPACES:
        found = metadata((root / folder).resolve())
        everything += found["packages"]
        third_party += shipped(found, roots)
    text, remarks = notices(third_party)
    files = sibling_files(root, third_party)
    files["THIRD-PARTY-NOTICES.txt"] = text
    files["RUST-LIBRARY-NOTICES.html"] = library()
    if (output / "licenses").exists():
        shutil.rmtree(output / "licenses")
    for name, content in files.items():
        path = output / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content.encode("utf-8"))
    return remarks


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit("Usage: license-notices.py FOLDER")
    try:
        for remark in write(Path(sys.argv[1])):
            print(remark)
    except Refused as error:
        sys.exit(str(error))
    except (OSError, KeyError, ValueError) as error:
        sys.exit(f"License notices stopped: {error!r}. Fix that, then run this again.")


if __name__ == "__main__":
    main()

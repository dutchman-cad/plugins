#!/usr/bin/env python3
"""The checks and the draft behind .github/workflows/release.yml. Nothing here publishes.

metadata            check the tag against Cargo.toml; print the version and sibling revisions
require-green       refuse a commit without a completely green CI run on main
checksum ARCHIVE    write ARCHIVE.sha256
draft VERSION       check every archive in dist/, then create the draft release
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
PLATFORMS = ("Linux-X64", "macOS-ARM64", "Windows-X64")
PINS = ("BRIDGE_REV", "DUTCHMAN_REV", "PRINT_REV")
# What scripts/license-notices.py must have written. A sibling may bring more files.
NOTICES = ("THIRD-PARTY-NOTICES.txt", "RUST-LIBRARY-NOTICES.html", "licenses/cadmpeg/LICENSE",
           "licenses/bridge/LICENSE-MIT", "licenses/bridge/LICENSE-APACHE",
           *(f"licenses/{name}/{file}" for name in ("dutchman", "pilot", "print")
             for file in ("LICENSE", "NOTICE")))
SIBLING_FILE = re.compile(r"licenses/(bridge|cadmpeg|dutchman|pilot|print)/[^/]+")
NUMBER = r"(0|[1-9][0-9]*)"
VERSION = rf"{NUMBER}\.{NUMBER}\.{NUMBER}(-rc\.[1-9][0-9]*)?"


class Refused(Exception):
    pass


def release_version(package: str, ref: str) -> str:
    """The version to build: the tag's on a tag, else the package's."""
    if not re.fullmatch(VERSION, package):
        raise Refused(f"Cargo.toml has version {package!r}, which is not supported yet. "
                      "Set X.Y.Z or X.Y.Z-rc.N, with N from 1.")
    if not ref.startswith("refs/tags/"):
        return package
    tag = ref.removeprefix("refs/tags/")
    version = tag.removeprefix("v")
    if not tag.startswith("v") or not re.fullmatch(VERSION, version):
        raise Refused(f"Tag {tag!r} is not supported yet. Tag vX.Y.Z, or vX.Y.Z-rc.N with N from 1.")
    if version != package:
        raise Refused(f"Tag {tag} does not match version {package} in Cargo.toml. Tag v{package}, "
                      "or change the version on main and tag that commit.")
    return version


def sibling_pins(workflow: str) -> dict[str, str]:
    """The sibling revisions, read from ci.yml so a release builds what CI tested."""
    pins = {}
    for name in PINS:
        found = re.findall(rf"^  {name}: ([0-9a-f]{{40}})\s*$", workflow, re.MULTILINE)
        if len(found) != 1:
            raise Refused(f"ci.yml must set {name} once, to a full commit hash, under env.")
        pins[name.lower()] = found[0]
    return pins


def gh(*arguments: str) -> str:
    try:
        return subprocess.run(["gh", *arguments], check=True, capture_output=True, text=True).stdout
    except subprocess.CalledProcessError as error:
        raise Refused(f"GitHub did not answer as expected: {error.stderr.strip()}\n"
                      "Check the message above, then rerun this job.") from error


def require_green() -> None:
    repository = os.environ["GITHUB_REPOSITORY"]
    commit = os.environ["GITHUB_SHA"]
    base = f"repos/{repository}/actions"
    query = f"{base}/workflows/ci.yml/runs?head_sha={commit}&branch=main&event=push"
    runs = json.loads(gh("api", query))["workflow_runs"]
    if not runs:
        raise Refused(f"CI never ran on main for {commit}. Tag a commit that is on main.")
    run = runs[0]
    if run["status"] != "completed":
        raise Refused(f"CI on main is still {run['status']}: {run['html_url']}\n"
                      "Wait for it, then rerun this release.")
    path = f"{base}/runs/{run['id']}/jobs?filter=latest&per_page=100"
    jobs = json.loads(gh("api", path))["jobs"]
    red = [job["name"] for job in jobs if job["conclusion"] != "success"]
    if run["conclusion"] != "success" or red or not jobs:
        why = ", ".join(red) or run["conclusion"]
        raise Refused(f"CI on main is not green ({why}): {run['html_url']}\n"
                      "Fix or rerun it, then rerun this release.")
    print(f"CI is green on main for {commit}.")


def checksum_line(archive: Path) -> bytes:
    with archive.open("rb") as source:
        digest = hashlib.file_digest(source, "sha256").hexdigest()
    return f"{digest}  {archive.name}\n".encode()


def write_checksum(archive: Path) -> None:
    # Bytes, because Windows would end a text line with CRLF, which some checksum tools refuse.
    archive.with_name(archive.name + ".sha256").write_bytes(checksum_line(archive))


def archive_name(version: str, platform: str) -> str:
    return f"dutchman-plugins-{version}-{platform}.tar.gz"


def package_files(platform: str, root: Path) -> tuple[set[str], set[str]]:
    """Every file a package holds, and which of them are programs."""
    suffix = ".exe" if platform.startswith("Windows") else ""
    programs = {f"dutchman-plugins{suffix}", f"dutchman-print{suffix}"}
    files = programs | {"README.md", "LICENSE-MIT", "LICENSE-APACHE", "ATTRIBUTION.md", *NOTICES}
    for manifest in root.glob("examples/*/plugin.json"):
        component = json.loads(manifest.read_bytes())["component"]
        folder = f"examples/{manifest.parent.name}"
        files |= {f"{folder}/plugin.json", f"{folder}/{component}"}
    return files, programs


def verify(version: str, root: Path = ROOT) -> list[Path]:
    """Refuse unless dist/ holds exactly the promised archives, each complete. Returns its files."""
    dist = root / "dist"
    archives = {platform: dist / archive_name(version, platform) for platform in PLATFORMS}
    expected = {name for path in archives.values() for name in (path.name, path.name + ".sha256")}
    found = {path.name for path in dist.iterdir()} if dist.is_dir() else set()
    if found != expected:
        raise Refused(f"dist/ is missing {sorted(expected - found)} and has unexpected "
                      f"{sorted(found - expected)}. Rerun the failed build jobs.")
    for platform, archive in archives.items():
        if archive.with_name(archive.name + ".sha256").read_bytes() != checksum_line(archive):
            raise Refused(f"{archive.name} does not match its .sha256 file. Rerun all jobs.")
        try:
            with tarfile.open(archive) as source:
                # macOS tar can add ._ files that hold only extended attributes.
                members = {item.name.removeprefix("./"): item for item in source.getmembers()
                           if not item.isdir() and not Path(item.name).name.startswith("._")}
        except (tarfile.TarError, EOFError, OSError) as error:
            raise Refused(f"{archive.name} cannot be read ({error}). Rerun all jobs.") from error
        wanted, programs = package_files(platform, root)
        missing = wanted - set(members)
        extra = {name for name in set(members) - wanted if not SIBLING_FILE.fullmatch(name)}
        if missing or extra or not all(i.isreg() and i.size for i in members.values()):
            raise Refused(f"{archive.name} is missing {sorted(missing)}, has "
                          f"unexpected {sorted(extra)}, or holds an empty file. "
                          "Check scripts/package-bundle.sh and the build jobs.")
        if not platform.startswith("Windows"):
            plain = sorted(name for name in programs if members[name].mode & 0o111 != 0o111)
            if plain:
                raise Refused(f"{archive.name}: {plain} cannot be run. "
                              "Check scripts/package-bundle.sh.")
    return sorted(dist / name for name in expected)


def draft(version: str, root: Path = ROOT) -> None:
    if not re.fullmatch(VERSION, version):
        raise Refused(f"Version {version!r} is not supported yet. Use X.Y.Z or X.Y.Z-rc.N.")
    assets = verify(version, root)
    repository = os.environ["GITHUB_REPOSITORY"]
    tag = f"v{version}"
    # Drafts are listed too, for a token that may write.
    tags = gh("api", f"repos/{repository}/releases", "--paginate", "--jq", ".[].tag_name")
    if tag in tags.splitlines():
        raise Refused(f"A release already exists for {tag}. Delete it yourself if it should be "
                      "replaced, then rerun this job.")
    notes = (f"Dutchman Plugins {version}, built from commit {os.environ['GITHUB_SHA']}.\n\n"
             "Unpack the archive for your system and keep both programs and `examples/` "
             "together; README.md says how to run them. Each archive has a `.sha256` file.\n")
    prerelease = "true" if "-rc." in version else "false"
    print(gh("release", "create", tag, "--draft", "--latest=false", "--verify-tag",
             f"--prerelease={prerelease}", "--title", f"Dutchman Plugins {version}",
             "--notes", notes, *map(str, assets)).strip())


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("metadata")
    commands.add_parser("require-green")
    commands.add_parser("checksum").add_argument("archive", type=Path)
    commands.add_parser("draft").add_argument("version")
    args = parser.parse_args()
    try:
        if args.command == "metadata":
            with (ROOT / "Cargo.toml").open("rb") as source:
                package = tomllib.load(source)["workspace"]["package"]["version"]
            print(f"version={release_version(package, os.environ.get('GITHUB_REF', ''))}")
            workflow = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
            for name, value in sibling_pins(workflow).items():
                print(f"{name}={value}")
        elif args.command == "require-green":
            require_green()
        elif args.command == "checksum":
            write_checksum(args.archive)
        else:
            draft(args.version)
    except Refused as error:
        sys.exit(str(error))
    except (OSError, KeyError, ValueError) as error:
        sys.exit(f"Release {args.command} stopped: {error!r}. Fix that, then rerun this job.")


if __name__ == "__main__":
    main()

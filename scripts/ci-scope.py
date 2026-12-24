#!/usr/bin/env python3
"""Decide whether a CI run needs every job. Prints a `full=` line.

Everything runs on main. A pull request runs everything when it carries the full-ci label or
changes code that depends on the operating system. When that cannot be read, everything runs.
"""

import os
import re
import subprocess

# Read against the diff with whole functions as context, so a change inside a Windows-only
# function counts although the changed line itself does not name Windows.
PLATFORM = re.compile(
    r"cfg(_attr)?!?\s*\(.*\b(windows|unix|macos|linux|target_os|target_family|target_arch)\b"
    r"|std::os::|std::env::consts|\.exe\b|PermissionsExt|from_mode\("
)
FILES = re.compile(
    r"^(.*/)?(Cargo\.toml|Cargo\.lock|build\.rs)$|^\.cargo/|^\.github/workflows/(ci|release)\.yml$"
    r"|^scripts/(ci-scope\.py|build-binaries\.sh|package-bundle\.sh|license-notices\.py)$"
)


def platform_change(files: list[str], diff: str) -> bool:
    """Whether the change touches the build, the CI itself, or platform-specific code."""
    if any(FILES.search(name) for name in files):
        return True
    return any(PLATFORM.search(line) for line in diff.splitlines() if line[:1] in "+- ")


def out(*command: str) -> str:
    return subprocess.run(command, check=True, capture_output=True, text=True).stdout


def everything() -> bool:
    if os.environ.get("GITHUB_EVENT_NAME") != "pull_request":
        return True
    try:
        # Read now, not from the event, so a rerun sees a label added after the push.
        issue = f"repos/{os.environ['GITHUB_REPOSITORY']}/issues/{os.environ['PR']}/labels"
        if "full-ci" in out("gh", "api", issue, "--jq", ".[].name").splitlines():
            return True
        # HEAD is the pull request merged into its base, so only its own changes count.
        since = "HEAD^1...HEAD"
        files = out("git", "diff", "--name-only", since).splitlines()
        return platform_change(files, out("git", "diff", "--function-context", since, "--", "*.rs"))
    except (KeyError, OSError, subprocess.CalledProcessError):
        return True


def main() -> None:
    print(f"full={str(everything()).lower()}")


if __name__ == "__main__":
    main()

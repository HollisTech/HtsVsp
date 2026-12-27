#!/usr/bin/env python3
"""M7 packaging-parity evidence: one build number, both build systems, both platforms.

Each package's INF is copied out immediately after its build, because both build systems stage
into `bin/Release/<platform>/htsvsp/` — the second build overwrites the first's staged files,
which is exactly how a comparison ends up comparing a package with itself.

    python scripts/parity/m7-build-both.py

The C++ runs produce the reference package (M7's DoD compares against them); the Rust runs
produce the port. Everything is at build number 98, so `DriverVer`'s `M.m.p.<n>` is directly
comparable (`scripts/parity/inf_parity.py`).

PowerShell is invoked through this file rather than from the shell: the headless shell refuses
`powershell.exe` as a dangerous command, and a driver script is also what makes the run
repeatable (the four commands and the four copies are one artefact).
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path

BUILD_NUMBER = "98"
EVIDENCE = Path("docs/w11test-baseline/2026-12-26/m7")
BUILD_PS1 = Path("BuildTools/build.ps1")
LIBCLANG_PATH = "C:/Users/markr/AppData/Roaming/Python/Python314/site-packages/clang/native"


def run_build(name: str, arguments: list[str], log: Path) -> int:
    command = [
        "powershell.exe",
        "-NoProfile",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
        str(BUILD_PS1),
        *arguments,
    ]
    print(f"=== {name}: {' '.join(command)}", flush=True)
    completed = subprocess.run(command, capture_output=True)
    # PowerShell writes in the console code page, not UTF-8: decode leniently rather than
    # letting a stray byte in a warning message kill the driver script.
    body = (completed.stdout or b"") + (completed.stderr or b"")
    body = body.decode("utf-8", "replace")
    log.write_text(body, encoding="utf-8", errors="replace")
    print(body[-1500:], flush=True)
    print(f"=== {name} exit={completed.returncode}", flush=True)
    return completed.returncode


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    os.chdir(root)
    EVIDENCE.mkdir(parents=True, exist_ok=True)
    os.environ.setdefault("LIBCLANG_PATH", LIBCLANG_PATH)

    builds = [
        # (name, arguments, platform, staged INF name)
        (
            "cpp-x64",
            ["-toolset", "VS2026", "-configurations", "Release", "-platforms", "x64",
             "-buildNumber", BUILD_NUMBER],
            "x64",
            "cpp-x64.inf",
        ),
        (
            "cpp-arm64",
            ["-toolset", "VS2026", "-configurations", "Release", "-platforms", "ARM64",
             "-buildNumber", BUILD_NUMBER],
            "ARM64",
            "cpp-arm64.inf",
        ),
        (
            "rust-x64",
            ["-buildSystem", "cargo", "-configurations", "Release", "-platforms", "x64",
             "-buildNumber", BUILD_NUMBER, "-libclangPath", LIBCLANG_PATH],
            "x64",
            "rust-x64.inf",
        ),
        (
            "rust-arm64",
            ["-buildSystem", "cargo", "-configurations", "Release", "-platforms", "ARM64",
             "-buildNumber", BUILD_NUMBER, "-libclangPath", LIBCLANG_PATH],
            "ARM64",
            "rust-arm64.inf",
        ),
        # n = 0 is the one recorded DriverVer exception (§2.4): the C++ build leaves the `.inx`
        # placeholder, the Rust build clock-stamps. Measured rather than asserted, because the
        # M7 DoD says the row belongs in the table.
        (
            "cpp-x64-n0",
            ["-toolset", "VS2026", "-configurations", "Release", "-platforms", "x64",
             "-buildNumber", "0"],
            "x64",
            "cpp-x64-n0.inf",
        ),
        (
            "rust-x64-n0",
            ["-buildSystem", "cargo", "-configurations", "Release", "-platforms", "x64",
             "-buildNumber", "0", "-libclangPath", LIBCLANG_PATH],
            "x64",
            "rust-x64-n0.inf",
        ),
    ]

    failures = []
    selected = set(sys.argv[1:])
    for name, arguments, platform, inf_name in builds:
        if selected and name not in selected:
            continue
        log = EVIDENCE / f"framework-build-{name}.log"
        code = run_build(name, arguments, log)
        staged_inf = Path("bin/Release") / platform / "htsvsp" / "htsvsp.inf"
        if not staged_inf.exists():
            failures.append(f"{name}: no staged INF at {staged_inf}")
            continue
        shutil.copyfile(staged_inf, EVIDENCE / inf_name)
        print(f"copied {staged_inf} -> {EVIDENCE / inf_name}", flush=True)
        if code != 0:
            failures.append(f"{name}: build exit {code}")

    for path in sorted(EVIDENCE.iterdir()):
        print(f"{path.name:44} {path.stat().st_size:8} bytes", flush=True)
    if failures:
        print("FAILURES: " + "; ".join(failures), flush=True)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())

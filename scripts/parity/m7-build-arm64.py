#!/usr/bin/env python3
"""Build the ARM64 package with `cargo wdk build --target-arch arm64`, and log what it needed.

M7's fourth DoD bullet. The framework invocation (`build.ps1 -buildSystem cargo -platforms
ARM64`) cannot do this yet: `wdk-build` resolves its headers from the *installed* WDK kit, and
the kit on this host is `10.0.26100.0`, whose `km/crt/intrin.h` predates the
"Clang 18 has an incorrect definition of __prefetch" branch that the NuGet WDK packages
(`10.0.26100.3323`, `10.0.28000.2526`) carry — so bindgen for `aarch64-pc-windows-msvc` fails
with `conflicting types for '__prefetch'`. The kernel-mode headers are only compiled for that
target, which is why x64 works and ARM64 does not.

So this script builds the content root `scripts/parity/m7-wdk-root.py` assembles (serviced
headers from the NuGet package, packaging tools from the installed kit) and runs the build with
`WDKContentRoot` pinned to it. Everything the build prints goes to the evidence log, so the
accepted-fail half of the DoD (the framework path) and the pass half (the package) are both on
disk.

    python scripts/parity/m7-build-arm64.py [--build-number 98]

Exit status: 0 when the package is produced, 1 otherwise.
"""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

EVIDENCE = Path("docs/w11test-baseline/2026-12-26/m7")
LIBCLANG_PATH = "C:/Users/markr/AppData/Roaming/Python/Python314/site-packages/clang/native"
WDK_ROOT = Path(r"C:\Users\markr\AppData\Local\Temp\wdk-arm64-merged")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--build-number", default="98")
    args = parser.parse_args(argv)

    root = Path(__file__).resolve().parents[2]
    os.chdir(root)
    EVIDENCE.mkdir(parents=True, exist_ok=True)

    # The content root is a junction farm; rebuild it (idempotent) so a fresh host can repeat this.
    assembled = subprocess.run(
        [sys.executable, "scripts/parity/m7-wdk-root.py"], capture_output=True
    )
    if assembled.returncode != 0:
        print(assembled.stdout.decode(errors="replace"))
        print("could not assemble the WDK content root", file=sys.stderr)
        return 1

    environment = dict(os.environ)
    environment["LIBCLANG_PATH"] = LIBCLANG_PATH
    environment["WDKContentRoot"] = str(WDK_ROOT)
    environment["STAMPINF_VERSION"] = f"1.0.0.{args.build_number}"

    command = ["cargo", "wdk", "build", "--target-arch", "arm64", "--profile", "release"]
    print("=== " + " ".join(command), flush=True)
    completed = subprocess.run(command, cwd="rust", env=environment, capture_output=True)
    body = (completed.stdout or b"") + (completed.stderr or b"")
    log = EVIDENCE / "arm64-cargo-wdk-build.log"
    log.write_bytes(body)
    print(body.decode("utf-8", "replace")[-2500:], flush=True)

    package = Path("rust/target/aarch64-pc-windows-msvc/release/htsvsp_package")
    if completed.returncode != 0 or not (package / "htsvsp.dll").exists():
        print(f"FAILED: exit {completed.returncode}, package at {package}", file=sys.stderr)
        return 1

    shutil.copyfile(package / "htsvsp.inf", EVIDENCE / "rust-arm64.inf")
    print(f"copied {package / 'htsvsp.inf'} -> {EVIDENCE / 'rust-arm64.inf'}")
    print(f"package: {package}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

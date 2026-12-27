"""Assemble a WDK content root that has the NuGet ARM64 package's headers and the installed
kit's packaging tools, so `cargo wdk build --target-arch arm64` can be attempted on this host.

Why this exists (M7's ARM64 gate): wdk-sys 0.5.2's bindgen for aarch64 fails against the
*installed* kit's headers (10.0.26100.0), whose `km/crt/intrin.h` predates the
"Clang 18 has an incorrect definition of __prefetch" guard that the NuGet WDK packages carry
(26100.3323 / 28000.2526). wdk-build derives both its headers and its packaging tools
(infverif, certmgr) from WDKContentRoot, so pointing it at the NuGet package alone loses the
tools. Junctions are enough; nothing is copied or modified.

    python scripts/parity/m7-wdk-root.py
"""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
PACKAGE = REPO / "packages" / "Microsoft.Windows.WDK.ARM64.10.0.26100.3323" / "c"
KIT = Path(r"C:\Program Files (x86)\Windows Kits\10")
MERGED = Path(r"C:\Users\markr\AppData\Local\Temp\wdk-arm64-merged")

#: link name -> source. Headers and build rules from the NuGet package (serviced), tools from
#: the installed kit (the only thing that ships infverif.exe/certmgr.exe).
LINKS = {
    "Include": PACKAGE / "Include",
    "Lib": PACKAGE / "Lib",
    "build": PACKAGE / "build",
    "Tools": KIT / "Tools",
    "bin": KIT / "bin",
    "Redist": KIT / "Redist",
}


def main() -> int:
    MERGED.mkdir(parents=True, exist_ok=True)
    for name, target in LINKS.items():
        link = MERGED / name
        if link.exists():
            print(f"kept  {link} -> {target}")
            continue
        completed = subprocess.run(
            ["cmd.exe", "/c", "mklink", "/J", str(link), str(target)],
            capture_output=True,
        )
        if completed.returncode != 0:
            print(
                f"FAILED {link} -> {target}: "
                f"{completed.stdout.decode(errors='replace').strip()} "
                f"{completed.stderr.decode(errors='replace').strip()}"
            )
            return 1
        print(f"linked {link} -> {target}")
    print(f"WDKContentRoot={MERGED}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

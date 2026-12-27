"""Print the PE machine type and size of a package's DLL, so "the ARM64 package is ARM64" is a
measurement rather than a claim (PLAN.md §3 M7: build-only gate, R20 — no support claim).

    python scripts/parity/pe-machine.py rust/target/aarch64-pc-windows-msvc/release/htsvsp_package/htsvsp.dll
"""

from __future__ import annotations

import struct
import sys
from pathlib import Path

MACHINES = {
    0x014C: "I386",
    0x8664: "AMD64",
    0xAA64: "ARM64",
    0x01C4: "ARMNT",
}


def machine(path: Path) -> tuple[int, str]:
    raw = path.read_bytes()
    pe_offset = struct.unpack_from("<I", raw, 0x3C)[0]
    signature = raw[pe_offset : pe_offset + 4]
    if signature != b"PE\0\0":
        raise SystemExit(f"{path}: no PE signature")
    machine_id = struct.unpack_from("<H", raw, pe_offset + 4)[0]
    return machine_id, MACHINES.get(machine_id, f"0x{machine_id:04x}")


def main(argv: list[str]) -> int:
    if not argv:
        print(__doc__)
        return 2
    failed = 0
    for argument in argv:
        path = Path(argument)
        machine_id, name = machine(path)
        print(f"{path}: machine=0x{machine_id:04x} ({name}) size={path.stat().st_size}")
        failed = failed or (name == f"0x{machine_id:04x}")
    return failed


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

#!/usr/bin/env python3
"""Compare the C++ reference package's INF with the Rust package's INF, field by field.

PLAN.md §7.2 item 1 ("interface parity, static"): the decoded INF is compared with
`bin/Release/x64/htsVsp/htsvsp.inf` field by field, "committed as a table with every
difference explained". M7's DoD adds two things to that: `DriverVer` is **not** an accepted
difference any more (for the same build number `n`, the `M.m.p.n` part must be equal — D11 /
§2.4), and the check has to be repeated on the **ARM64** build.

This script is the check, and its output is the table — the table is generated rather than
hand-maintained, because a hand-copied table is a second place for the two INFs to drift
apart unnoticed (the same reason D5 keeps one `.inx`).

    python scripts/parity/inf_parity.py \
        --cpp-x64 docs/.../cpp-x64.inf --rust-x64 docs/.../rust-x64.inf \
        --cpp-arm64 docs/.../cpp-arm64.inf --rust-arm64 docs/.../rust-arm64.inf \
        --out docs/rust-conversion/inf-parity.md

Exit status: 0 when every difference is one of the justified kinds below and the `DriverVer`
version parts agree on every platform; 1 otherwise, naming what was not explained.

Justified differences, in full (anything else fails the run):

* `[Version] DriverVer` — the version part `M.m.p.<n>` **must** be equal (that is the M7 DoD);
  the date part is stamped by each build and is listed rather than treated as a difference
  when the two packages were built on the same day. `n = 0` is the one recorded exception, and
  it is *measured* here rather than assumed: with no build number both packaging tools
  clock-stamp `DriverVer` as `h.m.s.millis`, so the two packages cannot agree. (The plan said
  the C++ build leaves the `.inx` placeholder at `n = 0`; on the live system it does not, and
  that correction is in the table's own row.)
* `UmdfLibraryVersion` — the C++ reference is UMDF 2.15 and the Rust package targets 2.33
  (`PLAN.md` D7/D8, §2.1: `umdf-version-major/minor = 2.33`, minimum 31). This is the
  intended difference the DoD names, and it is the only INF field the port may change.

Everything else — `Class`, `ClassGuid`, `CatalogFile`, `Provider`, the `Umdf*` directives,
`Include`/`Needs`/`AddReg`/`AddService`, `CopyFiles`, `[SourceDisksFiles]`, the strings — must
match exactly, case-insensitively (INF keywords and values are case-insensitive; the table
prints what each file actually says).
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

PLACEHOLDER_DRIVERVER = "03/25/2005,0.0.0.1"


def decode(path: Path) -> str:
    """Decode an INF/INX: UTF-16LE/BE with a BOM, else UTF-8 (with or without a BOM)."""
    raw = path.read_bytes()
    if raw.startswith(b"\xff\xfe"):
        return raw[2:].decode("utf-16-le", "replace")
    if raw.startswith(b"\xfe\xff"):
        return raw[2:].decode("utf-16-be", "replace")
    return raw.decode("utf-8-sig", "replace")


def strip_comment(line: str) -> str:
    """Cut a `;` comment that is not inside a quoted string."""
    out = []
    quoted = False
    for ch in line:
        if ch == '"':
            quoted = not quoted
        if ch == ";" and not quoted:
            break
        out.append(ch)
    return "".join(out)


def normalise(value: str) -> str:
    return " ".join(value.split())


def parse(path: Path) -> tuple[dict[str, dict], list[str]]:
    """Parse an INF into {section-lower: {name, entries[(key_lower, key, value)]}} + order."""
    sections: dict[str, dict] = {}
    order: list[str] = []
    current: dict | None = None
    for raw in decode(path).splitlines():
        line = strip_comment(raw).strip()
        if not line:
            continue
        if line.startswith("[") and line.endswith("]"):
            name = line[1:-1].strip()
            key = name.lower()
            if key not in sections:
                sections[key] = {"name": name, "entries": []}
                order.append(key)
            current = sections[key]
            continue
        if current is None or "=" not in line:
            continue
        key, value = line.split("=", 1)
        current["entries"].append((key.strip().lower(), key.strip(), normalise(value)))
    return sections, order


def driverver_version(value: str) -> str:
    """The `M.m.p.n` half of `mm/dd/yyyy,M.m.p.n` (and the whole string if it has no comma)."""
    return value.split(",", 1)[1].strip() if "," in value else value.strip()


def justify(section: str, key: str, cpp: str, rust: str, mode: str) -> str | None:
    """Return why a difference is acceptable, or None if it is not."""
    if section == "version" and key == "driverver":
        if mode == "n0":
            # Measured 2026-12-26: at n = 0 *both* builds clock-stamp, in the same
            # `h.m.s.millis` shape (C++ `12/26/2026,7.26.2.742`, Rust `12/26/2026,7.26.30.128`),
            # so the two strings differ by the milliseconds between the two builds. Neither
            # leaves the `.inx` placeholder, which is what §2.4 predicted for the C++ side.
            return (
                "n = 0: no build number, so both packaging tools clock-stamp `DriverVer` as "
                "`h.m.s.millis` and the two runs cannot agree (measured 2026-12-26); this is "
                "§2.4's recorded exception, with the placeholder claim corrected"
            )
        if driverver_version(cpp) == driverver_version(rust):
            return (
                "same build number, so `M.m.p.n` is equal; the date is stamped per build "
                "(D11/§2.4) and is not a version difference"
            )
        return None
    if key == "umdflibraryversion":
        return (
            "the port targets UMDF 2.33 while the C++ reference is 2.15 (D7/D8, §2.1 "
            "`umdf-version-major/minor`); the DoD names this as the one intended difference"
        )
    return None


def compare(cpp_path: Path, rust_path: Path, mode: str = "same-n") -> dict:
    cpp, cpp_order = parse(cpp_path)
    rust, rust_order = parse(rust_path)

    rows: list[dict] = []
    explained: list[dict] = []
    unexplained: list[dict] = []

    for section_key in cpp_order + [s for s in rust_order if s not in cpp]:
        cpp_section = cpp.get(section_key)
        rust_section = rust.get(section_key)
        name = (cpp_section or rust_section or {}).get("name", section_key)
        cpp_entries = list(cpp_section["entries"]) if cpp_section else []
        rust_entries = list(rust_section["entries"]) if rust_section else []
        # Group duplicates (`AddReg`, `Include`, `Needs`) so the comparison is a multiset,
        # and keep first-seen key order so the table reads in file order.
        keys: list[tuple[str, str]] = []
        for key_lower, key, _ in cpp_entries + rust_entries:
            if (key_lower, key) not in keys:
                keys.append((key_lower, key))
        for key_lower, key in keys:
            cpp_values = [v for k, _, v in cpp_entries if k == key_lower]
            rust_values = [v for k, _, v in rust_entries if k == key_lower]
            cpp_text = "; ".join(cpp_values) if cpp_values else "—"
            rust_text = "; ".join(rust_values) if rust_values else "—"
            same = len(cpp_values) == len(rust_values) and all(
                a.lower() == b.lower() for a, b in zip(cpp_values, rust_values)
            )
            row = {
                "section": name,
                "field": key,
                "cpp": cpp_text,
                "rust": rust_text,
                "same": same,
            }
            rows.append(row)
            if same:
                continue
            # A missing entry is not the same thing as a different value, and no justification
            # covers it: `—` on one side always fails, except for the Umdf* case below where a
            # value genuinely differs rather than disappears.
            if cpp_values and rust_values:
                why = justify(section_key, key_lower, cpp_text, rust_text, mode)
            else:
                why = None
            if why:
                explained.append({**row, "why": why})
            else:
                unexplained.append(row)
    return {
        "cpp_path": cpp_path,
        "rust_path": rust_path,
        "rows": rows,
        "explained": explained,
        "unexplained": unexplained,
        "cpp_sections": len(cpp_order),
        "rust_sections": len(rust_order),
    }


def render(results: list[tuple[str, dict]], build_number: str | None) -> str:
    lines = [
        "# INF parity — C++ reference vs Rust package",
        "",
        "<!-- Generated by scripts/parity/inf_parity.py. Do not edit: re-run it. -->",
        "",
        "PLAN.md §7.2 item 1 and §3 M7's definition of done: the decoded INF compared field by",
        "field, every difference explained, and `DriverVer`'s `M.m.p.<n>` part equal for the same",
        "build number on **both** platforms. The table is generated from the staged INFs, so it",
        "cannot drift away from them.",
        "",
        f"Both packages were built at the same build number ({build_number or 'see the logs'}), "
        "same framework run shape, and the INFs are committed next to this table's evidence",
        "(`docs/w11test-baseline/2026-12-26/m7/`).",
        "",
    ]
    verdict_ok = True
    for platform, result in results:
        lines.append(f"## {platform}")
        lines.append("")
        lines.append(
            f"`{result['cpp_path'].name}` vs `{result['rust_path'].name}` — "
            f"{len(result['rows'])} fields compared across "
            f"{result['cpp_sections']} + {result['rust_sections']} sections."
        )
        lines.append("")
        lines.append("| Section | Field | C++ | Rust | |")
        lines.append("|---|---|---|---|---|")
        for row in result["rows"]:
            mark = "same" if row["same"] else "**differs**"
            lines.append(
                f"| `[{row['section']}]` | `{row['field']}` | `{row['cpp']}` | "
                f"`{row['rust']}` | {mark} |"
            )
        lines.append("")
        lines.append("### Differences, all justified")
        lines.append("")
        if result["explained"]:
            lines.append("| Section | Field | C++ | Rust | Why |")
            lines.append("|---|---|---|---|---|")
            for row in result["explained"]:
                lines.append(
                    f"| `[{row['section']}]` | `{row['field']}` | `{row['cpp']}` | "
                    f"`{row['rust']}` | {row['why']} |"
                )
        else:
            lines.append("None: the two INFs are identical field for field.")
        lines.append("")
        lines.append("### Unexplained")
        lines.append("")
        if result["unexplained"]:
            verdict_ok = False
            lines.append("| Section | Field | C++ | Rust |")
            lines.append("|---|---|---|---|")
            for row in result["unexplained"]:
                lines.append(
                    f"| `[{row['section']}]` | `{row['field']}` | `{row['cpp']}` | "
                    f"`{row['rust']}` |"
                )
        else:
            lines.append("None.")
        lines.append("")

    total_fields = sum(len(result["rows"]) for _, result in results)
    total_explained = sum(len(result["explained"]) for _, result in results)
    total_unexplained = sum(len(result["unexplained"]) for _, result in results)
    lines.extend(
        [
            "## Verdict",
            "",
            f"* fields compared: **{total_fields}**",
            f"* identical: **{total_fields - total_explained - total_unexplained}**",
            f"* differences, justified: **{total_explained}**",
            f"* differences, unexplained: **{total_unexplained}**",
            f"* `DriverVer` version part equal for the same `n` on every platform: "
            f"**{'yes' if verdict_ok else 'NO'}**",
            "",
            f"**VERDICT: {'PASS' if verdict_ok and total_unexplained == 0 else 'FAIL'}**",
            "",
        ]
    )
    return "\n".join(lines)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cpp-x64", type=Path, required=True)
    parser.add_argument("--rust-x64", type=Path, required=True)
    parser.add_argument("--cpp-arm64", type=Path, required=True)
    parser.add_argument("--rust-arm64", type=Path, required=True)
    parser.add_argument(
        "--cpp-n0",
        type=Path,
        help="the C++ package built at n = 0 (the recorded DriverVer exception)",
    )
    parser.add_argument("--rust-n0", type=Path, help="the Rust package built at n = 0")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--build-number", default=None)
    args = parser.parse_args(argv)

    results = [
        ("Release x64", compare(args.cpp_x64, args.rust_x64)),
        ("Release ARM64", compare(args.cpp_arm64, args.rust_arm64)),
    ]
    if args.cpp_n0 or args.rust_n0:
        if not (args.cpp_n0 and args.rust_n0):
            parser.error("--cpp-n0 and --rust-n0 go together")
        results.append(
            (
                "n = 0 (the recorded DriverVer exception)",
                compare(args.cpp_n0, args.rust_n0, mode="n0"),
            )
        )
    table = render(results, args.build_number)
    args.out.write_text(table, encoding="utf-8")

    failed = 0
    for platform, result in results:
        for row in result["unexplained"]:
            print(
                f"UNEXPLAINED {platform}: [{row['section']}] {row['field']}: "
                f"cpp={row['cpp']!r} rust={row['rust']!r}"
            )
            failed = 1
        print(
            f"{platform}: {len(result['rows'])} fields, "
            f"{len(result['explained'])} justified differences, "
            f"{len(result['unexplained'])} unexplained"
        )
    print(f"table written to {args.out}")
    print(f"VERDICT={'PASS' if not failed else 'FAIL'}")
    return failed


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

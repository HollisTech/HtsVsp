#!/usr/bin/env python3
"""Diff a parity run against the committed fixture, case by case.

PLAN.md §7.2 item 2 ("contract parity, differential"): the probe runs the identical
case list against both drivers and the run captured from the C++ driver *is* the
fixture. M4's acceptance bar is "zero deltas over the matrix", and this is the
command that measures it: exit 0 and `VERDICT=PASS` mean the case id list is
identical and every case's status, information, pending flag, output length and
output bytes match the fixture.

    python scripts/parity/compare_run.py \\
        --fixture docs/rust-conversion/parity/baseline-ioctl.json \\
        --run <a run captured on the DUT>

Exit 0 and `VERDICT=PASS` only when the case id list is identical and every case's
status, information, pending flag, output length and output bytes match. Differences
that are *expected* are listed in EXPECTED_DELTAS with the reason; anything else is
reported and fails the run.
"""

from __future__ import annotations

import argparse
import json
import pathlib
import sys

#: Cases whose output bytes are known to differ, and why. Empty today: the Rust port
#: reproduced all 44 records at M4, so the M8 sign-off is a re-measurement, not a
#: re-grading. A case listed here must carry a reason, and the reason is printed.
EXPECTED_DELTAS: dict[str, str] = {}

#: The fields compared per case. `code`, `input_len` and `output_len` are part of the
#: matrix definition, so a change there is a change to the case list, not a delta.
COMPARED = ("status", "information", "pending", "output_len", "output")


def load(path: pathlib.Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8-sig"))


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--fixture", required=True, type=pathlib.Path)
    parser.add_argument("--run", required=True, type=pathlib.Path)
    parser.add_argument(
        "--label",
        default=None,
        help="what the run was (used in the output, e.g. 'clean install, package 1.0.0.110')",
    )
    arguments = parser.parse_args()

    fixture = load(arguments.fixture)
    run = load(arguments.run)

    failures: list[str] = []
    deltas: list[str] = []

    expected_ids = [case["id"] for case in fixture["cases"]]
    actual_ids = [case["id"] for case in run["cases"]]
    if expected_ids != actual_ids:
        missing = [i for i in expected_ids if i not in actual_ids]
        extra = [i for i in actual_ids if i not in expected_ids]
        if missing:
            failures.append(f"cases missing from the run: {', '.join(missing)}")
        if extra:
            failures.append(f"cases the fixture does not have: {', '.join(extra)}")
        if not missing and not extra:
            failures.append("the case list is the same set in a different order")
    print(f"case list: fixture {len(expected_ids)}, run {len(actual_ids)}")

    by_id = {case["id"]: case for case in run["cases"]}
    for case in fixture["cases"]:
        other = by_id.get(case["id"])
        if other is None:
            continue
        for field in COMPARED:
            left, right = case.get(field), other.get(field)
            if left == right:
                continue
            detail = f"{case['id']}: {field} fixture={left!r} run={right!r}"
            if case["id"] in EXPECTED_DELTAS:
                deltas.append(f"{detail} (expected: {EXPECTED_DELTAS[case['id']]})")
            else:
                failures.append(detail)

    # The matrix's own header claims, so a run that silently covered fewer codes is caught.
    for field in ("codes_covered", "must_fail_codes", "case_count"):
        if run.get(field) != fixture.get(field):
            failures.append(f"run header {field}={run.get(field)!r}, fixture {fixture.get(field)!r}")

    label = arguments.label or str(arguments.run)
    print(f"run: {label}")
    print(f"port: {run.get('port')} (fixture captured on {fixture.get('port')})")
    for delta in deltas:
        print(f"EXPECTED-DELTA {delta}")
    if failures:
        for failure in failures:
            print(f"DELTA {failure}")
        print(f"VERDICT=FAIL deltas={len(failures)} cases={len(expected_ids)}")
        return 1
    print(f"VERDICT=PASS deltas=0 cases={len(expected_ids)} expected_deltas={len(deltas)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

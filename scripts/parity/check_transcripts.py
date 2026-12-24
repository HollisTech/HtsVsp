"""Validate the M2 parity transcripts and the invariants the milestone claims.

    python3 scripts/parity/check_transcripts.py docs/rust-conversion/parity \
        --second docs/w11test-baseline/2026-12-23/m2-parity/baseline-ioctl.run2.json

Checks, in order:
  1. both transcripts parse as JSON,
  2. they are byte-identical to each other,
  3. case ids are unique,
  4. every must-fail case carries STATUS_INVALID_PARAMETER,
  5. every other case carries the status the matrix says it should,
  6. the REPORT case returns exactly 144 bytes and the 88-byte legacy request
     is refused,
  7. no transcript field carries a timestamp or a duration.
"""
import argparse
import hashlib
import json
import pathlib

STATUS_SUCCESS = 0x0
STATUS_INVALID_PARAMETER = 0xC000000D
STATUS_BUFFER_TOO_SMALL = 0xC0000023
STATUS_INVALID_BUFFER_SIZE = 0xC0000206

MUST_FAIL = {
    "vendor.unknown_below_base",
    "serial.get_commstatus",
    "serial.purge",
    "serial.lsrmst_insert",
}

#: Cases that legitimately carry a status other than success.
EXPECTED = {
    "vendor.set_loglevel.missing_buffer": STATUS_BUFFER_TOO_SMALL,
    "vendor.configure.missing_buffer": STATUS_BUFFER_TOO_SMALL,
    "vendor.report.legacy_88": STATUS_INVALID_BUFFER_SIZE,
    "serial.set_line_control.invalid_word_length": STATUS_INVALID_PARAMETER,
}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("directory", nargs="?", default="docs/rust-conversion/parity")
    parser.add_argument("--second", default=None, help="the second, independent run")
    arguments = parser.parse_args()

    directory = pathlib.Path(arguments.directory)
    fixture = directory / "baseline-ioctl.json"
    second = pathlib.Path(arguments.second) if arguments.second else directory / "baseline-ioctl.run2.json"

    run1 = fixture.read_bytes()
    run2 = second.read_bytes()
    failures = []

    doc = json.loads(run1)
    json.loads(run2)
    print(f"transcripts parse: OK ({len(doc['cases'])} cases)")

    first_hash = hashlib.sha256(run1).hexdigest()
    if first_hash != hashlib.sha256(run2).hexdigest():
        failures.append(f"the two runs differ: {first_hash} vs {hashlib.sha256(run2).hexdigest()}")
    else:
        print(f"byte-identical: OK sha256={first_hash}")

    ids = [case["id"] for case in doc["cases"]]
    if len(set(ids)) != len(ids):
        failures.append("duplicate case ids")
    else:
        print(f"case ids unique: OK ({len(ids)})")

    status_failures = len(failures)
    for case in doc["cases"]:
        status = int(case["status"], 16)
        if case["id"] in MUST_FAIL and status != STATUS_INVALID_PARAMETER:
            failures.append(f"{case['id']}: must-fail case returned {case['status']}")
        elif case["id"] in EXPECTED and status != EXPECTED[case["id"]]:
            failures.append(
                f"{case['id']}: expected {EXPECTED[case['id']]:#010x}, got {case['status']}"
            )
        elif case["id"] not in MUST_FAIL and case["id"] not in EXPECTED:
            if status != STATUS_SUCCESS:
                failures.append(f"{case['id']}: unexpected {case['status']}")
    print(f"status expectations: {'FAIL' if len(failures) > status_failures else 'OK'}")

    report = next(case for case in doc["cases"] if case["id"] == "vendor.report")
    if report["information"] != 144 or len(report["output"]) != 288:
        failures.append(
            f"vendor.report: information={report['information']} "
            f"output={len(report['output'])} hex chars"
        )
    legacy = next(case for case in doc["cases"] if case["id"] == "vendor.report.legacy_88")
    if int(legacy["status"], 16) == STATUS_SUCCESS:
        failures.append("vendor.report.legacy_88: the driver truncated instead of refusing")

    volatile_before = len(failures)
    text = run1.decode()
    for forbidden in ('"started', '"elapsed', '"timestamp', '"duration_ms'):
        if forbidden in text:
            failures.append(f"transcript carries a volatile field: {forbidden}")
    print(f"no volatile fields: {'FAIL' if len(failures) > volatile_before else 'OK'}")

    if failures:
        for failure in failures:
            print(f"FAIL: {failure}")
        return 1
    print("VERDICT=PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

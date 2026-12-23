#!/usr/bin/env python3
"""Trim the raw p0-p2.json (6.8 MB: 25 600 per-read latencies per 100 MB repetition) into
something that can live in the repo, and print the numbers the fixture quotes.

Host-side helper: the raw file stays on the DUT in C:\\ProgramData\\hermes-smoke\\; this keeps
every scalar the fixture uses and drops only the per-read `values` arrays.

usage: python3 trim-perf-json.py <raw p0-p2.json> <trimmed out .json>
"""
import hashlib
import json
import sys

KEEP = ("n", "min", "max", "median", "spread", "spreadPctOfMedian", "mean", "p50", "p95")

raw_path, out_path = sys.argv[1], sys.argv[2]
with open(raw_path, encoding="utf-8-sig") as fh:
    doc = json.load(fh)

for rec in doc["phase"]["transfers"]:
    pr = rec.get("perReadMs")
    if isinstance(pr, dict) and "values" in pr:
        rec["perReadMs"] = {k: pr[k] for k in KEEP if k in pr}

with open(out_path, "w", encoding="utf-8") as fh:
    json.dump(doc, fh, indent=2)
    fh.write("\n")

h = hashlib.sha256()
with open(raw_path, "rb") as fh:
    for chunk in iter(lambda: fh.read(1 << 20), b""):
        h.update(chunk)

print("raw      :", raw_path)
print("raw sha256:", h.hexdigest())
print("trimmed  :", out_path)
print()
for rec in doc["phase"]["transfers"]:
    print(
        "%-3s MB rep%d bytes=%d sha=%s placeToLast=%.1fms firstToLast=%.1fms firstByte=%.1fms "
        "MBps=%.3f reads=%d wudfCpu=%.3fs perReadMedian=%.4fms"
        % (
            rec["sizeMB"], rec["rep"], rec["bytes"], rec["shaMatch"],
            rec["placeToLastByteMs"], rec["firstToLastByteMs"], rec["placeToFirstByteMs"],
            rec["MBpsFirstToLast"], rec["reads"], rec["wudfCpuSec"],
            rec["perReadMs"]["median"],
        )
    )
print()
print("bySize:", json.dumps(doc["summary"]["bySize"], sort_keys=True))
print("dut identity:", doc["dut"]["moduleFileVersion"], doc["dut"]["moduleSha256"], doc["dut"]["comPort"])

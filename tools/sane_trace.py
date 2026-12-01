"""Normalize a genesys debug log (SANE_DEBUG_GENESYS=8) into a USB op trace.

    SANE_DEBUG_GENESYS=8 scanimage ... 2> scan.log
    python3 tools/sane_trace.py scan.log > scan.trace

One op per line, in order:
    W <reg> <val>        register write
    R <reg> <val>        register read
    FE <reg> <val>       analog front end write
    AHB <addr> <size>    AHB table upload (contents are not logged)
    BULK <size>          bulk read
    8C <reg> <val>       write through request 0x8c
The Rust driver's trace (opticfilm::trace) uses the same format, so traces can be diffed.
"""

from __future__ import annotations

import re
import sys

PATTERNS = [
    (re.compile(r"\] write_register \((0x[0-9a-f]+), (0x[0-9a-f]+)\) completed"), "W"),
    (re.compile(r"\] read_register \((0x[0-9a-f]+), (0x[0-9a-f]+)\) completed"), "R"),
    (re.compile(r"write_fe_register\(.*?\): \[[^\]]*\] \[genesys\] (0x[0-9a-f]+), (0x[0-9a-f]+)"), "FE"),
    (re.compile(r"write_ahb\(.*?\): \[[^\]]*\] \[genesys\] address: (0x[0-9a-f]+), size: (\d+)"), "AHB"),
    (re.compile(r"write_0x8c\(.*?\): \[[^\]]*\] \[genesys\] (0x[0-9a-f]+),\s*(0x[0-9a-f]+)"), "8C"),
    (re.compile(r"bulk_read_data: trying to read (\d+) bytes"), "BULK"),
]


def ops(text: str):
    for line in text.splitlines():
        for pattern, kind in PATTERNS:
            m = pattern.search(line)
            if m:
                yield " ".join([kind, *(g if g.isdigit() else f"{int(g, 16):#04x}" for g in m.groups())])
                break


def main() -> int:
    for op in ops(open(sys.argv[1], errors="replace").read()):
        print(op)
    return 0


if __name__ == "__main__":
    sys.exit(main())

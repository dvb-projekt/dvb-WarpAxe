#!/usr/bin/env python3
"""Fail when a function in the firmware ELF realigns its stack without movsp.

The esp Rust compiler gives a function with an over-aligned stack local
(std's mpsc channel: `CachePadded`, align 64) a prologue that moves the
stack pointer by a plain add right after `entry`:

    entry  a1, N
    movi.n a8, 63 ; movi.n a9, 64 ; and a8, a1, a8 ; sub a8, a9, a8
    add.n  a1, a1, a8

Under the Xtensa windowed ABI that leaves the caller's base save area
behind: an interrupt between `entry` and the add spills the caller's
registers to the old place, and the frame later reads its caller's link
from the new one. On a fresh FreeRTOS stack that is 0xa5a5a5a5, a double
exception at 0xa5a5a585 (v0.1.51 core dump, 2026-12-02,
crates/stratum/src/queue.rs). GCC uses movsp for this. A Rust function
writes a1 only with `entry` (or `movsp`): the check fails on any other
write to a1 in a Rust function's prologue (up to its first branch or
call, at most 32 instructions). C and assembly (the interrupt vectors
move a1 on purpose) are not judged.

    tools/check-stack-realign.py <elf>

llvm-objdump comes from $LLVM_OBJDUMP or esp-clang under ~/.espressif
(GNU objdump prints the ELF's .flash.text as data).
"""
import glob
import os
import re
import subprocess
import sys

PROLOGUE = 32  # at most this many instructions after the label, up to the first branch or call

def objdump() -> str:
    tool = os.environ.get("LLVM_OBJDUMP")
    if tool:
        return tool
    found = sorted(glob.glob(os.path.expanduser(
        "~/.espressif/tools/esp-clang/*/esp-clang/bin/llvm-objdump")))
    if not found:
        sys.exit("check-stack-realign: no llvm-objdump (set LLVM_OBJDUMP)")
    return found[-1]

LABEL = re.compile(r"^([0-9a-f]{8}) <(.+)>:$")
INSN = re.compile(r"^\s*([0-9a-f]{8}):\s+(?:[0-9a-f]{2} )*\s*\t?(\S+)\s*(.*)$")

def main() -> int:
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    out = subprocess.run([objdump(), "-d", "--mcpu=esp32s3", sys.argv[1]],
                         check=True, capture_output=True, text=True).stdout
    hits = []
    func = None
    seen = PROLOGUE
    for line in out.splitlines():
        m = LABEL.match(line)
        if m:
            func = (m.group(1), m.group(2))
            # Rust symbols only: v0 (_R...) and legacy (_ZN...17h...E).
            rust = func[1].startswith("_R") or (func[1].startswith("_ZN") and "17h" in func[1])
            seen = 0 if rust else PROLOGUE
            continue
        if seen >= PROLOGUE:
            continue
        m = INSN.match(line)
        if not m:
            continue
        seen += 1
        op, args = m.group(2), m.group(3).replace(" ", "")
        if op == "<unknown>":
            seen = PROLOGUE  # data in a code section: nothing to judge
            continue
        regs = args.split(",")
        # Stores and special-register writes name a1 first but only read it.
        reads_only = op.startswith(("s8i", "s16i", "s32", "ssi", "ssx", "wsr", "wur", "ee.st"))
        nop = op == "or" and regs == ["a1", "a1", "a1"]
        if regs[0] == "a1" and op not in ("entry", "movsp") and not reads_only and not nop:
            hits.append((func, m.group(1)))
            seen = PROLOGUE
        elif op.startswith(("b", "j", "call", "ret")):
            seen = PROLOGUE  # the prologue is over
    for (addr, name), at in hits:
        print(f"stack realigned without movsp: {name} at {addr} (a1 written at {at})")
    if hits:
        print(f"{len(hits)} function(s) realign the stack without movsp: "
              "keep align(64) values (std::sync::mpsc) off their frames",
              file=sys.stderr)
        return 1
    print("stack realignment: none without movsp")
    return 0

if __name__ == "__main__":
    sys.exit(main())

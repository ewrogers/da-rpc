"""Offline 7.41 renderer test. No process access or client files written."""

import argparse
import hashlib
import re
import struct
import subprocess
import tempfile
from pathlib import Path

import pefile
from unicorn import UC_ARCH_X86, UC_HOOK_CODE, UC_MODE_32, Uc
from unicorn.x86_const import UC_X86_REG_EAX as EAX
from unicorn.x86_const import UC_X86_REG_EBP as EBP
from unicorn.x86_const import UC_X86_REG_ECX as ECX
from unicorn.x86_const import UC_X86_REG_EDI as EDI
from unicorn.x86_const import UC_X86_REG_EIP as EIP
from unicorn.x86_const import UC_X86_REG_ESI as ESI
from unicorn.x86_const import UC_X86_REG_ESP as ESP

HERE = Path(__file__).resolve().parent
BASE = 0x400000
PANE, VIDEO, SCENE, SCRATCH, SPRITE = range(0x1000000, 0x1005000, 0x1000)
STACK = 0x101F000
BLT, SET_RECT = 0x1006000, 0x1006100
SHA = "054a5d6adc56099c6bfd9d2a58675aff62dc788b63209a3d906492f5b89e96c6"


def definitions():
    source = (HERE.parents[1] / "crates/game-client/src/cursor.rs").read_text()
    records = re.findall(
        r"rva:\s*(0x[\dA-F_]+),\s*expected:\s*&\[([^]]+)\],\s*replacement:\s*&\[([^]]+)\]",
        source,
    )
    assert len(records) == 8
    for rva, before, after in records:
        yield int(rva, 0), bytes_from_rust(before), bytes_from_rust(after)


def bytes_from_rust(literal):
    return bytes(int(n, 16) for n in re.findall(r"0x[0-9A-F]{2}", literal))


def check_source(code):
    with tempfile.TemporaryDirectory() as folder:
        obj = Path(folder) / "cursor.o"
        raw = obj.with_suffix(".bin")
        subprocess.run(
            [
                "llvm-mc",
                "-triple=i386-linux",
                "-filetype=obj",
                HERE / "compose.s",
                "-o",
                obj,
            ],
            check=True,
        )
        subprocess.run(
            ["llvm-objcopy", "-O", "binary", "-j", ".text", obj, raw], check=True
        )
        assert raw.read_bytes().ljust(len(code), b"\x90") == code


class Renderer:
    """Execute the game's clipping and blitter code against synthetic surfaces."""

    def __init__(self, client):
        raw = client.read_bytes()
        if hashlib.sha256(raw).hexdigest() != SHA:
            raise ValueError("Expected the supported 7.41 client")
        pe = pefile.PE(data=raw)
        image = bytearray(pe.get_memory_mapped_image())
        for rva, before, after in definitions():
            assert (
                len(before) == len(after) and image[rva : rva + len(before)] == before
            )
            assert not any(
                rva - 3 <= entry.rva < rva + len(before)
                for block in getattr(pe, "DIRECTORY_ENTRY_BASERELOC", [])
                for entry in block.entries
                if entry.type
            )
            if rva == 0x154AA8:
                check_source(after)
            image[rva : rva + len(after)] = after
        self.cpu = Uc(UC_ARCH_X86, UC_MODE_32)
        self.cpu.mem_map(BASE, 0x600000)
        self.cpu.mem_write(BASE, bytes(image))
        self.cpu.mem_map(PANE, 0x20000)
        self.put(0x6DA3A4, VIDEO)
        self.put(VIDEO + 0x14, 1, 1, 640, 480, SCENE)
        self.put(0x73D920, 0, 0, 640, 480)
        self.put(PANE + 0x258, SCRATCH)
        self.put(PANE + 0x290, 1)
        for index in range(16):
            self.put(PANE + 0x194 + index * 4, SPRITE)
            self.put(PANE + 0x1D4 + index * 8, 7, 12)
        for surface, w, h in [(SPRITE, 32, 32), (SCENE, 640, 480), (SCRATCH, 640, 480)]:
            self.put(surface + 0x5C, 0, 0, h, w, 3)
            self.put(surface + 0xC0, surface + 0x200)
            self.put(surface + 0x200, surface + 0x300)
            self.put(surface + 0x31C, BLT)
        self.put(self.get(0x45254A), SET_RECT)
        for address in (
            0x44B160,
            0x44B1B0,
            0x44B370,
            0x5942D0,
            0x6218E0,
            BLT,
            SET_RECT,
        ):
            self.cpu.hook_add(UC_HOOK_CODE, self.intercept, begin=address, end=address)
        self.events = []
        self.fail = None
        self.move_during_present = False

    def put(self, address, *values):
        self.cpu.mem_write(
            address,
            struct.pack("<" + "I" * len(values), *(v & 0xFFFFFFFF for v in values)),
        )

    def get(self, address):
        return struct.unpack("<I", self.cpu.mem_read(address, 4))[0]

    def intercept(self, cpu, address, size, _):
        sp = cpu.reg_read(ESP)
        this = cpu.reg_read(ECX)
        args = struct.unpack("<6I", cpu.mem_read(sp + 4, 24))
        pop = result = 0
        if address == 0x44B370:
            cpu.mem_write(args[0], bytes(cpu.mem_read(this + 0x5C, 16)))
            pop = 4
        elif address == SET_RECT:
            self.put(args[0], *args[1:5])
            pop = 20
        elif address == 0x6218E0:
            assert args[2] == 100
            cpu.mem_write(args[0], bytes(100))
        elif address == BLT:
            dest, x, y, src, rect, flags = args
            assert dest == SCRATCH + 0x200
            left, top, right, bottom = struct.unpack("<4I", cpu.mem_read(rect, 16))
            if src == SCENE + 0x200:
                assert (x, y, left, top, right, bottom, flags) == (
                    0,
                    0,
                    0,
                    0,
                    640,
                    480,
                    16,
                )
                self.events.append("scene")
            else:
                assert src == SPRITE + 0x200 and flags == 17
                assert (x, y, left, top, right, bottom) == self.expected, (
                    (x, y, left, top, right, bottom),
                    self.expected,
                )
                self.events.append("cursor")
            if self.events[-1] == self.fail:
                result = 0x887601C2
            pop = 24
        elif address == 0x5942D0:
            assert this != VIDEO and self.get(this + 0x24) == SCRATCH
            assert self.get(this + 0x34) == 0
            for field in (0x14, 0x18, 0x1C, 0x20, 0x28, 0x30, 0x38):
                assert self.get(this + field) == self.get(VIDEO + field)
            self.events.append("present")
            if self.move_during_present:
                cpu.mem_write(PANE + 0x298, b"\1")
        else:
            assert this == SCRATCH
            self.events.append("begin" if address == 0x44B160 else "end")
        cpu.reg_write(EAX, result)
        cpu.reg_write(ESP, sp + 4 + pop)
        cpu.reg_write(EIP, self.get(sp))

    def run(self, start, end):
        self.cpu.emu_start(start, end, count=10000)
        assert self.cpu.reg_read(EIP) == end

    def frame(self, x, y, mode, scale, visible=True, active=True):
        self.events.clear()
        cpu = self.cpu
        for reg, val in [
            (ESP, STACK),
            (EBP, STACK + 0x200),
            (ESI, 41),
            (EDI, 42),
            (ECX, PANE),
        ]:
            cpu.reg_write(reg, val)
        self.put(VIDEO + 0x14, active, mode)
        self.put(VIDEO + 0x38, scale - 1)
        self.put(PANE + 0x290, visible)
        self.put(STACK + 0x200 - 0xB0, PANE)
        self.put(STACK + 0x200 - 0x40, x)
        self.put(STACK + 0x200 - 0x44, y)
        self.put(0x73D94C, PANE)
        self.run(0x48F23F, 0x48F268)
        assert not self.events and self.get(PANE + 0x298) == 1
        left, top = x - 12, y - 7
        self.expected = (
            max(left, 0),
            max(top, 0),
            max(-left, 0),
            max(-top, 0),
            min(32, 640 - left),
            min(32, 480 - top),
        )
        cursor = (
            visible
            and self.expected[4] > self.expected[2]
            and self.expected[5] > self.expected[3]
        )
        self.run(0x5541EE, 0x554222)
        events = []
        if active:
            events = ["begin", "scene"]
            if cursor and self.fail != "scene":
                events.append("cursor")
            events.append("end")
            if not self.fail:
                events.append("present")
        assert self.events == events, self.events
        assert self.get(VIDEO + 0x24) == SCENE
        assert self.get(PANE + 0x298) == int(
            not active or self.move_during_present or bool(self.fail)
        )
        assert [cpu.reg_read(r) for r in (ESP, EBP, ESI, EDI)] == [
            STACK,
            STACK + 0x200,
            41,
            42,
        ]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("client", type=Path)
    renderer = Renderer(parser.parse_args().client)
    for mode in range(3):
        for scale in (1, 2):
            for x in (0, 11, 12, 320, 321, 639):
                for y in (0, 6, 7, 240, 479, 65535):
                    renderer.frame(x, y, mode, scale)
            renderer.frame(200, 100, mode, scale, visible=False)
            renderer.frame(200, 100, mode, scale, active=False)
            for failure in ("scene", "cursor"):
                renderer.fail = failure
                renderer.frame(200, 100, mode, scale)
            renderer.fail = None
            renderer.move_during_present = True
            renderer.frame(200, 100, mode, scale)
            renderer.move_during_present = False
    print("Cursor sites, assembly and 246 isolated renderer cases passed.")


if __name__ == "__main__":
    main()

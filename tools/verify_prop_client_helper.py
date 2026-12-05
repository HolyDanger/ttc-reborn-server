"""Independently execute the PropItem helper bytes from the built APK in Unicorn.

Read-only: no Android connection, installation, profile, SQLite, or server process.
Dependencies: .tools/python (pyelftools, Capstone), .tools/review-python
(Unicorn). Input table is compared with the server rules; production patch code
is deliberately not imported. InitFromCode/OnLoad are mocked only in the stub
integration case; their actual bodies are separately checked unchanged.
"""
from io import BytesIO
from pathlib import Path
import hashlib
import json
import struct
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / ".tools/python"), str(ROOT / ".tools/review-python")]
from elftools.elf.elffile import ELFFile
from capstone import Cs, CS_ARCH_ARM64, CS_MODE_ARM
from unicorn import Uc, UC_ARCH_ARM64, UC_MODE_ARM, UC_HOOK_CODE, UC_HOOK_MEM_WRITE
from unicorn import arm64_const as R

APK = ROOT / "build/talking-tom-camp-revival-test.apk"
ORIGINAL = ROOT / "talking-tom-camp-1-8-16 (1).apk"
EXPECTED_ORIGINAL = "768c7c2eb59f57e6e190c4778713dcdb1e728b92b47aa118a3e248309b2c72c3"
LIB = "lib/arm64-v8a/libnative-lib.so"


def library(path):
    with zipfile.ZipFile(path) as archive:
        return archive.read(LIB)


class Native:
    def __init__(self, data):
        self.data = data
        self.elf = ELFFile(BytesIO(data))
        self.sections = list(self.elf.iter_sections())
        self.symbols = {s.name: s for s in self.elf.get_section_by_name(".dynsym").iter_symbols()}

    def raw(self, address, size):
        for section in self.sections:
            if (section["sh_type"] != "SHT_NOBITS"
                    and section["sh_addr"] <= address
                    and address + size <= section["sh_addr"] + section["sh_size"]):
                offset = section["sh_offset"] + address - section["sh_addr"]
                return self.data[offset:offset + size]
        raise ValueError(hex(address))


def main():
    assert hashlib.sha256(ORIGINAL.read_bytes()).hexdigest() == EXPECTED_ORIGINAL
    built, original = Native(library(APK)), Native(library(ORIGINAL))
    parse = built.symbols["_ZN14GameObjectData9ParseDataEP5cJSONRSt6vectorISsSaISsEE"]["st_value"]
    init = built.symbols["_ZN14GameObjectData12InitFromCodeEv"]
    onload = built.symbols["_ZN14GameObjectData6OnLoadEv"]
    helper = parse + 0x200
    decode = Cs(CS_ARCH_ARM64, CS_MODE_ARM)
    stub = list(decode.disasm(built.raw(parse, 52), parse))
    calls = [int(i.op_str[1:], 0) for i in stub if i.mnemonic == "bl"]
    assert calls == [init["st_value"], helper, onload["st_value"]], calls
    assert stub[-1].mnemonic == "ret"
    helper_ins = list(decode.disasm(built.raw(helper, 52), helper))
    assert helper_ins[-1].mnemonic == "ret"
    rules = json.loads((ROOT / "server/data/apk-prop-rules.json").read_text("utf-8"))
    pairs = [(r["cost"], r["seconds"]) for r in rules["rows"]]
    assert len(pairs) == 30
    actual = list(struct.iter_unpack("<ii", built.raw(helper + 0x40, 240)))
    assert actual == pairs, "embedded APK table differs from server"
    for symbol in (init, onload):
        address, size = symbol["st_value"], symbol["st_size"]
        assert built.raw(address, size) == original.raw(address, size), symbol.name

    GOD, VECTOR, STACK, STOP = 0x20000000, 0x21000000, 0x30000000, 0x70000000
    before = bytearray(b"\xa5" * 4096)
    for index in range(30):
        # Distinct Size/THLevel/XP sentinels detect wrong row offset or stride.
        struct.pack_into("<iiiii", before, 64 + index * 20, index % 3, 0, 0, index // 3, 1000 + index)
    expected = before.copy()
    for index, pair in enumerate(pairs):
        struct.pack_into("<ii", expected, 64 + index * 20 + 4, *pair)
    base = VECTOR + 64

    def machine(byte_length):
        cpu = Uc(UC_ARCH_ARM64, UC_MODE_ARM)
        for address, size in [(parse & ~4095, 8192), (GOD, 12288),
                              (VECTOR, 4096), (STACK, 4096), (STOP, 4096)]:
            cpu.mem_map(address, size)
        cpu.mem_write(parse, built.raw(parse, 0x330))
        cpu.mem_write(VECTOR, bytes(before))
        cpu.mem_write(GOD + 0x16d8, struct.pack("<QQ", base, base + byte_length))
        cpu.reg_write(R.UC_ARM64_REG_X0, GOD)
        cpu.reg_write(R.UC_ARM64_REG_SP, STACK + 2048)
        for index in range(1, 30):
            cpu.reg_write(getattr(R, "UC_ARM64_REG_X" + str(index)), 0x40000000 + index)
        cpu.reg_write(R.UC_ARM64_REG_X30, STOP)
        return cpu

    scenarios = []
    for length in (0, 20, 580, 599, 600, 601, 620, -20):
        cpu = machine(length)
        god_before = bytes(cpu.mem_read(GOD, 12288))
        writes = []
        cpu.hook_add(UC_HOOK_MEM_WRITE, lambda u, a, addr, size, value, user: writes.append((addr, size)))
        cpu.emu_start(helper, STOP, count=1000)
        assert cpu.reg_read(R.UC_ARM64_REG_PC) == STOP, "helper did not return"
        assert bytes(cpu.mem_read(VECTOR, 4096)) == bytes(expected if length == 600 else before), length
        assert bytes(cpu.mem_read(GOD, 12288)) == god_before, "helper changed GOD"
        wanted = [(base + i * 20 + 4, 8) for i in range(30)] if length == 600 else []
        # Unicorn may emit STP as two 4-byte hooks or one 8-byte hook.
        touched = [a + j for a, n in writes for j in range(n)]
        allowed = [a + j for a, n in wanted for j in range(n)]
        assert touched == allowed, (length, writes)
        assert cpu.reg_read(R.UC_ARM64_REG_SP) == STACK + 2048
        assert cpu.reg_read(R.UC_ARM64_REG_X30) == STOP
        for index in range(19, 30):
            assert cpu.reg_read(getattr(R, "UC_ARM64_REG_X" + str(index))) == 0x40000000 + index
        scenarios.append({"vector_bytes": length, "writes": len(writes), "passed": True})

    # Exercise real stub + real helper, mocking only the two huge original
    # lifecycle methods. This checks actual BL targets, x0 passing, callee-saved
    # registers, return value and stack restoration, not game initialization.
    cpu = machine(600)
    lifecycle = []
    for symbol in (init, onload):
        address = symbol["st_value"]
        cpu.mem_map(address & ~4095, 4096)
        cpu.mem_write(address, bytes.fromhex("c0035fd6"))  # RET, emulation only

    def lifecycle_hook(u, address, size, user):
        if address == init["st_value"]:
            assert u.reg_read(R.UC_ARM64_REG_X0) == GOD
            u.mem_write(VECTOR, bytes(before))
            u.reg_write(R.UC_ARM64_REG_X0, 123)  # force x0 to require restore
            lifecycle.append("InitFromCode(mock)")
        if address == onload["st_value"]:
            assert u.reg_read(R.UC_ARM64_REG_X0) == GOD
            assert bytes(u.mem_read(VECTOR, 4096)) == bytes(expected)
            u.reg_write(R.UC_ARM64_REG_X0, 456)
            lifecycle.append("OnLoad(mock)")
    cpu.hook_add(UC_HOOK_CODE, lifecycle_hook)
    cpu.emu_start(parse, STOP, count=2000)
    assert lifecycle == ["InitFromCode(mock)", "OnLoad(mock)"]
    assert cpu.reg_read(R.UC_ARM64_REG_PC) == STOP
    assert cpu.reg_read(R.UC_ARM64_REG_W0) == 1
    assert cpu.reg_read(R.UC_ARM64_REG_SP) == STACK + 2048
    assert cpu.reg_read(R.UC_ARM64_REG_X30) == STOP
    for index in range(19, 30):
        assert cpu.reg_read(getattr(R, "UC_ARM64_REG_X" + str(index))) == 0x40000000 + index

    print(json.dumps({
        "apk_sha256": hashlib.sha256(APK.read_bytes()).hexdigest(),
        "native_sha256": hashlib.sha256(built.data).hexdigest(),
        "parse": hex(parse), "helper": hex(helper),
        "helper_sha256": hashlib.sha256(built.raw(helper, 52)).hexdigest(),
        "embedded_pairs": actual, "boundary_scenarios": scenarios,
        "stub_calls": [hex(c) for c in calls], "stub_mock_integration": "passed",
        "original_lifecycle_bodies_unchanged": True,
        "limits": "ARM64 helper execution only; not full InitFromCode/OnLoad, Android UI, or ARM32",
    }, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()

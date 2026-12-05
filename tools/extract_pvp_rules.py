"""Extract built-in PvP/Victory Box literals from the untouched 1.8.16 APK.

Read-only: JSON is written to stdout, never into game data. This is a focused
literal trace, not execution of the game or recovery of the original server GOD.
"""
import hashlib
from io import BytesIO
import json
from pathlib import Path
import struct
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / ".tools/python"))
from capstone import Cs, CS_ARCH_ARM64, CS_MODE_ARM
from elftools.elf.elffile import ELFFile

APK_SHA = "768c7c2eb59f57e6e190c4778713dcdb1e728b92b47aa118a3e248309b2c72c3"
LIB_SHA = "17d4fc01272dc2cbb6060e933ceaeeb728523e5513eaa90b3f8a60910490fbe4"


def extract():
    apk = ROOT / "talking-tom-camp-1-8-16 (1).apk"
    assert hashlib.sha256(apk.read_bytes()).hexdigest() == APK_SHA
    with zipfile.ZipFile(apk) as archive:
        raw = archive.read("lib/arm64-v8a/libnative-lib.so")
    assert hashlib.sha256(raw).hexdigest() == LIB_SHA
    elf = ELFFile(BytesIO(raw))
    sections = list(elf.iter_sections())
    decoder = Cs(CS_ARCH_ARM64, CS_MODE_ARM)

    def read(address, size):
        for section in sections:
            if (section["sh_type"] != "SHT_NOBITS"
                    and section["sh_addr"] <= address
                    and address + size <= section["sh_addr"] + section["sh_size"]):
                offset = section["sh_offset"] + address - section["sh_addr"]
                return raw[offset:offset + size]
        raise ValueError(hex(address))

    def disasm(start, end):
        return list(decoder.disasm(read(start, end - start), start))

    def expect(address, mnemonic, operands):
        instruction = disasm(address, address + 4)[0]
        assert (instruction.mnemonic, instruction.op_str) == (mnemonic, operands), (
            hex(address), instruction.mnemonic, instruction.op_str)

    # s9 is callee-saved; its last assignment before v4 <- v9 at 44aafc.
    expect(0x43fc5c, "adrp", "x12, #0xca8000")
    expect(0x43fc60, "ldr", "s9, [x12, #0x948]")
    expect(0x44aafc, "mov", "v4.16b, v9.16b")
    expect(0x433a20, "stp", "s4, s5, [x19, #0x4c]")
    writes_s9 = [i for i in disasm(0x43fc64, 0x44aafc)
                 if i.op_str.split(",")[0] in ("s9", "d9", "q9", "v9.16b", "v9.2d")
                 and i.mnemonic not in ("str", "stp", "stur")]
    assert not writes_s9, [(hex(i.address), i.op_str) for i in writes_s9]
    expect(0x44aa50, "adrp", "x8, #0xca8000")
    expect(0x44aa70, "ldr", "s5, [x8, #0x950]")
    expect(0x44aa58, "adrp", "x9, #0xcb3000")
    expect(0x44aa74, "ldr", "s6, [x9, #0xb70]")
    expect(0x44aaac, "fmov", "s0, #1.00000000")
    expect(0x44ab00, "mov", "v7.16b, v0.16b")
    # Caller stack +50/+58/+60/+68 each holds bit pattern 1.0.
    expect(0x44aa08, "mov", "w15, #0x3f800000")
    for address, offset in [(0x44aa28, "68"), (0x44aa2c, "60"),
                            (0x44aa30, "58"), (0x44aa34, "50")]:
        expect(address, "str", f"w15, [sp, #0x{offset}]")

    # Ten literal zero pushes, with no stores of a nonzero value to the item.
    costs = disasm(0x44ac2c, 0x44acf4)
    pushes = [i for i in costs if i.mnemonic == "bl" and i.op_str == "#0x3bd250"]
    zero_stores = [i for i in costs if i.mnemonic == "str"
                   and i.op_str == "wzr, [x25]"]
    assert len(pushes) == len(zero_stores) == 10

    # Decode fixed 12-byte literal rows at the vector slow-path call sites.
    # Every row has both an inline push and an allocation fallback; record the
    # fallback once, do not execute/concatenate the two control-flow paths.
    expect(0x47c618, "mov", "w21, #0x86a0")
    expect(0x47c628, "movk", "w21, #1, lsl #16")
    registers, stack = {"21": 100000}, {}
    xp, production = [], []
    for ins in disasm(0x47cfbc, 0x47e600):
        op, parts = ins.mnemonic, ins.op_str.split(", ")
        if op == "mov" and len(parts) == 2 and parts[0][0] in "xw" and parts[1].startswith("#"):
            registers[parts[0][1:]] = int(parts[1][1:], 0) & (
                (1 << (32 if parts[0][0] == "w" else 64)) - 1)
        elif op == "movk" and len(parts) >= 2 and parts[0][0] in "xw":
            key = parts[0][1:]
            shift = int(parts[2].split("#")[1], 0) if len(parts) > 2 else 0
            assert key in registers
            registers[key] = (registers[key] & ~(65535 << shift)) | (
                int(parts[1][1:], 0) << shift)
        elif op == "str" and len(parts) == 3 and parts[1] == "[sp" and parts[2] in (
                "#0x360]", "#0x364]", "#0x368]", "#0x370]", "#0x374]", "#0x378]"):
            size = 8 if parts[0].startswith("x") else 4
            value = 0 if parts[0] in ("xzr", "wzr") else registers.get(parts[0][1:])
            assert value is not None, (hex(ins.address), ins.op_str)
            address = int(parts[2][1:-1], 0)
            for j, byte in enumerate(value.to_bytes(size, "little")):
                stack[address + j] = byte
        elif op == "bl" and ins.op_str in ("#0x3bd150", "#0x3db030"):
            base = 0x370 if ins.op_str == "#0x3bd150" else 0x360
            row = struct.unpack("<3i", bytes(stack[base + j] for j in range(12)))
            target = xp if base == 0x370 else production
            target.append({"values": list(row), "push_pc": hex(ins.address)})
    assert len(xp) == 61 and [r["values"][0] for r in xp] == list(range(1, 62))
    assert len(production) == 10
    assert production[0]["values"] == [0, 2000, 500]
    assert production[-1]["values"] == [15001, 100000, 10000]
    assert all(r["values"][0] <= r["values"][1] for r in production)
    for previous, current in zip(production, production[1:]):
        assert current["values"][0] == previous["values"][1] + 1

    return {
        "source": {"apk_sha256": APK_SHA, "arm64_sha256": LIB_SHA},
        "scope": "built-in client defaults; remote server GOD could override these",
        "scout_cost_by_zero_based_attacker_treehouse": [0] * 10,
        "steal": {
            "generator_fraction": struct.unpack("<f", read(0xca8948, 4))[0],
            "storage_fraction_defender_house_below_6": struct.unpack("<f", read(0xca8950, 4))[0],
            "storage_fraction_defender_house_at_least_6": struct.unpack("<f", read(0xcb3b70, 4))[0],
            "house_difference_multipliers_equal_or_higher_then_minus_1_2_3_other": [1.0] * 5,
            "rounding": "ARM64 FCVTAS: nearest integer, ties away from zero",
        },
        "victory_box": {
            "xp_rows": {"columns": ["xp_level", "coin_multiplier", "energy_multiplier"], "rows": xp},
            "production_rows": {"columns": ["min_per_hour_inclusive", "max_per_hour_inclusive", "base_reward"], "rows": production},
            "cooldown_reset_vector_at_0xcc7170": list(struct.unpack("<4i", read(0xcc7170, 16))),
            "reward_formula": "XP multiplier for each resource times inclusive production bracket base_reward",
            "invalid_production_intervals": [r for r in production if r["values"][0] > r["values"][1]],
            "activation_or_historical_cooldown": "not recovered by this extractor",
        },
    }


if __name__ == "__main__":
    print(json.dumps(extract(), ensure_ascii=False, indent=2))

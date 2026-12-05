"""Extract auditable reward-box defaults and function fingerprints from the original APK.

This is a static research report, not the last historical online balance.
Uses the existing .tools/python copies of pyelftools and Capstone.
"""
import argparse
import hashlib
from io import BytesIO
import json
from pathlib import Path
import re
import struct
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / ".tools/python"))
from elftools.elf.elffile import ELFFile
from capstone import Cs, CS_ARCH_ARM64, CS_MODE_ARM

EXPECTED_APK = "768c7c2eb59f57e6e190c4778713dcdb1e728b92b47aa118a3e248309b2c72c3"
FUNCTIONS = {
    "spawn": "_ZN11GameProfile14SpawnRewardBoxEi",
    "start": "_ZN11GameProfile22StartRemovingRewardBoxEi",
    "instant": "_ZN11GameProfile32FinishRemovingRewardBoxInstantlyEi",
    "ad_wrapper": "_ZN11GameProfile37FinishRemovingRewardBoxOnVideoAdShownEi",
    "open": "_ZN11GameProfile22OpenAndRemoveRewardBoxEib",
    "open_impl": "_ZN11GameProfile36OpenAndRemoveRewardBoxImplementationEib",
    "update": "_ZN11GameProfile15UpdateRewardBoxEil",
    "remove_and_credit": "_ZN11GameProfile31RemoveRewardBoxWithDoubleRewardEib",
    "add_gems": "_ZN11GameProfile7AddGemsEPKci",
    "duration": "_ZNK13RewardBoxData27GetTimeInSecondsForRemovingEv",
    "coin_cost": "_ZNK13RewardBoxData26GetFoodRequiredForRemovingEv",
    "display_price": "_ZNK13RewardBoxData25GetGemsRequiredToFinishUpEv",
    "create": "_ZN11GameProfile18CreateNewRewardBoxEi13RewardBoxType15RewardBoxStatusiii",
    "builder_assign": "_ZN11GameProfile28AssignFreeBuilderToRewardBoxEP13RewardBoxData",
    "builder_release": "_ZN11GameProfile18ReleaseBuilderFromEP13RewardBoxData",
    "new_system": "_ZN16RewardBoxManager16IsUsingNewSystemEv",
    "free_ui": "_ZN16RewardBoxManager24ConfirmOpeningBoxForFreeEb",
    "manager_open": "_ZN16RewardBoxManager22OpenRewardBoxInstantlyEb",
    "building_instant": "_ZN11GameProfile30FinishBuildingUpgradeInstantlyEi",
    "create_prop": "_ZN11GameProfile13CreateNewPropE8PropTypeiiii10PropStatusi",
}

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", default="analysis/native/reward-box-provenance.json")
    args = parser.parse_args()
    apk = ROOT / "talking-tom-camp-1-8-16 (1).apk"
    digest = hashlib.sha256(apk.read_bytes()).hexdigest()
    if digest != EXPECTED_APK:
        raise SystemExit("Unexpected APK; instruction addresses must be verified again")
    with zipfile.ZipFile(apk) as archive:
        native = archive.read("lib/arm64-v8a/libnative-lib.so")
    elf = ELFFile(BytesIO(native))
    sections = list(elf.iter_sections())
    symbols = {s.name: s for s in elf.get_section_by_name(".dynsym").iter_symbols()}
    decoder = Cs(CS_ARCH_ARM64, CS_MODE_ARM)

    def raw(address, size):
        for section in sections:
            if section["sh_type"] != "SHT_NOBITS" and section["sh_addr"] <= address and address + size <= section["sh_addr"] + section["sh_size"]:
                offset = section["sh_offset"] + address - section["sh_addr"]
                return native[offset:offset + size]
        raise ValueError(f"Unmapped address {address:#x}")

    def instructions(start, end):
        return list(decoder.disasm(raw(start, end - start), start))

    # Only literal MOV/MOVK and stores in short, straight-line InitFromCode
    # blocks are interpreted. Unknown loads are not guessed.
    def literals(start, end):
        registers = {"x19": 0x10000000, "sp": 0x20000000}
        memory = {}
        def key(reg):
            return "x" + reg[1:] if reg.startswith("w") and reg != "wzr" else reg
        def read(reg):
            if reg in ("xzr", "wzr"):
                return 0
            return registers.get(key(reg))
        trace = []
        for ins in instructions(start, end):
            trace.append(f"{ins.address:#x}: {ins.mnemonic} {ins.op_str}")
            parts = ins.op_str.split(", ")
            if ins.mnemonic in ("mov", "movk"):
                dest, src = parts[:2]
                value = int(src[1:], 0) if src.startswith("#") else read(src)
                if ins.mnemonic == "movk":
                    old = read(dest)
                    shift = int(parts[2].split("#")[1], 0) if len(parts) > 2 else 0
                    value = None if old is None else (old & ~(0xffff << shift)) | (value << shift)
                if value is not None:
                    value &= (1 << (32 if dest.startswith("w") else 64)) - 1
                registers[key(dest)] = value
            elif ins.mnemonic.startswith("ldr"):
                registers[key(parts[0])] = None
            elif ins.mnemonic in ("str", "strb", "strh"):
                match = re.fullmatch(r"(\w+), \[(\w+)(?:, (#?[\w]+))?\]", ins.op_str)
                if not match:
                    raise ValueError(f"Unsupported store: {trace[-1]}")
                src, base, offset = match.groups()
                offset = 0 if offset is None else int(offset[1:], 0) if offset.startswith("#") else read(offset)
                base, value = read(base), read(src)
                if base is not None and offset is not None and value is not None:
                    width = 1 if ins.mnemonic == "strb" else 2 if ins.mnemonic == "strh" else 4 if src.startswith("w") else 8
                    for n, byte in enumerate(value.to_bytes(width, "little")):
                        memory[base + offset + n] = byte
        return memory, trace

    memory, default_trace = literals(0x4748dc, 0x47493c)
    def u32(address, mem=memory):
        return int.from_bytes(bytes(mem[address + n] for n in range(4)), "little")
    defaults = {
        "spawn_interval_seconds": u32(0x10001890),
        "max_boxes": u32(0x10001894),
        "base_removal_seconds": u32(0x10001898),
        "nominal_type_weights": [u32(0x100018a0), u32(0x100018a4), u32(0x100018a8)],
    }
    assert defaults == {"spawn_interval_seconds": 300, "max_boxes": 2,
                        "base_removal_seconds": 60, "nominal_type_weights": [60, 30, 10]}, defaults
    rows = []
    for kind, start, end in [(0, 0x47495c, 0x47497c), (1, 0x4749c0, 0x4749e0), (2, 0x474a20, 0x474a40)]:
        mem, trace = literals(start, end)
        blob = bytes(mem[0x20001038 + n] for n in range(20))
        non_gem, gem, mult, minimum, maximum = struct.unpack("<iifii", blob)
        row = {"type": kind, "non_gem_weight": non_gem, "gem_chance_percent": gem,
               "resource_multiplier_f32": mult, "min_gems_inclusive": minimum,
               "max_gems_exclusive": maximum, "removal_seconds": defaults["base_removal_seconds"] * (1 << kind),
               "instructions": trace}
        rows.append(row)
    assert [(r["gem_chance_percent"], r["resource_multiplier_f32"], r["min_gems_inclusive"], r["max_gems_exclusive"]) for r in rows] == [(15, 3.0, 1, 3), (25, 5.0, 3, 6), (50, 7.0, 5, 8)]
    functions = {}
    for name, symbol_name in FUNCTIONS.items():
        symbol = symbols[symbol_name]
        start, size = symbol["st_value"], symbol["st_size"]
        functions[name] = {"symbol": symbol_name, "address": hex(start), "size": size,
                           "sha256": hashlib.sha256(raw(start, size)).hexdigest()}
    # Fail if the key unusual control-flow observations no longer match this APK.
    code = {ins.address: (ins.mnemonic, ins.op_str) for ins in instructions(0x522d58, 0x522e18)}
    assert code[0x522dbc] == ("mov", "w2, wzr")
    assert code[0x522dc0] == ("bl", "#0x3de0f0")
    assert [(i.mnemonic, i.op_str) for i in instructions(0x547390, 0x547398)] == [("mov", "w0, #1"), ("ret", "")]
    report = {
        "apk_sha256": digest, "native_library": "lib/arm64-v8a/libnative-lib.so",
        "native_sha256": hashlib.sha256(native).hexdigest(),
        "scope": "Compiled APK fallback and client command behavior; not verified last online server settings",
        "defaults": defaults, "default_instructions": default_trace, "rows": rows,
        "commands": {"2500": "SpawnRewardBox(int)", "2501": "StartRemovingRewardBox(id)",
                     "2502": "FinishRemovingRewardBoxInstantly(id)",
                     "2503": "FinishRemovingRewardBoxOnVideoAdShown(id)",
                     "2504": "OpenAndRemoveRewardBox(id,bool)"},
        "functions": functions,
        "notes": [
            "SpawnRewardBox uses cumulative thresholds from fields 0x18a4/0x18a8: effective type percentages are 70/20/10, not nominal 60/30/10.",
            "No new random reward is generated at opening; credit stored gs, else es, else cs.",
            "Open wrapper serializes bool but passes false to implementation in this APK.",
            "New-system UI legitimately opens an existing spawned box directly; readiness restriction would be an added server policy.",
            "Native legacy builder cleanup and already-over-capacity resource behavior have edge cases; see the specification."
        ],
    }
    output = (ROOT / args.output).resolve()
    if not output.is_relative_to(ROOT / "analysis"):
        raise SystemExit("Report output must stay under analysis/")
    output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({"output": str(output), "functions": len(functions),
                      "defaults": defaults, "rows": len(rows)}, ensure_ascii=False))

if __name__ == "__main__":
    main()

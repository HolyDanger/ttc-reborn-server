"""Execute original ARM64 free-space search on explicitly synthetic empty cells.

Original code is read from the unchanged APK. Allocation, GetPropBounds and
memset are controlled fixtures; Vec3/length/selection use original ELF bodies.
No Android interaction, server process or SQLite access.
"""
from io import BytesIO
import hashlib
from pathlib import Path
import struct
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / ".tools/python"), str(ROOT / ".tools/review-python")]
from elftools.elf.elffile import ELFFile
from unicorn import Uc, UC_ARCH_ARM64, UC_MODE_ARM, UC_HOOK_CODE
from unicorn import arm64_const as reg


def main():
    path = ROOT / "talking-tom-camp-1-8-16 (1).apk"
    assert hashlib.sha256(path.read_bytes()).hexdigest() == "768c7c2eb59f57e6e190c4778713dcdb1e728b92b47aa118a3e248309b2c72c3"
    with zipfile.ZipFile(path) as archive:
        raw = archive.read("lib/arm64-v8a/libnative-lib.so")
    assert hashlib.sha256(raw).hexdigest() == "17d4fc01272dc2cbb6060e933ceaeeb728523e5513eaa90b3f8a60910490fbe4"
    elf = ELFFile(BytesIO(raw))
    machine = Uc(UC_ARCH_ARM64, UC_MODE_ARM)
    segments = [s for s in elf.iter_segments() if s["p_type"] == "PT_LOAD"]
    end = max(s["p_vaddr"] + s["p_memsz"] for s in segments)
    machine.mem_map(0, (end + 4095) & -4096)
    for segment in segments:
        machine.mem_write(segment["p_vaddr"], segment.data())
    machine.mem_map(0x20000000, 0x400000)
    machine.mem_map(0x30000000, 0x10000)
    machine.mem_map(0x40000000, 4096)

    def write(address, fmt, *values):
        machine.mem_write(address, struct.pack(fmt, *values))

    symbols = {s.name:s["st_value"] for s in elf.get_section_by_name(".dynsym").iter_symbols()
               if s["st_value"]}
    plt = elf.get_section_by_name(".plt")
    rel = elf.get_section_by_name(".rela.plt")
    targets = {plt["sh_addr"] + 32 + i*16:
               elf.get_section(rel["sh_link"]).get_symbol(entry["r_info_sym"]).name
               for i,entry in enumerate(rel.iter_relocations())}
    tile, water, house = 0x20000000, 0x20020000, 0x20010000
    # The native constructor uses 0x5a4 = 38*38 records with 40-byte stride.
    for index in range(1444):
        write(tile + index*40, "<i", -1)
    write(tile+0xe1a0, "<Q", water)
    write(water+0x3346a0, "<Q", house)
    write(house+0x14, "<i", 2)
    bounds = (-500., -200.)  # Synthetic minima, matching level2 patched mesh bounds.

    def external(uc, address, size, user):
        name = targets.get(address)
        if name is None:
            return
        if "GetPropBounds" in name:
            for register, val in ((reg.UC_ARM64_REG_S0,bounds[0]),
                                  (reg.UC_ARM64_REG_S1,bounds[1])):
                uc.reg_write(register, struct.unpack("<I",struct.pack("<f",val))[0])
        elif name == "_Znwm":
            uc.reg_write(reg.UC_ARM64_REG_X0, 0x20080000)
        elif name == "memset":
            uc.mem_write(uc.reg_read(reg.UC_ARM64_REG_X0),
                         bytes([uc.reg_read(reg.UC_ARM64_REG_W1)&255]) *
                         uc.reg_read(reg.UC_ARM64_REG_X2))
        elif name == "_ZdlPv":
            pass
        elif symbols.get(name):
            uc.reg_write(reg.UC_ARM64_REG_PC,symbols[name])
            return
        else:
            raise AssertionError((hex(address),name))
        uc.reg_write(reg.UC_ARM64_REG_PC,uc.reg_read(reg.UC_ARM64_REG_LR))

    machine.hook_add(UC_HOOK_CODE,external,begin=plt["sh_addr"],
                     end=plt["sh_addr"]+plt["sh_size"])
    machine.reg_write(reg.UC_ARM64_REG_CPACR_EL1,3<<20)
    for start, expected_id in ((1443,1443),(0,699),(741,741)):
        machine.reg_write(reg.UC_ARM64_REG_SP,0x3000f000)
        machine.reg_write(reg.UC_ARM64_REG_X0,tile)
        machine.reg_write(reg.UC_ARM64_REG_W1,start)
        machine.reg_write(reg.UC_ARM64_REG_W2,2)
        machine.reg_write(reg.UC_ARM64_REG_LR,0x40000000)
        machine.emu_start(0x55329c,0x40000000,count=500000)
        assert machine.reg_read(reg.UC_ARM64_REG_PC)==0x40000000
        result=machine.reg_read(reg.UC_ARM64_REG_W0)
        assert result == expected_id, (start,result,expected_id)
        packet=(-1800+(result%38)*100,-1800+(result//38)*100)
        print(f"PASS start={start}, native id={result}, Respawn packet={packet}")
    print("PASS 3 synthetic searches; original FindTile/Vec3/length, controlled bounds/allocator")


if __name__ == "__main__":
    main()

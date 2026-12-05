"""Extract built-in HeroInfo/HeroLevelInfo literals from the untouched 1.8.16 APK.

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
    decoder.detail = True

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

    from capstone.arm64 import ARM64_OP_REG, ARM64_OP_IMM, ARM64_OP_MEM

    # Focused linear literal trace. Capture only the allocation fallback of each
    # vector push; inline/fallback paths contain identical stack source records.
    # No game code is run and unknown memory never supplies a value.
    stack_base = 0x10000000
    regs = {"sp": stack_base}
    memory = {}
    heroes, rows = [], []
    constructor_pcs = {0x443954:0, 0x444934:1, 0x44585c:2}

    def key(name):
        if name in ("sp", "wsp"):
            return "sp"
        if name in ("xzr", "wzr"):
            return "zero"
        return ("x" if name[0] in "xw" else "v") + name[1:].split(".")[0]

    def width(name):
        return {"x":8,"w":4,"q":16,"v":16,"d":8,"s":4,"h":2,"b":1}.get(name[0],8)

    def value(name):
        if key(name) == "zero":
            return 0
        result = regs.get(key(name))
        return None if result is None else result & ((1 << (width(name)*8))-1)

    def setreg(name, val):
        if key(name) != "zero":
            regs[key(name)] = None if val is None else val & ((1 << (width(name)*8))-1)

    def load(address, size):
        if address is None:
            return None
        if stack_base <= address < stack_base + 0x10000:
            data = [memory.get(address+j) for j in range(size)]
            return None if None in data else int.from_bytes(bytes(data),"little")
        try:
            return int.from_bytes(read(address,size),"little")
        except ValueError:
            return None

    def save(address, val, size):
        if address is not None and stack_base <= address < stack_base + 0x10000:
            data = None if val is None else val.to_bytes(size,"little")
            for j in range(size):
                memory[address+j] = None if data is None else data[j]

    for ins in disasm(0x436af4, 0x4462d4):
        op = ins.mnemonic
        parts = ins.operands
        names = [ins.reg_name(p.reg) if p.type == ARM64_OP_REG else None for p in parts]
        if op == "bl":
            if ins.address in constructor_pcs:
                assert value("w1") == constructor_pcs[ins.address]
                heroes.append({"type":value("w1"), "required_hero_building_level":value("w5"),
                               "constructor_pc":hex(ins.address)})
            if ins.op_str == "#0x3e8ef0":
                rawrow = load(stack_base+0x4cd0,40)
                assert rawrow is not None, ("unknown row",hex(ins.address))
                rows.append({"values":list(struct.unpack("<10i",rawrow.to_bytes(40,"little"))),
                             "push_pc":hex(ins.address)})
            for index in range(19):
                regs.pop(f"x{index}",None)
            for index in (*range(8),*range(16,32)):
                regs.pop(f"v{index}",None)
            continue
        handled = False
        if op in ("adrp","adr") and len(parts)==2:
            setreg(names[0],parts[1].imm); handled=True
        elif op in ("mov","movz","movn","fmov") and len(parts)==2:
            val = value(names[1]) if names[1] else parts[1].imm if parts[1].type==ARM64_OP_IMM else None
            # Float immediates have a separate Capstone operand type.
            if op=="fmov" and not names[1] and parts[1].type != ARM64_OP_IMM:
                val=int.from_bytes(struct.pack("<f",parts[1].fp),"little")
            setreg(names[0],val); handled=True
        elif op=="movi":
            val=0 if ins.op_str.endswith("#0000000000000000") else None
            setreg(names[0],val);handled=True
        elif op=="movk":
            old=value(names[0]); shift=parts[1].shift.value
            val=None if old is None else (old & ~(65535<<shift)) | (parts[1].imm<<shift)
            setreg(names[0],val);handled=True
        elif op in ("add","sub") and len(parts)==3:
            left=value(names[1])
            right=value(names[2]) if names[2] else parts[2].imm << parts[2].shift.value
            setreg(names[0],None if left is None or right is None else
                   left+right if op=="add" else left-right);handled=True
        elif op in ("ldr","ldur","ldp","str","stur","stp"):
            pair=op in ("ldp","stp")
            mem=parts[2 if pair else 1]
            if mem.type==ARM64_OP_MEM:
                base=value(ins.reg_name(mem.mem.base))
                index=value(ins.reg_name(mem.mem.index)) if mem.mem.index else 0
                address=None if base is None or index is None else base+index+mem.mem.disp
                count=2 if pair else 1
                for n in range(count):
                    size=width(names[n])
                    current=None if address is None else address+n*size
                    if op.startswith("ld"):
                        setreg(names[n],load(current,size))
                    else:
                        save(current,value(names[n]),size)
                # Account for post/pre indexed writes; no table source depends
                # on the heap target but stale register addresses are unsafe.
                if ins.writeback:
                    setreg(ins.reg_name(mem.mem.base),None)
                handled=True
        if not handled:
            for register in ins.regs_access()[1]:
                name=ins.reg_name(register)
                if name and name[0] in "xwvqds" and name != "nzcv":
                    regs.pop(key(name),None)

    assert len(heroes)==3 and [h["required_hero_building_level"] for h in heroes]==[1,1,2]
    assert len(rows)==88, len(rows)
    for i,hero in enumerate(heroes):
        hero["prefix"] = ("tom","angela","hank")[i]
        hero["levels"] = [row for row in rows if (0x443954,0x444934,0x44585c)[i] < int(row["push_pc"],16) < (0x444934,0x44585c,0x4462d4)[i]]
        assert len(hero["levels"]) == (32,32,24)[i], len(hero["levels"])
    fields = ("Health","UpgradeCost","UpgradeTime","ResurrectTime","DamagePerShot",
              "DamagePerShotAlternative","XP","AbilityId","AbilityLevel","UnlockedAtHBLevel")
    for hero in heroes:
        for index,row in enumerate(hero["levels"]):
            row["index"] = index
            row.update(zip(fields,row["values"]))
        assert all(row["ResurrectTime"] == 0 for row in hero["levels"])
    # Verify the constructor/consumer offsets used to interpret the records.
    expect(0x432f8c,"str","w26, [x20, #0x20]")
    expect(0x532974,"ldr","w9, [x9, #0x20]")
    expect(0x532ca0,"ldr","w0, [x8, #0x2c]")  # row[current+1].UpgradeCost
    expect(0x532d58,"ldr","w0, [x8, #0x30]")  # row[current+1].UpgradeTime
    expect(0x532ff4,"ldr","w0, [x8, #0xc]")   # row[current].ResurrectTime
    return {"source":{"apk_sha256":APK_SHA,"arm64_sha256":LIB_SHA},
            "scope":"Original built-in defaults; remote GOD may override. Zero-based HeroData level.",
            "hero_info_stride":96,"hero_level_stride":40,"heroes":heroes}



def verify_native(result):
    """Execute original pure ARM64 accessors against synthetic in-memory structs.

    Data rows are extracted defaults; struct addresses/levels are test fixtures.
    Only the GetLevel PLT is redirected to its original body; no formula is mocked.
    """
    sys.path.insert(0,str(ROOT / ".tools/review-python"))
    from unicorn import Uc, UC_ARCH_ARM64, UC_MODE_ARM, UC_HOOK_CODE
    from unicorn import arm64_const as reg
    with zipfile.ZipFile(ROOT / "talking-tom-camp-1-8-16 (1).apk") as archive:
        raw=archive.read("lib/arm64-v8a/libnative-lib.so")
    elf=ELFFile(BytesIO(raw))
    machine=Uc(UC_ARCH_ARM64,UC_MODE_ARM)
    segments=[s for s in elf.iter_segments() if s["p_type"]=="PT_LOAD"]
    end=max(s["p_vaddr"]+s["p_memsz"] for s in segments)
    machine.mem_map(0,(end+4095)&-4096)
    for segment in segments:
        machine.mem_write(segment["p_vaddr"],segment.data())
    machine.mem_map(0x20000000,0x100000)
    machine.mem_map(0x30000000,0x10000)
    machine.mem_map(0x40000000,4096)
    god,profile,data,building,infos,pointers=(
        0x20000000,0x20010000,0x20020000,0x20030000,0x20040000,0x20060000)
    def write(address,fmt,*values):
        machine.mem_write(address,struct.pack(fmt,*values))
    write(god+0x1a80,"<Q",infos)
    write(profile+0x58,"<Q",building)
    write(data,"<QQ",god,profile)
    write(data+0x18,"<QQ",pointers,pointers+24)
    objects=[]
    for i,hero in enumerate(result["heroes"]):
        info=infos+i*96
        rows=0x20050000+i*4096
        obj=0x20070000+i*256
        objects.append(obj)
        write(pointers+i*8,"<Q",obj)
        write(obj+0x10,"<i",i)
        write(info,"<i",i)
        write(info+0x20,"<i",hero["required_hero_building_level"])
        write(info+0x48,"<QQQ",rows,rows+len(hero["levels"])*40,rows+len(hero["levels"])*40)
        for j,row in enumerate(hero["levels"]):
            write(rows+j*40,"<10i",*row["values"])
    def level_plt(uc,address,size,user):
        uc.reg_write(reg.UC_ARM64_REG_PC,0x531e1c)
    machine.hook_add(UC_HOOK_CODE,level_plt,begin=0x3c9080,end=0x3c9080)
    def run(address,x1):
        machine.reg_write(reg.UC_ARM64_REG_SP,0x3000f000)
        machine.reg_write(reg.UC_ARM64_REG_X0,data)
        machine.reg_write(reg.UC_ARM64_REG_X1,x1)
        machine.reg_write(reg.UC_ARM64_REG_LR,0x40000000)
        machine.emu_start(address,0x40000000,count=1000)
        assert machine.reg_read(reg.UC_ARM64_REG_PC)==0x40000000
        return struct.unpack("<i",struct.pack("<I",machine.reg_read(reg.UC_ARM64_REG_W0)))[0]
    count=0
    for i,hero in enumerate(result["heroes"]):
        for hb in (0,1,3,9):
            write(building+0x14,"<i",hb)
            assert run(0x532950,i)==int(hero["required_hero_building_level"]<=hb+1)
            count+=1
            for level in (0,1,6,7,15):
                write(objects[i]+0x18,"<i",level)
                row=hero["levels"][level+1]
                allowed=level < hb+8-hero["required_hero_building_level"]
                assert run(0x532c0c,infos+i*96)==(row["UpgradeCost"] if allowed else -1)
                assert run(0x532cc4,infos+i*96)==(row["UpgradeTime"] if allowed else -1)
                assert run(0x532f94,infos+i*96)==hero["levels"][level]["ResurrectTime"]
                count+=3
    return {"accessor_executions_passed":count,"synthetic_structs":True,
            "functions":["0x532950","0x532c0c","0x532cc4","0x532f94"]}


if __name__ == "__main__":
    import argparse
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--verify-native",action="store_true")
    args=parser.parse_args()
    result=extract()
    if args.verify_native:
        result["verification"]=verify_native(result)
    print(json.dumps(result,ensure_ascii=False,indent=2))

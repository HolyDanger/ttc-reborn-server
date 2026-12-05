"""Extract built-in PrankInfo/PrankLevelInfo literals from the untouched 1.8.16 APK.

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
    pranks, rows = [], []
    constructor_pcs = {0x442434:0, 0x4429e0:1, 0x442d58:2, 0x4432c4:3}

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

    for ins in disasm(0x436af4, 0x443644):
        op = ins.mnemonic
        parts = ins.operands
        names = [ins.reg_name(p.reg) if p.type == ARM64_OP_REG else None for p in parts]
        if op == "bl":
            if ins.address in constructor_pcs:
                assert value("w1") == constructor_pcs[ins.address]
                pranks.append({"type":value("w1"), "DamageType":value("w5"),
                    "UnlockerLevelRequired":value("w6"),"BuildTimeInSeconds":value("w7"),
                    "AtlasIndex":load(stack_base,4),"Status":load(stack_base+8,4),
                    "LevelsCount":load(stack_base+16,4),"constructor_pc":hex(ins.address)})
            if ins.op_str == "#0x3ba930":
                rawrow = load(stack_base+0x4d30,32)
                assert rawrow is not None, ("unknown row",hex(ins.address))
                rows.append({"values":list(struct.unpack("<iiifiiii",rawrow.to_bytes(32,"little"))),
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

    assert len(pranks)==4
    bounds=(0x442434,0x4429e0,0x442d58,0x4432c4,0x443644)
    fields=("BuildCostInFood","UpgradeCostInFood","UpgradeTime","Duration",
            "Damage","UnlocksAtLaboratoryLevel","AtlasIndex","XP")
    for i,prank in enumerate(pranks):
        prank["prefix"]=("rocketman","joinforces","stickygoo","invisibilitycloak")[i]
        prank["levels"]=[row for row in rows if bounds[i]<int(row["push_pc"],16)<bounds[i+1]]
        assert len(prank["levels"])==prank["LevelsCount"], (i,len(prank["levels"]),prank)
        for j,row in enumerate(prank["levels"]):
            row.update(zip(fields,row["values"]))
            row["index"]=j
    expect(0x507a88,"ldr","w0, [x8, #0x24]")
    expect(0x50bbb0,"ldr","w0, [x8, #0x28]")
    return {"source":{"apk_sha256":APK_SHA,"arm64_sha256":LIB_SHA},
            "scope":"Original client built-in defaults, remote GOD may override.",
            "info_stride":88,"level_stride":32,"pranks":pranks}


def verify_native(result):
    """Run original pure price/time accessors on synthetic profile structures."""
    sys.path.insert(0,str(ROOT/".tools/review-python"))
    from unicorn import Uc,UC_ARCH_ARM64,UC_MODE_ARM
    from unicorn import arm64_const as reg
    with zipfile.ZipFile(ROOT/"talking-tom-camp-1-8-16 (1).apk") as archive:
        raw=archive.read("lib/arm64-v8a/libnative-lib.so")
    elf=ELFFile(BytesIO(raw))
    uc=Uc(UC_ARCH_ARM64,UC_MODE_ARM)
    segments=[s for s in elf.iter_segments() if s["p_type"]=="PT_LOAD"]
    end=max(s["p_vaddr"]+s["p_memsz"] for s in segments)
    uc.mem_map(0,(end+4095)&-4096)
    for segment in segments: uc.mem_write(segment["p_vaddr"],segment.data())
    uc.mem_map(0x20000000,0x10000)
    uc.mem_map(0x30000000,4096)
    profile,info,levels,current=0x20000000,0x20001000,0x20002000,0x20003000
    def write(address,fmt,*values):
        uc.mem_write(address,struct.pack(fmt,*values))
    write(profile+0x2a0,"<Q",current)
    count=0
    for i,prank in enumerate(result["pranks"]):
        write(info,"<i",i)
        write(info+0x3c,"<i",prank["LevelsCount"])
        write(info+0x40,"<Q",levels)
        for j,row in enumerate(prank["levels"]):
            write(levels+j*32,"<iiifiiii",*row["values"])
        for level in range(prank["LevelsCount"]+1):
            write(current+i*4,"<i",level)
            for address,field in ((0x507a64,"UpgradeCostInFood"),(0x50bb8c,"UpgradeTime")):
                uc.reg_write(reg.UC_ARM64_REG_X0,profile)
                uc.reg_write(reg.UC_ARM64_REG_X1,info)
                uc.reg_write(reg.UC_ARM64_REG_LR,0x30000000)
                uc.emu_start(address,0x30000000,count=100)
                assert uc.reg_read(reg.UC_ARM64_REG_PC)==0x30000000
                got=struct.unpack("<i",struct.pack("<I",uc.reg_read(reg.UC_ARM64_REG_W0)))[0]
                expected=prank["levels"][level+1][field] if level<prank["LevelsCount"]-1 else -1
                assert got==expected,(i,level,field,got,expected)
                count+=1
    return {"original_accessor_executions_passed":count,"synthetic_structs":True}


if __name__=="__main__":
    import argparse
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--verify-native",action="store_true")
    args=parser.parse_args()
    result=extract()
    if args.verify_native:result["verification"]=verify_native(result)
    print(json.dumps(result,ensure_ascii=False,indent=2))

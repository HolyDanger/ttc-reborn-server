"""Recover built-in quests and their ordering from InitFromCode literal arguments.

This is a deliberately narrow static trace, not execution of third-party code.
It captures literal QuestItem arguments, ordered IDs, and BuildingInfo prefixes.
It fails if any required argument is unresolved. No APK installation is required.
"""
from io import BytesIO
from pathlib import Path
import hashlib
import json
import re
import struct
import sys
import subprocess
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / '.tools/python'))
from elftools.elf.elffile import ELFFile


def main():
    apk = ROOT / 'talking-tom-camp-1-8-16 (1).apk'
    digest = hashlib.sha256(apk.read_bytes()).hexdigest()
    if digest != '768c7c2eb59f57e6e190c4778713dcdb1e728b92b47aa118a3e248309b2c72c3':
        raise SystemExit('Unexpected APK: static trace offsets require verification')
    subprocess.run([sys.executable, str(ROOT / 'tools/native_probe.py'), 'GameObjectData12InitFromCode', '--out', 'analysis/native/unit-default-data.txt'], check=True)
    with zipfile.ZipFile(apk) as archive:
        data = archive.read('lib/arm64-v8a/libnative-lib.so')
    elf = ELFFile(BytesIO(data))
    sections = list(elf.iter_sections())
    regs = {'sp': 0x20000000, 'x19': 0x30000000, 'x23': 0x20004cd0, 'x25': 0x20004dd8}
    memory = {}
    quests = []
    buildings = []
    order = []
    string_objects = {}
    strings = []
    provenance = []

    def key(reg):
        if reg.startswith('w') and reg != 'wzr': return 'x' + reg[1:]
        if reg[0] in 'qsdv' and reg[1:].split('.')[0].isdigit():
            return 'v' + reg[1:].split('.')[0]
        return reg

    def width(reg):
        return {'w': 4, 's': 4, 'q': 16, 'v': 16}.get(reg[0], 8)

    def read(reg):
        if reg in ('wzr', 'xzr'): return 0
        return regs.get(key(reg))

    def put(reg, value):
        regs[key(reg)] = None if value is None else value & ((1 << (8 * width(reg))) - 1)

    def memread(address, size):
        if address is None: return None
        if address >= 0x20000000:
            values = [memory.get(address + n) for n in range(size)]
            return None if None in values else int.from_bytes(bytes(values), 'little')
        for section in sections:
            if section['sh_type'] != 'SHT_NOBITS' and section['sh_addr'] <= address and address + size <= section['sh_addr'] + section['sh_size']:
                offset = section['sh_offset'] + address - section['sh_addr']
                return int.from_bytes(data[offset:offset + size], 'little')
        return None

    def memwrite(address, value, size):
        if address is None or not 0x20000000 <= address < 0x20010000: return
        for n in range(size): memory[address + n] = None if value is None else (value >> (8*n)) & 255

    def addr(operand):
        match = re.search(r'\[(\w+)(?:, #(-?0x[0-9a-f]+|-?\d+))?\]', operand)
        if not match: return None
        base = read(match[1])
        return None if base is None else base + int(match[2] or '0', 0)

    def cstring(address):
        if address is None: return None
        values = []
        for n in range(100):
            byte = memread(address + n, 1)
            if byte == 0: return bytes(values).decode('ascii')
            if byte is None or byte > 127: return None
            values.append(byte)
        return None

    for line in (ROOT / 'analysis/native/unit-default-data.txt').read_text().splitlines():
        match = re.match(r'([0-9a-f]{8}): (\w+)\s+(.*?)(?: ; (.*))?$', line)
        if not match: continue
        pc = int(match[1], 16)
        if pc < 0x436b00: continue
        if pc >= 0x4747b4: break
        op, operands, note = match[2], match[3], match[4] or ''
        parts = operands.split(', ')
        if op in ('adrp', 'adr'): put(parts[0], int(parts[1].lstrip('#'), 0))
        elif op in ('mov', 'fmov'):
            if parts[1].startswith('#'):
                value = int.from_bytes(struct.pack('<f', float(parts[1][1:])), 'little') if '.' in parts[1] else int(parts[1][1:], 0)
            else: value = read(parts[1])
            put(parts[0], value)
        elif op == 'movk':
            shift = int(parts[2].split('#')[1]) if len(parts) > 2 else 0
            old = read(parts[0])
            put(parts[0], None if old is None else (old & ~(65535 << shift)) | (int(parts[1][1:], 0) << shift))
        elif op in ('add', 'sub') and parts[2].startswith('#'):
            base = read(parts[1]); value = int(parts[2][1:], 0)
            if len(parts) > 3: value <<= int(parts[3].split('#')[1])
            put(parts[0], None if base is None else base + (value if op == 'add' else -value))
        elif op == 'orr' and parts[2].startswith('#'):
            base = read(parts[1])
            put(parts[0], None if base is None else base | int(parts[2][1:], 0))
        elif op in ('ldr', 'ldur', 'ldrsw'):
            put(parts[0], memread(addr(operands), 4 if op == 'ldrsw' else width(parts[0])))
        elif op in ('str', 'stur', 'strb'):
            memwrite(addr(operands), read(parts[0]), 1 if op == 'strb' else width(parts[0]))
        elif op == 'stp':
            address = addr(operands)
            for n, reg in enumerate(parts[:2]): memwrite(None if address is None else address + n * width(reg), read(reg), width(reg))
        elif op == 'bl':
            if operands == '#0xc86c60':
                string_objects[read('x0')] = cstring(read('x1'))
            elif operands in ('#0xc8a5d0','#0xc87c7c'):
                string_objects[read('x0')] = string_objects.get(read('x1'))
            if 'BuildingInfoC2E12BuildingType' in note:
                b = dict(type=read('w1'), name=string_objects.get(read('x2')), prefix=string_objects.get(read('x3')))
                assert b['name'] is not None and b['prefix'] is not None, hex(pc)
                buildings.append(b)
            if 'QuestItemC2Eiiii' in note:
                def signed(v):
                    assert v is not None, hex(pc)
                    return v-(1<<32) if v&(1<<31) else v
                q=dict(zip(('id','parent1','parent2','gems'),(signed(read('w'+str(n))) for n in range(1,5))))
                for name,reg in [('icon','x5'),('title','x6'),('description','x7')]:
                    q[name]=string_objects.get(read(reg))
                    assert q[name] is not None,(hex(pc),name)
                stack=read('sp')
                for name,offset,size in [('type',0,4),('treehouse_level',16,4),('goal',24,4),('condition',32,4),('hidden',40,1),('deprecated',48,1),('child',56,4)]:
                    q[name]=signed(memread(stack+offset,size))
                q['prefix']=string_objects.get(memread(stack+8,8))
                assert q['prefix'] is not None,(hex(pc),'prefix')
                quests.append(q)
                provenance.append(dict(id=q['id'],constructor=hex(pc)))
            if pc>=0x4735c8 and 'vectorIiSaIiEE9push_back' in note:
                value=memread(read('x1'),4)
                assert value is not None,hex(pc)
                order.append(value)
            for n in range(19): regs['x' + str(n)] = None
            for n in (*range(8), *range(16, 32)): regs['v' + str(n)] = None
    assert len(quests)==350 and len({q['id'] for q in quests})==350,len(quests)
    assert all(i in {q['id'] for q in quests} for i in order)
    assert len(order)==len(set(order)), 'duplicate quest order entries'
    existing = json.loads((ROOT/'server/data/apk-building-rules.json').read_text())['buildings']
    assert [(b['type'], b['name']) for b in buildings] == [(b['type'], b['name']) for b in existing]
    (ROOT/'server/data/apk-building-prefixes.json').write_text(json.dumps(buildings,indent=2)+'\n')
    result=dict(source='apk-init-from-code-static-trace',note='Built-in fallback quest data; this table alone does not implement every quest event.',quests=quests,order=order)
    (ROOT/'server/data/apk-quest-rules.json').write_text(json.dumps(result,indent=2)+'\n')
    (ROOT/'analysis/quest-rules-provenance.json').write_text(json.dumps(dict(apk_sha256=digest,method=__doc__,constructors=provenance,order_pushes=len(order)),indent=2)+'\n')
    print('Recovered',len(quests),'quests;',len(order),'ordered entries.')
    print('Verified',len(buildings),'building names and recovered their quest prefixes.')


if __name__=='__main__': main()


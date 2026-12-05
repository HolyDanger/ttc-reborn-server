"""Recover built-in troop tables by tracing literal writes in InitFromCode.

This is a deliberately narrow static trace, not execution of third-party code.
It captures the temporary UnitLevelInfo at each vector append and fails if any
byte or constructor argument is unresolved. No APK installation is required.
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
    regs = {'sp': 0x20000000, 'x19': 0x30000000, 'x23': 0x20004cd0}
    memory = {}
    units = []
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
        if pc < 0x43e7ac: continue
        if pc > 0x442800: break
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
            if operands == '#0xc86c60': strings.append(cstring(read('x1')))
            if 'UnitInfoC2E8UnitType' in note:
                if len(units) == 10: break
                args = [read(r) for r in ('w1', 'w5', 'w6')]
                assert None not in args, (hex(pc), args)
                units.append(dict(type=args[0], name=strings[-3], prefix=strings[-2], housing=args[1], workshop_level=args[2], levels=[]))
                provenance.append(dict(constructor=hex(pc), level_appends=[]))
            if 'vectorI13UnitLevelInfo' in note and 'emplace_back' in note:
                pointer = read('x1')
                raw = memread(pointer, 36)
                assert raw is not None, (hex(pc), hex(pointer or 0))
                values = struct.unpack('<9i', raw.to_bytes(36, 'little'))
                units[-1]['levels'].append(dict(zip(('health', 'upgrade_cost', 'cost', 'seconds', 'upgrade_seconds', 'damage', 'alternative_damage', 'laboratory_level', 'xp'), values)))
                provenance[-1]['level_appends'].append(hex(pc))
            for n in range(19): regs['x' + str(n)] = None
            for n in (*range(8), *range(16, 32)): regs['v' + str(n)] = None
    assert len(units) == 10 and [u['type'] for u in units] == list(range(10)), units
    assert [len(u['levels']) for u in units] == [10,10,10,10,10,8,9,7,6,5]
    assert [u['levels'][0]['health'] for u in units] == [120,90,870,110,100,275,230,330,3600,2000]
    result = dict(source='apk-init-from-code-static-trace', note='Built-in fallback data, not the former downloaded server balance. Training cost and duration are zero in these APK defaults.', units=units)
    (ROOT / 'server/data/apk-unit-rules.json').write_text(json.dumps(result, indent=2) + '\n')
    proof = dict(apk_sha256=hashlib.sha256(apk.read_bytes()).hexdigest(), method=__doc__, functions=provenance)
    (ROOT / 'analysis/unit-rules-provenance.json').write_text(json.dumps(proof, indent=2) + '\n')
    print(json.dumps([dict(type=u['type'], name=u['name'], housing=u['housing'], workshop=u['workshop_level'], first=u['levels'][0], levels=len(u['levels'])) for u in units], indent=2))


if __name__ == '__main__': main()

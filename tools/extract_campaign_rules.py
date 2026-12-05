"""Recover built-in campaign metadata by tracing literal APK constructor arguments."""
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
    episodes = []
    missions = []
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
        if pc > 0x47c434: break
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
            def signed(value):
                assert value is not None, hex(pc)
                return value-(1<<32) if value & (1<<31) else value
            def string(reg):
                result=string_objects.get(read(reg))
                assert result is not None, (hex(pc),reg)
                return result
            if 'MissionInfoC2EiSsii' in note:
                m=dict(id=signed(read('w1')),name=string('x2'),initial_coins=signed(read('w3')),initial_energy=signed(read('w4')),type=string('x5'),camp_backdrop=string('x6'),event_intro=signed(read('w7')))
                for field,offset in [('event_fail',0),('event_win',8),('event_unlock',16)]:m[field]=signed(memread(read('sp')+offset,4))
                for field,offset in [('map_prefab',24),('resource',32)]:
                    m[field]=string_objects.get(memread(read('sp')+offset,8))
                    assert m[field] is not None,(hex(pc),field)
                missions.append(m)
                provenance.append(dict(mission=m['name'],constructor=hex(pc)))
            if 'EpisodeInfoC2EiSs12BuildingType' in note:
                e=dict(id=signed(read('w1')),key=string('x2'),building_type=signed(read('w3')),building_level=signed(read('w4')),reward_gems=signed(read('w5')),title_key=string('x6'),missions=missions)
                assert len(missions)==7,(hex(pc),len(missions))
                assert [m['id'] for m in missions]==list(range(1,8))
                episodes.append(e);missions=[]
                provenance.append(dict(episode=e['id'],constructor=hex(pc)))
            for n in range(19): regs['x' + str(n)] = None
            for n in (*range(8), *range(16, 32)): regs['v' + str(n)] = None
    assert len(episodes)==6 and not missions
    result=dict(source='apk-init-from-code-static-trace',note='Built-in fallback metadata only. Original downloaded enemy layouts are absent.',episodes=episodes)
    (ROOT/'server/data/apk-campaign-rules.json').write_text(json.dumps(result,indent=2)+'\n')
    (ROOT/'analysis/campaign-rules-provenance.json').write_text(json.dumps(dict(apk_sha256=digest,constructors=provenance,episodes=6,missions=42,layouts_recovered=0),indent=2)+'\n')
    print('Recovered 6 episodes and 42 missions from original APK.')


if __name__=='__main__': main()


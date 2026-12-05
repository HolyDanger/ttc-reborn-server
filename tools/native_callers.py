"""Find direct ARM64 call sites to exported functions in the local APK."""
from bisect import bisect_right
from io import BytesIO
from pathlib import Path
import struct
import sys
import zipfile

root = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(root / '.tools/python'))
from elftools.elf.elffile import ELFFile

with zipfile.ZipFile(root / 'talking-tom-camp-1-8-16 (1).apk') as z:
    data = z.read('lib/arm64-v8a/libnative-lib.so')
elf = ELFFile(BytesIO(data))
dyn = elf.get_section_by_name('.dynsym')
functions = sorted((s['st_value'], s['st_size'], s.name) for s in dyn.iter_symbols() if s['st_info']['type'] == 'STT_FUNC' and s['st_size'])
starts = [item[0] for item in functions]
targets = {s['st_value']:s.name for s in dyn.iter_symbols() if s['st_value'] and any(p in s.name for p in sys.argv[1:])}
plt = elf.get_section_by_name('.plt')
rel = elf.get_section_by_name('.rela.plt')
for index,r in enumerate(rel.iter_relocations()):
    name=dyn.get_symbol(r['r_info_sym']).name
    if any(p in name for p in sys.argv[1:]): targets[plt['sh_addr']+32+index*16]=name+'@plt'
text = elf.get_section_by_name('.text')
for index,(instruction,) in enumerate(struct.iter_unpack('<I', text.data())):
    if instruction & 0xfc000000 != 0x94000000: continue
    address=text['sh_addr']+index*4
    displacement=instruction & 0x3ffffff
    if displacement & 0x2000000:displacement-=0x4000000
    target=address+displacement*4
    if target in targets:
        location=bisect_right(starts,address)-1
        owner=functions[location]
        print(f'{address:#x}: {owner[2] if address<owner[0]+owner[1] else "<unlabelled>"} -> {targets[target]}')

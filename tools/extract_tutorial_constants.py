"""Verify tutorial constants against literal ARM64 instructions in the supplied APK.

This deliberately checks a few fixed call sites, not an emulator or a general
linear interpreter. A different APK or instruction sequence fails closed.
"""
from io import BytesIO
from pathlib import Path
import hashlib
import json
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / '.tools/python'))
from capstone import Cs, CS_ARCH_ARM64, CS_MODE_ARM
from elftools.elf.elffile import ELFFile

apk = ROOT / 'talking-tom-camp-1-8-16 (1).apk'
digest = hashlib.sha256(apk.read_bytes()).hexdigest()
assert digest == '768c7c2eb59f57e6e190c4778713dcdb1e728b92b47aa118a3e248309b2c72c3'
with zipfile.ZipFile(apk) as archive:
    native = archive.read('lib/arm64-v8a/libnative-lib.so')
elf = ELFFile(BytesIO(native))
sections = list(elf.iter_sections())
decoder = Cs(CS_ARCH_ARM64, CS_MODE_ARM)
proof = []


def expect(address, text):
    section = next(s for s in sections if s['sh_type'] != 'SHT_NOBITS' and s['sh_addr'] <= address < s['sh_addr'] + s['sh_size'])
    offset = section['sh_offset'] + address - section['sh_addr']
    instruction = next(decoder.disasm(native[offset:offset+4], address))
    actual = instruction.mnemonic + ' ' + instruction.op_str
    assert actual == text, (hex(address), actual, text)
    proof.append({'address':hex(address), 'instruction':actual})


# GeneralParameters is copied to GOD + 0x1730. Its shield field is +0x6c.
# ARM64 constructor's x29 = caller SP - 16, so x29+0x80 reads caller SP+0x70.
expect(0x44ab0c, 'str wzr, [sp, #0x70]')
expect(0x433944, 'ldr w8, [x29, #0x80]')
expect(0x433954, 'str w8, [x19, #0x6c]')
expect(0x44ab38, 'mov w8, #0x1730')
expect(0x4748dc, 'mov w8, #0x12c')
expect(0x4748e0, 'str w8, [x19, #0x1890]')
# QuestItem 0: reward=5, type=21, initial counter=0, goal=1.
expect(0x44d418, 'mov w1, wzr')
expect(0x44d404, 'mov w4, #5')
expect(0x44d3f4, 'mov w10, #0x15')
expect(0x44d3f0, 'mov w9, #1')
expect(0x44d428, 'str wzr, [sp, #0x10]')
expect(0x44d434, 'str w9, [sp, #0x18]')
expect(0x44d438, 'str w10, [sp]')
result = {
    'apk_sha256':digest,
    'source':'Original InitFromCode, GeneralParameters constructor and QuestItem constructor',
    'tutorial_shield_seconds':0,
    'obstacle_refresh_seconds':300,
    'tutorial_quest':{'id':0,'type':21,'initial_counter':0,'goal':1,'gems':5},
    'instructions':proof,
    'note':'Built-in fallback values; historical downloaded balance remains unknown.'
}
(ROOT / 'analysis/tutorial-rules-provenance.json').write_text(json.dumps(result, indent=2)+'\n')
print('Verified APK tutorial quest reward, shield and refresh constants.')

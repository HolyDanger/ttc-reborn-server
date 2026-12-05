"""Extract protocol interoperability constants from the provided, identified APK."""
from io import BytesIO
import hashlib
import json
from pathlib import Path
import struct
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / '.tools/python'))
from elftools.elf.elffile import ELFFile

apk = ROOT / 'talking-tom-camp-1-8-16 (1).apk'
with apk.open('rb') as stream:
    digest = hashlib.file_digest(stream, 'sha256').hexdigest()
if digest != '768c7c2eb59f57e6e190c4778713dcdb1e728b92b47aa118a3e248309b2c72c3':
    raise ValueError('This extraction map is verified only for the analyzed APK')
with zipfile.ZipFile(apk) as archive:
    data = archive.read('lib/arm64-v8a/libnative-lib.so')
elf = ELFFile(BytesIO(data))
sections = list(elf.iter_sections())


def read(address, count):
    section = next(s for s in sections if s['sh_type'] != 'SHT_NOBITS' and s['sh_addr'] <= address < s['sh_addr'] + s['sh_size'])
    offset = section['sh_offset'] + address - section['sh_addr']
    return data[offset:offset + count]


symbol = elf.get_section_by_name('.dynsym').get_symbol_by_name('_ZN17SharedCredentials20defaultEncryptionKeyE')[0]
pointer = struct.unpack('<Q', read(symbol['st_value'], 8))[0]
default_key = read(pointer, 200).split(b'\0', 1)[0].decode('ascii')
output = ROOT / 'runtime/client-constants.json'
output.parent.mkdir(exist_ok=True)
output.write_text(json.dumps({
    'source_apk_sha256': digest,
    'default_key_base64': default_key,
    'dh_prime_hex': read(0x1004b28, 128).hex(),
    'dh_generator': read(0x1004ba8, 1)[0],
    'magic_prefix': read(0xce52cc, 6).decode('ascii'),
}, indent=2) + '\n', encoding='utf-8')
print(f'Extracted verified client protocol constants to {output}')

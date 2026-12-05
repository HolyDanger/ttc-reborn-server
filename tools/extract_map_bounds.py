"""Recover camp rectangles from the supplied APK's actual selector-grid meshes.

This does not recover obstacle positions or removal prices. Those are separate
downloaded tables, with empty fallbacks in both native builds of this APK.
"""
import hashlib
from io import BytesIO
import json
from pathlib import Path
import re
import struct
import zipfile

ROOT = Path(__file__).resolve().parents[1]
APK = ROOT / 'talking-tom-camp-1-8-16 (1).apk'
EXPECTED = '768c7c2eb59f57e6e190c4778713dcdb1e728b92b47aa118a3e248309b2c72c3'


def main():
    with APK.open('rb') as f:
        if hashlib.file_digest(f, 'sha256').hexdigest() != EXPECTED:
            raise ValueError('Mesh layout is verified only for the supplied APK')
    with zipfile.ZipFile(APK) as apk:
        packages = {}
        for name in ('Prefab', 'Mesh'):
            with zipfile.ZipFile(BytesIO(apk.read(f'assets/Zip/{name}.zip'))) as outer:
                packages[name] = zipfile.ZipFile(BytesIO(outer.read(f'{name}.pkg')))
    dimensions, evidence = [], []
    for level in range(1, 11):
        prefab_name = f'selectorgrid{level}.prefabc'
        prefab = packages['Prefab'].read(prefab_name)
        names = re.findall(rb'max_grid_guizmo__[0-9_]+\.mesh', prefab)
        if len(names) != 1:
            raise ValueError(f'Expected one grid mesh in {prefab_name}')
        mesh_name = names[0].decode('ascii')
        mesh = packages['Mesh'].read(mesh_name)
        scale = struct.unpack_from('<3f', prefab, 0x80)
        box = struct.unpack_from('<8f', mesh, 0x48)
        raw = [box[0]*scale[0], box[2]*scale[2], box[4]*scale[0], box[6]*scale[2]]
        snapped = [round(v/100)*100 for v in raw]
        if any(abs(a-b) > 1 for a, b in zip(raw, snapped)) or snapped[2:] != [1900, 1900]:
            raise ValueError(f'Unexpected grid bounding box: {raw}')
        cells = [(snapped[2]-snapped[0])//100, (snapped[3]-snapped[1])//100]
        named_cells = [int(n) for n in mesh_name.removeprefix('max_grid_guizmo__').removesuffix('.mesh').split('_')]
        if cells != (named_cells if len(named_cells) == 2 else named_cells*2):
            raise ValueError(f'Geometry disagrees with mesh name: {mesh_name}')
        dimensions.append(cells)
        evidence.append(dict(level=level, prefab=prefab_name, mesh=mesh_name,
                             prefab_sha256=hashlib.sha256(prefab).hexdigest(),
                             mesh_sha256=hashlib.sha256(mesh).hexdigest(),
                             scale=scale, raw_bounds=raw, tile_bounds=snapped))
    rules = dict(source='original-apk-selector-grid-meshes', apk_sha256=EXPECTED,
                 cell_size=100, maximum=1900, dimensions=dimensions)
    (ROOT / 'server/data/apk-map-bounds.json').write_text(json.dumps(rules, indent=2)+'\n', encoding='utf-8')
    (ROOT / 'analysis/native/map-bounds-provenance.json').write_text(json.dumps(evidence, indent=2)+'\n', encoding='utf-8')
    print('Recovered grid dimensions:', dimensions)


if __name__ == '__main__':
    main()

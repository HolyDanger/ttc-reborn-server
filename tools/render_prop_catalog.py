"""Render local diagnostic previews of original APK prop meshes and ETC1 atlas.

Outputs stay in ignored .tools/prop-catalog; these are game assets, not distributable
project artwork. Orthographic preview camera and basic texture omit game lighting.
No APK changes, Android connection, game clicks or SQLite access.
Requires numpy/Pillow and isolated texture2ddecoder in .tools/review-python.
"""
from pathlib import Path
from io import BytesIO
import hashlib
import re
import struct
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / ".tools/review-python"))
import numpy as np
from PIL import Image, ImageDraw
import texture2ddecoder

APK = ROOT / "talking-tom-camp-1-8-16 (1).apk"


def main():
    assert hashlib.sha256(APK.read_bytes()).hexdigest() == "768c7c2eb59f57e6e190c4778713dcdb1e728b92b47aa118a3e248309b2c72c3"
    with zipfile.ZipFile(APK) as apk:
        packages = {}
        for name in ("Prefab", "Mesh", "Texture"):
            with zipfile.ZipFile(BytesIO(apk.read("assets/Zip/" + name + ".zip"))) as outer:
                packages[name] = zipfile.ZipFile(BytesIO(outer.read(name + ".pkg")))

    def texture(name):
        raw = packages["Texture"].read("ResolutionIndependent/" + name + ".pvr")
        magic, flags, fmt, space, kind, height, width, depth, surfaces, faces, mips, meta = struct.unpack_from("<IIQ9I", raw)
        assert magic == 0x03525650 and fmt == 6 and depth == surfaces == faces == 1
        decoded = texture2ddecoder.decode_etc1(raw[52 + meta:], width, height)
        return np.asarray(Image.frombytes("RGBA", (width, height), decoded, "raw", "BGRA")).copy()

    color, alpha = texture("masterveget_v01"), texture("masterveget_v01_alpha")
    color[:, :, 3] = alpha[:, :, 0]
    out = ROOT / ".tools/prop-catalog"
    out.mkdir(exist_ok=True)
    Image.fromarray(color).save(out / "masterveget-local.png")
    sheet = Image.new("RGB", (1600, 1200), "#eef1e9")
    draw = ImageDraw.Draw(sheet)
    models = [(2, i) for i in range(1, 11)] + [(3, i) for i in range(1, 6)] + [(4, i) for i in range(1, 6)]
    for slot, (size, variant) in enumerate(models):
        label = "prop_" + str(size) + "_" + str(variant)
        prefab = packages["Prefab"].read(label + ".prefabc")
        mesh_names = re.findall(rb"blocks_forest_bl_[0-9_]+\.mesh", prefab)
        assert len(mesh_names) == 1
        raw = packages["Mesh"].read(mesh_names[0].decode())
        stride, streams = struct.unpack_from("<II", raw, 0x40)
        count, index_count = struct.unpack_from("<II", raw, 0x6c)
        assert stride == 20 and streams == 2
        vertices = np.asarray([struct.unpack_from("<5f", raw, 0xcc + i * stride) for i in range(count)])
        indices = np.frombuffer(raw, dtype="<u2", count=index_count, offset=0xcc + count * stride).reshape(-1, 3)
        assert indices.max() < count
        bbox = struct.unpack_from("<8f", raw, 0x48)
        assert np.allclose(vertices[:, :3].min(axis=0), bbox[:3], atol=0.001)
        assert np.allclose(vertices[:, :3].max(axis=0), bbox[4:7], atol=0.001)

        x, y, z = vertices[:, 0], vertices[:, 1], vertices[:, 2]
        projected = np.column_stack(((x - z) * 0.7071, (x + z) * 0.33 - y * 0.90))
        factor = min(270 / np.ptp(projected[:, 0]), 240 / np.ptp(projected[:, 1]))
        projected = (projected - projected.min(axis=0)) * factor
        projected[:, 0] += (320 - np.ptp(projected[:, 0])) / 2
        projected[:, 1] += 30
        depth = x + z + y * 0.7333
        canvas = np.full((300, 320, 3), (238, 241, 233), dtype=np.uint8)
        zbuffer = np.full((300, 320), -np.inf)
        for tri in indices:
            p = projected[tri]
            left = max(0, int(np.floor(p[:, 0].min())))
            right = min(319, int(np.ceil(p[:, 0].max())))
            top = max(0, int(np.floor(p[:, 1].min())))
            bottom = min(279, int(np.ceil(p[:, 1].max())))
            if left > right or top > bottom:
                continue
            xx, yy = np.meshgrid(np.arange(left, right + 1) + .5, np.arange(top, bottom + 1) + .5)
            a, b, c = p
            denominator = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1])
            if abs(denominator) < 1e-8:
                continue
            w0 = ((b[1] - c[1]) * (xx - c[0]) + (c[0] - b[0]) * (yy - c[1])) / denominator
            w1 = ((c[1] - a[1]) * (xx - c[0]) + (a[0] - c[0]) * (yy - c[1])) / denominator
            w2 = 1 - w0 - w1
            weights = np.stack([w0, w1, w2], axis=-1)
            uv = weights @ vertices[tri, 3:5]
            tx = np.clip((uv[:, :, 0] * color.shape[1]).astype(int), 0, color.shape[1] - 1)
            ty = np.clip((uv[:, :, 1] * color.shape[0]).astype(int), 0, color.shape[0] - 1)
            pixels = color[ty, tx]
            dd = weights @ depth[tri]
            target_z = zbuffer[top:bottom + 1, left:right + 1]
            mask = (weights.min(axis=-1) >= -0.0001) & (dd > target_z) & (pixels[:, :, 3] > 127)
            canvas[top:bottom + 1, left:right + 1][mask] = pixels[:, :, :3][mask]
            target_z[mask] = dd[mask]
        tile = Image.fromarray(canvas)
        ImageDraw.Draw(tile).text((12, 282), label + " | " + mesh_names[0].decode(), fill="black")
        tile.save(out / (label + ".png"))
        sheet.paste(tile, ((slot % 5) * 320, (slot // 5) * 300))
    sheet.save(out / "catalog.png")
    print("Local diagnostic catalog:", out / "catalog.png")


if __name__ == "__main__":
    main()

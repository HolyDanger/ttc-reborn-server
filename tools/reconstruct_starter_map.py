"""Build an explicitly approximate map reconstruction, not extracted coordinates.

The old first-play recording establishes trees/rocks/grass around the clearing.
APK Tutorial.def fixes construction positions; native geometry fixes the 100-unit
grid and 1900 upper bound. Placement below is authored reconstruction until more
complete footage or original downloaded data becomes available.
"""
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sizes = json.loads((ROOT / 'server/data/apk-map-bounds.json').read_text())['dimensions']
# ty = size category (0 -> 2 cells, 1 -> 3, 2 -> 4).
# pT chooses an existing APK prefab: small grass 1..6 / flowers 7..10,
# medium trees 1..3 / flowers 4..5, large thicket 1..3 / rocks 4..5.
points = [
    (1, 1, 450, 450), (1, 2, 1450, 350), (1, 3, 1750, 750),
    (2, 4, 200, 950), (0, 1, 850, 450), (0, 3, 1150, 650),
    (0, 5, 1550, 850), (0, 7, 550, 850),
]
for col, x in enumerate([-1550, -1150, -750, -350]):
    for row, y in enumerate([350, 750, 1150, 1550]):
        ty = 2 if (col + row) % 4 == 0 else 1
        variant = 4 if ty == 2 else 1 + (col + row) % 3
        points.append((ty, variant, x, y))
for row, y in enumerate([-1750, -1350, -950, -550, -150]):
    for col, x in enumerate([-1350, -950, -550, -150, 250, 650, 1050, 1450, 1750]):
        if x < 0 and row % 2:
            continue
        ty = 2 if (col + row) % 5 == 0 else 1
        variant = 1 + (col + row) % 3
        points.append((ty, variant, x, y))
props = []
for i, (ty, variant, x, y) in enumerate(points):
    # Even footprints use cell intersections; odd footprints use half cells.
    # Match the APK's grid, otherwise server AABBs disagree with TileMap cells.
    if ty in (0, 2):
        x, y = x // 100 * 100, y // 100 * 100
    half = (ty + 2) * 50
    gate = next((level for level, (width, depth) in enumerate(sizes)
                 if x - half >= 1900 - width * 100 and y - half >= 1900 - depth * 100), 9)
    props.append(dict(id=1001+i, ty=ty, pT=variant, x=x, y=y, tL=gate))
data = dict(
    version=3, source="authored-reconstruction-from-apk-geometry-and-old-gameplay",
    original_coordinates=False,
    note="Obstacle positions are approximate. Camp rectangles are recovered separately from original selector-grid meshes in apk-map-bounds.json. Removal costs/times remain the APK's zero fallbacks.",
    video="https://rutube.ru/video/a4a13c1e0204faaed816239cfcb5faf7/",
    observed_frames=["00:15", "02:57"],
    props=props,
)
target = ROOT / "server/data/reconstructed-map.json"
target.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
print(f"Wrote {len(props)} explicitly reconstructed obstacles to {target}")

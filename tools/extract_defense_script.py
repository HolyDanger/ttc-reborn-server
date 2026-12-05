"""Extract original SPDefense.scr wave data for local interoperability research.

Does not modify APK, game saves, or server data. Output defaults to ignored .tools.
Script order and duplicate events are preserved; no historical values are invented.
"""
from pathlib import Path
from collections import Counter
import argparse
import hashlib
import json
import re
import zipfile

ROOT = Path(__file__).resolve().parents[1]
APK_SHA = "768c7c2eb59f57e6e190c4778713dcdb1e728b92b47aa118a3e248309b2c72c3"
SCRIPT_SHA = "019ea4a1256f4c90bc8b07fd19ef059f7974fc11a30d967313705597e93c0c6b"
SCRIPT_PATH = "assets/Data/Scripts/SPDefense.scr"


def parse_script(raw):
    # Normalize the original CR-CR-LF convention before recording logical lines.
    text = raw.decode("utf-8").replace("\r\r\n", "\n").replace("\r\n", "\n")
    text = re.sub(r"/\*.*?\*/", lambda m: "\n" * m.group().count("\n"), text, flags=re.S)
    missions = []
    current = None
    for line_no, line in enumerate(text.splitlines(), 1):
        line = re.sub(r"//.*", "", line).strip()
        if not line:
            continue
        match = re.fullmatch(r"MISSION\s+(\d+)\s*-\s*(\d+)", line)
        if match:
            assert current is None, ("nested mission", line_no)
            current = {"episode": int(match[1]), "mission": int(match[2]), "events": []}
            continue
        if line == "END":
            assert current is not None, ("unexpected END", line_no)
            missions.append(current)
            current = None
            continue
        assert current is not None, ("outside mission", line_no, line)
        match = re.fullmatch(r"(SpawnDelay|HeroAbilityDelay)\s*:\s*(\d+)", line)
        if match:
            key = "spawn_delay_ms" if match[1] == "SpawnDelay" else "hero_ability_delay_ms"
            assert key not in current, ("duplicate scalar", line_no)
            current[key] = int(match[2])
            continue
        match = re.fullmatch(
            r"(unit|hero)\s+type\s*:\s*(\d+)\s+level\s*:\s*(\d+)"
            r"\s+pos\s*:\s*(-?\d+)\s+(-?\d+)\s+time\s*:\s*(\d+)", line)
        if match:
            event = dict(kind=match[1], type=int(match[2]), level=int(match[3]),
                         x=int(match[4]), z=int(match[5]), time_ms=int(match[6]))
        else:
            match = re.fullmatch(
                r'prank\s+type\s*:\s*(\d+)\s+level\s*:\s*(\d+)'
                r'\s+target\s*:\s*"([^"]+)"\s+time\s*:\s*(\d+)', line)
            assert match, ("unparsed original record", line_no, line)
            event = dict(kind="prank", type=int(match[1]), level=int(match[2]),
                         target=match[3], time_ms=int(match[4]))
        event["source_line"] = line_no
        current["events"].append(event)
    assert current is None, "unterminated mission"
    return missions


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", default=".tools/defend-research/defense-script.json")
    args = parser.parse_args()
    apk = ROOT / "talking-tom-camp-1-8-16 (1).apk"
    assert hashlib.sha256(apk.read_bytes()).hexdigest() == APK_SHA
    with zipfile.ZipFile(apk) as archive:
        raw = archive.read(SCRIPT_PATH)
    assert hashlib.sha256(raw).hexdigest() == SCRIPT_SHA
    missions = parse_script(raw)
    metadata = json.loads((ROOT / "server/data/apk-campaign-rules.json").read_text())
    expected = {(e["id"], m["id"]) for e in metadata["episodes"]
                for m in e["missions"] if m["type"] == "defend"}
    keys = [(m["episode"], m["mission"]) for m in missions]
    assert len(keys) == len(set(keys)) == 8 and set(keys) == expected
    first = missions[0]["events"][0]
    assert {k: first[k] for k in ("kind", "type", "level", "x", "z", "time_ms")} == {
        "kind": "unit", "type": 2, "level": 0, "x": 851, "z": 2126, "time_ms": 2160}
    last = missions[-1]["events"]
    # Original e6m6 repeats this event twice: do not deduplicate it.
    assert sum(e.get("kind") == "unit" and e.get("type") == 0 and
               e.get("x") == 340 and e.get("z") == 2277 and e.get("time_ms") == 12832
               for e in last) == 2
    output = {"source": "original-apk-script", "apk_sha256": APK_SHA,
              "script_path": SCRIPT_PATH, "script_sha256": SCRIPT_SHA,
              "note": "Preserves script order/duplicates; pos maps to Vec3(x,0,z). "
                      "SpawnDelay subtracts from the client timer; due when elapsed>time.",
              "missions": missions}
    target = ROOT / args.out
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(json.dumps(output, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    for mission in missions:
        counts = dict(Counter(e["kind"] for e in mission["events"]))
        print(f"e{mission['episode']}m{mission['mission']}: {counts}, "
              f"SpawnDelay={mission['spawn_delay_ms']}, "
              f"HeroAbilityDelay={mission.get('hero_ability_delay_ms', 'not specified')}")
    print(f"Validated 8 defense missions; wrote {target}")


if __name__ == "__main__":
    main()

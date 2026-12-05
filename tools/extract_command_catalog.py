"""Recover named profile commands from the original APK's own registry."""
import ast
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
apk = ROOT / 'talking-tom-camp-1-8-16 (1).apk'
digest = hashlib.sha256(apk.read_bytes()).hexdigest()
if digest != '768c7c2eb59f57e6e190c4778713dcdb1e728b92b47aa118a3e248309b2c72c3':
    raise SystemExit('Unexpected APK; offsets and registry must be checked again')
subprocess.run([sys.executable, str(ROOT / 'tools/native_probe.py'), 'GameProfileCommands4Init', '--out', 'analysis/native/command-definitions.txt'], check=True)
lines = (ROOT / 'analysis/native/command-definitions.txt').read_text().splitlines()
supported = {1000,1001,1003,1004,1100,1200,1201,1202,1203,1204,1300,1400,1401,1700,1701,1702,1703,1800,1801,1802,2001,2002,2003,2004,2050,2101,2300,2330,2500,3200,3201}
catalog = []
for index, line in enumerate(lines):
    match = re.search(r'mov\s+w21, #(0x[0-9a-f]+|[0-9]+)$', line)
    if not match:
        continue
    for following in lines[index+1:index+9]:
        label = re.search(r'add\s+x1, x1, .* ; 0x[0-9a-f]+ (.+)$', following)
        if label:
            cid = int(match[1], 0)
            name = ast.literal_eval(label[1])
            row = {'id':cid, 'apk_method':name, 'implemented':cid in supported, 'debug_command':name.startswith('Cheat')}
            if cid == 1400:
                row['scope'] = 'Collect a completed ordered APK quest once; only restored gameplay events can complete quests.'
            if cid == 2050:
                row['scope'] = 'Native type-18 quest event with unit prefix; army removal is a separate command.'
            if cid == 2101:
                row['scope'] = 'Claim APK episode gem reward once, after all seven missions have three stars.'
            if cid == 2500:
                row['scope'] = 'Spawn up to two daily boxes using APK random generator and fallback table; box opening is not implemented.'
            if cid == 2300:
                row['scope'] = 'Replace flags, retain completed-tutorial HUD bit 2, and emit native type-28 quest event on rising bit 8.'
            if cid in (1200,1201,1202,1203):
                row['scope'] = 'Prop removal on explicit reconstructed maps. APK fallback removal cost/time are zero; gem sequence and quest event follow APK.'
            if cid == 1204:
                row['scope'] = 'Native small-prop regrowth: free 2x2 area, valid prefab, 110 cap, 28800-second due timestamp.'
            catalog.append(row)
            break
assert len(catalog) == 88
assert len({row['id'] for row in catalog}) == 88
assert supported <= {row['id'] for row in catalog}
target = ROOT / 'analysis/profile-command-catalog.json'
target.write_text(json.dumps({'apk_sha256':digest,'source':'GameProfileCommands::Init ARM64','note':'Client registry includes debug commands. Named command count is not a percentage of restored gameplay.','commands':catalog},indent=2)+'\n')
print(f'{len(catalog)} named commands; {sum(row["debug_command"] for row in catalog)} debug entries; {len(supported)} supported by this prototype')

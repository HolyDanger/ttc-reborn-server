"""Extract original predefined camp-name words from the supplied APK."""
import ast
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
APK = ROOT / 'talking-tom-camp-1-8-16 (1).apk'
assert hashlib.sha256(APK.read_bytes()).hexdigest() == '768c7c2eb59f57e6e190c4778713dcdb1e728b92b47aa118a3e248309b2c72c3'
subprocess.run([sys.executable, str(ROOT / 'tools/native_probe.py'), 'GeneratePredefinedUsernameEl', '--out', 'analysis/native/predefined-name.txt'], check=True)
words = []
for line in (ROOT / 'analysis/native/predefined-name.txt').read_text().splitlines():
    match = re.match(r'([0-9a-f]{8}): add\s+x1, x1, .* ; 0x[0-9a-f]+ (.+)', line)
    if match and 0x514760 <= int(match[1], 16) <= 0x514f5c:
        words.append(ast.literal_eval(match[2]))
assert len(words) == 77, len(words)
target = ROOT / 'server/data/apk-name-words.json'
target.parent.mkdir(parents=True, exist_ok=True)
target.write_text(json.dumps(words, indent=2) + '\n')
print(f'Extracted {len(words)} words from original APK into {target}')

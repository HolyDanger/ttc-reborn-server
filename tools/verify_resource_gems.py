"""Check original ARM64 resource prices and signed HTTP upgrade shortfalls.

Synthetic accounts/unlocks/army are mechanics fixtures, not historical balance.
Does not access the live ttc.sqlite3, game UI, or restart the user's server.
Requires a separately built binary: cargo build --manifest-path server/Cargo.toml
--target-dir .tools/target-smoke
"""
from copy import deepcopy
from contextlib import contextmanager
import argparse
import hashlib
import hmac
import json
import os
from pathlib import Path
import shutil
import socket
import sqlite3
import subprocess
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request

ROOT = Path(__file__).resolve().parents[1]



def native_prices():
    """Execute the two pure APK pricing functions, no mocked price formula."""
    from io import BytesIO
    import struct
    import sys
    import zipfile
    sys.path[:0] = [str(ROOT / ".tools/python"), str(ROOT / ".tools/review-python")]
    from elftools.elf.elffile import ELFFile
    from unicorn import Uc, UC_ARCH_ARM64, UC_MODE_ARM
    from unicorn import arm64_const as reg
    apk = ROOT / "talking-tom-camp-1-8-16 (1).apk"
    assert hashlib.sha256(apk.read_bytes()).hexdigest() == "768c7c2eb59f57e6e190c4778713dcdb1e728b92b47aa118a3e248309b2c72c3"
    with zipfile.ZipFile(apk) as archive:
        raw = archive.read("lib/arm64-v8a/libnative-lib.so")
    elf = ELFFile(BytesIO(raw))
    segments = [s for s in elf.iter_segments() if s["p_type"] == "PT_LOAD"]
    machine = Uc(UC_ARCH_ARM64, UC_MODE_ARM)
    end = max(s["p_vaddr"] + s["p_memsz"] for s in segments)
    machine.mem_map(0, (end + 4095) & -4096)
    for segment in segments:
        machine.mem_write(segment["p_vaddr"], segment.data())
    machine.mem_map(0x20000000, 0x4000)
    machine.mem_map(0x30000000, 4096)
    # Original InitFromCode: q0=[2500,1,5,25], followed by packed125/600.
    literal = None
    for section in elf.iter_sections():
        if section["sh_addr"] <= 0xcb11d0 < 0xcb11e0 <= section["sh_addr"] + section["sh_size"]:
            literal = section.data()[0xcb11d0-section["sh_addr"]:0xcb11e0-section["sh_addr"]]
    assert struct.unpack("<4i", literal) == (2500,1,5,25)
    curve = literal[4:] + struct.pack("<2i",125,600)
    machine.mem_write(0x2000005c, curve)
    machine.mem_write(0x200000ac, curve)
    machine.reg_write(reg.UC_ARM64_REG_CPACR_EL1, 3 << 20)
    values = {}
    cases = (0,1,99,100,101,219,220,999,1000,1001,9999,10000,10001,
             99999,100000,100001,380421,999999,1000000)
    for amount in cases:
        prices = []
        for address in (0x4eb2bc, 0x4eb388):
            machine.reg_write(reg.UC_ARM64_REG_X0, 0x20000000)
            machine.reg_write(reg.UC_ARM64_REG_W1, amount)
            machine.reg_write(reg.UC_ARM64_REG_LR, 0x30000000)
            machine.emu_start(address, 0x30000000, count=100)
            prices.append(machine.reg_read(reg.UC_ARM64_REG_W0))
        assert prices[0] == prices[1], (amount, prices)
        values[amount] = prices[0]
    print(f"PASS {len(cases)} original ARM64 Food/Energy boundary pairs")
    return values


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--executable", default=".tools/target-smoke/debug/ttc-revival-server.exe")
    args = parser.parse_args()
    executable = (ROOT / args.executable).resolve()
    assert executable.is_file()
    base_dir = (ROOT / "runtime/verification").resolve()
    base_dir.mkdir(parents=True, exist_ok=True)
    # Verify the resolved cleanup target before TemporaryDirectory recursively removes it.
    temporary = tempfile.TemporaryDirectory(prefix="resource-gems-", dir=base_dir)
    directory = Path(temporary.name).resolve()
    assert directory.is_relative_to(base_dir)
    for name in ("client-constants.json", "apk-default-profile.json"):
        shutil.copyfile(ROOT / "runtime" / name, directory / name)
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
    base = f"http://127.0.0.1:{port}"
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    database = directory / "ttc.sqlite3"
    process = None
    log = (directory / "server.log").open("wb")
    verified = []

    @contextmanager
    def connection():
        conn = sqlite3.connect(database)
        try:
            with conn:
                yield conn
        finally:
            conn.close()

    def request(path, payload=None, method="POST", headers=None):
        body = None if payload is None else payload if isinstance(payload, bytes) else json.dumps(payload, separators=(",", ":")).encode()
        req = urllib.request.Request(base + path, data=body, method=method,
                                     headers={"Content-Type": "application/json", **(headers or {})})
        with opener.open(req, timeout=10) as response:
            return json.load(response)

    try:
        env = dict(os.environ, TTC_DATA_DIR=str(directory), TTC_BIND=f"127.0.0.1:{port}", RUST_LOG="error")
        process = subprocess.Popen([str(executable)], cwd=ROOT, env=env, stdin=subprocess.DEVNULL,
                                   stdout=log, stderr=log, creationflags=subprocess.CREATE_NO_WINDOW)
        deadline = time.monotonic() + 10
        while True:
            assert process.poll() is None, "isolated server exited"
            try:
                if request("/healthz", method="GET")["service"] == "ttc-revival-server":
                    break
            except (OSError, urllib.error.URLError):
                pass
            assert time.monotonic() < deadline, "isolated server not ready"
            time.sleep(.1)

        account = request("/rest/register/external/v1/users",
                          {"installationId": "synthetic-resource-review"}, "PUT")["userId"]
        secret = bytes(range(32))  # Deliberately public, synthetic fixture in the disposable DB.
        with connection() as conn:
            conn.execute("INSERT OR REPLACE INTO game_keys(account_id,secret) VALUES (?,?)", (account, secret))
        query = urllib.parse.urlencode({"ver": "1.8.16", "gid": account, "did": "synthetic-defense-review"})

        def signed(path, data):
            body = json.dumps({"data": data}, separators=(",", ":")).encode()
            stamp = str(int(time.time() * 1000))
            digest = hmac.new(secret, (query + stamp).encode() + body, hashlib.md5).hexdigest().upper()
            return request(path + "?" + query, body, headers={
                "TTFB-Message-Timestamp": stamp, "TTFB-Message-Digest": digest})

        def fail(status, path, data):
            try:
                signed(path, data)
            except urllib.error.HTTPError as error:
                assert error.code == status, (path, error.code, status)
            else:
                raise AssertionError(f"expected HTTP {status} at {path}")

        def read():
            with connection() as conn:
                row = conn.execute("SELECT body FROM profiles WHERE account_id=?", (account,)).fetchone()
                return json.loads(row[0])

        def write(state):
            with connection() as conn:
                conn.execute("UPDATE profiles SET body=? WHERE account_id=?", (json.dumps(state), account))

        signed("/api/v1/game/start", {})
        initial = read()
        initial.update(tSt=1, rF=123, rE=780, rG=10)
        house = next(building for building in initial["bls"] if building["ty"] == 0)
        house["l"] = 1
        stamp = int(time.time() * 1000) - 2000
        factory = {"id":99,"d":"Coin Factory","ty":6,"l":1,"s":0,"sS":0,
                   "x":250,"y":250,"ts":stamp,"tsD":0}
        initial["bls"].append(factory)
        values = native_prices()
        for missing in (0, 1, 99, 100, 101, 219, 220, 999, 1000):
            state = deepcopy(initial)
            state["lUT"] = stamp
            state["rE"] = 1000 - missing
            state["bls"][-1]["ts"] = stamp
            write(state)
            before = read()
            command = [{"cid":1001,"timestamp":stamp + 1,"args":[99]}]
            assert signed("/api/v1/game/command", command)["eC"] == 0
            after = read()
            assert after["rE"] == 0
            assert after["rG"] == 10 - values[missing]
            assert after["rF"] == before["rF"]
            target = next(b for b in after["bls"] if b["id"] == 99)
            assert target["s"] == 2 and target["l"] == 1
            assert signed("/api/v1/game/command", command)["eC"] == 0
            assert read() == after
            verified.append(f"energy shortfall={missing}, native gems={values[missing]}, upgrade/retry")
            stamp += 3

        state = deepcopy(initial)
        state.update(lUT=stamp, rG=0)
        state["bls"][-1]["ts"] = stamp
        write(state)
        before = read()
        fail(400, "/api/v1/game/command",
             [{"cid":1001,"timestamp":stamp + 1,"args":[99]}])
        assert read() == before
        verified.append("insufficient gems: full atomic rollback")
        for item in verified:
            print("PASS", item)
        print(f"PASS {len(verified)} HTTP groups; isolated DB only, original ARM64 prices")
    finally:
        if process is not None and process.poll() is None:
            process.terminate()
            process.wait(timeout=10)
        log.close()
        temporary.cleanup()


if __name__ == "__main__":
    main()

"""Verify hero battle quest29 accounting on a disposable signed HTTP account.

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



def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--executable", default=".tools/target-smoke/debug/ttc-revival-server.exe")
    args = parser.parse_args()
    executable = (ROOT / args.executable).resolve()
    assert executable.is_file()
    base_dir = (ROOT / "runtime/verification").resolve()
    base_dir.mkdir(parents=True, exist_ok=True)
    # Verify the resolved cleanup target before TemporaryDirectory recursively removes it.
    temporary = tempfile.TemporaryDirectory(prefix="hero-battle-quest-", dir=base_dir)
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
                          {"installationId": "synthetic-hero-battle-quest"}, "PUT")["userId"]
        secret = bytes(range(32))  # Deliberately public, synthetic fixture in the disposable DB.
        with connection() as conn:
            conn.execute("INSERT OR REPLACE INTO game_keys(account_id,secret) VALUES (?,?)", (account, secret))
        query = urllib.parse.urlencode({"ver": "1.8.16", "gid": account, "did": "synthetic-hero-battle-quest"})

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
        initial.update(tSt=1,rF=0,rE=0,rG=300,ra=500,xB=125,xM=126,aTL=0,gEF=0)
        initial["wD"]["uL"]=[0,1]
        initial["wD"]["uLC"]=[3,2]+[0]*8
        stamp=int(time.time()*1000)-2000
        quest_rules=json.loads((ROOT/"server/data/apk-quest-rules.json").read_text())["quests"]
        kinds={q["id"] for q in quest_rules if q["type"]==29}
        assert next(q for q in quest_rules if q["id"]==319)["prefix"]=="tom"
        def quest(p):
            return next(q for q in p["qs"]["qs"] if q["i"]==319)
        for used in (100,None,1,0):
            stamp+=10
            state=deepcopy(initial)
            state["lUT"]=stamp
            for q in state["qs"]["qs"]:
                if q["i"] in kinds:q.update(s=3,c=0)
            quest(state).update(s=1,c=2)
            with connection() as conn:
                conn.execute("DELETE FROM campaign_battles WHERE account_id=?",(account,))
            write(state)
            opponent=signed("/api/v1/battle/scout",{"timestamp":stamp})["data"]["opponentId"]
            signed("/api/v1/battle/start",{"opponentId":opponent,"timestamp":stamp+1})
            report={"opponentId":opponent,"timestamp":stamp+2,"won":True,"starsUnlocked":2,
                    "percentageDestroyed":50,"resourcesGathered":0,"energyGathered":0,
                    "generatorBuildingsCoinStolen":[],"unitsLost":[0]*10}
            if used is not None:report["heroTypeUsed"]=used
            assert signed("/api/v1/battle/stop",report)["eC"]==0
            after=read()
            assert quest(after)["c"]==(1 if used==0 else 2) and quest(after)["s"]==1
            assert signed("/api/v1/battle/stop",report)["eC"]==0 and read()==after
            verified.append(f"heroTypeUsed={used}: Tom quest counts only0, identical battle retry safe")
        for item in verified:
            print("PASS", item)
        print(f"PASS {len(verified)} HTTP groups; synthetic disposable account only")
    finally:
        if process is not None and process.poll() is None:
            process.terminate()
            process.wait(timeout=10)
        log.close()
        temporary.cleanup()


if __name__ == "__main__":
    main()

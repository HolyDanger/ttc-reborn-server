"""Verify laboratory troop upgrades, cancellation and confirmation over signed HTTP.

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
    temporary = tempfile.TemporaryDirectory(prefix="laboratory-protocol-", dir=base_dir)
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
                          {"installationId": "synthetic-laboratory-protocol"}, "PUT")["userId"]
        secret = bytes(range(32))  # Deliberately public, synthetic fixture in the disposable DB.
        with connection() as conn:
            conn.execute("INSERT OR REPLACE INTO game_keys(account_id,secret) VALUES (?,?)", (account, secret))
        query = urllib.parse.urlencode({"ver": "1.8.16", "gid": account, "did": "synthetic-laboratory-protocol"})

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
        initial.update(tSt=1,rF=0,rE=1_000_000,rG=10000,xB=0,wIU=0,uU=100)
        initial["ps"]=[]
        initial["bls"] += [
            {"id":98,"ty":3,"l":0,"s":0,"sS":0,"x":450,"y":950,"ts":0,"tsD":0},
            {"id":99,"ty":4,"l":0,"s":0,"sS":0,"x":50,"y":450,"ts":0,"tsD":0}]
        path="/api/v1/game/command"
        stamp=int(time.time()*1000)-7*86_400_000
        rules=json.loads((ROOT/"server/data/apk-unit-rules.json").read_text())["units"]
        def lab(p):
            return next(x for x in p["bls"] if x["ty"]==4)
        def workshop(p):
            return next(x for x in p["bls"] if x["ty"]==3)
        def reset():
            nonlocal stamp
            stamp+=100_000
            state=deepcopy(initial)
            state.update(lUT=stamp,pLST=stamp+30*86_400_000)
            write(state)
            return state
        def cmd(cid,args=(0,),offset=1):
            return {"cid":cid,"args":list(args),"timestamp":stamp+offset}
        def apply(*commands):
            assert signed(path,list(commands))["eC"]==0
            return read()
        def reject(*commands):
            before=read()
            fail(400,path,list(commands))
            assert read()==before

        reset()
        started=apply(cmd(1500))
        assert started["rE"]==997500 and started["rF"]==0
        assert (started["wIU"],started["uU"],lab(started)["s"])==(1,0,4)
        assert lab(started)["tsD"]==600 and lab(started)["ts"]==stamp+600001
        reject(cmd(1500,offset=2))
        reject(cmd(1504,offset=3))
        assert signed(path,[cmd(1500)])["eC"]==0 and read()==started
        due=lab(started)["ts"]
        # Confirm begins with simulation, so natural timer is advanced first.
        after=apply({"cid":1504,"args":[0],"timestamp":due})
        assert after["uLs"][0]==1 and after["xB"]==60
        assert (after["wIU"],lab(after)["s"],lab(after)["tsD"])==(0,0,0)
        assert lab(after)["ts"]==due and after["uU"]==0
        assert signed(path,[{"cid":1504,"args":[0],"timestamp":due}])["eC"]==0
        assert read()==after
        reject({"cid":1504,"args":[0],"timestamp":due+1})
        verified.append("natural timer+1504: energy2500, level1/XP60, idle reset, exact retry no second XP")

        reset()
        after=apply(cmd(1500),cmd(1503,offset=2))
        assert after["rG"]==9996 and after["uLs"][0]==1 and after["xB"]==60
        assert after["wIU"]==0 and lab(after)["s"]==0
        reject(cmd(1503,offset=3))
        verified.append("1503 at599s costs4gems, upgrades and confirms once")

        reset()
        party=[cmd(1500),cmd(1502,offset=2)]
        after=apply(*party)
        assert (after["rF"],after["rE"],after["rG"])==(1250,997500,10000)
        assert after["wIU"]==0 and after["uU"]==0 and after["uLs"][0]==0 and after["xB"]==0
        assert (lab(after)["s"],lab(after)["ts"],lab(after)["tsD"])==(0,stamp+2,0)
        assert signed(path,party)["eC"]==0 and read()==after
        reject(cmd(1502,offset=3))
        verified.append("1502 refunds1250 coins not energy; reset preserves uU; retry/late cancel safe")

        for coins in (6900,7500):
            state=reset()
            state["rF"]=coins
            write(state)
            after=apply(cmd(1500),cmd(1502,offset=2))
            assert after["rF"] == (7000 if coins==6900 else 7500)
        verified.append("cancellation refund capped atTH0 capacity7000, old excess7500 preserved")

        state=reset()
        state["rE"]=2280
        write(state)
        after=apply(cmd(1500))
        assert after["rE"]==0 and after["rG"]==9999
        state=reset()
        state.update(rE=2280,rG=0)
        write(state)
        reject(cmd(1500))
        verified.append("220energy shortfall costs1gem; insufficient gems rolls back")

        cases=0
        for i,u in enumerate(rules):
            state=reset()
            workshop(state)["l"]=u["workshop_level"]-1
            row=u["levels"][1]
            lab(state)["l"]=row["laboratory_level"]-1
            write(state)
            after=apply(cmd(1500,(i,)))
            assert after["uU"]==i and after["rE"]==1_000_000-row["upgrade_cost"]
            assert lab(after)["tsD"]==row["upgrade_seconds"]
            state=reset()
            workshop(state)["l"]=max(0,u["workshop_level"]-1)
            lab(state)["l"]=max(0,row["laboratory_level"]-1)
            state["uLs"][i]=len(u["levels"])-1
            write(state)
            reject(cmd(1500,(i,)))
            cases+=2
        assert cases==20
        state=reset()
        write(state)
        reject(cmd(1500,(1,)))  # Blaster workshop2, fixture workshop1.
        state["uLs"][0]=1
        write(state)
        reject(cmd(1500,(0,)))  # Trooper row2 laboratory2, fixture laboratory1.
        reject(cmd(1500,(10,)))
        verified.append("10 troops: next-row cost/time and max-level refusal; workshop/lab gates and badunit")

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

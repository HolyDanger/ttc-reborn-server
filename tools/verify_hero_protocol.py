"""Verify hero upgrades, activation, rest and regrowth over signed HTTP.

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
    temporary = tempfile.TemporaryDirectory(prefix="hero-protocol-", dir=base_dir)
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
                          {"installationId": "synthetic-hero-protocol"}, "PUT")["userId"]
        secret = bytes(range(32))  # Deliberately public, synthetic fixture in the disposable DB.
        with connection() as conn:
            conn.execute("INSERT OR REPLACE INTO game_keys(account_id,secret) VALUES (?,?)", (account, secret))
        query = urllib.parse.urlencode({"ver": "1.8.16", "gid": account, "did": "synthetic-hero-protocol"})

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
        from extract_hero_rules import extract
        native = extract()["heroes"]
        server_rules = json.loads((ROOT/"server/data/apk-hero-rules.json").read_text())
        for i, row in enumerate(server_rules["heroes"]):
            assert row["required"] == native[i]["required_hero_building_level"]
            assert row["levels"] == [x["values"] for x in native[i]["levels"]]
        verified.append("all 88 server rows and unlock requirements equal original APK extraction")
        initial.update(tSt=1,rF=123,rE=1_000_000,rG=10000,xB=0)
        initial["ps"] = []
        initial["bls"].append({"id":99,"ty":16,"l":0,"s":0,"sS":0,
                               "x":450,"y":550,"ts":0,"tsD":0})
        path = "/api/v1/game/command"
        stamp = int(time.time()*1000)-7*86_400_000
        def hb(p):
            return next(b for b in p["bls"] if b["ty"]==16)
        def hero(p,i):
            return next(h for h in p["hD"]["her"] if h["ty"]==i)
        def reset(level=0):
            nonlocal stamp
            stamp += 100_000
            state=deepcopy(initial)
            state.update(lUT=stamp,pLST=stamp+30*86_400_000)
            hb(state)["l"]=level
            state["hD"].update(aH=100,uH=100,sT=0,sTD=0)
            for h in state["hD"]["her"]:
                h.update(l=0,s=0,tsR=0,tsRD=0)
            write(state)
            return state
        def cmd(cid,args,offset=1):
            return {"cid":cid,"args":args,"timestamp":stamp+offset}
        def apply(*commands):
            assert signed(path,list(commands))["eC"]==0
            return read()
        def reject(*commands):
            before=read()
            fail(400,path,list(commands))
            assert read()==before, "rejected batch changed profile"

        reset()
        reject(cmd(2600,[2,0]))
        assert apply(cmd(2600,[0,0],2))["hD"]["aH"]==0
        assert apply(cmd(2600,[1,0],3))["hD"]["aH"]==1
        reset(1)
        assert apply(cmd(2600,[2,0]))["hD"]["aH"]==2
        verified.append("Tom/Angela unlock at HB0; Hank blocked HB0, allowed HB1")

        state=reset()
        state["hD"]["aH"]=0
        state["rE"]=6000
        write(state)
        party=[cmd(2601,[0])]
        started=apply(*party)
        assert started["rE"]==1000 and started["rF"]==123
        assert started["hD"]["aH"]==1 and started["hD"]["uH"]==0
        assert started["hD"]["sTD"]==600 and started["hD"]["sT"]==stamp+600001
        assert hb(started)["sS"]==4 and hero(started,0)["l"]==0
        reject(cmd(2601,[1],2))
        reject(cmd(2605,[0],3))
        assert signed(path,party)["eC"]==0 and read()==started
        due=started["hD"]["sT"]
        after=apply({"cid":2605,"args":[0],"timestamp":due})
        assert hero(after,0)["l"]==1 and after["xB"]==103
        assert hb(after)["sS"]==0 and after["hD"]["uH"]==100
        assert after["hD"]["sTD"]==0 and after["hD"]["sT"]==due
        assert after["hD"]["aH"]==1
        assert signed(path,[{"cid":2605,"args":[0],"timestamp":due}])["eC"]==0
        assert read()==after
        reject({"cid":2605,"args":[0],"timestamp":due+1})
        verified.append("2601 spends energy; auto-activates Angela; due2605 levels/XP once; retries/rollback")

        # Isolate timer update from confirmation using activation of another hero.
        state=reset()
        state["hD"].update(aH=100,uH=0,sT=stamp+1,sTD=600)
        hb(state)["sS"]=4
        write(state)
        after=apply(cmd(2600,[1,0],2))
        assert hb(after)["sS"]==5 and hero(after,0)["l"]==1 and after["xB"]==0
        after=apply(cmd(2605,[0],3))
        assert after["xB"]==103 and hb(after)["sS"]==0
        verified.append("timer completion precedes XP confirmation; state5 preserved until2605")

        reset()
        after=apply(cmd(2601,[0]),cmd(2602,[0],2))
        assert hero(after,0)["l"]==1 and after["xB"]==103
        assert after["hD"]["uH"]==100 and hb(after)["sS"]==0
        # APK time-gem curve: ceil(1+(599-60)*19/3540) = 4.
        assert after["rG"]==9996 and after["rE"]==995000
        reject(cmd(2602,[0],3))
        verified.append("instant2602 charges 4 gems at599s, updates level and confirmsXP once")

        state=reset()
        state["hD"]["aH"]=0
        hero(state,1).update(s=1,tsR=stamp+10_000_000,tsRD=10000)
        write(state)
        after=apply(cmd(2601,[0]))
        assert after["hD"]["aH"]==100  # Angela resting, Hank locked.
        after=apply(cmd(2602,[0],2))
        assert after["hD"]["aH"]==0 and after["hD"]["uH"]==100
        verified.append("AutoActivate skips resting/locked/upgrading heroes; none then finishedTom")

        for building_level in (0,1,2,3):
            for i in range(3):
                required=native[i]["required_hero_building_level"]
                if building_level+1 < required:
                    continue
                limit=building_level+8-required
                for current,allowed in ((limit-1,True),(limit,False)):
                    state=reset(building_level)
                    hero(state,i)["l"]=current
                    write(state)
                    row=native[i]["levels"][current+1]
                    allowed = allowed and row["UnlockedAtHBLevel"]<=building_level+1
                    if allowed:
                        after=apply(cmd(2601,[i]))
                        assert after["rE"]==1_000_000-row["UpgradeCost"]
                        assert after["hD"]["sTD"]==row["UpgradeTime"]
                    else:
                        reject(cmd(2601,[i]))
        verified.append("22 HB0..3 boundary cases check +8 helper limit and independent row unlock")

        state=reset()
        state["rE"]=4780  # 220 shortage => native resource price1 gem.
        write(state)
        after=apply(cmd(2601,[0]))
        assert after["rE"]==0 and after["rG"]==9999 and after["rF"]==123
        state=reset()
        state.update(rE=4780,rG=0)
        write(state)
        reject(cmd(2601,[0]))
        verified.append("energy shortage220 costs1gem; insufficient gems roll back atomically")

        state=reset(1)
        state["hD"]["aH"]=1
        write(state)
        reject(cmd(2604,[0]))
        after=apply(cmd(2604,[1],2))
        assert hero(after,1)["s"]==1 and hero(after,1)["tsRD"]==0
        assert hero(after,1)["tsR"]==stamp+2 and after["hD"]["aH"]==0
        after=apply(cmd(2600,[1,0],3))
        assert hero(after,1)["s"]==0 and after["hD"]["aH"]==1
        verified.append("death only active hero; zero built-in rest ends next update")

        state=reset(1)
        state["hD"]["aH"]=100
        hero(state,0).update(s=1,tsR=stamp+599002,tsRD=600)
        hero(state,1).update(s=1,tsR=stamp+1000000,tsRD=1000)
        write(state)
        after=apply(cmd(2603,[0],2))
        assert hero(after,0)["s"]==0 and after["hD"]["aH"]==0 and after["rG"]==9996
        verified.append("synthetic positive rest speedup2603 charges4gems and activates recoveredTom")

        for x,y,allowed in ((1900,1900,True),(-300,0,True),(-400,200,False),
                             (2000,1000,False),(-300,-100,False)):
            state=reset()
            next(b for b in state["bls"] if b["ty"]==0)["l"]=2
            state["pLST"]=stamp
            write(state)
            packet=cmd(1204,[0,1,x,y])
            if allowed:
                after=apply(packet)
                assert len(after["ps"])==1 and (after["ps"][0]["x"],after["ps"][0]["y"])==(x,y)
                assert signed(path,[packet])["eC"]==0 and read()==after
            else:
                reject(packet)
        verified.append("5 regrowth edge cases: original helper examples accepted, outside/lower edge rejected")

        for item in verified:
            print("PASS", item)
        print(f"PASS {len(verified)} verification groups (1 static table + 10 HTTP); synthetic disposable account only; no Android/live save")
    finally:
        if process is not None and process.poll() is None:
            process.terminate()
            process.wait(timeout=10)
        log.close()
        temporary.cleanup()


if __name__ == "__main__":
    main()

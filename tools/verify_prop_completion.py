"""Verify obstacle completion, quest events, retries and late 1203 over signed HTTP.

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
    temporary = tempfile.TemporaryDirectory(prefix="prop-completion-", dir=base_dir)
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
                          {"installationId": "synthetic-prop-completion"}, "PUT")["userId"]
        secret = bytes(range(32))  # Deliberately public, synthetic fixture in the disposable DB.
        with connection() as conn:
            conn.execute("INSERT OR REPLACE INTO game_keys(account_id,secret) VALUES (?,?)", (account, secret))
        query = urllib.parse.urlencode({"ver": "1.8.16", "gid": account, "did": "synthetic-prop-completion"})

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
        initial.update(tSt=1, rF=100, rE=0, rG=100, pSN=0, xB=0)
        stamp = int(time.time() * 1000) - 300_000  # Allows full 240s timer without future timestamps.
        path = "/api/v1/game/command"
        rules = json.loads((ROOT / "server/data/apk-quest-rules.json").read_text())
        clear_quests = {q["id"] for q in rules["quests"] if q["type"] == 4}
        quest_reward = next(q["gems"] for q in rules["quests"] if q["id"] == 61)
        assert json.loads((ROOT / "server/data/apk-prop-rules.json").read_text())["rows"][0] == {
            "cost":10, "seconds":240, "xp":0}

        def quest(state, identifier=61):
            return next(q for q in state["qs"]["qs"] if q["i"] == identifier)

        def reset(count=1):
            nonlocal stamp
            stamp += 100
            state = deepcopy(initial)
            state.update(lUT=stamp, pLST=stamp + 86_400_000)
            state["ps"] = [{"id":9000+i, "ty":0, "pT":1, "tL":0,
                            "s":0, "ts":0, "tsD":0, "x":-500-i*200, "y":500}
                           for i in range(count)]
            for q in state["qs"]["qs"]:
                if q["i"] in clear_quests:
                    q.update(s=3, c=0)
            quest(state).update(s=1,c=2)
            for b in state["bus"]:
                b.update(uBI=-1,rPI=-1,rRBI=-1)
            write(state)
            return state

        def command(cid, identifier=9000, offset=1):
            return {"cid":cid,"timestamp":stamp+offset,"args":[identifier]}

        def apply(*commands):
            assert signed(path, list(commands))["eC"] == 0
            return read()

        def removed(state, sequence, gems, food=90):
            assert state["ps"] == []
            assert state["pSN"] == sequence
            assert state["rG"] == gems
            assert state["rF"] == food
            assert state["xB"] == 0
            assert all(b["rPI"] == -1 for b in state["bus"])

        # Advance naturally at the exact due timestamp; no 1203 is sent.
        reset()
        active = apply(command(1200))
        assert active["ps"][0]["s"] == 1 and active["rF"] == 90
        assert active["ps"][0]["tsD"] == 240
        assert any(b["rPI"] == 9000 for b in active["bus"])
        due = active["ps"][0]["ts"]
        after = apply({"cid":1203,"timestamp":due,"args":[999999]})
        removed(after,1,105)
        assert quest(after)["c"] == 1 and quest(after)["s"] == 1
        # The unrelated absent ID is deliberate: removal occurs in simulation
        # before command dispatch, so it cannot be caused by this 1203 target.
        verified.append("timer expires at exact due time before unrelated command; reward/builder/quest once")

        # Normal speed-up charge at 239 seconds is 2 gems in this APK curve.
        reset()
        instant = command(1202,offset=2)
        after = apply(command(1200),instant)
        removed(after,1,103)
        assert quest(after)["c"] == 1
        retry = read()
        assert signed(path,[command(1200),instant])["eC"] == 0
        assert read() == retry
        late = apply(command(1203,offset=3))
        removed(late,1,103)
        assert quest(late) == quest(after)
        verified.append("1200+1202 auto-removal; exact batch retry and late 1203 give no extra rewards")

        # A zero-ms/expired speed-up is invalid, but the transaction must roll
        # back the advance too, rather than silently applying half the batch.
        reset()
        active = apply(command(1200))
        before = read()
        fail(400,path,[{"cid":1202,"timestamp":active["ps"][0]["ts"],"args":[9000]}])
        assert read() == before
        verified.append("expired 1202 rejected atomically")

        # Old state2 already received completion XP/released builder before save.
        state = reset()
        state["ps"][0].update(s=2)
        state["xB"] = 37
        write(state)
        after = apply(command(1203))
        assert not after["ps"] and after["pSN"] == 1 and after["rG"] == 105
        assert after["xB"] == 37 and quest(after)["c"] == 1
        after2 = apply(command(1203,offset=2))
        assert after2["xB"] == 37 and after2["pSN"] == 1 and after2["rG"] == 105
        verified.append("preexisting state2 removed once; saved XP not awarded again")

        reset()
        after = apply(command(1200),command(1201,offset=2))
        assert after["ps"][0]["s"] == 0 and after["ps"][0]["tsD"] == 0
        assert (after["pSN"],after["rG"],after["rF"]) == (0,100,95)
        assert quest(after)["c"] == 2
        assert all(b["rPI"] == -1 for b in after["bus"])
        verified.append("cancel releases builder/refunds half without removal gem or quest event")

        reset(2)
        after = apply(command(1200),command(1202,offset=2),
                      command(1200,9001,3),command(1202,9001,4))
        removed(after,2,102,food=80)
        assert quest(after)["s"] == 2 and quest(after)["c"] == 0
        after = apply(command(1400,61,5))
        assert quest(after)["s"] == 3 and after["rG"] == 102+quest_reward
        late = apply(command(1203,9000,6),command(1203,9001,7))
        assert late["pSN"] == 2 and late["rG"] == after["rG"] and quest(late)["s"] == 3
        verified.append("two removals without 1203 unlock quest61; collection and late1203 idempotent")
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

"""Independent signed-HTTP reward tests, using only a fresh disposable SQLite database.

Synthetic box contents/balances test mechanics, not historical reward balance.
The complete existing protocol smoke also runs against this isolated server.
Never writes the user's runtime/ttc.sqlite3 or drives the Android UI.
"""
from copy import deepcopy
from contextlib import contextmanager
import hashlib
import hmac
import importlib.util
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
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))

def main():
    executable = ROOT / "server/target/debug/ttc-revival-server.exe"
    assert executable.is_file(), "Build the current server first"
    base_directory = (ROOT / "runtime/verification").resolve()
    base_directory.mkdir(parents=True, exist_ok=True)
    temporary = tempfile.TemporaryDirectory(prefix="reward-http-", dir=base_directory)
    directory = Path(temporary.name).resolve()
    assert directory.is_relative_to(base_directory)
    shutil.copyfile(ROOT / "runtime/client-constants.json", directory / "client-constants.json")
    shutil.copyfile(ROOT / "runtime/apk-default-profile.json", directory / "apk-default-profile.json")
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
    base = f"http://127.0.0.1:{port}"
    env = dict(os.environ, TTC_DATA_DIR=str(directory), TTC_BIND=f"127.0.0.1:{port}", RUST_LOG="error")
    process = None
    log = (directory / "server.log").open("wb")

    def request(path, data=None, method="POST", headers=None):
        body = None if data is None else data if isinstance(data, bytes) else json.dumps(data, separators=(",", ":")).encode()
        req = urllib.request.Request(base + path, data=body, method=method,
                                     headers={"Content-Type": "application/json", **(headers or {})})
        with OPENER.open(req, timeout=10) as response:
            return json.load(response)

    def start():
        nonlocal process
        process = subprocess.Popen([str(executable)], cwd=ROOT, env=env, stdin=subprocess.DEVNULL,
                                   stdout=log, stderr=log, creationflags=subprocess.CREATE_NO_WINDOW)
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            assert process.poll() is None, "isolated server exited"
            try:
                if request("/healthz", method="GET")["service"] == "ttc-revival-server":
                    return
            except (OSError, urllib.error.URLError):
                time.sleep(0.1)
        raise AssertionError("isolated server did not become healthy")

    @contextmanager
    def database():
        connection = sqlite3.connect(directory / "ttc.sqlite3")
        try:
            with connection:
                yield connection
        finally:
            connection.close()

    def stop():
        nonlocal process
        if process is not None and process.poll() is None:
            process.terminate()
            process.wait(timeout=10)

    try:
        start()
        # The existing client exercises encrypted DH, authentication and the prior game flow.
        spec = importlib.util.spec_from_file_location("ttc_independent_smoke", ROOT / "tools/smoke_protocol.py")
        smoke = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(smoke)
        smoke.BASE = base
        smoke.urllib.request.urlopen = lambda req, timeout=10: OPENER.open(req, timeout=timeout)
        smoke.main()

        account = request("/rest/register/external/v1/users", {"installationId": "synthetic-reward-review"}, "PUT")["userId"]
        # Known synthetic test key is confined to this disposable DB. Not a real user's key.
        key = bytes(range(32))
        with database() as connection:
            connection.execute("INSERT OR REPLACE INTO game_keys(account_id,secret) VALUES (?,?)", (account, key))
        query = urllib.parse.urlencode({"ver": "1.8.16", "gid": account, "did": "synthetic-reward-review"})
        sequence = int(time.time() * 1000)

        def signed(path, payload):
            body = json.dumps(payload, separators=(",", ":")).encode()
            stamp = str(int(time.time() * 1000))
            signature = hmac.new(key, (query + stamp).encode() + body, hashlib.md5).hexdigest().upper()
            return request(path + "?" + query, body, headers={
                "TTFB-Message-Timestamp": stamp, "TTFB-Message-Digest": signature})

        def profile():
            return signed("/api/v1/game/start", {"data": {}})["data"]["gameProfile"]

        initial = profile()
        initial["tSt"] = 1
        initial["rG"], initial["rF"], initial["rE"] = 300, 100, 100
        rules = json.loads((ROOT / "server/data/apk-quest-rules.json").read_text("utf-8"))["quests"]

        def box(coins=0, energy=0, gems=0):
            return {"id": 1, "ts": 0, "tsD": 0, "sTs": sequence, "s": 0, "ty": 0,
                    "cs": coins, "es": energy, "gs": gems}

        def seed(reward):
            state = deepcopy(initial)
            state["rB"] = [reward]
            state["nDRT"] = sequence + 1_000_000
            with database() as connection:
                connection.execute("UPDATE profiles SET body=? WHERE account_id=?",
                                   (json.dumps(state, separators=(",", ":")), account))
            return state

        def command(cid, args):
            nonlocal sequence
            sequence += 1
            return {"cid": cid, "args": args, "timestamp": sequence}

        verified = []
        for prefix, field, reward in [("candy", "rF", box(coins=250)), ("energy", "rE", box(energy=250))]:
            state = seed(reward)
            active_ids = {q["i"] for q in state["qs"]["qs"]}
            quest = next((q for q in rules if q["id"] in active_ids and q["type"] == 6 and q["prefix"] == prefix
                          and q["condition"] == 0 and q["goal"] > 350), None)
            if quest is not None:
                qstate = next(q for q in state["qs"]["qs"] if q["i"] == quest["id"])
                qstate.update(s=1, c=quest["goal"])
            with database() as connection:
                connection.execute("UPDATE profiles SET body=? WHERE account_id=?", (json.dumps(state), account))
            batch = {"data": [command(2504, [1, 0])]}
            assert signed("/api/v1/game/command", batch)["eC"] == 0
            once = profile()
            assert once[field] == 350 and once["rB"] == []
            if quest is not None:
                after_quest = next(q for q in once["qs"]["qs"] if q["i"] == quest["id"])
                assert after_quest["c"] == quest["goal"] - 350, (prefix, after_quest)
            assert signed("/api/v1/game/command", batch)["eC"] == 0
            twice = profile()
            assert twice[field] == 350 and twice["rB"] == []
            assert twice["lUT"] >= batch["data"][0]["timestamp"]
            stop()
            start()
            persisted = profile()
            assert persisted[field] == 350 and persisted["rB"] == []
            assert signed("/api/v1/game/command", batch)["eC"] == 0
            assert profile()[field] == 350
            verified.append(prefix + ":stored-reward/retry/restart")
            if quest is None:
                print(json.dumps({"quest6_runtime_assertion": "UNAVAILABLE", "prefix": prefix,
                                  "reason": "No matching type-6 definition in the current APK quest order"}))

        seed(box(gems=7))
        before = profile()
        invalid = {"data": [command(2504, [1, 1]), command(2504, [999, 0])]}
        try:
            signed("/api/v1/game/command", invalid)
        except urllib.error.HTTPError as error:
            assert error.code == 400
        else:
            raise AssertionError("invalid second command was accepted")
        after = profile()
        for field in ["rG", "rF", "rE", "rB", "bus", "qs"]:
            assert after[field] == before[field], field
        good = {"data": [command(2504, [1, 1])]}
        assert signed("/api/v1/game/command", good)["eC"] == 0
        assert profile()["rG"] == before["rG"] + 7
        # A reused box ID must not make the already-committed packet apply again.
        seed(box(gems=2))
        reused_before = profile()
        assert signed("/api/v1/game/command", good)["eC"] == 0
        reused_after = profile()
        assert reused_after["rG"] == reused_before["rG"] and reused_after["rB"] == reused_before["rB"]
        verified.extend(["atomic-rejection", "stored-gems/double-ignored", "reused-id-old-packet"])
        print(json.dumps({"reward_http": "PASS", "checks": verified,
                          "database": "disposable isolated SQLite; user save untouched"}, ensure_ascii=False))
    finally:
        stop()
        log.close()
        assert directory.is_relative_to(base_directory)
        temporary.cleanup()

if __name__ == "__main__":
    main()

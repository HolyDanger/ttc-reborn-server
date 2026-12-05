"""Signed HTTP defense regression on a fresh disposable database and private port.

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
    temporary = tempfile.TemporaryDirectory(prefix="defense-http-", dir=base_dir)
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
                          {"installationId": "synthetic-defense-review"}, "PUT")["userId"]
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
        initial["tSt"] = 1
        initial["rF"], initial["rE"], initial["rG"] = 1234, 5678, 300
        initial["wD"]["uL"] = [0, 1]
        initial["wD"]["uLC"] = [3, 2] + [0] * 8
        initial["wD"]["uIQ"], initial["wD"]["uQC"] = [0], [1] + [0] * 9
        rules = json.loads((ROOT / "server/data/apk-campaign-rules.json").read_text())
        defenses = [(e["id"], m["id"]) for e in rules["episodes"] for m in e["missions"] if m["type"] == "defend"]
        assert len(defenses) == 8
        # Explicit unlock flags are synthetic fixtures; separate Rust tests cover prerequisite order.
        initial["sP"]["es"] = [{"id": e["id"], "u": True, "rC": False,
                               "ms": [{"id": m["id"], "u": True, "sA": 0} for m in e["missions"]]}
                              for e in rules["episodes"]]
        protected = ("rF", "rE", "rG", "bls", "ps", "wD", "pSD", "uLs", "pLs", "hD")
        scout_path = "/api/v1/singleplayer/battle/scout"
        start_path, stop_path = "/api/v1/battle/start", "/api/v1/battle/stop"
        stamp = int(time.time() * 1000) - 2000

        def report(stars, percent, timestamp):
            return {"opponentId": -1, "timestamp": timestamp, "won": stars > 0,
                    "starsUnlocked": stars, "percentageDestroyed": percent,
                    "resourcesGathered": 120, "energyGathered": 80,
                    "unitsSpawned": [10] * 10, "unitsLost": [9] * 10,
                    "pranksAvailable": [3] * 4, "pranksUsed": [2] * 4,
                    "buildingsDestroyed": [1] * 19, "heroTypeUsed": 100}

        for index, (ep, mission) in enumerate(defenses):
            state = deepcopy(initial)
            state["lUT"] = stamp
            write(state)
            before = read()
            scout_request = {"timestamp": stamp, "singlePlayerBattle": {"episodeId": ep, "missionId": mission}}
            scout = signed(scout_path, scout_request)["data"]
            assert (scout["battleType"], scout["battleMode"], scout["opponentId"]) == (3, 10, -1)
            assert scout["layoutSource"] == "own-camp-snapshot"
            camp = scout["gameProfile"]
            assert camp["rF"] == camp["rE"] == 0
            assert {k: v for k, v in camp.items() if k not in ("lUT", "rF", "rE")} == {
                k: v for k, v in before.items() if k not in ("lUT", "rF", "rE")}
            assert read() == before
            assert signed(scout_path, scout_request)["data"]["gameProfile"] == camp
            result = report(2, 40, stamp + 2)
            fail(409, stop_path, result)
            assert read() == before
            assert signed(start_path, {"opponentId": -1, "timestamp": stamp + 1})["eC"] == 0
            invalid = deepcopy(result)
            invalid["resourcesGathered"] = -1
            fail(400, stop_path, invalid)
            invalid = deepcopy(result)
            invalid.update(starsUnlocked=4, won=True)
            fail(400, stop_path, invalid)
            assert read() == before
            # Exercise remaining-star semantics including a total-damage loss.
            stars, percent = ((0, 100) if index == 0 else (3, 0) if index == 1 else (2, 40))
            result = report(stars, percent, stamp + 2)
            done = signed(stop_path, result)
            assert done["eC"] == 0
            after = read()
            assert {k: after[k] for k in protected} == {k: before[k] for k in protected}
            progress = next(m for e in after["sP"]["es"] if e["id"] == ep for m in e["ms"] if m["id"] == mission)
            assert progress["sA"] == stars, (ep, mission, progress)
            retried = signed(stop_path, result)
            assert retried["eC"] == 0 and retried["data"] == done["data"], (done, retried)
            assert read() == after, "same result mutated profile twice"
            verified.append(f"e{ep}m{mission}: snapshot, retry, ordering, invalid reports, stars={stars}, protected state, idempotence")
            stamp += 5

        locked = deepcopy(initial)
        locked["sP"]["es"] = []
        locked["lUT"] = stamp
        write(locked)
        fail(409, scout_path, {"timestamp": stamp, "singlePlayerBattle": {"episodeId": 2, "missionId": 5}})
        assert read() == locked
        verified.append("locked defense scout rejected without profile mutation")
        for item in verified:
            print("PASS", item)
        print(f"PASS {len(verified)} groups; separate disposable DB/port, no Android UI; synthetic army/unlocks only")
    finally:
        if process is not None and process.poll() is None:
            process.terminate()
            process.wait(timeout=10)
        log.close()
        temporary.cleanup()


if __name__ == "__main__":
    main()

"""Signed HTTP PvP aftermath review on a fresh disposable database and private port.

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
    temporary = tempfile.TemporaryDirectory(prefix="pvp-http-", dir=base_dir)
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
                          {"installationId": "synthetic-pvp-review"}, "PUT")["userId"]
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
        initial.update(tSt=1, rF=0, rE=0, rG=300, ra=500, xB=125, xM=126,
                       aTL=0, gEF=0)
        initial["gSs"].update(bSC=12, wAC=7)
        initial["wD"]["uL"] = [0, 1]
        initial["wD"]["uLC"] = [3, 2] + [0] * 8
        initial["vBD"].update(vbES=2, vbMS=5, vbSC=3)
        camps = json.loads((ROOT / "server/data/pvp-camps.json").read_text())["camps"]
        stamp = int(time.time() * 1000) - 2000
        initial["sE"] = stamp + 20_000_000
        scout_path = "/api/v1/battle/scout"
        start_path, stop_path = "/api/v1/battle/start", "/api/v1/battle/stop"
        protected = ("bls", "ps", "wD", "pSD", "uLs", "pLs", "hD", "rG")

        def reset(state):
            # Only this newly created account in this disposable database.
            state = deepcopy(state)
            state["lUT"] = stamp
            with connection() as conn:
                conn.execute("DELETE FROM campaign_battles WHERE account_id=?", (account,))
            write(state)
            return read()

        def scout():
            data = signed(scout_path, {"timestamp": stamp})["data"]
            assert (data["battleType"], data["battleMode"]) == (4, 1)
            assert data["layoutSource"] == "video-reconstruction-pvp"
            return data

        def report(opponent, stars=2, coins=100, energy=80):
            return {"opponentId": opponent, "timestamp": stamp + 2,
                    "won": stars > 0, "starsUnlocked": stars,
                    "percentageDestroyed": 100 if stars == 3 else 50 if stars else 0,
                    "resourcesGathered": coins, "energyGathered": energy,
                    "generatorBuildingsCoinStolen": [],
                    "unitsLost": [2] * 10, "heroTypeUsed": 100}

        before = reset(initial)
        data = scout()
        enemy, opponent = data["gameProfile"], data["opponentId"]
        assert opponent == 900000
        assert enemy["rF"] == camps[0]["coins"] * 5
        assert not any(b["ty"] in (6, 17) for b in enemy["bls"])
        assert read() == before
        assert scout() == data, "scout retry differs"
        next_data = signed(scout_path, {"timestamp": stamp + 1})["data"]
        assert next_data["opponentId"] != opponent
        assert read() == before, "free scout mutated balances"
        verified.append("scout/Next Camp: type, mode, stored full loot, free scouting, retry")

        # Reset the isolated history so the first camp has a known rank/loot.
        before = reset(initial)
        data = scout()
        opponent = data["opponentId"]
        result = report(opponent)
        fail(409, stop_path, result)
        assert read() == before
        fail(400, start_path, {"opponentId": -1, "timestamp": stamp + 1})
        signed(start_path, {"opponentId": opponent, "timestamp": stamp + 1})
        invalid = []
        for delta in [dict(starsUnlocked=4), dict(won=False),
                      dict(resourcesGathered=-1), dict(energyGathered=-1),
                      dict(percentageDestroyed=101), dict(opponentId=-1),
                      dict(resourcesGathered=data["gameProfile"]["rF"] + 1)]:
            bad = {**result, **delta}
            fail(400, stop_path, bad)
            assert read() == before
            invalid.append(delta)
        verified.append(f"ordering and {len(invalid)} invalid reports: no profile mutation")

        done = signed(stop_path, result)
        assert done["eC"] == 0
        after = read()
        assert after["rF"] == before["rF"] + 100
        assert after["rE"] == before["rE"] + 80
        assert after["gSs"]["bSC"] == before["gSs"]["bSC"] + 1
        assert after["gSs"]["wAC"] == before["gSs"]["wAC"]
        # Camp 0 has ratio 0.88: native two-star result is +5.
        assert after["ra"] == 505
        assert after["xM"] == 127
        assert after["sE"] == before["sE"] - 7_200_000
        assert after["aTL"] == 1
        assert after["gEF"] & 10 == 10
        assert (after["vBD"]["vbSC"], after["vBD"]["vbES"]) == (5, 3)
        assert {k: after[k] for k in protected} == {k: before[k] for k in protected}
        assert after["qs"] == before["qs"], "unexpected quest active in built-in GOD order"
        retry = signed(stop_path, result)
        assert retry["data"] == done["data"] and read() == after
        verified.append("two-star win: capped credit, bSC/wAC, rank/xM, shield/aTL/gEF, VB, protected army, retry")

        stamp += 10
        low = deepcopy(initial)
        low.update(ra=20, sE=1, aTL=8)
        low["vBD"].update(vbES=1, vbSC=1)
        before = reset(low)
        data = scout()
        signed(start_path, {"opponentId": data["opponentId"], "timestamp": stamp + 1})
        signed(stop_path, report(data["opponentId"], stars=0, coins=0, energy=0))
        after = read()
        assert after["ra"] == 20 and after["sE"] == 0
        assert after["aTL"] == 9
        assert after["gSs"]["bSC"] == before["gSs"]["bSC"] + 1
        assert after["gSs"]["wAC"] == before["gSs"]["wAC"]
        assert (after["vBD"]["vbES"], after["vBD"]["vbMS"], after["vBD"]["vbSC"]) == (3, 0, 0)
        verified.append("loss: rank floor20, shield floor0, aTL preserves bits, bSC, zero-target VB starts and fills")

        stamp += 10
        near_full = deepcopy(initial)
        building_rules = json.loads((ROOT / "server/data/apk-building-rules.json").read_text())
        house = next(b for b in building_rules["buildings"] if b["type"] == 0)["levels"][0]
        near_full.update(rF=house["param1"] - 5, rE=house["param2"] - 7)
        before = reset(near_full)
        data = scout()
        signed(start_path, {"opponentId": data["opponentId"], "timestamp": stamp + 1})
        signed(stop_path, report(data["opponentId"], stars=3))
        after = read()
        assert after["rF"] == house["param1"] and after["rE"] == house["param2"]
        assert after["rG"] == before["rG"]
        verified.append("storage caps: accept only5 coins/7 energy of reported100/80, no gems")

        stamp += 10
        disabled = deepcopy(initial)
        disabled["tSt"] = 0
        before = reset(disabled)
        fail(409, scout_path, {"timestamp": stamp})
        assert read() == before
        verified.append("unfinished tutorial: PvP scout rejected without mutation")

        # This is an acceptance test for a real defect, not a fake PASS.
        # Camp0 has no generators: its native maximum is exactly its HUD coins.
        stamp += 10
        before = reset(initial)
        data = scout()
        assert data["opponentId"] == 900000
        signed(start_path, {"opponentId": data["opponentId"], "timestamp": stamp + 1})
        maximum = camps[0]["coins"]
        bad = report(data["opponentId"], stars=3, coins=maximum + 1, energy=0)
        issue = None
        try:
            signed(stop_path, bad)
        except urllib.error.HTTPError as error:
            assert error.code == 400
            assert read() == before
            boundary = report(data["opponentId"], stars=3, coins=maximum, energy=0)
            signed(stop_path, boundary)
            assert read()["rF"] - before["rF"] == maximum
            verified.append("available loot boundary:449 rejected atomically,448 accepted")
        else:
            after = read()
            assert after["rF"] - before["rF"] == maximum + 1
            issue = {"case": "accepted-more-than-available-loot", "opponentId": data["opponentId"],
                     "nativeMaximumCoins": maximum, "submittedCoins": maximum + 1,
                     "storedFullCoins": data["gameProfile"]["rF"],
                     "creditedCoins": after["rF"] - before["rF"]}
        # Snapshot rewards differ from the account's current XP/production.
        stamp += 10
        ready = deepcopy(initial)
        ready["vBD"].update(vbES=3, vbMS=0, vbSC=0, vbPXL=7,
                           vbPPHC=2500, vbPPHE=0)
        before = reset(ready)
        leaderboard = signed("/api/v1/leaderboards/get", {})["data"]
        for scope in ("global", "local"):
            assert leaderboard[scope][0]["gid"] == account
            assert leaderboard[scope][0]["score"] == before["ra"]
            assert isinstance(leaderboard[scope][0]["username"], str)
        for key in ("rankPercentileGlobal", "rankPercentileLocal", "rankPercentileTeams"):
            assert type(leaderboard[key]) is int
        assert read() == before
        verified.append("leaderboards: integer percentiles, own row, no profile mutation")

        def claim_command(timestamp):
            return [{"cid": 2160, "timestamp": timestamp, "args": [0]}]

        command = claim_command(stamp + 3)
        assert signed("/api/v1/game/command", command)["eC"] == 0
        after = read()
        assert after["rF"] == 4800 and after["rE"] == 5000
        assert (after["vBD"]["vbES"], after["vBD"]["vbTD"],
                after["vBD"]["vbLSSC"], after["vBD"]["vbLSS"]) == (1, 0, 0, 3)
        assert after["vBD"]["vbTE"] == after["lUT"]
        assert after["rG"] == before["rG"]
        assert signed("/api/v1/game/command", command)["eC"] == 0
        assert read() == after
        fail(400, "/api/v1/game/command", claim_command(stamp + 4))
        assert read() == after
        verified.append("VB2160: saved XP7/PPH2500 gives4800/5000, cooldown, retry, second claim rollback")

        stamp += 10
        near_full = deepcopy(ready)
        near_full.update(rF=house["param1"] - 5, rE=house["param2"] - 7)
        before = reset(near_full)
        signed("/api/v1/game/command", claim_command(stamp + 3))
        after = read()
        assert after["rF"] == house["param1"] and after["rE"] == house["param2"]
        assert after["rG"] == before["rG"]
        verified.append("VB2160: storage caps applied independently to both currencies")

        for invalid_field in ({"vbPXL": 62}, {"vbPPHC": 100001}, {"vbES": 2}):
            stamp += 10
            bad_box = deepcopy(ready)
            bad_box["vBD"].update(invalid_field)
            before = reset(bad_box)
            fail(400, "/api/v1/game/command", claim_command(stamp + 3))
            assert read() == before
        verified.append("VB2160: unknown XP/outside production/state2 rejected atomically")

        # Native cooldown0 starts the next box on an actual profile advance.
        stamp += 10
        waiting = deepcopy(initial)
        waiting["vBD"].update(vbES=1, vbTE=0, vbTD=0)
        before = reset(waiting)
        advanced = signed("/api/v1/game/start", {})["data"]["gameProfile"]
        assert advanced["vBD"]["vbES"] == 2
        assert advanced["vBD"]["vbMS"] == 0 and advanced["vBD"]["vbSC"] == 0
        assert advanced["vBD"]["vbLSS"] == 1
        assert advanced["rF"] == before["rF"] and advanced["rE"] == before["rE"]
        verified.append("VB update: waiting -> state2 at zero target without currency reward")

        for item in verified:
            print("PASS", item)
        if issue:
            print("DEFECT", json.dumps(issue, sort_keys=True))
        print(f"RESULT {len(verified)} passing groups, {int(issue is not None)} known defect; disposable DB only")
        return 1 if issue else 0
    finally:
        if process is not None and process.poll() is None:
            process.terminate()
            process.wait(timeout=10)
        log.close()
        temporary.cleanup()


if __name__ == "__main__":
    raise SystemExit(main())

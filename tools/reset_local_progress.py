"""Reset one local game's progress, preserving its account/key and making a backup.

Stop the Android app before running. This is a local maintenance operation;
there is deliberately no remotely callable reset endpoint.
"""
import argparse
from datetime import datetime, timezone, timedelta
import json
from pathlib import Path
import sqlite3
import time

ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--account-id", type=int, required=True)
    args = parser.parse_args()
    if args.account_id <= 0:
        parser.error("account-id must be positive")
    database = ROOT / "runtime/ttc.sqlite3"
    if not database.is_file():
        raise SystemExit("Local database is missing")
    seed = json.loads((ROOT / "runtime/apk-default-profile.json").read_text(encoding="utf-8"))
    if seed["tSt"] != 0 or seed["tSp"] != 0 or len(seed["bls"]) != 3:
        raise SystemExit("Unexpected APK starter profile; reset cancelled")
    conn = sqlite3.connect(database, timeout=30)
    row = conn.execute("SELECT body FROM profiles WHERE account_id=?", [args.account_id]).fetchone()
    if not row:
        raise SystemExit("Selected game has no stored profile; reset cancelled")
    if not conn.execute("SELECT 1 FROM game_keys WHERE account_id=?", [args.account_id]).fetchone():
        raise SystemExit("Selected game has no authentication key; reset cancelled")
    previous = json.loads(row[0])
    for field in ("uN", "bY", "gD"):
        seed[field] = previous[field]
    seed["lUT"] = int(time.time() * 1000)
    seed["pLST"] = seed["lUT"]
    stamp = datetime.now(timezone(timedelta(hours=3))).strftime("%Y%m%d-%H%M%S-%f")
    backup = ROOT / "runtime/backups" / f"before-user-reset-gid{args.account_id}-{stamp}.sqlite3"
    backup.parent.mkdir(parents=True, exist_ok=True)
    with sqlite3.connect(backup) as target:
        conn.backup(target)
    with conn:
        conn.execute("BEGIN IMMEDIATE")
        # These rows are part of progression, not account authentication.
        for table in ("command_batches", "tutorial_battles", "campaign_battles"):
            conn.execute(f"DELETE FROM {table} WHERE account_id=?", [args.account_id])
        conn.execute(
            "UPDATE profiles SET body=?,updated_at=unixepoch() WHERE account_id=?",
            [json.dumps(seed, separators=(",", ":")), args.account_id],
        )
    result = dict(
        account_id=args.account_id,
        backup=str(backup),
        preserved=["account", "authentication key", "name", "birth year", "gender"],
        before={k: previous[k] for k in ("tSt", "tSp", "rG", "rF", "rE", "gEF")},
        after={k: seed[k] for k in ("tSt", "tSp", "rG", "rF", "rE", "gEF")},
    )
    report = ROOT / "analysis/user-progress-reset.json"
    report.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(result, ensure_ascii=False))


if __name__ == "__main__":
    main()

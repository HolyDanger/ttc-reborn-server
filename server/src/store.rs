use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use uuid::Uuid;

pub struct Store {
    connection: Connection,
}

pub struct CampaignBattle {
    pub id: i64,
    pub episode: i64,
    pub mission: i64,
    pub scout_timestamp: u64,
    pub start_timestamp: Option<u64>,
    pub enemy: String,
}

impl Store {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let connection = Connection::open(path)?;
        connection.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS accounts (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 device_key TEXT UNIQUE,
                 created_at INTEGER NOT NULL DEFAULT (unixepoch())
             );
             CREATE TABLE IF NOT EXISTS sessions (
                 token TEXT PRIMARY KEY,
                 account_id INTEGER NOT NULL REFERENCES accounts(id),
                 created_at INTEGER NOT NULL DEFAULT (unixepoch())
             );
             CREATE TABLE IF NOT EXISTS profiles (
                 account_id INTEGER PRIMARY KEY REFERENCES accounts(id),
                 body TEXT NOT NULL,
                 updated_at INTEGER NOT NULL DEFAULT (unixepoch())
             );
             CREATE TABLE IF NOT EXISTS game_keys (
                 account_id INTEGER PRIMARY KEY REFERENCES accounts(id),
                 secret BLOB NOT NULL
             );
             CREATE TABLE IF NOT EXISTS command_batches (
                 account_id INTEGER NOT NULL REFERENCES accounts(id),
                 digest TEXT NOT NULL,
                 PRIMARY KEY(account_id, digest)
             );
             CREATE TABLE IF NOT EXISTS tutorial_battles (
                 account_id INTEGER PRIMARY KEY REFERENCES accounts(id),
                 battle_id TEXT NOT NULL,
                 enemy TEXT NOT NULL,
                 started_at INTEGER NOT NULL,
                 report TEXT
             );
             CREATE TABLE IF NOT EXISTS campaign_battles (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 account_id INTEGER NOT NULL REFERENCES accounts(id),
                 episode INTEGER NOT NULL,
                 mission INTEGER NOT NULL,
                 scout_key TEXT NOT NULL,
                 scout_timestamp INTEGER NOT NULL,
                 start_timestamp INTEGER,
                 enemy TEXT NOT NULL,
                 report TEXT,
                 report_key TEXT,
                 abandoned INTEGER NOT NULL DEFAULT 0,
                 UNIQUE(account_id, scout_key),
                 UNIQUE(account_id, report_key)
             );
             CREATE TABLE IF NOT EXISTS raids (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 account_id INTEGER NOT NULL REFERENCES accounts(id),
                 ts INTEGER NOT NULL,
                 body TEXT NOT NULL
             );",
        )?;
        Ok(Self { connection })
    }

    pub fn register(&mut self, device: Option<&str>) -> rusqlite::Result<(i64, String)> {
        let transaction = self.connection.transaction()?;
        let existing = match device.filter(|s| !s.is_empty()) {
            Some(key) => transaction
                .query_row(
                    "SELECT id FROM accounts WHERE device_key=?1",
                    [key],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?,
            None => None,
        };
        let id = match existing {
            Some(id) => id,
            None => {
                transaction.execute(
                    "INSERT INTO accounts(device_key) VALUES (?1)",
                    [device.filter(|s| !s.is_empty())],
                )?;
                transaction.last_insert_rowid()
            }
        };
        let token = Uuid::new_v4().to_string();
        transaction.execute(
            "INSERT INTO sessions(token,account_id) VALUES (?1,?2)",
            params![token, id],
        )?;
        transaction.commit()?;
        Ok((id, token))
    }

    pub fn account_count(&self) -> rusqlite::Result<i64> {
        self.connection
            .query_row("SELECT count(*) FROM accounts", [], |row| row.get(0))
    }

    pub fn create_game(&mut self, secret: &[u8]) -> rusqlite::Result<i64> {
        let transaction = self.connection.transaction()?;
        transaction.execute("INSERT INTO accounts(device_key) VALUES (NULL)", [])?;
        let id = transaction.last_insert_rowid();
        transaction.execute(
            "INSERT INTO game_keys(account_id,secret) VALUES (?1,?2)",
            params![id, secret],
        )?;
        transaction.commit()?;
        Ok(id)
    }

    pub fn game_key(&self, id: i64) -> rusqlite::Result<Option<Vec<u8>>> {
        self.connection
            .query_row(
                "SELECT secret FROM game_keys WHERE account_id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn load_or_create_profile(&mut self, id: i64, seed: &str) -> rusqlite::Result<String> {
        let transaction = self.connection.transaction()?;
        let existing: Option<String> = transaction
            .query_row(
                "SELECT body FROM profiles WHERE account_id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        let profile = match existing {
            Some(profile) => profile,
            None => {
                transaction.execute(
                    "INSERT INTO profiles(account_id,body) VALUES (?1,?2)",
                    params![id, seed],
                )?;
                seed.to_owned()
            }
        };
        transaction.commit()?;
        Ok(profile)
    }

    pub fn profile(&self, id: i64) -> rusqlite::Result<Option<String>> {
        self.connection
            .query_row(
                "SELECT body FROM profiles WHERE account_id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn tutorial_battle(
        &self,
        id: i64,
    ) -> rusqlite::Result<Option<(String, String, Option<String>)>> {
        self.connection
            .query_row(
                "SELECT battle_id,enemy,report FROM tutorial_battles WHERE account_id=?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
    }

    pub fn begin_tutorial_battle(
        &mut self,
        id: i64,
        battle_id: &str,
        enemy: &str,
        profile: &str,
        timestamp: u64,
    ) -> rusqlite::Result<()> {
        let tx = self.connection.transaction()?;
        tx.execute("INSERT INTO tutorial_battles(account_id,battle_id,enemy,started_at) VALUES (?1,?2,?3,?4)", params![id,battle_id,enemy,timestamp])?;
        tx.execute(
            "UPDATE profiles SET body=?1,updated_at=unixepoch() WHERE account_id=?2",
            params![profile, id],
        )?;
        tx.commit()
    }

    pub fn save_clock_profile(&mut self, id: i64, profile: &str) -> rusqlite::Result<()> {
        self.connection.execute(
            "UPDATE profiles SET body=?1,updated_at=unixepoch() WHERE account_id=?2",
            params![profile, id],
        )?;
        Ok(())
    }

    pub fn campaign_from_scout(
        &self,
        account: i64,
        key: &str,
    ) -> rusqlite::Result<Option<CampaignBattle>> {
        self.connection.query_row("SELECT id,episode,mission,scout_timestamp,start_timestamp,enemy FROM campaign_battles WHERE account_id=?1 AND scout_key=?2",params![account,key], Self::read_campaign).optional()
    }

    fn read_campaign(row: &rusqlite::Row<'_>) -> rusqlite::Result<CampaignBattle> {
        Ok(CampaignBattle {
            id: row.get(0)?,
            episode: row.get(1)?,
            mission: row.get(2)?,
            scout_timestamp: row.get(3)?,
            start_timestamp: row.get(4)?,
            enemy: row.get(5)?,
        })
    }

    pub fn active_campaign(&self, account: i64) -> rusqlite::Result<Option<CampaignBattle>> {
        self.connection.query_row("SELECT id,episode,mission,scout_timestamp,start_timestamp,enemy FROM campaign_battles WHERE account_id=?1 AND report IS NULL AND abandoned=0 ORDER BY id DESC LIMIT 1",[account], Self::read_campaign).optional()
    }

    /// Raids on the player, newest first (JSON bodies of raids::Raid).
    pub fn raids(&self, account: i64) -> rusqlite::Result<Vec<String>> {
        let mut query = self
            .connection
            .prepare("SELECT body FROM raids WHERE account_id=?1 ORDER BY ts DESC LIMIT 50")?;
        let rows = query.query_map([account], |r| r.get(0))?;
        rows.collect()
    }

    /// Finished Challenge battles, newest first: (camp index, start, report, enemy).
    pub fn pvp_reports(
        &self,
        account: i64,
    ) -> rusqlite::Result<Vec<(i64, i64, String, String)>> {
        let mut query = self.connection.prepare(
            "SELECT mission - 1, start_timestamp, report, enemy FROM campaign_battles \
             WHERE account_id=?1 AND episode=0 AND report IS NOT NULL \
             ORDER BY id DESC LIMIT 50",
        )?;
        let rows = query
            .query_map([account], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        rows.collect()
    }

    /// A finished Challenge battle by its start time: (camp index, enemy, report).
    pub fn pvp_battle(
        &self,
        account: i64,
        start: i64,
    ) -> rusqlite::Result<Option<(i64, String, String)>> {
        self.connection
            .query_row(
                "SELECT mission - 1, enemy, report FROM campaign_battles \
                 WHERE account_id=?1 AND episode=0 AND start_timestamp=?2 AND report IS NOT NULL",
                rusqlite::params![account, start],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
    }

    /// Replaces the stored body of the raid at `ts`.
    pub fn update_raid(&mut self, account: i64, ts: u64, body: &str) -> rusqlite::Result<usize> {
        self.connection.execute(
            "UPDATE raids SET body=?3 WHERE account_id=?1 AND ts=?2",
            rusqlite::params![account, ts as i64, body],
        )
    }

    /// Stores a raid together with the profile it changed, atomically.
    pub fn save_raid(
        &mut self,
        account: i64,
        ts: u64,
        body: &str,
        profile: &str,
    ) -> rusqlite::Result<()> {
        let tx = self.connection.transaction()?;
        tx.execute(
            "INSERT INTO raids(account_id, ts, body) VALUES (?1, ?2, ?3)",
            rusqlite::params![account, ts as i64, body],
        )?;
        tx.execute(
            "UPDATE profiles SET body=?2, updated_at=unixepoch() WHERE account_id=?1",
            rusqlite::params![account, profile],
        )?;
        tx.commit()
    }

    /// Challenge scouts so far; episode 0 marks a multiplayer battle.
    pub fn pvp_scouts(&self, account: i64) -> rusqlite::Result<i64> {
        self.connection.query_row(
            "SELECT COUNT(*) FROM campaign_battles WHERE account_id=?1 AND episode=0",
            [account],
            |r| r.get(0),
        )
    }

    pub fn scout_campaign(
        &mut self,
        account: i64,
        ep: i64,
        mission: i64,
        key: &str,
        timestamp: u64,
        enemy: &str,
    ) -> rusqlite::Result<i64> {
        let tx = self.connection.transaction()?;
        tx.execute(
            "UPDATE campaign_battles SET abandoned=1 WHERE account_id=?1 AND report IS NULL",
            [account],
        )?;
        tx.execute("INSERT INTO campaign_battles(account_id,episode,mission,scout_key,scout_timestamp,enemy) VALUES (?1,?2,?3,?4,?5,?6)",params![account,ep,mission,key,timestamp,enemy])?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(id)
    }

    pub fn start_campaign(
        &mut self,
        account: i64,
        id: i64,
        timestamp: u64,
    ) -> rusqlite::Result<()> {
        self.connection.execute("UPDATE campaign_battles SET start_timestamp=COALESCE(start_timestamp,?1) WHERE id=?2 AND account_id=?3 AND report IS NULL AND abandoned=0",params![timestamp,id,account])?;
        Ok(())
    }

    pub fn campaign_from_report(&self, account: i64, key: &str) -> rusqlite::Result<Option<i64>> {
        self.connection
            .query_row(
                "SELECT id FROM campaign_battles WHERE account_id=?1 AND report_key=?2",
                params![account, key],
                |r| r.get(0),
            )
            .optional()
    }

    /// A report's identity remains stored after a later scout. Retrying it can
    /// never finish the new battle or overwrite subsequent profile commands.
    pub fn finish_campaign(
        &mut self,
        account: i64,
        id: i64,
        key: &str,
        report: &str,
        profile: &str,
    ) -> rusqlite::Result<bool> {
        let tx = self.connection.transaction()?;
        let changed = tx.execute("UPDATE campaign_battles SET report_key=?1,report=?2 WHERE id=?3 AND account_id=?4 AND start_timestamp IS NOT NULL AND report IS NULL AND abandoned=0",params![key,report,id,account])?;
        if changed == 0 {
            return Ok(false);
        }
        tx.execute(
            "UPDATE profiles SET body=?1,updated_at=unixepoch() WHERE account_id=?2",
            params![profile, account],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Result and reward share a transaction. A reconnect cannot grant the
    /// same tutorial battle reward a second time.
    pub fn finish_tutorial_battle(
        &mut self,
        id: i64,
        report: &str,
        profile: &str,
    ) -> rusqlite::Result<bool> {
        let tx = self.connection.transaction()?;
        let changed = tx.execute(
            "UPDATE tutorial_battles SET report=?1 WHERE account_id=?2 AND report IS NULL",
            params![report, id],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        tx.execute(
            "UPDATE profiles SET body=?1,updated_at=unixepoch() WHERE account_id=?2",
            params![profile, id],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub fn has_command_batch(&self, id: i64, digest: &str) -> rusqlite::Result<bool> {
        self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM command_batches WHERE account_id=?1 AND digest=?2)",
            params![id, digest],
            |row| row.get(0),
        )
    }

    pub fn save_profile_batch(
        &mut self,
        id: i64,
        profile: &str,
        digest: &str,
    ) -> rusqlite::Result<bool> {
        let transaction = self.connection.transaction()?;
        let inserted = transaction.execute(
            "INSERT OR IGNORE INTO command_batches(account_id,digest) VALUES (?1,?2)",
            params![id, digest],
        )?;
        if inserted == 0 {
            return Ok(false);
        }
        let changed = transaction.execute(
            "UPDATE profiles SET body=?1, updated_at=unixepoch() WHERE account_id=?2",
            params![profile, id],
        )?;
        if changed != 1 {
            return Ok(false);
        }
        transaction.commit()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_campaign_attempts_commit_once_and_preserve_later_commands() {
        let mut s = Store::open(Path::new(":memory:")).unwrap();
        let a = s.create_game(&[1; 32]).unwrap();
        let b = s.create_game(&[2; 32]).unwrap();
        s.load_or_create_profile(a, "initial").unwrap();
        s.load_or_create_profile(b, "other").unwrap();
        let first = s
            .scout_campaign(a, 1, 2, "scout-a", 100, "enemy-a")
            .unwrap();
        assert!(
            !s.finish_campaign(a, first, "report-a", "report", "unstarted")
                .unwrap()
        );
        s.start_campaign(a, first, 101).unwrap();
        s.start_campaign(a, first, 102).unwrap();
        assert_eq!(
            s.active_campaign(a).unwrap().unwrap().start_timestamp,
            Some(101)
        );
        assert!(
            s.finish_campaign(a, first, "report-a", "report", "won")
                .unwrap()
        );
        s.save_profile_batch(a, "later-command", "command").unwrap();
        let second = s
            .scout_campaign(a, 1, 3, "scout-b", 200, "enemy-b")
            .unwrap();
        assert_ne!(first, second);
        assert_eq!(s.campaign_from_report(a, "report-a").unwrap(), Some(first));
        assert_eq!(s.campaign_from_report(b, "report-a").unwrap(), None);
        assert!(
            !s.finish_campaign(a, first, "retry", "report", "duplicate-reward")
                .unwrap()
        );
        assert!(
            !s.finish_campaign(b, second, "wrong-account", "report", "bad")
                .unwrap()
        );
        assert_eq!(s.profile(a).unwrap().unwrap(), "later-command");
        assert_eq!(s.profile(b).unwrap().unwrap(), "other");
        assert_eq!(s.active_campaign(a).unwrap().unwrap().id, second);
        assert_eq!(
            s.campaign_from_scout(a, "scout-a").unwrap().unwrap().enemy,
            "enemy-a"
        );
        let third = s
            .scout_campaign(a, 1, 3, "scout-c", 300, "enemy-c")
            .unwrap();
        s.start_campaign(a, second, 301).unwrap();
        assert!(
            !s.finish_campaign(a, second, "abandoned", "report", "bad")
                .unwrap()
        );
        assert_eq!(s.active_campaign(a).unwrap().unwrap().id, third);
    }

    #[test]
    fn battle_result_and_reward_commit_once_even_after_later_commands() {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let id = store.create_game(&[7; 32]).unwrap();
        store.load_or_create_profile(id, r#"{"rF":100}"#).unwrap();
        store
            .begin_tutorial_battle(id, "first", "{}", r#"{"rF":100}"#, 1)
            .unwrap();
        assert!(
            store
                .finish_tutorial_battle(id, "result", r#"{"rF":160}"#)
                .unwrap()
        );
        store
            .save_profile_batch(id, r#"{"rF":110}"#, "later")
            .unwrap();
        assert!(
            !store
                .finish_tutorial_battle(id, "duplicate", r#"{"rF":220}"#)
                .unwrap()
        );
        assert_eq!(store.profile(id).unwrap().unwrap(), r#"{"rF":110}"#);
        assert_eq!(
            store.tutorial_battle(id).unwrap().unwrap().2,
            Some("result".into())
        );
    }

    #[test]
    fn retried_command_batch_does_not_replace_profile_again() {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let first = store.create_game(&[1u8; 32]).unwrap();
        let second = store.create_game(&[2u8; 32]).unwrap();
        store.load_or_create_profile(first, r#"{"tSp":0}"#).unwrap();
        store
            .load_or_create_profile(second, r#"{"tSp":0}"#)
            .unwrap();
        assert!(
            store
                .save_profile_batch(first, r#"{"tSp":2}"#, "batch")
                .unwrap()
        );
        assert!(
            !store
                .save_profile_batch(first, r#"{"tSp":4}"#, "batch")
                .unwrap()
        );
        assert_eq!(store.profile(first).unwrap().unwrap(), r#"{"tSp":2}"#);
        assert!(!store.has_command_batch(second, "batch").unwrap());
        assert_eq!(store.profile(second).unwrap().unwrap(), r#"{"tSp":0}"#);
    }

    #[test]
    fn devices_are_isolated_and_known_device_retains_account() {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let a = store.register(Some("device-a")).unwrap();
        let b = store.register(Some("device-b")).unwrap();
        let a_again = store.register(Some("device-a")).unwrap();
        assert_ne!(a.0, b.0);
        assert_ne!(a.1, b.1);
        assert_eq!(a.0, a_again.0);
        assert_ne!(a.1, a_again.1);
        assert_eq!(store.account_count().unwrap(), 2);
    }

    #[test]
    fn accounts_survive_reopening_database() {
        let path = std::env::temp_dir().join(format!("ttc-{}.db", Uuid::new_v4()));
        let first = Store::open(&path)
            .unwrap()
            .register(Some("persistent-device"))
            .unwrap()
            .0;
        let second = Store::open(&path)
            .unwrap()
            .register(Some("persistent-device"))
            .unwrap()
            .0;
        assert_eq!(first, second);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn initial_profiles_are_separate_and_seed_does_not_replace_saved_data() {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let first = store.create_game(&[1u8; 32]).unwrap();
        let second = store.create_game(&[2u8; 32]).unwrap();
        assert_eq!(
            store
                .load_or_create_profile(first, r#"{"camp":"first"}"#)
                .unwrap(),
            r#"{"camp":"first"}"#
        );
        assert_eq!(
            store
                .load_or_create_profile(second, r#"{"camp":"second"}"#)
                .unwrap(),
            r#"{"camp":"second"}"#
        );
        assert_eq!(
            store
                .load_or_create_profile(first, r#"{"camp":"replacement"}"#)
                .unwrap(),
            r#"{"camp":"first"}"#
        );
        assert_ne!(
            store.game_key(first).unwrap(),
            store.game_key(second).unwrap()
        );
    }
}

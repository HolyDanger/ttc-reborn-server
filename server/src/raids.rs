//! Raids on the player's camp while away. A local server has no other
//! players, so the attackers are the reconstructed Challenge camps. When and
//! how a raid goes is this server's rule (the original backend decided it and
//! is not in the APK); what a raid does to the defender follows the client's
//! defender branch of GameProfile::OnBattleEndAftermath (0x512f28..0x51356c).
use crate::{buildings, commands::CommandError, pvp};
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Local rules: at most one raid per login, after an hour away, eight hours
/// after the previous raid, outside a shield, with this chance.
const MIN_AWAY_MS: u64 = 3_600_000;
const COOLDOWN_MS: u64 = 8 * 3_600_000;
const CHANCE: f64 = 0.6;
/// Shield after a raid by stars (local rule; the client grants none itself).
const SHIELD_MS: [u64; 4] = [0, 4 * 3_600_000, 8 * 3_600_000, 12 * 3_600_000];

/// One raid as stored by the server.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Raid {
    pub ts: u64,
    pub camp: usize,
    pub attacker_rank: i64,
    pub stars: i64,
    pub percent: i64,
    pub coins: i64,
    pub energy: i64,
    pub rank_delta: i64,
    /// The player has scouted this attacker for revenge.
    #[serde(default)]
    pub revenged: bool,
    /// (building id, amount) taken from generators.
    #[serde(default)]
    pub generators: Vec<(i64, i64)>,
}

fn integer(value: &Value) -> Result<i64, CommandError> {
    value.as_i64().ok_or(CommandError::Invalid)
}

/// Decides whether a raid happened between the previous session (lUT before
/// this login) and now, and if so rolls its outcome.
pub fn roll(
    profile: &Value,
    now: u64,
    last_raid: Option<u64>,
    rng: &mut impl Rng,
) -> Result<Option<Raid>, CommandError> {
    if profile["tSt"] != 1 || pvp::camp_count() == 0 {
        return Ok(None);
    }
    let away_since = profile["lUT"].as_u64().ok_or(CommandError::Invalid)?;
    let shield_end = profile["sE"].as_u64().unwrap_or(0);
    let earliest = away_since
        .max(shield_end)
        .max(last_raid.map_or(0, |t| t + COOLDOWN_MS));
    if now < away_since + MIN_AWAY_MS || earliest >= now || !rng.gen_bool(CHANCE) {
        return Ok(None);
    }
    let ts = rng.gen_range(earliest..now);
    let camp = rng.gen_range(0..pvp::camp_count());
    let (_, _, factor, _) = pvp::camp(camp).ok_or(CommandError::Invalid)?;
    let rank = integer(&profile["ra"])?;
    let attacker_rank = ((rank as f64 * factor).round() as i64).max(20);
    let stars = match rng.gen_range(0..100) {
        0..30 => 0,
        30..60 => 1,
        60..85 => 2,
        _ => 3,
    };
    let percent = match stars {
        0 => rng.gen_range(10..50),
        1 => rng.gen_range(50..70),
        2 => rng.gen_range(70..100),
        _ => 100,
    };
    // GetStorageStealFactor 0x4001c4: 0.2 below Treehouse 6, else 0.15 of
    // each storage; the share actually taken grows with the destruction.
    let factor = if buildings::building_level(profile, 0)? < 6 {
        0.2f32
    } else {
        0.15f32
    };
    let loot = |field: &str| -> Result<i64, CommandError> {
        let stealable = (integer(&profile[field])?.max(0) as f32 * factor).round();
        Ok((stealable * percent as f32 / 100.0).round() as i64)
    };
    // AdjustCampResourcesForDefending 0x511fe4: 0.4 of each generator's
    // uncollected output (GeneralParameters generator fraction), also scaled
    // by the destruction.
    let mut generators = Vec::new();
    for (i, b) in profile["bls"]
        .as_array()
        .ok_or(CommandError::Invalid)?
        .iter()
        .enumerate()
    {
        let stock = buildings::generator_stock(profile, i, ts)?;
        let taken = (stock as f32 * 0.4f32 * percent as f32 / 100.0).round() as i64;
        if taken > 0 {
            generators.push((integer(&b["id"])?, taken));
        }
    }
    // CalculateNewRankForDefender 0x542e9c: the attacker's change, reversed.
    let rank_delta = -pvp::rank_delta(attacker_rank, rank, stars);
    Ok(Some(Raid {
        ts,
        camp,
        attacker_rank,
        stars,
        percent,
        coins: loot("rF")?,
        energy: loot("rE")?,
        rank_delta,
        revenged: false,
        generators,
    }))
}

/// `roll` behind an on/off switch.
pub fn roll_if(
    enabled: bool,
    profile: &Value,
    now: u64,
    last_raid: Option<u64>,
    rng: &mut impl Rng,
) -> Result<Option<Raid>, CommandError> {
    if !enabled {
        return Ok(None);
    }
    roll(profile, now, last_raid, rng)
}

/// The defender's side of OnBattleEndAftermath: wAC (+0xb4) counts the
/// attack, the rank moves (never below 20) with xM = trunc(ra + 0.04 xB) / 4,
/// TakeFood/TakeEnergy remove the loot, and a held defense counts for quest
/// type 9 with "defense" (0x5134e8). Then the local shield applies.
pub fn apply(profile: &mut Value, raid: &Raid) -> Result<(), CommandError> {
    let attacks = integer(&profile["gSs"]["wAC"])?;
    profile["gSs"]["wAC"] = (attacks + 1).into();
    let rank = (integer(&profile["ra"])? + raid.rank_delta).max(20);
    profile["ra"] = rank.into();
    let xb = integer(&profile["xB"])?;
    profile["xM"] = ((rank as f32 + 0.04f32 * xb as f32) as i64 / 4).into();
    for (field, amount) in [("rF", raid.coins), ("rE", raid.energy)] {
        let balance = integer(&profile[field])?;
        profile[field] = (balance - amount).max(0).into();
    }
    for &(id, amount) in &raid.generators {
        let i = profile["bls"]
            .as_array()
            .ok_or(CommandError::Invalid)?
            .iter()
            .position(|b| b["id"] == id);
        if let Some(i) = i {
            buildings::take_from_generator(profile, i, amount, raid.ts)?;
        }
    }
    if raid.stars == 0 {
        crate::quests::increase(profile, 9, 1, 0, "defense")?;
    }
    let flags = integer(&profile["gEF"])?;
    profile["gEF"] = (flags | 2).into();
    let shield = SHIELD_MS[raid.stars as usize];
    if shield > 0 {
        let current = profile["sE"].as_u64().unwrap_or(0);
        profile["sE"] = current.max(raid.ts + shield).into();
    }
    Ok(())
}

/// A defenseLog entry for GameManager::Received_ReplayList_Log 0x4292c4
/// (types from its cJSON reads; names are obfuscated like uN). iA 0 marks a
/// defense, so newer entries than lastAccessed raise the raid message
/// (0x42addc..0x42ae48). uLs/usS/uL and pLs/pA/pU must all be present with
/// equal lengths (0x429f54, 0x42ac98 stop the parser otherwise). rA 0 greys
/// out the replay button (CreateGUIForTab 0x6753b0); r marks a revenge taken
/// (SetRevengeButtonVisibility 0x675bd8). w is the owner's win, so a defense
/// held against 0 stars (SetBattleOutcome 0x675ae0). Revenge needs cC 1, iAc 0,
/// sE 0 and bM other than 1 (0x675c04, 0x675ca8). c 0: no defense reward taken.
pub fn entry(raid: &Raid, profile: &Value, god_md5: &str) -> Result<Value, CommandError> {
    let (name, _, _, level) = pvp::camp(raid.camp).ok_or(CommandError::Invalid)?;
    Ok(serde_json::json!({
        "rI": raid.ts,
        "rU": "",
        "ts": raid.ts,
        "n": profile["uN"],
        "oId": pvp::opponent_id(raid.camp),
        "oN": crate::crypto::profile_name(name),
        "aOId": "",
        "w": i64::from(raid.stars == 0),
        "ssU": raid.stars,
        "rsG": raid.coins + generator_total(raid, profile, 6),
        "enG": raid.energy + generator_total(raid, profile, 17),
        "uLs": vec![0; 10],
        "usS": vec![0; 10],
        "uL": vec![0; 10],
        "rD": raid.rank_delta,
        "oRD": -raid.rank_delta,
        "xL": crate::commands::xp_level(profile)?,
        "oXL": level,
        "c": 0,
        "bT": 1,
        "bM": 0,
        "r": i64::from(raid.revenged),
        "iAc": 0,
        "sE": 0,
        "gPV": 1,
        "cV": "1.8.16",
        "rA": 0,
        "aGMD5": god_md5,
        "dGMD5": god_md5,
        "iA": 0,
        "rSFCGs": generator_total(raid, profile, 6),
        "rSFEGs": generator_total(raid, profile, 17),
        "cC": 1,
        "pLs": vec![0; 4],
        "pA": vec![0; 4],
        "pU": vec![0; 4],
        "hTU": 100,
        "hL": 0,
        "hD": 0,
        "hAUC": 0,
    }))
}

/// An attackLog entry for one of the player's own Challenge battles: the
/// same record with iA 1 (Your Attack, no revenge) and w the player's win.
/// The medal change is not stored with the report; pvp::complete took it from
/// the scouted camp's rank (enemy.ra = attacker rank × the camp's factor), so
/// it is recomputed from that. The client's own recording (report.replay)
/// makes the replay available (rA 1, battle/replay/load with rI as replayId).
pub fn attack_entry(
    camp: usize,
    ts: u64,
    report: &Value,
    enemy: &Value,
    profile: &Value,
    god_md5: &str,
) -> Result<Value, CommandError> {
    let (_, _, factor, _) = pvp::camp(camp).ok_or(CommandError::Invalid)?;
    let defender = enemy["ra"].as_i64().ok_or(CommandError::Invalid)?;
    let attacker = (defender as f64 / factor).round() as i64;
    let raid = Raid {
        ts,
        camp,
        attacker_rank: 0,
        stars: report["starsUnlocked"]
            .as_i64()
            .ok_or(CommandError::Invalid)?,
        percent: report["percentageDestroyed"].as_i64().unwrap_or(0),
        coins: report["resourcesGathered"].as_i64().unwrap_or(0),
        energy: report["energyGathered"].as_i64().unwrap_or(0),
        rank_delta: 0,
        revenged: false,
        generators: Vec::new(),
    };
    let delta = pvp::rank_delta(attacker, defender, raid.stars);
    let mut e = entry(&raid, profile, god_md5)?;
    e["iA"] = 1.into();
    e["w"] = i64::from(report["won"] == true).into();
    e["rD"] = delta.into();
    e["oRD"] = (-delta).into();
    e["cC"] = 0.into();
    let replayable = report["replay"].as_str().is_some_and(|r| !r.is_empty());
    e["rA"] = i64::from(replayable).into();
    Ok(e)
}

/// Amount taken from generators of one kind (6 coins, 17 energy).
fn generator_total(raid: &Raid, profile: &Value, kind: i64) -> i64 {
    raid.generators
        .iter()
        .filter(|(id, _)| {
            profile["bls"]
                .as_array()
                .is_some_and(|bls| bls.iter().any(|b| b["id"] == *id && b["ty"] == kind))
        })
        .map(|(_, amount)| amount)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{SeedableRng, rngs::StdRng};

    fn player() -> Value {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        p["tSt"] = 1.into();
        p["lUT"] = 1_000_000.into();
        p["sE"] = 0.into();
        p["rF"] = 5000.into();
        p["rE"] = 4000.into();
        p
    }

    #[test]
    fn raids_also_take_from_uncollected_generators() {
        let mut p = player();
        p["bls"].as_array_mut().unwrap().push(
            serde_json::json!({"id":60,"ty":6,"l":0,"s":0,"sS":0,"x":450,"y":950,"ts":0,"tsD":0}),
        );
        for seed in 0..50 {
            let mut rng = StdRng::seed_from_u64(seed);
            let Some(raid) = roll(&p, 90_000_000, None, &mut rng).unwrap() else {
                continue;
            };
            let stock = buildings::generator_stock(&p, 3, raid.ts).unwrap();
            let (id, taken) = raid.generators[0];
            assert_eq!(id, 60);
            assert!(taken > 0 && taken as f32 <= stock as f32 * 0.4 + 1.0);
            let mut after = p.clone();
            apply(&mut after, &raid).unwrap();
            assert!(buildings::generator_stock(&after, 3, raid.ts).unwrap() < stock);
            assert_eq!(entry(&raid, &after, "").unwrap()["rSFCGs"], taken);
            return;
        }
        panic!("no raid rolled");
    }

    #[test]
    fn generator_theft_counts_from_the_capped_stock_at_raid_time() {
        // reviewer's counterexample: Candy Factory l0 (900/h, cap 700) idle for
        // 10 h, then a 100% raid takes 0.4 of 700 = 280.
        let mut p = player();
        p["bls"].as_array_mut().unwrap().push(
            serde_json::json!({"id":60,"ty":6,"l":0,"s":0,"sS":0,"x":450,"y":950,"ts":0,"tsD":0}),
        );
        let raid_ts = 36_000_000;
        assert_eq!(buildings::generator_stock(&p, 3, raid_ts).unwrap(), 700);
        let raid = Raid {
            ts: raid_ts,
            camp: 0,
            attacker_rank: 440,
            stars: 3,
            percent: 100,
            coins: 0,
            energy: 0,
            rank_delta: -10,
            revenged: false,
            generators: vec![(60, 280)],
        };
        apply(&mut p, &raid).unwrap();
        assert_eq!(buildings::generator_stock(&p, 3, raid_ts).unwrap(), 420);
        // Output regrows from the raid: one more hour adds 900, capped at 700.
        assert_eq!(
            buildings::generator_stock(&p, 3, raid_ts + 600_000).unwrap(),
            570
        );
        assert_eq!(
            buildings::generator_stock(&p, 3, raid_ts + 3_600_000).unwrap(),
            700
        );
        // The HUD total includes the generator share.
        assert_eq!(entry(&raid, &p, "").unwrap()["rsG"], 280);
    }

    #[test]
    fn own_challenge_battles_become_attack_entries() {
        let report = serde_json::json!({"won":true,"starsUnlocked":3,"resourcesGathered":448,"energyGathered":376,"percentageDestroyed":100,"opponentId":900000});
        let (_, _, factor, _) = pvp::camp(0).unwrap();
        let defender = (500.0 * factor).round() as i64;
        let enemy = serde_json::json!({"ra": defender});
        let e = attack_entry(0, 7_000_000, &report, &enemy, &player(), "md5").unwrap();
        // The medals the win gave a 500-rank attacker against this camp.
        let won = pvp::rank_delta(500, defender, 3);
        assert!(won > 0);
        assert_eq!((e["rD"].clone(), e["oRD"].clone()), (won.into(), (-won).into()));
        assert_eq!(
            (e["iA"].clone(), e["w"].clone(), e["ssU"].clone()),
            (1.into(), 1.into(), 3.into())
        );
        assert_eq!(
            (e["rsG"].clone(), e["enG"].clone()),
            (448.into(), 376.into())
        );
        assert_eq!(e["oId"], 900000);
    }

    #[test]
    fn log_entries_carry_every_field_the_client_requires() {
        let p = player();
        let raid = Raid {
            ts: 5_000_000,
            camp: 0,
            attacker_rank: 440,
            stars: 2,
            percent: 80,
            coins: 400,
            energy: 300,
            rank_delta: -12,
            revenged: false,
            generators: Vec::new(),
        };
        let e = entry(&raid, &p, "md5").unwrap();
        for key in ["rI", "ts", "oId", "sE"] {
            assert!(e[key].is_i64(), "{key}");
        }
        for key in ["rU", "oN", "aOId", "cV", "aGMD5", "dGMD5"] {
            assert!(e[key].is_string(), "{key}");
        }
        for key in [
            "w", "ssU", "rsG", "enG", "rD", "oRD", "xL", "oXL", "c", "bT", "bM", "r", "iAc", "gPV",
            "rA", "iA", "rSFCGs", "rSFEGs", "cC",
        ] {
            assert!(e[key].is_i64(), "{key}");
        }
        assert_eq!(e["iA"], 0, "a defense raises the raid message");
        assert_eq!(e["r"], 0, "revenge still possible");
        assert_eq!(e["w"], 0, "two stars: the defense was lost");
        assert_eq!(
            (e["cC"].clone(), e["bM"].clone(), e["sE"].clone()),
            (1.into(), 0.into(), 0.into())
        );
        for key in ["uLs", "usS", "uL"] {
            assert_eq!(e[key].as_array().unwrap().len(), 10, "{key}");
        }
        for key in ["pLs", "pA", "pU"] {
            assert_eq!(e[key].as_array().unwrap().len(), 4, "{key}");
        }
    }

    #[test]
    fn no_raid_soon_after_playing_inside_a_shield_or_during_the_tutorial() {
        let mut rng = StdRng::seed_from_u64(1);
        let p = player();
        assert_eq!(
            roll(&p, 1_000_000 + MIN_AWAY_MS - 1, None, &mut rng).unwrap(),
            None
        );
        let mut shielded = p.clone();
        shielded["sE"] = 100_000_000u64.into();
        assert_eq!(roll(&shielded, 50_000_000, None, &mut rng).unwrap(), None);
        let mut cooled = p.clone();
        cooled["lUT"] = 0.into();
        assert_eq!(
            roll(&cooled, 20_000_000, Some(19_000_000), &mut rng).unwrap(),
            None
        );
        let mut tutorial = p.clone();
        tutorial["tSt"] = 0.into();
        assert_eq!(roll(&tutorial, 90_000_000, None, &mut rng).unwrap(), None);
    }

    #[test]
    fn raids_take_a_share_of_storage_and_move_rank_and_counters() {
        let p = player();
        let mut seen = [false; 4];
        for seed in 0..200 {
            let mut rng = StdRng::seed_from_u64(seed);
            let Some(raid) = roll(&p, 90_000_000, None, &mut rng).unwrap() else {
                continue;
            };
            seen[raid.stars as usize] = true;
            assert!(raid.ts >= 1_000_000 && raid.ts < 90_000_000);
            // At most 20% of 5000 coins / 4000 energy below Treehouse 6.
            assert!(raid.coins <= 1000 && raid.energy <= 800);
            assert_eq!(raid.stars == 3, raid.percent == 100);
            assert_eq!(raid.rank_delta > 0, raid.stars == 0);
            let mut after = p.clone();
            apply(&mut after, &raid).unwrap();
            assert_eq!(after["rF"], 5000 - raid.coins);
            assert_eq!(after["gSs"]["wAC"], p["gSs"]["wAC"].as_i64().unwrap() + 1);
            assert_eq!(
                after["ra"],
                (p["ra"].as_i64().unwrap() + raid.rank_delta).max(20)
            );
            let shielded = after["sE"].as_u64().unwrap() > raid.ts;
            assert_eq!(shielded, raid.stars > 0);
        }
        assert_eq!(seen, [true; 4]);
    }
}

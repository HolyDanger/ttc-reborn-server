//! Challenge (multiplayer) battles. A local server has no live opponents, so
//! the camps are other players' 2018 camps reconstructed from video scout
//! frames (data/pvp-camps.json). Medals follow the APK's rank formula.
use crate::{campaign, commands::CommandError, crypto};
use serde::Deserialize;
use serde_json::Value;
use std::sync::LazyLock;

/// Opponent IDs of reconstructed camps, far above local account IDs.
pub const OPPONENT_BASE: i64 = 900_000;

#[derive(Deserialize)]
struct Camps {
    camps: Vec<Camp>,
}

#[derive(Deserialize)]
struct Camp {
    #[serde(flatten)]
    layout: campaign::Layout,
    coins: i64,
    energy: i64,
    /// Defender/attacker rank ratio implied by the medals the video showed.
    #[serde(rename = "rankFactor")]
    rank_factor: f64,
    #[serde(rename = "playerLevel")]
    player_level: i64,
}

static CAMPS: LazyLock<Camps> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/pvp-camps.json")).expect("video PvP camps")
});

/// Camps at most one Treehouse level above the player's, nearest level first.
/// Each new scout (Next Camp included) moves on to the following camp.
pub fn choose(profile: &Value, scouted: i64) -> Result<usize, CommandError> {
    let level = crate::buildings::building_level(profile, 0)?;
    let camps = &CAMPS.camps;
    let mut order: Vec<usize> = (0..camps.len())
        .filter(|&i| camps[i].layout.house_level <= level + 1)
        .collect();
    if order.is_empty() {
        order = (0..camps.len()).collect();
    }
    order.sort_by_key(|&i| ((camps[i].layout.house_level - level).abs(), i));
    Ok(order[scouted.rem_euclid(order.len() as i64) as usize])
}

/// Name, Treehouse level, rank factor and XP level of a reconstructed camp,
/// for raids by the same camps on the player.
pub fn camp(index: usize) -> Option<(&'static str, i64, f64, i64)> {
    CAMPS.camps.get(index).map(|c| {
        (
            c.layout.name.as_str(),
            c.layout.house_level,
            c.rank_factor,
            c.player_level,
        )
    })
}

pub fn camp_count() -> usize {
    CAMPS.camps.len()
}

pub fn opponent_id(index: usize) -> i64 {
    OPPONENT_BASE + index as i64
}

pub fn opponent(
    seed: &Value,
    profile: &Value,
    index: usize,
    now: u64,
) -> Result<Value, CommandError> {
    if profile["tSt"] != 1 {
        return Err(CommandError::Invalid);
    }
    let camp = CAMPS.camps.get(index).ok_or(CommandError::Invalid)?;
    // AdjustCampResourcesForDefending 0x511fe4 shows a defender below
    // Treehouse 6 with 0.2 of its resources (GeneralParameters +0x50 = 0.2,
    // level factors 1.0); the stored amounts give back the loot the HUD showed.
    let mut enemy = campaign::battle_profile(seed, profile, now, camp.coins * 5, camp.energy * 5);
    enemy["uN"] = crypto::profile_name(&camp.layout.name).into();
    let rank = profile["ra"].as_i64().ok_or(CommandError::Invalid)?;
    enemy["ra"] = ((rank as f64 * camp.rank_factor).round() as i64).into();
    campaign::place(&mut enemy, &camp.layout)?;
    // Freshly collected generators: the HUD loot is the storages' share only.
    for b in enemy["bls"].as_array_mut().ok_or(CommandError::Invalid)? {
        if matches!(b["ty"].as_i64(), Some(6 | 17)) {
            b["ts"] = now.into();
        }
    }
    Ok(enemy)
}

/// Rank::CalculateNewRankForAttacker 0x542ba8 and RoundAndLimit 0x542dcc, f32
/// as in the client. The built-in GOD has version 7455 (>= 0xd2f), so the
/// defender's rank is clamped to GeneralParameters +0x34/+0x38 of the
/// attacker's: 0.65 (InitFromCode 0x44aa6c) .. 1.2 (s10 from 0x441f5c), not the
/// 0.8..1.2 fallback. A win gives stars/3 of 5..20 medals and a loss -20..-5
/// (GeneralParameters 5, 20, -20, -5).
pub fn rank_delta(attacker: i64, defender: i64, stars: i64) -> i64 {
    let (a, d) = (attacker as f32, defender as f32);
    let (lo, hi) = (0.65f32 * a, 1.2f32 * a);
    let t = d.min(hi).max(lo) - lo;
    let width = (1.2f32 - 0.65f32) * a;
    let raw = if stars > 0 {
        stars as f32 * (0.333_333_34f32 * (t * 15.0 / width + 5.0))
    } else {
        t * 15.0 / width - 20.0
    };
    let limited = if raw > 0.0 && raw < 1.0 {
        1.0
    } else if raw > -1.0 && raw < 0.0 {
        -1.0
    } else {
        raw.clamp(-20.0, 20.0)
    };
    (limited + 0.5).floor() as i64
}

pub fn complete(
    profile: &Value,
    report: &Value,
    enemy: &Value,
    index: usize,
) -> Result<Value, CommandError> {
    if profile["tSt"] != 1 || report["opponentId"].as_i64() != Some(opponent_id(index)) {
        return Err(CommandError::Invalid);
    }
    let won = report["won"].as_bool().ok_or(CommandError::Invalid)?;
    let percent = report["percentageDestroyed"]
        .as_u64()
        .filter(|n| *n <= 100)
        .ok_or(CommandError::Invalid)?;
    let stars = report["starsUnlocked"]
        .as_i64()
        .filter(|n| (0..=3).contains(n))
        .ok_or(CommandError::Invalid)?;
    if won != (stars > 0) || (percent == 100 && stars != 3) {
        return Err(CommandError::Invalid);
    }
    // AdjustCampResourcesForDefending 0x511fe4 leaves the attacker only the
    // storage share (GetStorageStealFactor 0x4001c4: 0.2 below Treehouse 6,
    // else 0.15; FCVTAS rounding). Generators were just collected (ts = now).
    let factor = if crate::buildings::building_level(enemy, 0)? < 6 {
        0.2f32
    } else {
        0.15f32
    };
    let loot = |field: &str, limit: &str| {
        let stored = enemy[limit].as_i64().ok_or(CommandError::Invalid)?;
        let max = (stored as f32 * factor).round() as i64;
        report[field]
            .as_i64()
            .filter(|n| (0..=max).contains(n))
            .ok_or(CommandError::Invalid)
    };
    let (coins, energy) = (
        loot("resourcesGathered", "rF")?,
        loot("energyGathered", "rE")?,
    );
    let mut updated = profile.clone();
    campaign::attack_aftermath(&mut updated, coins, energy)?;
    crate::heroes::battle_used(&mut updated, report)?;
    // OnBattleEndAftermath 0x513a40..0x513d48 for battle types 1/4/100.
    crate::quests::increase(&mut updated, 1, 1, 0, "")?;
    if won {
        crate::quests::increase(&mut updated, 9, 1, 0, "attack")?;
    }
    if stars > 0 {
        // ProcessStarsUnlockedInBattle 0x50636c.
        crate::quests::increase(&mut updated, 17, stars, 0, "")?;
    }
    // Attacking shortens the player's own shield by GeneralParameters +0x94
    // (7200 s in InitFromCode).
    let shield = updated["sE"].as_i64().ok_or(CommandError::Invalid)?;
    updated["sE"] = (shield - 7_200_000).max(0).into();
    let level = crate::buildings::building_level(&updated, 0)?;
    let attacked = updated["aTL"].as_i64().ok_or(CommandError::Invalid)?;
    updated["aTL"] = (attacked | 1 << level).into();
    let rank = updated["ra"].as_i64().ok_or(CommandError::Invalid)?;
    let defender = enemy["ra"].as_i64().ok_or(CommandError::Invalid)?;
    // GameProfile::UpdateRank 0x514664 never lets the rank fall below 20 and
    // derives xM = trunc(1.0 * ra + 0.04 * xB) / 4 (GeneralParameters +0x2c/+0x30).
    let rank = (rank + rank_delta(rank, defender, stars)).max(20);
    updated["ra"] = rank.into();
    let xb = updated["xB"].as_i64().ok_or(CommandError::Invalid)?;
    updated["xM"] = ((rank as f32 + 0.04f32 * xb as f32) as i64 / 4).into();
    if updated["tSt"] == 1 {
        let flags = updated["gEF"].as_i64().ok_or(CommandError::Invalid)?;
        updated["gEF"] = (flags | 8 | 2).into();
    }
    crate::victory_box::update(&mut updated)?;
    crate::victory_box::battle_ended(&mut updated, stars)?;
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rank_delta_follows_the_built_in_range() {
        // The 2018 videos (MGD Part 4) showed 8/-17 .. 19/-6 for these camps,
        // which fits the remote GOD's 0.8..1.2; this client's own 0.65..1.2
        // gives the values below, and its HUD is what the player sees.
        for (factor, win, loss) in [
            (0.88, 11, -14),
            (0.96, 13, -12),
            (1.147, 19, -6),
            (1.173, 19, -6),
        ] {
            let defender = (500.0f64 * factor).round() as i64;
            assert_eq!(rank_delta(500, defender, 3), win);
            assert_eq!(rank_delta(500, defender, 0), loss);
        }
        assert_eq!(rank_delta(500, 100, 1), 2);
        assert_eq!(rank_delta(500, 5000, 3), 20);
        assert_eq!(rank_delta(500, 100, 0), -20);
    }

    fn player() -> Value {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        p["tSt"] = 1.into();
        p
    }

    #[test]
    fn every_camp_is_valid_and_scouting_walks_through_nearby_levels() {
        for (i, camp) in CAMPS.camps.iter().enumerate() {
            let house: Vec<_> = camp.layout.buildings.iter().filter(|b| b.ty == 0).collect();
            assert_eq!(house.len(), 1, "{}", camp.layout.name);
            let enemy = opponent(&player(), &player(), i, 1000).unwrap();
            assert_eq!(
                enemy["bls"].as_array().unwrap().len(),
                camp.layout.buildings.len()
            );
        }
        let p = player();
        let first: Vec<usize> = (0..3).map(|n| choose(&p, n).unwrap()).collect();
        assert_eq!(
            first[0], 0,
            "a level-0 Treehouse meets Hidden Camp 164 first"
        );
        assert!(
            first
                .iter()
                .all(|&i| CAMPS.camps[i].layout.house_level <= 1)
        );
        assert_ne!(first[0], first[1]);
    }

    #[test]
    fn result_credits_capped_loot_and_medals_without_touching_the_army() {
        let p = player();
        let enemy = opponent(&p, &p, 0, 1000).unwrap();
        let report = |stars: i64, coins: i64| json!({"opponentId":opponent_id(0),"won":stars>0,"starsUnlocked":stars,"percentageDestroyed":if stars==3 {100} else {40},"resourcesGathered":coins,"energyGathered":10});
        assert_eq!(enemy["rF"], 448 * 5);
        let won = complete(&p, &report(3, 200), &enemy, 0).unwrap();
        assert_eq!(won["rF"], p["rF"].as_i64().unwrap() + 200);
        assert_eq!(won["ra"], 511);
        assert_eq!(
            won["xM"],
            (511.0f32 + 0.04 * p["xB"].as_i64().unwrap() as f32) as i64 / 4
        );
        assert_eq!(won["gSs"]["bSC"], p["gSs"]["bSC"].as_i64().unwrap() + 1);
        assert_eq!(won["gSs"]["wAC"], p["gSs"]["wAC"]);
        assert_eq!(won["aTL"], p["aTL"].as_i64().unwrap() | 1);
        assert_eq!(won["sE"], (p["sE"].as_i64().unwrap() - 7_200_000).max(0));
        assert_eq!(won["wD"], p["wD"]);
        let lost = complete(&p, &report(0, 0), &enemy, 0).unwrap();
        assert_eq!(lost["ra"], 486);
        assert!(complete(&p, &report(3, 448), &enemy, 0).is_ok());
        assert!(complete(&p, &report(3, 449), &enemy, 0).is_err());
        assert!(complete(&p, &report(3, 10), &enemy, 1).is_err());
    }
}

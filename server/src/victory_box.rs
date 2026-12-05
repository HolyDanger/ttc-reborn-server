//! Victory Box (vBD): stars from Challenge battles fill a box that pays coins
//! and energy. VictoryBoxData in the APK; tables in data/apk-victory-box.json.
use crate::{buildings, commands::CommandError, quests};
use serde::Deserialize;
use serde_json::Value;
use std::sync::LazyLock;

#[derive(Deserialize)]
struct Tables {
    #[serde(rename = "xpMultipliers")]
    xp_multipliers: Vec<[i64; 3]>,
    production: Vec<[i64; 3]>,
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/apk-victory-box.json")).expect("APK Victory Box")
});

/// GOD+0x1910 (cooldown seconds) and +0x1914 (star target): the built-in GOD
/// leaves both at 0, so a box opens again at once and one battle fills it.
const COOLDOWN_SECONDS: i64 = 0;
const MAX_STARS: i64 = 0;

fn field(profile: &Value, key: &str) -> Result<i64, CommandError> {
    profile["vBD"][key].as_i64().ok_or(CommandError::Invalid)
}

/// VictoryBoxData::Update 0x56ccb8, called by UpdateGameProfile with lUT:
/// after the cooldown a box starts filling (0xcc7170 = [0,0,1,2] gives
/// vbSC/vbLSSC/vbLSS/vbES) and snapshots hourly production and XP level.
pub fn update(profile: &mut Value) -> Result<(), CommandError> {
    if profile.get("vBD").is_none() || profile["tSt"] != 1 || field(profile, "vbES")? != 1 {
        return Ok(());
    }
    let now = profile["lUT"].as_i64().ok_or(CommandError::Invalid)?;
    if field(profile, "vbTE")? > now {
        return Ok(());
    }
    // GetHourlyCoin/EnergyProduction 0x50ac10/0x50aca0 sum every ty 6/17.
    let coins = buildings::hourly_production(profile, 6)?;
    let energy = buildings::hourly_production(profile, 17)?;
    let level = crate::commands::xp_level(profile)?;
    let b = &mut profile["vBD"];
    for (key, value) in [
        ("vbTD", 0),
        ("vbTE", 0),
        ("vbMS", MAX_STARS),
        ("vbSC", 0),
        ("vbLSSC", 0),
        ("vbLSS", 1),
        ("vbES", 2),
        ("vbPPHC", coins),
        ("vbPPHE", energy),
        ("vbPXL", level),
    ] {
        b[key] = value.into();
    }
    Ok(())
}

/// OnBattleEndAftermath 0x513d48 (state 2 only) and OnEvent_MpBattleEnded
/// 0x56ceec: reaching the target caps the stars and makes the box claimable.
pub fn battle_ended(profile: &mut Value, stars: i64) -> Result<(), CommandError> {
    if field(profile, "vbES")? != 2 {
        return Ok(());
    }
    let target = field(profile, "vbMS")?;
    let collected = field(profile, "vbSC")? + stars;
    if collected >= target {
        profile["vBD"]["vbSC"] = target.into();
        profile["vBD"]["vbES"] = 3.into();
    } else {
        profile["vBD"]["vbSC"] = collected.into();
    }
    Ok(())
}

/// GetTotalRewardByResource 0x56c59c from the saved snapshots: XP multiplier
/// (GetRewardMultiplicator 0x56c1f4) times the production bracket's base
/// (GetRewardBasedOnProduction 0x56c3b4, both bounds inclusive).
fn reward(profile: &Value, energy: bool) -> Result<i64, CommandError> {
    let level = field(profile, "vbPXL")?;
    if level < 1 {
        return Ok(0);
    }
    let Some(row) = TABLES.xp_multipliers.iter().find(|r| r[0] == level) else {
        return Ok(0);
    };
    let pph = field(profile, if energy { "vbPPHE" } else { "vbPPHC" })?;
    let base = TABLES
        .production
        .iter()
        .find(|r| r[0] <= pph && pph <= r[1])
        .map_or(0, |r| r[2]);
    Ok(row[if energy { 2 } else { 1 }] * base)
}

/// GameProfile::VictoryBox_ClaimReward 0x52d554 (cid 2160): needs state 3
/// and both rewards positive; AddFood/AddEnergy cap at storage and set quest
/// type 6 to the new balance; OnEvent_ClaimReward 0x56ce88 starts the cooldown.
pub fn claim(profile: &mut Value) -> Result<(), CommandError> {
    if field(profile, "vbES")? != 3 {
        return Err(CommandError::Invalid);
    }
    let (coins, energy) = (reward(profile, false)?, reward(profile, true)?);
    if coins <= 0 || energy <= 0 {
        return Err(CommandError::Invalid);
    }
    for (key, amount, is_energy, resource) in [
        ("rF", coins, false, "candy"),
        ("rE", energy, true, "energy"),
    ] {
        let balance = profile[key].as_i64().ok_or(CommandError::Invalid)?;
        let total = (balance + amount).min(buildings::storage(profile, is_energy)?.max(balance));
        profile[key] = total.into();
        quests::set_counter(profile, 6, total, 0, resource)?;
    }
    let now = profile["lUT"].as_i64().ok_or(CommandError::Invalid)?;
    let duration = COOLDOWN_SECONDS * 1000;
    let b = &mut profile["vBD"];
    for (key, value) in [
        ("vbTD", duration),
        ("vbTE", now + duration),
        ("vbLSSC", 0),
        ("vbLSS", 3),
        ("vbES", 1),
    ] {
        b[key] = value.into();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player() -> Value {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        p["tSt"] = 1.into();
        p
    }

    #[test]
    fn box_opens_fills_and_pays_from_its_snapshot() {
        let mut p = player();
        p["rF"] = 0.into();
        p["rE"] = 0.into();
        update(&mut p).unwrap();
        assert_eq!(p["vBD"]["vbES"], 2);
        assert_eq!(p["vBD"]["vbPXL"], 1);
        assert!(claim(&mut p.clone()).is_err());
        battle_ended(&mut p, 2).unwrap();
        assert_eq!(p["vBD"]["vbES"], 3);
        assert_eq!(p["vBD"]["vbSC"], 0);
        // XP level 1 multiplies the 0..2000 bracket's 500 by 10, capped by storage.
        assert_eq!(reward(&p, false).unwrap(), 5000);
        claim(&mut p).unwrap();
        assert_eq!(p["rF"], 5000.min(buildings::storage(&p, false).unwrap()));
        assert_eq!(p["vBD"]["vbES"], 1);
        assert!(claim(&mut p).is_err());
        update(&mut p).unwrap();
        assert_eq!(p["vBD"]["vbES"], 2);
    }

    #[test]
    fn tutorial_profiles_and_unknown_levels_get_nothing() {
        let mut p = player();
        p["tSt"] = 0.into();
        update(&mut p).unwrap();
        assert_eq!(p["vBD"]["vbES"], 1);
        let mut p = player();
        update(&mut p).unwrap();
        battle_ended(&mut p, 1).unwrap();
        p["vBD"]["vbPXL"] = 62.into();
        assert!(claim(&mut p).is_err());
    }
}

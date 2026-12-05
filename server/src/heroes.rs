//! Heroes (hD) and the Hero Building (ty 16). GameProfile/HeroesData in the
//! APK; tables in data/apk-hero-rules.json. hD.aH is the active hero, hD.uH
//! the one being upgraded (100 = none), hD.sT/sTD the upgrade end/duration;
//! the Hero Building's sS is 4 while upgrading and 5 when awaiting confirmation.
use crate::{buildings, commands::CommandError};
use serde::Deserialize;
use serde_json::Value;
use std::sync::LazyLock;

const NONE: i64 = 100;
const RESTING: i64 = 1;
const UPGRADING: i64 = 4;
const UPGRADED: i64 = 5;
const COST: usize = 1;
const UPGRADE_TIME: usize = 2;
const RESURRECT_TIME: usize = 3;
const XP: usize = 6;
const UNLOCKED_AT: usize = 9;

#[derive(Deserialize)]
struct Hero {
    #[serde(rename = "type")]
    kind: i64,
    prefix: String,
    required: i64,
    levels: Vec<[i64; 10]>,
}

#[derive(Deserialize)]
struct Rules {
    heroes: Vec<Hero>,
}

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/apk-hero-rules.json")).expect("APK hero rules")
});

fn info(hero: i64) -> Result<&'static Hero, CommandError> {
    RULES
        .heroes
        .iter()
        .find(|h| h.kind == hero)
        .ok_or(CommandError::Invalid)
}

fn integer(value: &Value) -> Result<i64, CommandError> {
    value.as_i64().ok_or(CommandError::Invalid)
}

/// Index of the Hero Building in bls.
fn building(profile: &Value) -> Option<usize> {
    profile["bls"]
        .as_array()?
        .iter()
        .position(|b| b["ty"] == 16)
}

fn building_level(profile: &Value) -> Result<Option<i64>, CommandError> {
    building(profile)
        .map(|i| integer(&profile["bls"][i]["l"]))
        .transpose()
}

fn state(profile: &Value, hero: i64) -> Result<usize, CommandError> {
    profile["hD"]["her"]
        .as_array()
        .ok_or(CommandError::Invalid)?
        .iter()
        .position(|h| h["ty"] == hero)
        .ok_or(CommandError::Invalid)
}

fn level(profile: &Value, hero: i64) -> Result<i64, CommandError> {
    integer(&profile["hD"]["her"][state(profile, hero)?]["l"])
}

/// HeroesData::IsHeroUnlocked 0x532950: HeroInfo+0x20 <= Hero Building l + 1.
fn unlocked(profile: &Value, hero: i64) -> Result<bool, CommandError> {
    Ok(building_level(profile)?.is_some_and(|l| info(hero).is_ok_and(|h| h.required <= l + 1)))
}

/// HeroesData::AutoActivateOtherHeroIfAvailable 0x532b10: the first other idle,
/// unlocked hero that is not being upgraded becomes active, else none.
fn auto_activate(profile: &mut Value) -> Result<(), CommandError> {
    let active = integer(&profile["hD"]["aH"])?;
    let upgrading = integer(&profile["hD"]["uH"])?;
    let mut chosen = NONE;
    for h in profile["hD"]["her"]
        .as_array()
        .ok_or(CommandError::Invalid)?
    {
        let kind = integer(&h["ty"])?;
        if kind != active && h["s"] == 0 && kind != upgrading && unlocked(profile, kind)? {
            chosen = kind;
            break;
        }
    }
    profile["hD"]["aH"] = chosen.into();
    Ok(())
}

/// GameProfile::UpdateBuilding_Heroes 0x51bb80 with lUT: rests end, and a
/// finished upgrade raises the level and waits for ConfirmedHeroUpgrade.
pub fn update(profile: &mut Value) -> Result<(), CommandError> {
    let Some(b) = building(profile) else {
        return Ok(());
    };
    let now = integer(&profile["lUT"])?;
    let count = profile["hD"]["her"]
        .as_array()
        .ok_or(CommandError::Invalid)?
        .len();
    for i in 0..count {
        let h = &mut profile["hD"]["her"][i];
        if h["s"] == RESTING && integer(&h["tsR"])? <= now {
            h["s"] = 0.into();
            h["tsRD"] = 0.into();
            if profile["hD"]["aH"] == NONE {
                auto_activate(profile)?;
            }
        }
    }
    let hero = integer(&profile["hD"]["uH"])?;
    if profile["bls"][b]["sS"] != UPGRADING || hero == NONE || integer(&profile["hD"]["sT"])? > now
    {
        return Ok(());
    }
    let current = level(profile, hero)?;
    // GetMaxHeroLevel 0x5320f8 is the row count; the last row is never reached.
    if current >= info(hero)?.levels.len() as i64 - 1 {
        return Ok(());
    }
    let i = state(profile, hero)?;
    profile["hD"]["her"][i]["l"] = (current + 1).into();
    profile["bls"][b]["sS"] = UPGRADED.into();
    let total = profile["hD"]["her"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| integer(&h["l"]))
        .sum::<Result<i64, _>>()?;
    crate::quests::set_counter(profile, 30, total, -100, "any")?;
    profile["hD"]["sTD"] = 0.into();
    if profile["hD"]["aH"] == NONE {
        auto_activate(profile)?;
    }
    Ok(())
}

/// Hero Building present, finished and idle (CheckHeroBuildingParameters
/// 0x50c214 also needs the Minivan).
fn idle_building(profile: &Value) -> Result<usize, CommandError> {
    let b = building(profile).ok_or(CommandError::Invalid)?;
    let has_minivan = profile["bls"]
        .as_array()
        .is_some_and(|bs| bs.iter().any(|b| b["ty"] == 2));
    if !has_minivan || profile["bls"][b]["s"] != 0 {
        return Err(CommandError::Invalid);
    }
    Ok(b)
}

/// GameProfile::ActivateHero 0x520a30 (cid 2600, args [hero, 0]).
fn activate(profile: &mut Value, hero: i64) -> Result<(), CommandError> {
    let b = building(profile).ok_or(CommandError::Invalid)?;
    let has_minivan = profile["bls"]
        .as_array()
        .is_some_and(|bs| bs.iter().any(|b| b["ty"] == 2));
    if !has_minivan || profile["bls"][b]["s"] == 1 || !unlocked(profile, hero)? {
        return Err(CommandError::Invalid);
    }
    let h = &profile["hD"]["her"][state(profile, hero)?];
    if h["s"] == RESTING || profile["hD"]["uH"] == hero {
        return Err(CommandError::Invalid);
    }
    profile["hD"]["aH"] = hero.into();
    Ok(())
}

/// GameProfile::StartHeroUpgrade 0x528edc (cid 2601). IsHeroUpgradeAvailable
/// 0x5329b0 and GetFood/TimeInSecondsForUpgrade 0x532c0c/0x532cc4 read the next
/// row; the cost is energy (SpendResources type 2), shortfalls bought with gems.
fn start_upgrade(profile: &mut Value, hero: i64) -> Result<(), CommandError> {
    let b = idle_building(profile)?;
    if profile["bls"][b]["sS"] != 0 || !unlocked(profile, hero)? {
        return Err(CommandError::Invalid);
    }
    let hb = integer(&profile["bls"][b]["l"])?;
    let rules = info(hero)?;
    let current = level(profile, hero)?;
    let next = (current + 1) as usize;
    if next as i64 >= rules.levels.len() as i64 - 1
        || current >= hb + 8 - rules.required
        || rules.levels[next][UNLOCKED_AT] > hb + 1
        || profile["hD"]["her"][state(profile, hero)?]["s"] == RESTING
    {
        return Err(CommandError::Invalid);
    }
    let row = rules.levels[next];
    crate::map::spend_resource_and_gems(profile, "rE", row[COST])?;
    if profile["hD"]["aH"] == hero {
        auto_activate(profile)?;
    }
    let now = integer(&profile["lUT"])?;
    profile["bls"][b]["sS"] = UPGRADING.into();
    profile["hD"]["sTD"] = row[UPGRADE_TIME].into();
    profile["hD"]["sT"] = (now + row[UPGRADE_TIME] * 1000).into();
    profile["hD"]["uH"] = hero.into();
    Ok(())
}

/// GameProfile::ConfirmedHeroUpgrade 0x529970 (cid 2605): XP of the reached
/// row, then the Hero Building is idle again.
fn confirm_upgrade(profile: &mut Value) -> Result<(), CommandError> {
    let b = building(profile).ok_or(CommandError::Invalid)?;
    let hero = integer(&profile["hD"]["uH"])?;
    if profile["bls"][b]["sS"] != UPGRADED || hero == NONE {
        return Err(CommandError::Invalid);
    }
    let xp = info(hero)?.levels[level(profile, hero)? as usize][XP];
    profile["xB"] = (integer(&profile["xB"])? + xp).into();
    profile["bls"][b]["sS"] = 0.into();
    profile["hD"]["sTD"] = 0.into();
    profile["hD"]["uH"] = NONE.into();
    profile["hD"]["sT"] = profile["lUT"].clone();
    if profile["hD"]["aH"] == NONE {
        auto_activate(profile)?;
    }
    Ok(())
}

/// GameProfile::FinishHeroUpgradeInstantly 0x52952c (cid 2602): gems for the
/// remaining whole seconds, then completion and confirmation at once.
fn finish_upgrade(profile: &mut Value) -> Result<(), CommandError> {
    let b = building(profile).ok_or(CommandError::Invalid)?;
    let now = integer(&profile["lUT"])?;
    let remaining = integer(&profile["hD"]["sT"])? - now;
    if profile["bls"][b]["sS"] != UPGRADING || remaining <= 0 {
        return Err(CommandError::Invalid);
    }
    buildings::spend(
        profile,
        "rG",
        buildings::gems_for_time(remaining as u64 / 1000),
    )?;
    profile["hD"]["sT"] = now.into();
    update(profile)?;
    confirm_upgrade(profile)
}

/// GameProfile::FinishHeroRestingInstantly 0x52a5d4 (cid 2603).
fn finish_resting(profile: &mut Value, hero: i64) -> Result<(), CommandError> {
    let i = state(profile, hero)?;
    let now = integer(&profile["lUT"])?;
    let remaining = integer(&profile["hD"]["her"][i]["tsR"])? - now;
    if profile["hD"]["her"][i]["s"] != RESTING {
        return Err(CommandError::Invalid);
    }
    buildings::spend(
        profile,
        "rG",
        buildings::gems_for_time(remaining.max(0) as u64 / 1000),
    )?;
    profile["hD"]["her"][i]["tsR"] = now.into();
    update(profile)
}

/// GameProfile::HeroDiedInBattle 0x52ad58 (cid 2604): only the active hero;
/// it rests for its row's ResurrectTime (0 in every built-in row).
fn died(profile: &mut Value, hero: i64) -> Result<(), CommandError> {
    let i = state(profile, hero)?;
    if profile["hD"]["aH"] != hero || profile["hD"]["her"][i]["s"] != 0 {
        return Err(CommandError::Invalid);
    }
    let rest = info(hero)?.levels[level(profile, hero)? as usize][RESURRECT_TIME];
    let now = integer(&profile["lUT"])?;
    let h = &mut profile["hD"]["her"][i];
    h["s"] = RESTING.into();
    h["tsR"] = (now + rest * 1000).into();
    h["tsRD"] = rest.into();
    auto_activate(profile)
}

/// OnBattleEndAftermath 0x512c08..0x512c54: a battle fought with a hero
/// (heroTypeUsed other than 100) counts once for quest type 29 with the
/// hero's prefix. Reports without the field come from heroless battles.
pub fn battle_used(profile: &mut Value, report: &Value) -> Result<(), CommandError> {
    let hero = match &report["heroTypeUsed"] {
        Value::Null => return Ok(()),
        value => integer(value)?,
    };
    if hero == NONE {
        return Ok(());
    }
    crate::quests::increase(profile, 29, 1, 0, &info(hero)?.prefix)
}

pub fn apply(profile: &mut Value, cid: i64, args: &[Value]) -> Result<(), CommandError> {
    let values: Vec<i64> = args.iter().map(integer).collect::<Result<_, _>>()?;
    match (cid, values.as_slice()) {
        (2600, [hero, 0]) => activate(profile, *hero),
        (2601, [hero]) => start_upgrade(profile, *hero),
        (2602, [0]) => finish_upgrade(profile),
        (2603, [hero]) => finish_resting(profile, *hero),
        (2604, [hero]) => died(profile, *hero),
        (2605, [_]) => confirm_upgrade(profile),
        _ => Err(CommandError::Invalid),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn camp(hb_level: i64) -> Value {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        p["tSt"] = 1.into();
        p["lUT"] = 1_000_000.into();
        p["rE"] = 6000.into();
        p["bls"].as_array_mut().unwrap().push(
            json!({"id":50,"ty":16,"l":hb_level,"s":0,"sS":0,"x":450,"y":550,"ts":0,"tsD":0}),
        );
        p
    }

    #[test]
    fn hank_needs_hero_building_level_one() {
        let mut p = camp(0);
        assert!(apply(&mut p, 2600, &[json!(2), json!(0)]).is_err());
        apply(&mut p, 2600, &[json!(0), json!(0)]).unwrap();
        assert_eq!(p["hD"]["aH"], 0);
        let mut p = camp(1);
        apply(&mut p, 2600, &[json!(2), json!(0)]).unwrap();
        assert_eq!(p["hD"]["aH"], 2);
    }

    #[test]
    fn upgrade_spends_energy_waits_and_confirms_with_xp() {
        let mut p = camp(0);
        apply(&mut p, 2600, &[json!(0), json!(0)]).unwrap();
        apply(&mut p, 2601, &[json!(0)]).unwrap();
        // Tom row 1: 5000 energy, 600 s; the active hero is swapped for Angela.
        assert_eq!(p["rE"], 1000);
        assert_eq!(p["hD"]["uH"], 0);
        assert_eq!(p["hD"]["aH"], 1);
        assert_eq!(p["hD"]["sT"], 1_000_000 + 600_000);
        assert_eq!(p["bls"].as_array().unwrap().last().unwrap()["sS"], 4);
        assert!(
            apply(&mut p, 2601, &[json!(1)]).is_err(),
            "one upgrade at a time"
        );
        assert!(
            apply(&mut p, 2605, &[json!(0)]).is_err(),
            "not finished yet"
        );
        p["lUT"] = 1_600_000.into();
        update(&mut p).unwrap();
        assert_eq!(p["hD"]["her"][0]["l"], 1);
        let xp = p["xB"].as_i64().unwrap();
        apply(&mut p, 2605, &[json!(0)]).unwrap();
        assert_eq!(p["xB"], xp + 103);
        assert_eq!(p["hD"]["uH"], 100);
        assert_eq!(p["bls"].as_array().unwrap().last().unwrap()["sS"], 0);
    }

    #[test]
    fn instant_finish_pays_gems_and_level_cap_follows_the_building() {
        let mut p = camp(0);
        p["rE"] = 1_000_000.into();
        p["rG"] = 10_000.into();
        for _ in 0..7 {
            apply(&mut p, 2601, &[json!(0)]).unwrap();
            let gems = p["rG"].as_i64().unwrap();
            apply(&mut p, 2602, &[json!(0)]).unwrap();
            assert!(p["rG"].as_i64().unwrap() < gems);
        }
        assert_eq!(p["hD"]["her"][0]["l"], 7);
        // current < HB.l + 8 - required = 7 stops Tom at level 7 on HB level 0.
        assert!(apply(&mut p, 2601, &[json!(0)]).is_err());
    }

    #[test]
    fn a_battle_with_a_hero_counts_for_quest_type_29() {
        let mut p = camp(0);
        let before = p["qs"].clone();
        battle_used(&mut p, &json!({"heroTypeUsed":100})).unwrap();
        battle_used(&mut p, &json!({})).unwrap();
        assert_eq!(p["qs"], before);
        battle_used(&mut p, &json!({"heroTypeUsed":0})).unwrap();
        assert!(battle_used(&mut p, &json!({"heroTypeUsed":7})).is_err());
    }

    #[test]
    fn a_fallen_hero_rests_and_another_takes_over() {
        let mut p = camp(0);
        apply(&mut p, 2600, &[json!(1), json!(0)]).unwrap();
        assert!(
            apply(&mut p, 2604, &[json!(0)]).is_err(),
            "only the active hero"
        );
        apply(&mut p, 2604, &[json!(1)]).unwrap();
        assert_eq!(p["hD"]["her"][1]["s"], 1);
        assert_eq!(p["hD"]["aH"], 0);
        // ResurrectTime is 0, so the next update ends the rest.
        update(&mut p).unwrap();
        assert_eq!(p["hD"]["her"][1]["s"], 0);
    }
}

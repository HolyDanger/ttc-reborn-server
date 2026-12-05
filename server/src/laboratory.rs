//! Laboratory (ty 4) troop and prank upgrades. GameProfile::Laboratory_* in
//! the APK: wIU is what is being upgraded (0 nothing, 1 troop, 2 prank), uU the
//! troop and uP the prank; the Laboratory's own s is 4 while researching and 5
//! when done.
use crate::{buildings, commands::CommandError};
use serde::Deserialize;
use serde_json::Value;
use std::sync::LazyLock;

const RESEARCHING: i64 = 4;
const RESEARCHED: i64 = 5;
const TROOP: i64 = 1;
const PRANK: i64 = 2;

#[derive(Deserialize)]
struct Rules {
    units: Vec<Unit>,
}

#[derive(Deserialize)]
struct Unit {
    prefix: String,
    workshop_level: i64,
    levels: Vec<Level>,
}

#[derive(Deserialize)]
struct Level {
    upgrade_cost: i64,
    upgrade_seconds: i64,
    laboratory_level: i64,
    xp: i64,
}

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/apk-unit-rules.json"))
        .expect("verified APK troop table")
});

/// One upgrade row: cost (energy), seconds, Laboratory level, XP.
struct Row {
    cost: i64,
    seconds: i64,
    lab_level: i64,
    xp: i64,
}

fn integer(value: &Value) -> Result<i64, CommandError> {
    value.as_i64().ok_or(CommandError::Invalid)
}

fn find(profile: &Value, kind: i64) -> Option<usize> {
    profile["bls"]
        .as_array()?
        .iter()
        .position(|b| b["ty"] == kind)
}

fn unit(kind: i64) -> Result<&'static Unit, CommandError> {
    usize::try_from(kind)
        .ok()
        .and_then(|k| RULES.units.get(k))
        .ok_or(CommandError::Invalid)
}

/// Profile keys (levels, subject) for wIU 1 troops / 2 pranks.
fn keys(what: i64) -> (&'static str, &'static str) {
    if what == PRANK {
        ("pLs", "uP")
    } else {
        ("uLs", "uU")
    }
}

fn rows(what: i64, kind: i64) -> Result<Vec<Row>, CommandError> {
    Ok(if what == PRANK {
        crate::pranks::prank(kind)?
            .levels
            .iter()
            .map(|l| Row {
                cost: l.upgrade_cost,
                seconds: l.upgrade_seconds,
                lab_level: l.laboratory_level,
                xp: l.xp,
            })
            .collect()
    } else {
        unit(kind)?
            .levels
            .iter()
            .map(|l| Row {
                cost: l.upgrade_cost,
                seconds: l.upgrade_seconds,
                lab_level: l.laboratory_level,
                xp: l.xp,
            })
            .collect()
    })
}

fn current(profile: &Value, what: i64, kind: i64) -> Result<i64, CommandError> {
    integer(&profile[keys(what).0][kind as usize])
}

/// The next level's row while one exists below the last (cost -1 otherwise).
fn next_row(profile: &Value, what: i64, kind: i64) -> Result<Row, CommandError> {
    let mut rows = rows(what, kind)?;
    let level = current(profile, what, kind)?;
    if level < 0 || level >= rows.len() as i64 - 1 {
        return Err(CommandError::Invalid);
    }
    Ok(rows.swap_remove(level as usize + 1))
}

/// What the Laboratory works on: (wIU, subject) when wIU is 1 or 2.
fn subject(profile: &Value) -> Result<(i64, i64), CommandError> {
    let what = integer(&profile["wIU"])?;
    if what != TROOP && what != PRANK {
        return Err(CommandError::Invalid);
    }
    Ok((what, integer(&profile[keys(what).1])?))
}

/// GameProfile::UpdateBuilding_Laboratory 0x51a9c4 with lUT: a finished
/// upgrade raises uLs/pLs and sets quest type 16 to the sum of troop levels
/// (0x51aedc) or type 11 to the number of upgraded pranks (0x51afb8), then
/// waits for Laboratory_ConfirmedUpgrade (s 5, tsD 0).
pub fn update(profile: &mut Value) -> Result<(), CommandError> {
    let Some(lab) = find(profile, 4) else {
        return Ok(());
    };
    let now = integer(&profile["lUT"])?;
    if profile["bls"][lab]["s"] != RESEARCHING
        || !matches!(profile["wIU"].as_i64(), Some(TROOP | PRANK))
        || integer(&profile["bls"][lab]["ts"])? > now
    {
        return Ok(());
    }
    let (what, kind) = subject(profile)?;
    let level = current(profile, what, kind)?;
    if level < rows(what, kind)?.len() as i64 - 1 {
        let key = keys(what).0;
        profile[key][kind as usize] = (level + 1).into();
        let levels: Vec<i64> = profile[key]
            .as_array()
            .ok_or(CommandError::Invalid)?
            .iter()
            .map(integer)
            .collect::<Result<_, _>>()?;
        if what == PRANK {
            let upgraded = levels.iter().filter(|l| **l > 0).count() as i64;
            let prefix = &crate::pranks::prank(kind)?.prefix;
            crate::quests::set_counter(profile, 11, upgraded, -100, prefix)?;
        } else {
            let total = levels.iter().map(|l| (*l).max(0)).sum();
            crate::quests::set_counter(profile, 16, total, -100, &unit(kind)?.prefix)?;
        }
        profile["bls"][lab]["s"] = RESEARCHED.into();
    } else {
        // 0x51b018..0x51b034: already at the top level; nothing to confirm.
        profile["bls"][lab]["s"] = 0.into();
    }
    profile["bls"][lab]["tsD"] = 0.into();
    Ok(())
}

/// GameProfile::Laboratory_StartUnitUpgrade 0x523690 (cid 1500, args [troop]):
/// idle Laboratory, troop unlocked at this Workshop level, next row allowed at
/// this Laboratory level; the cost is energy (SpendResources type 2).
/// Laboratory_StartPrankUpgrade 0x523bbc (cid 1501, args [prank]) is the same
/// with the Prank School (ty 5) level against UnlockerLevelRequired.
fn start(profile: &mut Value, what: i64, kind: i64) -> Result<(), CommandError> {
    let lab = find(profile, 4).ok_or(CommandError::Invalid)?;
    let (unlocker, required) = if what == PRANK {
        (5, crate::pranks::prank(kind)?.unlocker_level)
    } else {
        (3, unit(kind)?.workshop_level)
    };
    let unlocker = find(profile, unlocker).ok_or(CommandError::Invalid)?;
    if profile["bls"][lab]["s"] != 0 || profile["wIU"] != 0 {
        return Err(CommandError::Invalid);
    }
    let lab_level = integer(&profile["bls"][lab]["l"])?;
    let row = next_row(profile, what, kind)?;
    if required > integer(&profile["bls"][unlocker]["l"])? + 1 || row.lab_level > lab_level + 1 {
        return Err(CommandError::Invalid);
    }
    crate::map::spend_resource_and_gems(profile, "rE", row.cost)?;
    let now = integer(&profile["lUT"])?;
    let b = &mut profile["bls"][lab];
    b["s"] = RESEARCHING.into();
    b["ts"] = (now + row.seconds * 1000).into();
    b["tsD"] = row.seconds.into();
    profile["wIU"] = what.into();
    profile[keys(what).1] = kind.into();
    Ok(())
}

/// GameProfile::Laboratory_CancelUpgrade 0x5240dc (cid 1502): half the cost,
/// truncated, comes back through AddFood (coins, capped, quest type 6).
fn cancel(profile: &mut Value) -> Result<(), CommandError> {
    let lab = find(profile, 4).ok_or(CommandError::Invalid)?;
    if profile["bls"][lab]["s"] != RESEARCHING {
        return Err(CommandError::Invalid);
    }
    let (what, kind) = subject(profile)?;
    let refund = next_row(profile, what, kind)?.cost / 2;
    let balance = integer(&profile["rF"])?;
    let total = (balance + refund).min(buildings::storage(profile, false)?.max(balance));
    profile["rF"] = total.into();
    crate::quests::set_counter(profile, 6, total, 0, "candy")?;
    let now = integer(&profile["lUT"])?;
    let b = &mut profile["bls"][lab];
    b["s"] = 0.into();
    b["ts"] = now.into();
    b["tsD"] = 0.into();
    profile["wIU"] = 0.into();
    Ok(())
}

/// GameProfile::Laboratory_ConfirmedUpgrade 0x524b50 (cid 1504): XP of the
/// reached row, then the Laboratory is idle (s 0, ts lUT, tsD 0, wIU 0).
fn confirm(profile: &mut Value) -> Result<(), CommandError> {
    let lab = find(profile, 4).ok_or(CommandError::Invalid)?;
    if profile["bls"][lab]["s"] != RESEARCHED {
        return Err(CommandError::Invalid);
    }
    let (what, kind) = subject(profile)?;
    let xp = rows(what, kind)?[current(profile, what, kind)? as usize].xp;
    profile["xB"] = (integer(&profile["xB"])? + xp).into();
    let now = integer(&profile["lUT"])?;
    let b = &mut profile["bls"][lab];
    b["s"] = 0.into();
    b["ts"] = now.into();
    b["tsD"] = 0.into();
    profile["wIU"] = 0.into();
    Ok(())
}

/// GameProfile::Laboratory_FinishUpgradeInstantly 0x524638 (cid 1503, [0]):
/// gems for the remaining whole seconds, then completion and confirmation.
fn finish(profile: &mut Value) -> Result<(), CommandError> {
    let lab = find(profile, 4).ok_or(CommandError::Invalid)?;
    let now = integer(&profile["lUT"])?;
    let remaining = integer(&profile["bls"][lab]["ts"])? - now;
    if profile["bls"][lab]["s"] != RESEARCHING || subject(profile).is_err() || remaining <= 0 {
        return Err(CommandError::Invalid);
    }
    buildings::spend(
        profile,
        "rG",
        buildings::gems_for_time(remaining as u64 / 1000),
    )?;
    profile["bls"][lab]["ts"] = now.into();
    update(profile)?;
    confirm(profile)
}

pub fn apply(profile: &mut Value, cid: i64, args: &[Value]) -> Result<(), CommandError> {
    let values: Vec<i64> = args.iter().map(integer).collect::<Result<_, _>>()?;
    match (cid, values.as_slice()) {
        (1500, [kind]) => start(profile, TROOP, *kind),
        (1501, [kind]) => start(profile, PRANK, *kind),
        (1502, [_]) => cancel(profile),
        (1503, [0]) => finish(profile),
        (1504, [_]) => confirm(profile),
        _ => Err(CommandError::Invalid),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn camp() -> Value {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        p["tSt"] = 1.into();
        p["lUT"] = 1_000_000.into();
        p["rE"] = 3000.into();
        let bls = p["bls"].as_array_mut().unwrap();
        bls.push(json!({"id":40,"ty":3,"l":0,"s":0,"sS":0,"x":450,"y":950,"ts":0,"tsD":0}));
        bls.push(json!({"id":41,"ty":4,"l":0,"s":0,"sS":0,"x":50,"y":450,"ts":0,"tsD":0}));
        p
    }

    fn lab(p: &Value) -> &Value {
        p["bls"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["ty"] == 4)
            .unwrap()
    }

    #[test]
    fn troop_upgrade_costs_energy_waits_and_confirms_with_xp() {
        let mut p = camp();
        apply(&mut p, 1500, &[json!(0)]).unwrap();
        // Trooper row 1: 2500 energy, 600 s.
        assert_eq!(p["rE"], 500);
        assert_eq!(
            (lab(&p)["s"].clone(), lab(&p)["ts"].clone()),
            (json!(4), json!(1_600_000))
        );
        assert_eq!((p["wIU"].clone(), p["uU"].clone()), (json!(1), json!(0)));
        assert!(apply(&mut p, 1500, &[json!(0)]).is_err(), "one at a time");
        assert!(apply(&mut p, 1504, &[json!(0)]).is_err(), "not done yet");
        p["lUT"] = 1_600_000.into();
        update(&mut p).unwrap();
        assert_eq!(p["uLs"][0], 1);
        assert_eq!(lab(&p)["s"], 5);
        let xp = p["xB"].as_i64().unwrap();
        apply(&mut p, 1504, &[json!(0)]).unwrap();
        assert_eq!(p["xB"], xp + 60);
        assert_eq!(
            (lab(&p)["s"].clone(), p["wIU"].clone()),
            (json!(0), json!(0))
        );
    }

    #[test]
    fn locked_rows_and_troops_are_refused() {
        let mut p = camp();
        p["rE"] = 1_000_000.into();
        // Blaster needs Workshop level 2 (l 1); trooper row 2 needs Laboratory l 1.
        assert!(apply(&mut p, 1500, &[json!(1)]).is_err());
        p["uLs"][0] = 1.into();
        assert!(apply(&mut p, 1500, &[json!(0)]).is_err());
        assert!(apply(&mut p, 1500, &[json!(10)]).is_err());
    }

    #[test]
    fn prank_upgrade_needs_the_prank_school_and_counts_quest_11() {
        let mut p = camp();
        p["rE"] = 1_000_000.into();
        assert!(apply(&mut p, 1501, &[json!(0)]).is_err(), "no Prank School");
        p["bls"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":42,"ty":5,"l":0,"s":0,"sS":0,"x":850,"y":450,"ts":0,"tsD":0}));
        // Rocketman row 1 needs Laboratory level 3 (l 2).
        assert!(
            apply(&mut p, 1501, &[json!(0)]).is_err(),
            "Laboratory too low"
        );
        p["bls"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|b| b["ty"] == 4)
            .unwrap()["l"] = 2.into();
        apply(&mut p, 1501, &[json!(0)]).unwrap();
        assert_eq!(p["rE"], 1_000_000 - 250_000);
        assert_eq!((p["wIU"].clone(), p["uP"].clone()), (json!(2), json!(0)));
        p["rG"] = 10_000.into();
        let xp = p["xB"].as_i64().unwrap();
        apply(&mut p, 1503, &[json!(0)]).unwrap();
        assert_eq!(p["pLs"][0], 1);
        assert_eq!(p["xB"], xp + 415);
        assert_eq!(p["wIU"], 0);
    }

    #[test]
    fn instant_finish_and_cancel() {
        let mut p = camp();
        p["rG"] = 1000.into();
        apply(&mut p, 1500, &[json!(0)]).unwrap();
        apply(&mut p, 1503, &[json!(0)]).unwrap();
        assert!(p["rG"].as_i64().unwrap() < 1000);
        assert_eq!(
            (p["uLs"][0].clone(), lab(&p)["s"].clone()),
            (json!(1), json!(0))
        );
        let mut p = camp();
        p["rF"] = 0.into();
        apply(&mut p, 1500, &[json!(0)]).unwrap();
        apply(&mut p, 1502, &[json!(0)]).unwrap();
        assert_eq!(p["rF"], 1250);
        assert_eq!(
            (p["uLs"][0].clone(), lab(&p)["s"].clone()),
            (json!(0), json!(0))
        );
    }
}

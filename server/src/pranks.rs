//! Prank training (pSD) at the Prank School (ty 5). GameProfile::AddPrankToQueue
//! and friends in the APK; tables in data/apk-prank-rules.json. pIS is the
//! prank in training (100 none), pQ/pQC the queue, pL/pLC the army.
use crate::{buildings, commands::CommandError};
use serde::Deserialize;
use serde_json::Value;
use std::sync::LazyLock;

const NONE: i64 = 100;

#[derive(Deserialize)]
pub(crate) struct Rules {
    pub(crate) pranks: Vec<Prank>,
}

#[derive(Deserialize)]
pub(crate) struct Prank {
    pub(crate) prefix: String,
    pub(crate) unlocker_level: i64,
    build_seconds: i64,
    pub(crate) levels: Vec<Level>,
}

#[derive(Deserialize)]
pub(crate) struct Level {
    build_cost: i64,
    pub(crate) upgrade_cost: i64,
    pub(crate) upgrade_seconds: i64,
    pub(crate) laboratory_level: i64,
    pub(crate) xp: i64,
}

pub(crate) static RULES: LazyLock<Rules> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/apk-prank-rules.json")).expect("APK prank rules")
});

fn integer(value: &Value) -> Result<i64, CommandError> {
    value.as_i64().ok_or(CommandError::Invalid)
}

pub(crate) fn prank(kind: i64) -> Result<&'static Prank, CommandError> {
    usize::try_from(kind)
        .ok()
        .and_then(|k| RULES.pranks.get(k))
        .ok_or(CommandError::Invalid)
}

/// GameProfile::IsUnlocked(const PrankInfo*): pLs holds a valid level.
fn level(profile: &Value, kind: i64) -> Result<&'static Level, CommandError> {
    let l = integer(&profile["pLs"][kind as usize])?;
    usize::try_from(l)
        .ok()
        .and_then(|l| prank(kind).ok()?.levels.get(l))
        .ok_or(CommandError::Invalid)
}

fn count(profile: &Value, key: &str, kind: usize) -> Result<i64, CommandError> {
    let value = integer(&profile["pSD"][key][kind])?;
    if !(0..=10000).contains(&value) {
        return Err(CommandError::Invalid);
    }
    Ok(value)
}

/// AddPrankToQueue 0x5116e8..0x511a5c: the Minivan level's second parameter
/// limits the army, queue and prank in training together.
fn capacity(profile: &Value) -> Result<i64, CommandError> {
    buildings::param2(profile, 2)
}

fn total(profile: &Value, queue: bool) -> Result<i64, CommandError> {
    let mut n = 0;
    for kind in 0..RULES.pranks.len() {
        n += count(profile, "pLC", kind)?;
        if queue {
            n += count(profile, "pQC", kind)?;
        }
    }
    if queue && integer(&profile["pSD"]["pIS"])? != NONE {
        n += 1;
    }
    Ok(n)
}

fn begin_next(profile: &mut Value, timestamp: i64) -> Result<bool, CommandError> {
    let Some(first) = profile["pSD"]["pQ"]
        .as_array()
        .ok_or(CommandError::Invalid)?
        .first()
    else {
        return Ok(false);
    };
    let kind = integer(first)?;
    let n = count(profile, "pQC", kind as usize)?;
    if n == 0 {
        return Err(CommandError::Invalid);
    }
    if n == 1 {
        profile["pSD"]["pQ"].as_array_mut().unwrap().remove(0);
    }
    profile["pSD"]["pQC"][kind as usize] = (n - 1).into();
    profile["pSD"]["pIS"] = kind.into();
    profile["pSD"]["sT"] = timestamp.into();
    profile["pSD"]["sTD"] = prank(kind)?.build_seconds.into();
    Ok(true)
}

/// GameProfile::UpdateBuilding_PrankSchool 0x51a228: a finished prank joins
/// the army (quest type 14 with its prefix, 0x51a604) and the queue moves on.
pub fn advance(profile: &mut Value) -> Result<(), CommandError> {
    if profile.get("pSD").is_none()
        || !profile["bls"]
            .as_array()
            .is_some_and(|b| b.iter().any(|b| b["ty"] == 2))
    {
        return Ok(());
    }
    let now = integer(&profile["lUT"])?;
    let cap = capacity(profile)?;
    for _ in 0..=10000 {
        if integer(&profile["pSD"]["pIS"])? == NONE && !begin_next(profile, now)? {
            return Ok(());
        }
        let kind = integer(&profile["pSD"]["pIS"])?;
        let end = integer(&profile["pSD"]["sT"])? + integer(&profile["pSD"]["sTD"])? * 1000;
        if end > now || total(profile, false)? + 1 > cap {
            return Ok(());
        }
        let n = count(profile, "pLC", kind as usize)?;
        if n == 0 {
            profile["pSD"]["pL"]
                .as_array_mut()
                .ok_or(CommandError::Invalid)?
                .push(kind.into());
        }
        profile["pSD"]["pLC"][kind as usize] = (n + 1).into();
        crate::quests::increase(profile, 14, 1, 0, &prank(kind)?.prefix)?;
        profile["pSD"]["pIS"] = NONE.into();
        profile["pSD"]["sTD"] = 0.into();
        if !begin_next(profile, end)? {
            return Ok(());
        }
    }
    Err(CommandError::Invalid)
}

pub fn apply(profile: &mut Value, cid: i64, args: &[Value]) -> Result<(), CommandError> {
    if !profile["bls"]
        .as_array()
        .is_some_and(|b| b.iter().any(|b| b["ty"] == 5))
    {
        return Err(CommandError::Invalid);
    }
    let now = integer(&profile["lUT"])?;
    let values: Vec<i64> = args.iter().map(integer).collect::<Result<_, _>>()?;
    match (cid, values.as_slice()) {
        // AddPrankToQueue 0x511644 (cid 1600, args [prank]).
        (1600, [kind]) => {
            let cost = level(profile, *kind)?.build_cost;
            if total(profile, true)? >= capacity(profile)? {
                return Err(CommandError::Invalid);
            }
            crate::map::spend_resource_and_gems(profile, "rE", cost)?;
            let kind = *kind as usize;
            let n = count(profile, "pQC", kind)?;
            if n == 0 {
                profile["pSD"]["pQ"]
                    .as_array_mut()
                    .ok_or(CommandError::Invalid)?
                    .push(kind.into());
            }
            profile["pSD"]["pQC"][kind] = (n + 1).into();
            if profile["pSD"]["pIS"] == NONE {
                begin_next(profile, now)?;
            }
        }
        // FinishPranksInstantly 0x525d6c (cid 1601, [0]): gems for the rest of
        // the active prank and the whole queue.
        (1601, [0]) => {
            let active = integer(&profile["pSD"]["pIS"])?;
            if active == NONE {
                return Err(CommandError::Invalid);
            }
            let end = integer(&profile["pSD"]["sT"])? + integer(&profile["pSD"]["sTD"])? * 1000;
            let mut ms = (end - now).max(0);
            for (kind, p) in RULES.pranks.iter().enumerate() {
                ms += count(profile, "pQC", kind)? * p.build_seconds * 1000;
            }
            let seconds = (ms as u64).div_ceil(1000);
            buildings::spend(profile, "rG", buildings::gems_for_time(seconds))?;
            profile["lUT"] = (now + seconds as i64 * 1000 + 1).into();
            advance(profile)?;
            profile["lUT"] = now.into();
        }
        // RemovePrankFromQueue 0x526734 (cid 1602, [prank, slot]); 1001 is the
        // prank in training.
        (1602, [kind, slot]) => {
            let cost = level(profile, *kind)?.build_cost;
            if *slot == 1001 {
                if profile["pSD"]["pIS"] != *kind {
                    return Err(CommandError::Invalid);
                }
                profile["pSD"]["pIS"] = NONE.into();
                profile["pSD"]["sT"] = now.into();
                profile["pSD"]["sTD"] = 0.into();
                begin_next(profile, now)?;
            } else {
                let slot = usize::try_from(*slot).map_err(|_| CommandError::Invalid)?;
                if profile["pSD"]["pQ"][slot] != *kind {
                    return Err(CommandError::Invalid);
                }
                let n = count(profile, "pQC", *kind as usize)?;
                if n == 0 {
                    return Err(CommandError::Invalid);
                }
                profile["pSD"]["pQC"][*kind as usize] = (n - 1).into();
                if n == 1 {
                    profile["pSD"]["pQ"].as_array_mut().unwrap().remove(slot);
                }
            }
            buildings::refund_energy(profile, cost)?;
        }
        // RemovePrankFromArmy 0x527154 (cid 1603, [prank, slot, refund]).
        (1603, [kind, slot, refund @ (0 | 1)]) => {
            let cost = level(profile, *kind)?.build_cost;
            let slot = usize::try_from(*slot).map_err(|_| CommandError::Invalid)?;
            if profile["pSD"]["pL"][slot] != *kind {
                return Err(CommandError::Invalid);
            }
            let n = count(profile, "pLC", *kind as usize)?;
            if n == 0 {
                return Err(CommandError::Invalid);
            }
            profile["pSD"]["pLC"][*kind as usize] = (n - 1).into();
            if n == 1 {
                profile["pSD"]["pL"].as_array_mut().unwrap().remove(slot);
            }
            if *refund == 1 {
                buildings::refund_energy(profile, cost)?;
            }
        }
        _ => return Err(CommandError::Invalid),
    }
    advance(profile)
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
        p["bls"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":40,"ty":5,"l":0,"s":0,"sS":0,"x":450,"y":950,"ts":0,"tsD":0}));
        p
    }

    #[test]
    fn pranks_train_at_once_up_to_the_minivan_limit() {
        let mut p = camp();
        apply(&mut p, 1600, &[json!(0)]).unwrap();
        apply(&mut p, 1600, &[json!(0)]).unwrap();
        // Minivan level 0 holds 2 pranks; both are free and instant in the APK.
        assert_eq!(p["pSD"]["pLC"][0], 2);
        assert_eq!(p["pSD"]["pL"], json!([0]));
        assert_eq!(p["pSD"]["pIS"], 100);
        assert!(apply(&mut p, 1600, &[json!(2)]).is_err(), "full");
        apply(&mut p, 1603, &[json!(0), json!(0), json!(1)]).unwrap();
        assert_eq!(p["pSD"]["pLC"][0], 1);
        assert!(apply(&mut p, 1600, &[json!(4)]).is_err());
        p["pLs"][1] = (-1).into();
        assert!(apply(&mut p, 1600, &[json!(1)]).is_err(), "locked prank");
    }

    #[test]
    fn no_prank_school_no_training() {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        assert!(apply(&mut p, 1600, &[json!(0)]).is_err());
    }
}

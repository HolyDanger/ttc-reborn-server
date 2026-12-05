use crate::{buildings, commands::CommandError};
use serde::Deserialize;
use serde_json::Value;
use std::sync::LazyLock;

#[derive(Clone, Deserialize)]
struct Rules {
    units: Vec<Unit>,
}

#[derive(Clone, Deserialize)]
struct Unit {
    prefix: String,
    housing: i64,
    levels: Vec<Level>,
}

#[derive(Clone, Deserialize)]
struct Level {
    cost: i64,
    seconds: u64,
}

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/apk-unit-rules.json"))
        .expect("verified APK troop table")
});

pub fn spawn_quest(profile: &mut Value, kind: usize) -> Result<(), CommandError> {
    let unit = RULES.units.get(kind).ok_or(CommandError::Invalid)?;
    crate::quests::increase(profile, 18, 1, 0, &unit.prefix)
}

/// SaveArmy snapshots the ready, active and queued composition when the army
/// window closes. It neither trains replacements nor consumes existing units.
pub fn save_army(profile: &mut Value) -> Result<(), CommandError> {
    for (section, counts, queued, active, destination, types) in [
        ("wD", "uLC", "uQC", "uIS", "uILB", 10),
        ("pSD", "pLC", "pQC", "pIS", "pILB", 4),
    ] {
        let active = integer(&profile[section][active])?;
        if active != 100 && !(0..types).contains(&active) {
            return Err(CommandError::Invalid);
        }
        let mut snapshot = Vec::new();
        for kind in 0..types {
            let ready = integer(&profile[section][counts][kind as usize])?;
            let queue = integer(&profile[section][queued][kind as usize])?;
            if !(0..=10000).contains(&ready) || !(0..=10000).contains(&queue) {
                return Err(CommandError::Invalid);
            }
            snapshot.push(ready + queue + i64::from(active == kind));
        }
        profile[section][destination] = serde_json::json!(snapshot);
    }
    Ok(())
}

fn integer(value: &Value) -> Result<i64, CommandError> {
    value.as_i64().ok_or(CommandError::Invalid)
}

fn level<'a>(profile: &Value, kind: usize, rules: &'a Rules) -> Result<&'a Level, CommandError> {
    let index = profile["uLs"][kind].as_u64().ok_or(CommandError::Invalid)? as usize;
    rules
        .units
        .get(kind)
        .and_then(|u| u.levels.get(index))
        .ok_or(CommandError::Invalid)
}

fn count(profile: &Value, key: &str, kind: usize) -> Result<i64, CommandError> {
    let value = integer(&profile["wD"][key][kind])?;
    if !(0..=10000).contains(&value) {
        return Err(CommandError::Invalid);
    }
    Ok(value)
}

fn weight(profile: &Value, queue: bool, rules: &Rules) -> Result<i64, CommandError> {
    let mut total = 0;
    for (kind, unit) in rules.units.iter().enumerate() {
        let n = count(profile, "uLC", kind)?
            + if queue {
                count(profile, "uQC", kind)?
            } else {
                0
            };
        total += n * unit.housing;
    }
    if queue {
        let active = integer(&profile["wD"]["uIS"])?;
        if active != 100 {
            total += rules
                .units
                .get(active as usize)
                .ok_or(CommandError::Invalid)?
                .housing;
        }
    }
    Ok(total)
}

fn workshop_state(profile: &mut Value, active: bool) {
    if let Some(list) = profile["bls"].as_array_mut() {
        for b in list {
            if b["ty"] == 3 {
                b["sS"] = (if active { 4 } else { 0 }).into();
            }
        }
    }
}

fn begin_next(profile: &mut Value, timestamp: u64, rules: &Rules) -> Result<bool, CommandError> {
    let queue = profile["wD"]["uIQ"]
        .as_array()
        .ok_or(CommandError::Invalid)?;
    let Some(first) = queue.first() else {
        workshop_state(profile, false);
        return Ok(false);
    };
    let kind = first.as_u64().ok_or(CommandError::Invalid)? as usize;
    let seconds = level(profile, kind, rules)?.seconds;
    let n = count(profile, "uQC", kind)?;
    if n == 0 {
        return Err(CommandError::Invalid);
    }
    if n == 1 {
        profile["wD"]["uIQ"].as_array_mut().unwrap().remove(0);
    }
    profile["wD"]["uQC"][kind] = (n - 1).into();
    profile["wD"]["uIS"] = kind.into();
    profile["wD"]["sT"] = timestamp.into();
    profile["wD"]["sTD"] = seconds.into();
    workshop_state(profile, true);
    Ok(true)
}

pub fn advance(profile: &mut Value, now: u64) -> Result<(), CommandError> {
    advance_with(profile, now, &RULES)
}

fn advance_with(profile: &mut Value, now: u64, rules: &Rules) -> Result<(), CommandError> {
    if profile.get("wD").is_none() {
        return Ok(());
    }
    if integer(&profile["wD"]["uIS"])? == 100
        && profile["wD"]["uIQ"].as_array().is_some_and(Vec::is_empty)
    {
        return Ok(());
    }
    let capacity = buildings::capacity(profile, 2)?;
    buildings::building_level(profile, 3)?;
    // A bounded army/queue also bounds the zero-second fallback training loop.
    for _ in 0..=10000 {
        if integer(&profile["wD"]["uIS"])? == 100 && !begin_next(profile, now, rules)? {
            return Ok(());
        }
        let kind = profile["wD"]["uIS"].as_u64().ok_or(CommandError::Invalid)? as usize;
        let unit = rules.units.get(kind).ok_or(CommandError::Invalid)?;
        let start = profile["wD"]["sT"].as_u64().ok_or(CommandError::Invalid)?;
        let seconds = profile["wD"]["sTD"].as_u64().ok_or(CommandError::Invalid)?;
        let end = start
            .checked_add(seconds.checked_mul(1000).ok_or(CommandError::Invalid)?)
            .ok_or(CommandError::Invalid)?;
        if end > now || weight(profile, false, rules)? + unit.housing > capacity {
            return Ok(());
        }
        let n = count(profile, "uLC", kind)?;
        if n == 0 {
            profile["wD"]["uL"]
                .as_array_mut()
                .ok_or(CommandError::Invalid)?
                .push(kind.into());
        }
        profile["wD"]["uLC"][kind] = (n + 1).into();
        crate::quests::increase(profile, 3, 1, 0, &unit.prefix)?;
        crate::quests::set_counter(profile, 23, weight(profile, false, rules)?, 0, "any")?;
        profile["wD"]["uIS"] = 100.into();
        profile["wD"]["sTD"] = 0.into();
        if !begin_next(profile, end, rules)? {
            return Ok(());
        }
    }
    Err(CommandError::Invalid)
}

pub fn apply(profile: &mut Value, cid: i64, args: &[Value], now: u64) -> Result<(), CommandError> {
    apply_with(profile, cid, args, now, &RULES)
}

fn apply_with(
    profile: &mut Value,
    cid: i64,
    args: &[Value],
    now: u64,
    rules: &Rules,
) -> Result<(), CommandError> {
    // CheckWorkshopParameters: training needs a completed workshop.
    buildings::building_level(profile, 3)?;
    let values: Vec<i64> = args.iter().map(integer).collect::<Result<_, _>>()?;
    match (cid, values.as_slice()) {
        (1700, [kind]) => {
            let kind = usize::try_from(*kind).map_err(|_| CommandError::Invalid)?;
            // GameProfile::AddUnitToQueue 0x510e0c: a unit is available when its
            // uLs level is valid (IsUnlocked), not by workshop level, and it is
            // accepted while the army and queue are below the minivan capacity,
            // even if this unit then fills it past the limit (0x511148).
            let l = level(profile, kind, rules)?;
            if weight(profile, true, rules)? >= buildings::capacity(profile, 2)? {
                return Err(CommandError::Invalid);
            }
            buildings::spend(profile, "rE", l.cost)?;
            let n = count(profile, "uQC", kind)?;
            if n == 0 {
                profile["wD"]["uIQ"]
                    .as_array_mut()
                    .ok_or(CommandError::Invalid)?
                    .push(kind.into());
            }
            profile["wD"]["uQC"][kind] = (n + 1).into();
            if profile["wD"]["uIS"] == 100 {
                begin_next(profile, now, rules)?;
            }
        }
        (1701, [0]) => {
            let active = integer(&profile["wD"]["uIS"])?;
            if active == 100 {
                return Err(CommandError::Invalid);
            }
            let start = profile["wD"]["sT"].as_u64().ok_or(CommandError::Invalid)?;
            let duration = profile["wD"]["sTD"].as_u64().ok_or(CommandError::Invalid)?;
            let end = start + duration * 1000;
            let mut total_ms = end.saturating_sub(now);
            for kind in 0..rules.units.len() {
                total_ms += count(profile, "uQC", kind)? as u64
                    * level(profile, kind, rules)?.seconds
                    * 1000;
            }
            buildings::spend(
                profile,
                "rG",
                buildings::gems_for_time(total_ms.div_ceil(1000)),
            )?;
            // Shift the active timer back, as FinishUnitsInstantly does. Feed
            // the future timestamp through the queue while retaining server time.
            let shift = total_ms.div_ceil(1000) * 1000 + 1;
            advance_with(profile, now + shift, rules)?;
            let shifted = profile["wD"]["sT"].as_u64().ok_or(CommandError::Invalid)?;
            profile["wD"]["sT"] = shifted.saturating_sub(shift).into();
        }
        (1702, [kind, slot]) => {
            let kind = usize::try_from(*kind).map_err(|_| CommandError::Invalid)?;
            let cost = level(profile, kind, rules)?.cost;
            if *slot == 1001 {
                if profile["wD"]["uIS"].as_u64() != Some(kind as u64) {
                    return Err(CommandError::Invalid);
                }
                profile["wD"]["uIS"] = 100.into();
                profile["wD"]["sT"] = now.into();
                profile["wD"]["sTD"] = 0.into();
                begin_next(profile, now, rules)?;
            } else {
                let slot = usize::try_from(*slot).map_err(|_| CommandError::Invalid)?;
                if profile["wD"]["uIQ"][slot].as_u64() != Some(kind as u64) {
                    return Err(CommandError::Invalid);
                }
                let n = count(profile, "uQC", kind)?;
                if n == 0 {
                    return Err(CommandError::Invalid);
                }
                profile["wD"]["uQC"][kind] = (n - 1).into();
                if n == 1 {
                    profile["wD"]["uIQ"].as_array_mut().unwrap().remove(slot);
                }
            }
            buildings::refund_energy(profile, cost)?;
        }
        (1703, [kind, slot, refund @ (0 | 1)]) => {
            let kind = usize::try_from(*kind).map_err(|_| CommandError::Invalid)?;
            let slot = usize::try_from(*slot).map_err(|_| CommandError::Invalid)?;
            let cost = level(profile, kind, rules)?.cost;
            if profile["wD"]["uL"][slot].as_u64() != Some(kind as u64) {
                return Err(CommandError::Invalid);
            }
            let n = count(profile, "uLC", kind)?;
            if n == 0 {
                return Err(CommandError::Invalid);
            }
            profile["wD"]["uLC"][kind] = (n - 1).into();
            if n == 1 {
                profile["wD"]["uL"].as_array_mut().unwrap().remove(slot);
            }
            if *refund == 1 {
                buildings::refund_energy(profile, cost)?;
            }
        }
        _ => return Err(CommandError::Invalid),
    }
    advance_with(profile, now, rules)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn seed() -> Value {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        p["lUT"] = 1000.into();
        p["bls"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":3,"ty":3,"l":0,"s":0,"sS":0,"ts":1000,"tsD":0}));
        p
    }

    #[test]
    fn apk_fallback_units_are_free_instant_and_capacity_limited() {
        let mut p = seed();
        for _ in 0..12 {
            apply(&mut p, 1700, &[json!(0)], 1000).unwrap();
        }
        assert_eq!(p["wD"]["uL"], json!([0]));
        assert_eq!(p["wD"]["uLC"][0], 12);
        assert_eq!(p["wD"]["uIS"], 100);
        assert_eq!(p["rE"], 2500);
        assert!(apply(&mut p, 1700, &[json!(0)], 1000).is_err());
        // A unit unlocked in uLs trains at workshop level 1, and the last one
        // is accepted below capacity (11 + 2 housing); it waits in the queue
        // until the minivan has room for it.
        let mut p = seed();
        for _ in 0..11 {
            apply(&mut p, 1700, &[json!(0)], 1000).unwrap();
        }
        apply(&mut p, 1700, &[json!(1)], 1000).unwrap();
        assert_eq!(p["wD"]["uLC"][1], 0);
        assert_eq!(p["wD"]["uIS"], 1);
        assert!(apply(&mut p, 1700, &[json!(0)], 1000).is_err());
    }

    #[test]
    fn invalid_training_rejects_the_entire_command_batch() {
        let p = seed();
        let batch = json!([
            {"cid":1700,"args":[0],"timestamp":1000},
            {"cid":1700,"args":[99],"timestamp":1000}
        ]);
        assert_eq!(
            crate::commands::apply(&p, &batch, 1),
            Err(CommandError::Invalid)
        );
        assert_eq!(p["wD"]["uLC"][0], 0);
        assert_eq!(p["rE"], 2500);
    }

    // Synthetic positive costs/times exercise the timer mechanism; production
    // rules remain the zero values actually recovered from the APK fallback.
    fn timed_rules() -> Rules {
        let mut rules = RULES.clone();
        rules.units[0].levels[0].seconds = 2;
        rules.units[0].levels[0].cost = 25;
        rules
    }

    #[test]
    fn timed_queue_charges_once_and_catches_up_after_reload() {
        let rules = timed_rules();
        let mut p = seed();
        for _ in 0..3 {
            apply_with(&mut p, 1700, &[json!(0)], 1000, &rules).unwrap();
        }
        assert_eq!(p["rE"], 2425);
        assert_eq!(p["wD"]["uQC"][0], 2);
        let mut p: Value = serde_json::from_str(&p.to_string()).unwrap();
        advance_with(&mut p, 2999, &rules).unwrap();
        assert_eq!(p["wD"]["uLC"][0], 0);
        advance_with(&mut p, 5000, &rules).unwrap();
        assert_eq!(p["wD"]["uLC"][0], 2);
        assert_eq!(p["wD"]["sT"], 5000);
        advance_with(&mut p, 7000, &rules).unwrap();
        advance_with(&mut p, 7000, &rules).unwrap();
        assert_eq!(p["wD"]["uLC"][0], 3);
        assert_eq!(p["wD"]["uIQ"], json!([]));
        assert_eq!(p["bls"][3]["sS"], 0);
    }

    #[test]
    fn cancel_and_premium_finish_preserve_queue_accounting() {
        let rules = timed_rules();
        let mut p = seed();
        for _ in 0..3 {
            apply_with(&mut p, 1700, &[json!(0)], 1000, &rules).unwrap();
        }
        apply_with(&mut p, 1702, &[json!(0), json!(0)], 1000, &rules).unwrap();
        assert_eq!(p["rE"], 2450);
        apply_with(&mut p, 1702, &[json!(0), json!(1001)], 1000, &rules).unwrap();
        assert_eq!(p["rE"], 2475);
        assert_eq!(p["wD"]["uQC"][0], 0);
        apply_with(&mut p, 1701, &[json!(0)], 1000, &rules).unwrap();
        assert_eq!(p["rG"], 299);
        assert_eq!(p["wD"]["uLC"][0], 1);
        assert_eq!(p["wD"]["uIS"], 100);
        apply_with(&mut p, 1703, &[json!(0), json!(0), json!(1)], 1000, &rules).unwrap();
        assert_eq!(p["wD"]["uLC"][0], 0);
        assert_eq!(p["wD"]["uL"], json!([]));
        assert_eq!(p["rE"], 2500);
        assert!(apply_with(&mut p, 1703, &[json!(0), json!(0), json!(1)], 1000, &rules).is_err());
    }

    #[test]
    fn save_army_snapshots_active_and_queued_units_without_training_or_spending() {
        let mut p = seed();
        for _ in 0..3 {
            apply_with(&mut p, 1700, &[json!(0)], 1000, &timed_rules()).unwrap();
        }
        p["pSD"]["pLC"][0] = 1.into();
        p["pSD"]["pQC"][0] = 2.into();
        p["pSD"]["pIS"] = 0.into();
        let before = p.clone();
        save_army(&mut p).unwrap();
        assert_eq!(p["wD"]["uILB"][0], 3);
        assert_eq!(p["pSD"]["pILB"][0], 4);
        assert_eq!(p["wD"]["uLC"], before["wD"]["uLC"]);
        assert_eq!(p["wD"]["uQC"], before["wD"]["uQC"]);
        assert_eq!(p["rE"], before["rE"]);
        let snapshot = p.clone();
        save_army(&mut p).unwrap();
        assert_eq!(p, snapshot);
    }
}

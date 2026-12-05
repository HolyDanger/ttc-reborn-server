use crate::commands::CommandError;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

#[derive(Deserialize)]
struct Rules {
    buildings: Vec<Building>,
    time_gems: [i64; 5],
}

#[derive(Deserialize)]
struct Building {
    #[serde(rename = "type")]
    kind: i64,
    name: String,
    squares: i64,
    resource: i64,
    levels: Vec<Level>,
    limits: Vec<usize>,
}

#[derive(Deserialize)]
struct Level {
    seconds: u64,
    cost: i64,
    treehouse_level: i64,
    xp: i64,
    param1: i64,
    param2: i64,
}

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/apk-building-rules.json"))
        .expect("verified APK building table")
});

#[derive(Deserialize)]
struct Prefix {
    #[serde(rename = "type")]
    kind: i64,
    prefix: String,
}

fn prefix(kind: i64) -> Result<&'static str, CommandError> {
    static PREFIXES: LazyLock<Vec<Prefix>> = LazyLock::new(|| {
        serde_json::from_str(include_str!("../data/apk-building-prefixes.json"))
            .expect("verified APK building prefixes")
    });
    PREFIXES
        .iter()
        .find(|b| b.kind == kind)
        .map(|b| b.prefix.as_str())
        .ok_or(CommandError::Invalid)
}

fn update_quest_count(profile: &mut Value, kind: i64, level: i64) -> Result<(), CommandError> {
    let count = profile["bls"]
        .as_array()
        .ok_or(CommandError::Invalid)?
        .iter()
        .filter(|b| b["ty"] == kind && b["s"] != 1 && b["l"].as_i64().is_some_and(|l| l >= level))
        .count() as i64;
    crate::quests::set_counter(profile, 13, count, level, prefix(kind)?)
}

/// Bootstrap only absolute building counts when upgrading an older local save.
pub fn refresh_quests(profile: &mut Value) -> Result<(), CommandError> {
    let finished: Vec<(i64, i64)> = profile["bls"]
        .as_array()
        .ok_or(CommandError::Invalid)?
        .iter()
        .filter(|b| b["s"] != 1)
        .map(|b| Ok((integer(&b["ty"])?, integer(&b["l"])?)))
        .collect::<Result<_, CommandError>>()?;
    for (kind, level) in finished {
        update_quest_count(profile, kind, level)?;
    }
    Ok(())
}

fn rule(kind: i64) -> Result<&'static Building, CommandError> {
    RULES
        .buildings
        .iter()
        .find(|r| r.kind == kind)
        .ok_or(CommandError::Invalid)
}

pub(crate) fn squares(kind: i64) -> Result<i64, CommandError> {
    Ok(rule(kind)?.squares)
}

pub(crate) fn name(kind: i64) -> Result<&'static str, CommandError> {
    Ok(&rule(kind)?.name)
}

fn integer(value: &Value) -> Result<i64, CommandError> {
    value.as_i64().ok_or(CommandError::Invalid)
}

fn index(profile: &Value, id: i64) -> Result<usize, CommandError> {
    profile["bls"]
        .as_array()
        .and_then(|list| list.iter().position(|b| b["id"].as_i64() == Some(id)))
        .ok_or(CommandError::Invalid)
}

fn free_builder(profile: &Value) -> Result<usize, CommandError> {
    let count = profile["bC"].as_u64().ok_or(CommandError::Invalid)? as usize;
    profile["bus"]
        .as_array()
        .and_then(|list| {
            list.iter().take(count).position(|b| {
                ["uBI", "rPI", "rRBI"]
                    .iter()
                    .all(|key| b[key].as_i64() == Some(-1))
            })
        })
        .ok_or(CommandError::Invalid)
}

fn treehouse_level(profile: &Value) -> Result<usize, CommandError> {
    profile["bls"]
        .as_array()
        .and_then(|list| list.iter().find(|b| b["ty"].as_i64() == Some(0)))
        .and_then(|b| b["l"].as_u64())
        .map(|v| v as usize)
        .ok_or(CommandError::Invalid)
}

pub(crate) fn spend(profile: &mut Value, field: &str, cost: i64) -> Result<(), CommandError> {
    let available = integer(&profile[field])?;
    if cost < 0 || available < cost {
        return Err(CommandError::Invalid);
    }
    profile[field] = (available - cost).into();
    Ok(())
}

fn resource(rule: &Building) -> Result<&'static str, CommandError> {
    match rule.resource {
        0 => Ok("rF"),
        2 => Ok("rE"),
        _ => Err(CommandError::Invalid),
    }
}

/// Profile command normalization follows FixBuildingPosition (50/100 units).
/// The test client and server share the APK selector-grid rectangles.
/// TileMap applies the same prop occupancy in the client.
pub(crate) fn position(
    profile: &Value,
    kind: i64,
    x: i64,
    y: i64,
    ignore_id: Option<i64>,
) -> Result<(i64, i64), CommandError> {
    let size = rule(kind)?.squares;
    let grid = if size % 2 == 0 { 100 } else { 50 };
    let bounds = crate::map::bounds(profile)?;
    if !bounds.contains(x, y, 0) {
        return Err(CommandError::Invalid);
    }
    let (x, y) = (x / grid * grid, y / grid * grid);
    let half = size * 50;
    if !bounds.contains(x, y, half) {
        return Err(CommandError::Invalid);
    }
    if crate::map::overlaps(profile, x, y, size)? {
        return Err(CommandError::Invalid);
    }
    for other in profile["bls"].as_array().ok_or(CommandError::Invalid)? {
        let id = integer(&other["id"])?;
        let other_kind = integer(&other["ty"])?;
        // The beaver dam has its own river placement and does not use the camp grid.
        if Some(id) == ignore_id || other_kind == 1 {
            continue;
        }
        let distance = (size + rule(other_kind)?.squares) * 50;
        if (integer(&other["x"])? - x).abs() < distance
            && (integer(&other["y"])? - y).abs() < distance
        {
            return Err(CommandError::Invalid);
        }
    }
    Ok((x, y))
}

/// Advance construction timers even after a disconnect. State 3 means completed
/// work awaiting ConfirmedBuildingUpgrade; XP is granted only on confirmation.
pub fn advance(profile: &mut Value, timestamp: u64) -> Result<(), CommandError> {
    let now = timestamp.max(profile["lUT"].as_u64().unwrap_or(0));
    let mut completed = Vec::new();
    let mut beavers = None;
    if let Some(buildings) = profile.get_mut("bls").and_then(Value::as_array_mut) {
        let mut released = Vec::new();
        for building in buildings {
            let status = integer(&building["s"])?;
            if matches!(status, 1 | 2)
                && building["ts"].as_u64().ok_or(CommandError::Invalid)? <= now
            {
                if status == 2 {
                    building["l"] = (integer(&building["l"])? + 1).into();
                }
                if status == 1 && matches!(building["ty"].as_i64(), Some(6 | 17)) {
                    let level = level(building)?;
                    // UpdateBuilding grants the generator its first resource at completion.
                    let first_ms = (3_600_000.0_f32 / level.param1 as f32) as u64;
                    building["ts"] = building["ts"]
                        .as_u64()
                        .unwrap()
                        .saturating_sub(first_ms)
                        .into();
                }
                // UpdateBuilding 0x519e34..44: a finished dam sets bC to its
                // new internal level + 1, before the 1004 confirmation.
                if building["ty"].as_i64() == Some(1) {
                    beavers = Some(integer(&building["l"])? + 1);
                }
                building["s"] = 3.into();
                building["tsD"] = 0.into();
                released.push(integer(&building["id"])?);
                completed.push((integer(&building["ty"])?, integer(&building["l"])?, status));
            }
        }
        if let Some(builders) = profile.get_mut("bus").and_then(Value::as_array_mut) {
            for builder in builders {
                if builder["uBI"]
                    .as_i64()
                    .is_some_and(|id| released.contains(&id))
                {
                    builder["uBI"] = (-1).into();
                }
            }
        }
    }
    if let Some(count) = beavers {
        profile["bC"] = count.into();
    }
    for (kind, level, old_status) in completed {
        crate::quests::increase(
            profile,
            if old_status == 1 { 2 } else { 5 },
            1,
            0,
            prefix(kind)?,
        )?;
        update_quest_count(profile, kind, level)?;
    }
    profile["lUT"] = now.into();
    Ok(())
}

fn level(building: &Value) -> Result<&'static Level, CommandError> {
    rule(integer(&building["ty"])?)?
        .levels
        .get(integer(&building["l"])? as usize)
        .ok_or(CommandError::Invalid)
}

pub fn capacity(profile: &Value, kind: i64) -> Result<i64, CommandError> {
    let building = profile["bls"]
        .as_array()
        .ok_or(CommandError::Invalid)?
        .iter()
        .find(|b| b["ty"].as_i64() == Some(kind) && b["s"].as_i64() != Some(1))
        .ok_or(CommandError::Invalid)?;
    Ok(level(building)?.param1)
}

/// GameProfile::AddFood 0x5017b8: coins up to the storage (an older
/// excess is kept) and quest type 6 set to the resulting balance.
pub(crate) fn add_food(profile: &mut Value, amount: i64) -> Result<(), CommandError> {
    let balance = integer(&profile["rF"])?;
    let total = (balance + amount).min(storage(profile, false)?.max(balance));
    profile["rF"] = total.into();
    crate::quests::set_counter(profile, 6, total, 0, "candy")
}

/// Second level parameter of the first finished building of a kind.
pub(crate) fn param2(profile: &Value, kind: i64) -> Result<i64, CommandError> {
    let building = profile["bls"]
        .as_array()
        .ok_or(CommandError::Invalid)?
        .iter()
        .find(|b| b["ty"].as_i64() == Some(kind) && b["s"].as_i64() != Some(1))
        .ok_or(CommandError::Invalid)?;
    Ok(level(building)?.param2)
}

/// Hourly output of every generator of one kind, whatever its state.
pub(crate) fn hourly_production(profile: &Value, kind: i64) -> Result<i64, CommandError> {
    let mut total = 0;
    for building in profile["bls"].as_array().ok_or(CommandError::Invalid)? {
        if building["ty"].as_i64() == Some(kind) {
            total += level(building)?.param1;
        }
    }
    Ok(total)
}

pub fn building_level(profile: &Value, kind: i64) -> Result<i64, CommandError> {
    let building = profile["bls"]
        .as_array()
        .ok_or(CommandError::Invalid)?
        .iter()
        .find(|b| b["ty"].as_i64() == Some(kind) && b["s"].as_i64() != Some(1))
        .ok_or(CommandError::Invalid)?;
    integer(&building["l"])
}

pub fn refund_energy(profile: &mut Value, amount: i64) -> Result<(), CommandError> {
    let balance = integer(&profile["rE"])?;
    let accepted = amount.min((storage(profile, true)? - balance).max(0));
    profile["rE"] = (balance + accepted).into();
    Ok(())
}

pub(crate) fn storage(profile: &Value, energy: bool) -> Result<i64, CommandError> {
    let mut total = 0;
    for building in profile["bls"].as_array().ok_or(CommandError::Invalid)? {
        if building["s"].as_i64() == Some(1) {
            continue;
        }
        let kind = integer(&building["ty"])?;
        if kind == 0 || kind == if energy { 18 } else { 7 } {
            let l = level(building)?;
            total += if energy && kind == 0 {
                l.param2
            } else {
                l.param1
            };
        }
    }
    Ok(total)
}

/// Uncollected output of finished generator `i` at `timestamp`, computed as
/// CollectResources does.
pub(crate) fn generator_stock(
    profile: &Value,
    i: usize,
    timestamp: u64,
) -> Result<i64, CommandError> {
    let b = &profile["bls"][i];
    if !matches!(b["ty"].as_i64(), Some(6 | 17)) || b["s"].as_i64() != Some(0) {
        return Ok(0);
    }
    let l = level(b)?;
    let elapsed = timestamp.saturating_sub(b["ts"].as_u64().ok_or(CommandError::Invalid)?);
    let generated = ((elapsed as f32 * (1.0_f32 / 3_600_000.0)) * l.param1 as f32) as i64;
    Ok(generated.min(l.param2))
}

/// Removes `amount` from generator `i`'s buffer at `timestamp`: like collect,
/// the timestamp is rebuilt from what remains of the (capped) stock then, so
/// output regrows only from that moment.
pub(crate) fn take_from_generator(
    profile: &mut Value,
    i: usize,
    amount: i64,
    timestamp: u64,
) -> Result<(), CommandError> {
    let l = level(&profile["bls"][i])?;
    if amount <= 0 || l.param1 <= 0 {
        return Ok(());
    }
    let remaining = (generator_stock(profile, i, timestamp)? - amount).max(0);
    let retained_ms = ((remaining as f32 / (l.param1 as f32 * (1.0_f32 / 3600.0))) * 1000.0) as u64;
    profile["bls"][i]["ts"] = timestamp.saturating_sub(retained_ms).into();
    Ok(())
}

/// CollectResources derives the buffer from its timestamp rather than serializing
/// a second balance. Preserve uncollected units when the shared storage fills.
pub fn collect(profile: &mut Value, id: i64, timestamp: u64) -> Result<(), CommandError> {
    let i = index(profile, id)?;
    let b = &profile["bls"][i];
    let kind = integer(&b["ty"])?;
    if !matches!(kind, 6 | 17) || b["s"].as_i64() != Some(0) {
        return Err(CommandError::Invalid);
    }
    let l = level(b)?;
    let elapsed = timestamp.saturating_sub(b["ts"].as_u64().ok_or(CommandError::Invalid)?);
    let generated = ((elapsed as f32 * (1.0_f32 / 3_600_000.0)) * l.param1 as f32) as i64;
    let generated = generated.min(l.param2);
    let field = if kind == 17 { "rE" } else { "rF" };
    let balance = integer(&profile[field])?;
    let accepted = generated.min((storage(profile, kind == 17)? - balance).max(0));
    profile[field] = (balance + accepted).into();
    let remaining = generated - accepted;
    let retained_ms = ((remaining as f32 / (l.param1 as f32 * (1.0_f32 / 3600.0))) * 1000.0) as u64;
    profile["bls"][i]["ts"] = timestamp.saturating_sub(retained_ms).into();
    Ok(())
}

pub(crate) fn gems_for_time(seconds: u64) -> i64 {
    let p = RULES.time_gems;
    if seconds == 0 {
        return 0;
    }
    if seconds <= 60 {
        return p[0];
    }
    let (offset, denominator, low, high) = if seconds <= 3600 {
        (60, 3540, p[1], p[2])
    } else if seconds <= 86400 {
        (3600, 82800, p[2], p[3])
    } else {
        (86400, 518400, p[3], p[4])
    };
    let ratio = (seconds - offset) as f32 * (1.0f32 / denominator as f32);
    ratio.mul_add((high - low) as f32, low as f32).ceil() as i64
}

pub fn apply(
    profile: &mut Value,
    cid: i64,
    args: &[Value],
    timestamp: u64,
) -> Result<(), CommandError> {
    let values: Vec<i64> = args.iter().map(integer).collect::<Result<_, _>>()?;
    match (cid, values.as_slice()) {
        (1000, [kind, x, y]) => {
            let r = rule(*kind)?;
            let level = r.levels.first().ok_or(CommandError::Invalid)?;
            let th = treehouse_level(profile)?;
            let count = profile["bls"]
                .as_array()
                .ok_or(CommandError::Invalid)?
                .iter()
                .filter(|b| b["ty"].as_i64() == Some(*kind))
                .count();
            if level.treehouse_level > th as i64 + 1
                || count >= *r.limits.get(th).ok_or(CommandError::Invalid)?
            {
                return Err(CommandError::Invalid);
            }
            let builder = free_builder(profile)?;
            let (x, y) = position(profile, *kind, *x, *y, None)?;
            let mut id = 0;
            while profile["bls"]
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b["id"].as_i64() == Some(id))
            {
                id += 1;
            }
            crate::map::spend_resource_and_gems(profile, resource(r)?, level.cost)?;
            let end = timestamp
                .checked_add(level.seconds * 1000)
                .ok_or(CommandError::Invalid)?;
            profile["bls"].as_array_mut().unwrap().push(json!({"id":id,"d":r.name,"ty":kind,"l":0,"s":1,"sS":0,"x":x,"y":y,"ts":end,"tsD":level.seconds}));
            profile["bus"][builder]["uBI"] = id.into();
        }
        (1001, [id]) => {
            let i = index(profile, *id)?;
            let kind = integer(&profile["bls"][i]["ty"])?;
            if profile["bls"][i]["s"].as_i64() != Some(0) {
                return Err(CommandError::Invalid);
            }
            if (kind == 3
                && (profile["wD"]["uIS"].as_i64() != Some(100)
                    || profile["wD"]["uIQ"]
                        .as_array()
                        .is_none_or(|q| !q.is_empty())))
                || (kind == 5
                    && profile["pSD"]["pQ"]
                        .as_array()
                        .is_none_or(|q| !q.is_empty()))
            {
                return Err(CommandError::Invalid);
            }
            let r = rule(kind)?;
            let level = r
                .levels
                .get(integer(&profile["bls"][i]["l"])? as usize + 1)
                .ok_or(CommandError::Invalid)?;
            if level.treehouse_level > treehouse_level(profile)? as i64 + 1 {
                return Err(CommandError::Invalid);
            }
            // StartBuildingUpgrade skips the builder check (0x51e1d8) and the
            // assignment (0x51e6bc) for the Beaver's Dam.
            let builder = if kind == 1 {
                None
            } else {
                Some(free_builder(profile)?)
            };
            if matches!(kind, 6 | 17) {
                collect(profile, *id, timestamp)?;
            }
            crate::map::spend_resource_and_gems(profile, resource(r)?, level.cost)?;
            // StartBuildingUpgrade 0x51e5dc..0x51e5fc also takes
            // GetGemsRequiredForUpgrade 0x400640: only the Beaver's Dam has a
            // price, the next level's second parameter (500, 1000, ...).
            if kind == 1 {
                spend(profile, "rG", level.param2)?;
            }
            profile["bls"][i]["s"] = 2.into();
            profile["bls"][i]["ts"] = (timestamp + level.seconds * 1000).into();
            profile["bls"][i]["tsD"] = level.seconds.into();
            if let Some(builder) = builder {
                profile["bus"][builder]["uBI"] = (*id).into();
            }
        }
        // GameProfile::CancelBuildingUpgrade 0x51ef70: half the price, truncated,
        // always comes back as coins (AddFood). A cancelled construction removes
        // the building (0x51f29c); a cancelled upgrade leaves it idle at lUT.
        (1002, [id]) => {
            let i = index(profile, *id)?;
            let status = integer(&profile["bls"][i]["s"])?;
            let r = rule(integer(&profile["bls"][i]["ty"])?)?;
            let next = match status {
                1 => 0,
                2 => integer(&profile["bls"][i]["l"])? as usize + 1,
                _ => return Err(CommandError::Invalid),
            };
            let cost = r.levels.get(next).ok_or(CommandError::Invalid)?.cost;
            for builder in profile["bus"].as_array_mut().ok_or(CommandError::Invalid)? {
                if builder["uBI"] == *id {
                    builder["uBI"] = (-1).into();
                }
            }
            add_food(profile, cost / 2)?;
            if status == 1 {
                profile["bls"].as_array_mut().unwrap().remove(i);
            } else {
                let b = &mut profile["bls"][i];
                b["s"] = 0.into();
                b["ts"] = timestamp.into();
                b["tsD"] = 0.into();
            }
        }
        (1003, [id]) => {
            let i = index(profile, *id)?;
            if !matches!(profile["bls"][i]["s"].as_i64(), Some(1 | 2)) {
                return Err(CommandError::Invalid);
            }
            let end = profile["bls"][i]["ts"]
                .as_u64()
                .ok_or(CommandError::Invalid)?;
            let seconds = end.saturating_sub(timestamp) / 1000;
            spend(profile, "rG", gems_for_time(seconds))?;
            profile["bls"][i]["ts"] = timestamp.into();
        }
        (1004, [id, 0]) => {
            let i = index(profile, *id)?;
            if profile["bls"][i]["s"].as_i64() != Some(3) {
                return Err(CommandError::Invalid);
            }
            let kind = integer(&profile["bls"][i]["ty"])?;
            let r = rule(kind)?;
            let level = r
                .levels
                .get(integer(&profile["bls"][i]["l"])? as usize)
                .ok_or(CommandError::Invalid)?;
            profile["xB"] = (integer(&profile["xB"])? + level.xp).into();
            profile["bls"][i]["s"] = 0.into();
            if kind != 6 && kind != 17 {
                profile["bls"][i]["ts"] = timestamp.into();
            }
        }
        (1100, [id, x, y, 0, 0]) => {
            let i = index(profile, *id)?;
            let kind = integer(&profile["bls"][i]["ty"])?;
            if kind == 1 {
                return Err(CommandError::Invalid);
            }
            let (x, y) = position(profile, kind, *x, *y, Some(*id))?;
            profile["bls"][i]["x"] = x.into();
            profile["bls"][i]["y"] = y.into();
        }
        _ => return Err(CommandError::Invalid),
    }
    advance(profile, timestamp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands;

    fn seed() -> Value {
        let mut profile: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        profile["lUT"] = 1000.into();
        profile
    }

    fn generator(kind: i64) -> Value {
        let mut p = seed();
        p["lUT"] = 1_000_000.into();
        p["bls"].as_array_mut().unwrap().push(json!({"id":3,"d":"test generator","ty":kind,"l":0,"s":0,"sS":0,"x":2500,"y":2500,"ts":1_000_000,"tsD":0}));
        p
    }

    #[test]
    fn apk_generators_accumulate_offline_and_stop_at_buffer_capacity() {
        let p = generator(6);
        let collected = command(&p, 1300, json!([3, 1]), 4_600_000).unwrap();
        assert_eq!(collected["rF"], 3200); // 900/hour capped by its 700-unit buffer.
        let repeated = command(&collected, 1300, json!([3, 1]), 4_600_000).unwrap();
        assert_eq!(repeated["rF"], 3200);
        let p = generator(17);
        assert_eq!(
            command(&p, 1300, json!([3, 1]), 4_600_000).unwrap()["rE"],
            3100
        );
        assert_eq!(
            command(&p, 1300, json!([3, 1]), 87_400_000).unwrap()["rE"],
            3500
        );
    }

    #[test]
    fn full_storage_retains_uncollected_production_across_reload() {
        let mut p = generator(17);
        p["rE"] = 6998.into();
        let full = command(&p, 1300, json!([3, 1]), 4_600_000).unwrap();
        assert_eq!(full["rE"], 7000);
        let mut reloaded: Value = serde_json::from_str(&full.to_string()).unwrap();
        reloaded["rE"] = 6000.into(); // Test fixture: space becomes available.
        let collected = command(&reloaded, 1300, json!([3, 1]), 4_600_000).unwrap();
        assert!((6597..=6598).contains(&collected["rE"].as_i64().unwrap())); // native f32 rounding
        assert!(command(&p, 1300, json!([0, 1]), 4_600_000).is_err());
        assert!(command(&p, 1300, json!([3, -1]), 4_600_000).is_err());
    }

    #[test]
    fn generator_starts_at_completion_and_cannot_be_collected_during_upgrade() {
        let mut p = generator(17);
        p["bls"][3]["s"] = 1.into();
        p["bls"][3]["ts"] = 1_100_000.into();
        p["bus"][0]["uBI"] = 3.into();
        assert!(command(&p, 1300, json!([3, 1]), 1_099_999).is_err());
        let confirmed = command(&p, 1004, json!([3, 0]), 1_100_000).unwrap();
        assert_eq!(confirmed["bls"][3]["ts"], 1_094_000);
        assert_eq!(
            command(&confirmed, 1300, json!([3, 1]), 1_100_000).unwrap()["rE"],
            2501
        );
        let mut confirmed = confirmed;
        confirmed["bls"][0]["l"] = 1.into(); // Level-two generator requires level-two Treehouse.
        let upgraded = command(&confirmed, 1001, json!([3]), 1_100_000).unwrap();
        assert!(command(&upgraded, 1300, json!([3, 1]), 1_100_000).is_err());
    }

    fn command(
        profile: &Value,
        cid: i64,
        args: Value,
        timestamp: u64,
    ) -> Result<Value, CommandError> {
        commands::apply(
            profile,
            &json!([{"cid":cid,"timestamp":timestamp,"args":args}]),
            1,
        )
    }

    #[test]
    fn construction_charges_apk_price_and_completes_after_reconnect() {
        let original = seed();
        let built = command(&original, 1000, json!([3, 250, 1550]), 1000).unwrap();
        assert_eq!(built["rE"], 2350);
        assert_eq!(built["bls"][3]["d"], "Workshop");
        assert_eq!(built["bls"][3]["ts"], 21000);
        assert_eq!(built["bus"][0]["uBI"], 3);
        assert!(command(&built, 1000, json!([6, 1650, 1550]), 1001).is_err());
        assert!(command(&built, 1004, json!([3, 0]), 20999).is_err());
        // Simulate the persisted profile being loaded by a new connection.
        let mut reloaded: Value = serde_json::from_str(&built.to_string()).unwrap();
        advance(&mut reloaded, 21000).unwrap();
        assert_eq!(reloaded["bls"][3]["s"], 3);
        assert_eq!(reloaded["bus"][0]["uBI"], -1);
        let confirmed = command(&reloaded, 1004, json!([3, 0]), 21000).unwrap();
        assert_eq!(confirmed["xB"], 4);
        assert_eq!(confirmed["bls"][3]["s"], 0);
        assert!(command(&confirmed, 1004, json!([3, 0]), 21001).is_err());
    }

    #[test]
    fn invalid_purchase_rolls_back_batch_and_preserves_resources() {
        let original = seed();
        for args in [
            json!([3, 950, 1050]),
            json!([16, 1800, 2200]),
            json!([3, -1, 2200]),
            json!([3, 1800]),
        ] {
            assert!(command(&original, 1000, args, 1000).is_err());
        }
        let batch = json!([
            {"cid":1000,"timestamp":1000,"args":[3,250,1550]},
            {"cid":1000,"timestamp":1000,"args":[6,1650,1550]}
        ]);
        assert_eq!(
            commands::apply(&original, &batch, 1),
            Err(CommandError::Invalid)
        );
        assert_eq!(original["rE"], 2500);
        assert_eq!(original["bls"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn treehouse_upgrade_and_premium_finish_use_apk_costs() {
        let original = seed();
        let upgraded = command(&original, 1001, json!([0]), 1000).unwrap();
        assert_eq!(upgraded["rF"], 1750);
        assert_eq!(upgraded["bls"][0]["ts"], 31000);
        let finished = command(&upgraded, 1003, json!([0]), 1000).unwrap();
        assert_eq!(finished["rG"], 299);
        assert_eq!(finished["bls"][0]["l"], 1);
        assert_eq!(finished["bls"][0]["s"], 3);
        assert_eq!(finished["bus"][0]["uBI"], -1);
        let confirmed = command(&finished, 1004, json!([0, 0]), 1000).unwrap();
        assert_eq!(confirmed["xB"], 5);
        let mut broke = confirmed.clone();
        broke["rG"] = 0.into();
        assert!(command(&broke, 1001, json!([0]), 1000).is_err());
        // SpendResources buys the missing coins with gems at the food curve.
        let cost = original["rF"].as_i64().unwrap() - 1750;
        let mut poor = original.clone();
        poor["rF"] = 100.into();
        let bought = command(&poor, 1001, json!([0]), 1000).unwrap();
        assert_eq!(bought["rF"], 0);
        assert_eq!(
            original["rG"].as_i64().unwrap() - bought["rG"].as_i64().unwrap(),
            {
                // 100..1000 coins interpolate 1..5 gems, truncated.
                let missing = (cost - 100) as f32;
                ((missing - 100.0) * (1.0 / 900.0)).mul_add(4.0, 1.0) as i64
            }
        );
        poor["rG"] = 0.into();
        assert!(command(&poor, 1001, json!([0]), 1000).is_err());
    }

    #[test]
    fn beaver_dam_upgrade_costs_gems_needs_no_builder_and_adds_beavers() {
        let mut p = seed();
        p["rG"] = 2000.into();
        p["bus"][0]["uBI"] = 99.into(); // the only beaver is busy
        let dam = p["bls"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["ty"] == 1)
            .unwrap()["id"]
            .as_i64()
            .unwrap();
        let started = command(&p, 1001, json!([dam]), 1000).unwrap();
        assert_eq!(started["rG"], 1500);
        // Upgrade time is 0: the dam completes at once and bC follows it.
        assert_eq!(started["bC"], 2);
        let done = command(&started, 1004, json!([dam, 0]), 1000).unwrap();
        assert_eq!(done["bC"], 2);
        assert_eq!(done["bus"][0]["uBI"], 99);
    }

    #[test]
    fn move_validates_occupancy_and_preserves_other_buildings() {
        let original = seed();
        assert!(command(&original, 1100, json!([2, 950, 1050, 0, 0]), 1000).is_err());
        let moved = command(&original, 1100, json!([2, 1600, 1000, 0, 0]), 1000).unwrap();
        assert_eq!(moved["bls"][2]["x"], 1600);
        assert_eq!(moved["bls"][0], original["bls"][0]);
    }

    #[test]
    fn tutorial_tower_and_workshop_fit_the_repaired_playable_quadrant() {
        let original = seed();
        let tower = command(&original, 1000, json!([9, 750, 1650]), 1000).unwrap();
        assert_eq!(tower["bls"][3]["x"], 750);
        assert_eq!(tower["rF"], 2300);
        for args in [
            json!([9, 1900, 1900]),
            json!([9, 2000, 2000]),
            json!([9, 0, 0]),
        ] {
            assert!(command(&original, 1000, args, 1000).is_err());
        }
        let tower = command(&tower, 1003, json!([3]), 1000).unwrap();
        let tower = command(&tower, 1004, json!([3, 0]), 1000).unwrap();
        let workshop = command(&tower, 1000, json!([3, 250, 1550]), 1000).unwrap();
        assert_eq!(workshop["bls"][4]["x"], 250);
    }

    #[test]
    fn gem_curve_matches_apk_breakpoints() {
        for (seconds, expected) in [
            (0, 0),
            (1, 1),
            (60, 1),
            (3600, 20),
            (86400, 260),
            (604800, 1000),
        ] {
            assert_eq!(gems_for_time(seconds), expected);
        }
    }
}

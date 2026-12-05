//! Native prop protocol with a reconstructed home forest. Obstacles around the
//! camp are measured from a 2018 build-mode video grid (layout v4) and from a
//! camera zoom over the whole map (layout v6); only cells no frame shows are
//! filled from an enemy camp's pattern. Layouts v7 and v8 add a few trees,
//! rocks and grass at the user's request. Camp bounds come from APK meshes.
use crate::{buildings, commands::CommandError};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

#[derive(Deserialize)]
struct Layout {
    version: i64,
    props: Vec<Prop>,
    /// Authored v1-v3 placeholders and v5 generated corners, replaced by
    /// measured props.
    retired: Vec<Retired>,
    /// Earlier fingerprints of props whose model was later identified.
    corrected: Vec<Retired>,
}

#[derive(Deserialize)]
struct Retired {
    id: i64,
    ty: i64,
    #[serde(rename = "pT")]
    prefab: i64,
    x: i64,
    y: i64,
}

impl Retired {
    /// Regrowth reuses max+1 IDs, so only the full authored fingerprint counts.
    /// A regrown prop with the same ID, model and cell is indistinguishable from
    /// the authored one and is retired like it.
    fn matches(&self, p: &Value) -> Result<bool, CommandError> {
        Ok(integer(&p["id"])? == self.id
            && integer(&p["ty"])? == self.ty
            && integer(&p["pT"])? == self.prefab
            && (integer(&p["x"])?, integer(&p["y"])?) == (self.x, self.y))
    }
}

#[derive(Deserialize)]
struct MapRules {
    dimensions: Vec<[i64; 2]>,
}

static MAP_RULES: LazyLock<MapRules> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/apk-map-bounds.json"))
        .expect("APK selector-grid rectangles")
});

#[derive(Debug, PartialEq)]
pub struct Bounds {
    pub min_x: i64,
    pub min_y: i64,
    pub maximum: i64,
}

impl Bounds {
    pub fn contains(&self, x: i64, y: i64, half: i64) -> bool {
        x - half >= self.min_x
            && y - half >= self.min_y
            && x + half <= self.maximum
            && y + half <= self.maximum
    }
}

fn level_bounds(level: usize) -> Result<Bounds, CommandError> {
    let [width, depth] = MAP_RULES
        .dimensions
        .get(level)
        .ok_or(CommandError::Invalid)?;
    Ok(Bounds {
        min_x: 1900 - width * 100,
        min_y: 1900 - depth * 100,
        maximum: 1900,
    })
}

#[derive(Deserialize)]
struct Prop {
    id: i64,
    ty: i64,
    #[serde(rename = "pT")]
    prefab: i64,
    x: i64,
    y: i64,
    #[serde(rename = "tL")]
    level: i64,
    /// Layout version that introduced the prop; older saves receive it once.
    since: i64,
}

static LAYOUT: LazyLock<Layout> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/reconstructed-map.json"))
        .expect("local reconstructed map")
});

#[derive(Clone, Deserialize)]
struct RemovalRow {
    cost: i64,
    seconds: u64,
    xp: i64,
}

#[derive(Deserialize)]
struct OriginalPropLocation {
    id: i64,
    ty: usize,
    level: usize,
}

#[derive(Deserialize)]
struct RemovalRules {
    rows: Vec<RemovalRow>,
    locations: Vec<OriginalPropLocation>,
    food_gems: [i64; 5],
}

static REMOVAL_RULES: LazyLock<RemovalRules> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/apk-prop-rules.json"))
        .expect("original APK prop fallback rules")
});

/// GetGemsPriceForFood 0x4eb2bc for an amount of coins.
pub(crate) fn gems_for_food(amount: i64) -> i64 {
    REMOVAL_RULES.gems_for_food(amount)
}

/// Coins ("rF") or energy ("rE"), buying any shortfall with gems.
pub(crate) fn spend_resource_and_gems(
    profile: &mut Value,
    field: &str,
    cost: i64,
) -> Result<(), CommandError> {
    REMOVAL_RULES.spend_and_gems(profile, field, cost)
}

impl RemovalRules {
    fn gems_for_food(&self, amount: i64) -> i64 {
        if amount <= 0 {
            return 0;
        }
        if amount <= 100 {
            return self.food_gems[0];
        }
        let (offset, span, low, high) = if amount <= 1000 {
            (100, 900, self.food_gems[0], self.food_gems[1])
        } else if amount <= 10000 {
            (1000, 9000, self.food_gems[1], self.food_gems[2])
        } else if amount <= 100000 {
            (10000, 90000, self.food_gems[2], self.food_gems[3])
        } else {
            (100000, 900000, self.food_gems[3], self.food_gems[4])
        };
        // GetGemsPriceForFood 0x4eb374..380 multiplies by an f32 reciprocal,
        // then uses FMADD before truncation. Division/separate addition can
        // charge an extra gem at rounding boundaries (e.g. 380421 coins).
        let fraction = (amount - offset) as f32 * (1.0_f32 / span as f32);
        fraction.mul_add((high - low) as f32, low as f32) as i64
    }

    fn spend_food_and_gems(&self, profile: &mut Value, cost: i64) -> Result<(), CommandError> {
        self.spend_and_gems(profile, "rF", cost)
    }

    /// GameProfile::SpendResources 0x50e27c: a shortfall is bought with gems
    /// and the balance drops to 0. GetGemsPriceForEnergy 0x4eb388 reads
    /// GOD+0xac, which InitFromCode 0x436cd8..0x436d1c fills with the same
    /// [1, 5, 25, 125, 600] curve as food (GOD+0x5c).
    fn spend_and_gems(
        &self,
        profile: &mut Value,
        field: &str,
        cost: i64,
    ) -> Result<(), CommandError> {
        let balance = integer(&profile[field])?;
        if cost < 0 || balance < 0 {
            return Err(CommandError::Invalid);
        }
        if cost <= balance {
            return buildings::spend(profile, field, cost);
        }
        let gems = self.gems_for_food(cost - balance);
        buildings::spend(profile, "rG", gems)?;
        profile[field] = 0.into();
        Ok(())
    }

    fn row(&self, ty: usize, level: usize) -> Result<&RemovalRow, CommandError> {
        if ty > 2 {
            return Err(CommandError::Invalid);
        }
        let row = self
            .rows
            .get(
                level
                    .checked_mul(3)
                    .and_then(|i| i.checked_add(ty))
                    .ok_or(CommandError::Invalid)?,
            )
            .ok_or(CommandError::Invalid)?;
        if !(0..=i32::MAX as i64).contains(&row.cost)
            || !(0..=i32::MAX as i64).contains(&row.xp)
            || row.seconds > i32::MAX as u64
        {
            return Err(CommandError::Invalid);
        }
        Ok(row)
    }

    fn for_prop(&self, prop: &Value) -> Result<&RemovalRow, CommandError> {
        self.row(
            prop["ty"].as_u64().ok_or(CommandError::Invalid)? as usize,
            prop["tL"].as_u64().ok_or(CommandError::Invalid)? as usize,
        )
    }

    fn completion_xp(&self, id: i64) -> Result<i64, CommandError> {
        // UpdateProp searches original PropLocation by ID, not the live prop's
        // type/level. Do not invent XP for authored map IDs absent that table.
        self.locations
            .iter()
            .find(|p| p.id == id)
            .map_or(Ok(0), |p| self.row(p.ty, p.level).map(|r| r.xp))
    }
}

fn integer(v: &Value) -> Result<i64, CommandError> {
    v.as_i64().ok_or(CommandError::Invalid)
}

fn house_level(profile: &Value) -> Result<usize, CommandError> {
    profile["bls"]
        .as_array()
        .and_then(|bs| bs.iter().find(|b| b["ty"] == 0))
        .and_then(|b| b["l"].as_u64())
        .map(|n| n as usize)
        .ok_or(CommandError::Invalid)
}

pub fn bounds(profile: &Value) -> Result<Bounds, CommandError> {
    level_bounds(house_level(profile)?)
}

pub fn overlaps(profile: &Value, x: i64, y: i64, squares: i64) -> Result<bool, CommandError> {
    for prop in profile["ps"].as_array().ok_or(CommandError::Invalid)? {
        // Ignore the 110 duplicate, empty id=0 constructor placeholders.
        if prop["id"] == 0 {
            continue;
        }
        let kind = integer(&prop["ty"])?;
        if !(0..=2).contains(&kind) {
            return Err(CommandError::Invalid);
        }
        let distance = (squares + kind + 2) * 50;
        if (integer(&prop["x"])? - x).abs() < distance
            && (integer(&prop["y"])? - y).abs() < distance
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// One-time migration only. Never re-create removed props on subsequent logins,
/// overwrite genuine prop data or place trees over existing work. A separate
/// bounds migration repairs only buildings outside the recovered APK rectangle.
pub fn initialize(profile: &mut Value) -> Result<(), CommandError> {
    if profile["revMapVersion"].as_i64().unwrap_or(0) >= LAYOUT.version {
        return repair_legacy_bounds(profile);
    }
    let props = profile["ps"].as_array().ok_or(CommandError::Invalid)?;
    // Only a never-migrated seed gets the whole forest: an empty list in a
    // migrated save means the player already cleared the camp.
    let placeholders = profile["revMapVersion"].as_i64().unwrap_or(0) == 0
        && (props.is_empty()
            || props
                .iter()
                .all(|p| p["id"] == 0 && p["x"] == 0 && p["y"] == 0));
    if placeholders {
        let mut result = Vec::new();
        for p in &LAYOUT.props {
            if !building_collision(profile, p)? {
                result.push(json!({"id":p.id,"ty":p.ty,"pT":p.prefab,"x":p.x,"y":p.y,"tL":p.level,"s":0,"ts":0,"tsD":0}));
            }
        }
        profile["ps"] = result.into();
        // The constructor seed was exported days earlier. A newly migrated
        // forest must not interpret that export date as missed growth cycles.
        profile["pLST"] =
            (profile["lUT"].as_u64().ok_or(CommandError::Invalid)? + 28_800_000).into();
    } else {
        if matches!(profile["revMapVersion"].as_i64(), Some(1 | 2)) {
            // Align only existing v1 reconstruction props to the native odd/even
            // grid. v2 keeps its coordinates and only updates expansion gates.
            // Removed IDs stay removed.
            let mut aligned = Vec::new();
            for mut p in props.clone() {
                if let Some(spec) = LAYOUT.props.iter().find(|r| p["id"] == r.id) {
                    if profile["revMapVersion"] == 1 {
                        if building_collision(profile, spec)? {
                            continue;
                        }
                        p["x"] = spec.x.into();
                        p["y"] = spec.y.into();
                    }
                    p["tL"] = spec.level.into();
                }
                aligned.push(p);
            }
            profile["ps"] = aligned.into();
        }
        // A migrated save with no props left was cleared by the player; it gets
        // no new forest either.
        if let Some(from @ 1..=7) = profile["revMapVersion"].as_i64()
            && !profile["ps"].as_array().is_some_and(Vec::is_empty)
        {
            replace_retired_props(profile, from)?;
        }
    }
    profile["revMapVersion"] = LAYOUT.version.into();
    repair_legacy_bounds(profile)
}

fn building_collision(profile: &Value, p: &Prop) -> Result<bool, CommandError> {
    for b in profile["bls"].as_array().ok_or(CommandError::Invalid)? {
        let kind = integer(&b["ty"])?;
        if kind == 1 {
            continue;
        }
        let distance = (buildings::squares(kind)? + p.ty + 2) * 50;
        if (integer(&b["x"])? - p.x).abs() < distance && (integer(&b["y"])? - p.y).abs() < distance
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Untouched authored placeholders give way to the measured and generated props
/// introduced after the save's layout version. Props being cleared, regrown
/// props, props the player already removed and buildings stay as they are; a new
/// prop that would overlap any of them is skipped, never forced. Untouched props
/// with a corrected model only change their prefab, never position or state.
fn replace_retired_props(profile: &mut Value, from: i64) -> Result<(), CommandError> {
    let mut kept = Vec::new();
    for mut p in profile["ps"]
        .as_array()
        .ok_or(CommandError::Invalid)?
        .clone()
    {
        let mut retired = false;
        for r in &LAYOUT.retired {
            retired |= p["s"] == 0 && r.matches(&p)?;
        }
        if retired {
            continue;
        }
        for r in &LAYOUT.corrected {
            if p["s"] == 0 && r.matches(&p)? {
                let spec = LAYOUT.props.iter().find(|q| q.id == r.id);
                p["pT"] = spec.ok_or(CommandError::Invalid)?.prefab.into();
            }
        }
        kept.push(p);
    }
    for spec in LAYOUT.props.iter().filter(|r| r.since > from) {
        let mut blocked = building_collision(profile, spec)?;
        for p in &kept {
            let distance = (integer(&p["ty"])? + spec.ty + 4) * 50;
            blocked |= p["id"] == spec.id
                || ((integer(&p["x"])? - spec.x).abs() < distance
                    && (integer(&p["y"])? - spec.y).abs() < distance);
        }
        if !blocked {
            kept.push(json!({"id":spec.id,"ty":spec.ty,"pT":spec.prefab,"x":spec.x,"y":spec.y,"tL":spec.level,"s":0,"ts":0,"tsD":0}));
        }
    }
    profile["ps"] = kept.into();
    Ok(())
}

/// The v1/v2 prototype used a square 19x19 starter rectangle. Keep all valid
/// buildings, and move only those saved outside the actual APK grid to their
/// nearest free full-footprint position. Never remove a building or obstacle.
fn repair_legacy_bounds(profile: &mut Value) -> Result<(), CommandError> {
    if profile["revBoundsVersion"] == 1 {
        return Ok(());
    }
    let bounds = bounds(profile)?;
    let count = profile["bls"]
        .as_array()
        .ok_or(CommandError::Invalid)?
        .len();
    for i in 0..count {
        let b = &profile["bls"][i];
        let kind = integer(&b["ty"])?;
        if kind == 1 {
            continue;
        } // River dam has its own placement.
        let (x, y, id) = (integer(&b["x"])?, integer(&b["y"])?, integer(&b["id"])?);
        let size = buildings::squares(kind)?;
        let half = size * 50;
        if bounds.contains(x, y, half) {
            continue;
        }
        let mut candidates = Vec::new();
        for cx in ((bounds.min_x + half)..=(bounds.maximum - half)).step_by(100) {
            for cy in ((bounds.min_y + half)..=(bounds.maximum - half)).step_by(100) {
                candidates.push(((cx - x).pow(2) + (cy - y).pow(2), cx, cy));
            }
        }
        candidates.sort_unstable();
        let (_, nx, ny) = candidates
            .into_iter()
            .find(|(_, cx, cy)| buildings::position(profile, kind, *cx, *cy, Some(id)).is_ok())
            .ok_or(CommandError::Invalid)?;
        profile["bls"][i]["x"] = nx.into();
        profile["bls"][i]["y"] = ny.into();
    }
    profile["revBoundsVersion"] = 1.into();
    Ok(())
}

fn index(profile: &Value, id: i64) -> Result<usize, CommandError> {
    if id <= 0 {
        return Err(CommandError::Invalid);
    }
    profile["ps"]
        .as_array()
        .and_then(|ps| ps.iter().position(|p| p["id"] == id))
        .ok_or(CommandError::Invalid)
}

fn remove(profile: &mut Value, i: usize) -> Result<(), CommandError> {
    // Original InitFromCode 0x44a610..0x44a7d0; RemoveProp 0x505cfc.
    const GEMS: [i64; 20] = [5, 1, 2, 0, 1, 3, 2, 0, 0, 4, 0, 2, 1, 5, 0, 0, 4, 0, 2, 0];
    let sequence = profile["pSN"].as_u64().ok_or(CommandError::Invalid)?;
    let gems = integer(&profile["rG"])? + GEMS[(sequence % 20) as usize];
    profile["rG"] = gems.into();
    profile["pSN"] = (sequence + 1).into();
    profile["ps"].as_array_mut().unwrap().remove(i);
    crate::quests::increase(profile, 4, 1, 0, "")
}

fn release(profile: &mut Value, id: i64) -> Result<(), CommandError> {
    for builder in profile["bus"].as_array_mut().ok_or(CommandError::Invalid)? {
        if builder["rPI"] == id {
            builder["rPI"] = (-1).into();
        }
    }
    Ok(())
}

pub fn advance(profile: &mut Value, timestamp: u64) -> Result<(), CommandError> {
    advance_with_rules(profile, timestamp, &REMOVAL_RULES)
}

fn advance_with_rules(
    profile: &mut Value,
    timestamp: u64,
    rules: &RemovalRules,
) -> Result<(), CommandError> {
    let mut ready = Vec::new();
    // Older saves may still hold finished props (state 2) that already got XP.
    let mut finished = Vec::new();
    for p in profile["ps"].as_array_mut().ok_or(CommandError::Invalid)? {
        if p["s"] == 2 {
            finished.push(integer(&p["id"])?);
        } else if p["s"] == 1 && p["ts"].as_u64().ok_or(CommandError::Invalid)? <= timestamp {
            p["s"] = 2.into();
            p["tsD"] = 0.into();
            ready.push(integer(&p["id"])?);
        }
    }
    for &id in &ready {
        release(profile, id)?;
        let xp = rules.completion_xp(id)?;
        if xp < 0 {
            return Err(CommandError::Invalid);
        }
        profile["xB"] = integer(&profile["xB"])?
            .checked_add(xp)
            .ok_or(CommandError::Invalid)?
            .into();
    }
    // UpdateGameProfile 0x5196c0..0x5196d8 and UpdateProps 0x519974..0x51998c
    // remove every prop UpdateProp left finished with RemoveProp at once; the
    // client sends no 1203 on this path.
    for id in finished.into_iter().chain(ready) {
        let i = index(profile, id)?;
        remove(profile, i)?;
    }
    Ok(())
}

pub fn apply(
    profile: &mut Value,
    cid: i64,
    args: &[Value],
    timestamp: u64,
) -> Result<(), CommandError> {
    apply_with_rules(profile, cid, args, timestamp, &REMOVAL_RULES)
}

fn apply_with_rules(
    profile: &mut Value,
    cid: i64,
    args: &[Value],
    timestamp: u64,
    rules: &RemovalRules,
) -> Result<(), CommandError> {
    if cid == 1204 {
        return grow(profile, args, timestamp);
    }
    if args.len() != 1 {
        return Err(CommandError::Invalid);
    }
    let id = integer(&args[0])?;
    // ConfirmedPropRemoval 0x522e38 needs a finished prop, which the update
    // above has already removed, as UpdateGameProfile does in the client.
    if cid == 1203 && index(profile, id).is_err() {
        return Ok(());
    }
    let i = index(profile, id)?;
    match cid {
        1200 => {
            if profile["ps"][i]["s"] != 0
                || integer(&profile["ps"][i]["tL"])? > house_level(profile)? as i64
            {
                return Err(CommandError::Invalid);
            }
            let count = profile["bC"].as_u64().ok_or(CommandError::Invalid)? as usize;
            let builder = profile["bus"]
                .as_array()
                .ok_or(CommandError::Invalid)?
                .iter()
                .take(count)
                .position(|b| ["uBI", "rPI", "rRBI"].iter().all(|key| b[key] == -1))
                .ok_or(CommandError::Invalid)?;
            let row = rules.for_prop(&profile["ps"][i])?;
            let end = row
                .seconds
                .checked_mul(1000)
                .and_then(|s| timestamp.checked_add(s))
                .ok_or(CommandError::Invalid)?;
            rules.spend_food_and_gems(profile, row.cost)?;
            if row.seconds == 0 {
                // Native StartRemovingProp calls RemoveProp directly; no XP
                // completion event is generated on this branch.
                remove(profile, i)?;
            } else {
                profile["ps"][i]["s"] = 1.into();
                profile["ps"][i]["ts"] = end.into();
                profile["ps"][i]["tsD"] = row.seconds.into();
                profile["bus"][builder]["rPI"] = id.into();
            }
        }
        1201 if profile["ps"][i]["s"] == 1 => {
            let cost = rules.for_prop(&profile["ps"][i])?.cost;
            if cost < 0 {
                return Err(CommandError::Invalid);
            }
            let balance = integer(&profile["rF"])?;
            let refund = (cost / 2).min((buildings::storage(profile, false)? - balance).max(0));
            profile["rF"] = (balance + refund).into();
            if cost / 2 > 0 {
                // AddFood sets quest6 to the resulting total, even when full;
                // it does not add the amount refunded to a lifetime counter.
                crate::quests::set_counter(profile, 6, balance + refund, 0, "candy")?;
            }
            release(profile, id)?;
            profile["ps"][i]["s"] = 0.into();
            profile["ps"][i]["ts"] = timestamp.into();
            profile["ps"][i]["tsD"] = 0.into();
        }
        1202 if profile["ps"][i]["s"] == 1 => {
            let end = profile["ps"][i]["ts"]
                .as_u64()
                .ok_or(CommandError::Invalid)?;
            let remaining = end
                .checked_sub(timestamp)
                .filter(|ms| *ms > 0)
                .ok_or(CommandError::Invalid)?;
            let seconds = remaining / 1000;
            buildings::spend(profile, "rG", buildings::gems_for_time(seconds))?;
            profile["ps"][i]["ts"] = timestamp.into();
            advance_with_rules(profile, timestamp, rules)?;
        }
        1203 if profile["ps"][i]["s"] == 2 => remove(profile, i)?,
        _ => return Err(CommandError::Invalid),
    }
    Ok(())
}

fn grow(profile: &mut Value, args: &[Value], timestamp: u64) -> Result<(), CommandError> {
    let [kind, prefab, x, y] = args else {
        return Err(CommandError::Invalid);
    };
    let (kind, prefab, x, y) = (integer(kind)?, integer(prefab)?, integer(x)?, integer(y)?);
    // RespawnProps (0x4fc75c) grows only small props, uses an existing prefab,
    // and picks a free 2x2 area. SpawnProp limits the camp to 110 props and
    // advances its due timestamp by the APK's 28800-second interval.
    let due = profile["pLST"].as_u64().ok_or(CommandError::Invalid)?;
    if kind != 0 || !(1..=10).contains(&prefab) || due > timestamp || x % 100 != 0 || y % 100 != 0 {
        return Err(CommandError::Invalid);
    }
    let props = profile["ps"].as_array().ok_or(CommandError::Invalid)?;
    if props.len() >= 110 {
        return Err(CommandError::Invalid);
    }
    let level = house_level(profile)?;
    // RespawnProps 0x4fc830..0x4fc8cc picks a random point inside the previous
    // level's prop bounds; FindTileWithFreeSpaceOfSizeFromTileID 0x55329c then
    // searches the fixed 38x38 TileMap and checks only the lower edges of the
    // current level's prop bounds (0x5534e4..0x553500, candidate - size*50 >=
    // min). Respawn adds 50, so packet - 150 >= min; tile centres end at 1900.
    let bounds = level_bounds(level)?;
    if x - 150 < bounds.min_x
        || y - 150 < bounds.min_y
        || x > bounds.maximum
        || y > bounds.maximum
        || overlaps(profile, x, y, 2)?
    {
        return Err(CommandError::Invalid);
    }
    for b in profile["bls"].as_array().ok_or(CommandError::Invalid)? {
        let kind = integer(&b["ty"])?;
        if kind != 1 {
            let distance = (buildings::squares(kind)? + 2) * 50;
            if (integer(&b["x"])? - x).abs() < distance && (integer(&b["y"])? - y).abs() < distance
            {
                return Err(CommandError::Invalid);
            }
        }
    }
    let id = props
        .iter()
        .filter_map(|p| p["id"].as_i64())
        .max()
        .unwrap_or(0)
        + 1;
    profile["ps"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":id,"ty":0,"pT":prefab,"x":x,"y":y,"tL":level,"s":0,"ts":0,"tsD":0}));
    profile["pLST"] = if profile["ps"].as_array().unwrap().len() >= 110 {
        timestamp + 28_800_000
    } else {
        due + 28_800_000
    }
    .into();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Nonzero values are SYNTHETIC test inputs, not recovered game balance.
    fn synthetic_removal() -> (Value, RemovalRules) {
        let mut p = seed();
        p["ps"] = json!([
            {"id":17,"ty":0,"tL":0,"pT":1,"x":0,"y":600,"s":0,"ts":0,"tsD":0},
            {"id":18,"ty":0,"tL":0,"pT":2,"x":400,"y":600,"s":0,"ts":0,"tsD":0}
        ]);
        p["rF"] = 1000.into();
        p["rG"] = 100.into();
        p["xB"] = 0.into();
        let rules = RemovalRules {
            rows: vec![
                RemovalRow {
                    cost: 101,
                    seconds: 60,
                    xp: 7
                };
                30
            ],
            locations: vec![OriginalPropLocation {
                id: 17,
                ty: 0,
                level: 0,
            }],
            food_gems: [1, 5, 25, 125, 600],
        };
        (p, rules)
    }

    #[test]
    fn native_coin_shortfall_curve_and_synthetic_purchase_fail_without_spending() {
        let (mut p, mut rules) = synthetic_removal();
        for (coins, gems) in [
            (0, 0),
            (1, 1),
            (100, 1),
            (1000, 5),
            (10000, 25),
            (100000, 125),
            (1000000, 600),
            (380421, 272), // Native reciprocal + FMADD, not division + add.
            (2000000, 1127),
        ] {
            assert_eq!(rules.gems_for_food(coins), gems);
        }
        rules.rows[0].cost = 1001;
        p["rF"] = 1.into();
        p["rG"] = 4.into();
        let before = p.clone();
        assert!(
            apply_with_rules(
                &mut p,
                1200,
                &json!([17]).as_array().unwrap()[..],
                1000,
                &rules
            )
            .is_err()
        );
        assert_eq!(p, before);
        p["rG"] = 5.into();
        apply_with_rules(
            &mut p,
            1200,
            &json!([17]).as_array().unwrap()[..],
            1000,
            &rules,
        )
        .unwrap();
        assert_eq!(p["rF"], 0);
        assert_eq!(p["rG"], 0);
        assert_eq!(p["ps"][0]["s"], 1);
        apply_with_rules(
            &mut p,
            1201,
            &json!([17]).as_array().unwrap()[..],
            1001,
            &rules,
        )
        .unwrap();
        assert_eq!(p["rF"], 500);
        assert_eq!(p["rG"], 0); // Cancel returns half coins; gems are not refunded.
    }

    #[test]
    fn synthetic_timed_removal_occupies_builder_and_awards_xp_at_completion_once() {
        let (mut p, rules) = synthetic_removal();
        apply_with_rules(
            &mut p,
            1200,
            &json!([17]).as_array().unwrap()[..],
            1000,
            &rules,
        )
        .unwrap();
        assert_eq!(p["rF"], 899);
        assert_eq!(p["bus"][0]["rPI"], 17);
        assert_eq!(p["ps"][0]["ts"], 61000);
        assert_eq!(p["ps"][0]["tsD"], 60);
        assert_eq!(p["xB"], 0);
        let started = p.clone();
        assert!(
            apply_with_rules(
                &mut p,
                1200,
                &json!([18]).as_array().unwrap()[..],
                1001,
                &rules
            )
            .is_err()
        );
        assert_eq!(p, started);
        p = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        advance_with_rules(&mut p, 60999, &rules).unwrap();
        assert_eq!(p["ps"][0]["s"], 1);
        advance_with_rules(&mut p, 61000, &rules).unwrap();
        // Finished props are removed at once, as UpdateGameProfile does.
        assert!(index(&p, 17).is_err());
        assert_eq!(p["bus"][0]["rPI"], -1);
        assert_eq!(p["xB"], 7);
        assert_eq!(p["rG"], 105);
        assert_eq!(p["pSN"], 1);
        advance_with_rules(&mut p, 62000, &rules).unwrap();
        assert_eq!(p["xB"], 7);
        let confirmed = p.clone();
        apply_with_rules(
            &mut p,
            1203,
            &json!([17]).as_array().unwrap()[..],
            62001,
            &rules,
        )
        .unwrap();
        assert_eq!(p, confirmed);
        // A save that still holds a finished prop loses it without new XP.
        let mut old = started.clone();
        let i = index(&old, 17).unwrap();
        old["ps"][i]["s"] = 2.into();
        let xp = old["xB"].clone();
        advance_with_rules(&mut old, 1001, &rules).unwrap();
        assert!(index(&old, 17).is_err());
        assert_eq!(old["xB"], xp);
    }

    #[test]
    fn synthetic_cancel_refunds_floor_half_cost_caps_storage_and_preserves_obstacle() {
        let (mut p, rules) = synthetic_removal();
        apply_with_rules(
            &mut p,
            1200,
            &json!([17]).as_array().unwrap()[..],
            1000,
            &rules,
        )
        .unwrap();
        let mut near_full = p.clone();
        let cap = buildings::storage(&p, false).unwrap();
        let mut overflow = p.clone();
        overflow["rF"] = (cap + 10).into();
        apply_with_rules(&mut overflow, 1201, &[json!(17)], 2000, &rules).unwrap();
        // Preserve resources from older local saves already above capacity.
        assert_eq!(overflow["rF"], cap + 10);
        near_full["rF"] = (cap - 10).into();
        apply_with_rules(
            &mut near_full,
            1201,
            &json!([17]).as_array().unwrap()[..],
            2000,
            &rules,
        )
        .unwrap();
        assert_eq!(near_full["rF"], cap);
        apply_with_rules(
            &mut p,
            1201,
            &json!([17]).as_array().unwrap()[..],
            2000,
            &rules,
        )
        .unwrap();
        assert_eq!(p["rF"], 949); // 101/2 floors to 50, not 51.
        assert_eq!(p["ps"][0]["s"], 0);
        assert_eq!(p["ps"][0]["tsD"], 0);
        assert_eq!(p["bus"][0]["rPI"], -1);
        assert_eq!(p["xB"], 0);
        assert_eq!(p["pSN"], 0);
        let cancelled = p.clone();
        assert!(
            apply_with_rules(
                &mut p,
                1201,
                &json!([17]).as_array().unwrap()[..],
                2001,
                &rules
            )
            .is_err()
        );
        assert_eq!(p, cancelled);
    }

    #[test]
    fn synthetic_instant_finish_charges_remaining_seconds_and_requires_positive_time() {
        let (mut p, rules) = synthetic_removal();
        apply_with_rules(
            &mut p,
            1200,
            &json!([17]).as_array().unwrap()[..],
            1000,
            &rules,
        )
        .unwrap();
        let mut unpaid = p.clone();
        unpaid["rG"] = 0.into();
        let before = unpaid.clone();
        assert!(
            apply_with_rules(
                &mut unpaid,
                1202,
                &json!([17]).as_array().unwrap()[..],
                1001,
                &rules
            )
            .is_err()
        );
        assert_eq!(unpaid, before);
        apply_with_rules(
            &mut p,
            1202,
            &json!([17]).as_array().unwrap()[..],
            1001,
            &rules,
        )
        .unwrap();
        // 1 gem for the speed-up, then RemoveProp's 5 gems; the prop is gone.
        assert_eq!(p["rG"], 104);
        assert!(index(&p, 17).is_err());
        assert_eq!(p["xB"], 7);
        assert_eq!(p["bus"][0]["rPI"], -1);
        let (mut expired, rules) = synthetic_removal();
        apply_with_rules(
            &mut expired,
            1200,
            &json!([17]).as_array().unwrap()[..],
            1000,
            &rules,
        )
        .unwrap();
        let before = expired.clone();
        assert!(
            apply_with_rules(
                &mut expired,
                1202,
                &json!([17]).as_array().unwrap()[..],
                61000,
                &rules
            )
            .is_err()
        );
        assert_eq!(expired, before);
    }

    #[test]
    fn synthetic_zero_time_and_unknown_original_location_never_invent_xp() {
        let (mut p, mut rules) = synthetic_removal();
        rules.rows[0].seconds = 0;
        apply_with_rules(
            &mut p,
            1200,
            &json!([17]).as_array().unwrap()[..],
            1000,
            &rules,
        )
        .unwrap();
        assert_eq!(p["ps"].as_array().unwrap().len(), 1);
        assert_eq!(p["xB"], 0);
        let (mut p, rules) = synthetic_removal();
        apply_with_rules(
            &mut p,
            1200,
            &json!([18]).as_array().unwrap()[..],
            1000,
            &rules,
        )
        .unwrap();
        advance_with_rules(&mut p, 61000, &rules).unwrap();
        assert_eq!(p["xB"], 0); // Live ty/tL alone do not select original XP.
        assert_eq!(REMOVAL_RULES.rows.len(), 30);
        // Video reconstruction (analysis/obstacle-video-findings-20261025.md):
        // every Treehouse level uses its size's row; XP is not invented.
        for (i, row) in REMOVAL_RULES.rows.iter().enumerate() {
            let (cost, seconds) = [(10, 240), (80, 480), (120, 720)][i % 3];
            assert_eq!((row.cost, row.seconds, row.xp), (cost, seconds, 0));
        }
    }

    fn seed() -> Value {
        let mut p =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        initialize(&mut p).unwrap();
        p
    }

    fn v3_props() -> Value {
        let mut props: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/reconstructed-map-v3-props.json"
        ))
        .unwrap();
        for p in props.as_array_mut().unwrap() {
            p["s"] = 0.into();
            p["ts"] = 0.into();
            p["tsD"] = 0.into();
        }
        props
    }

    #[test]
    fn layout_fits_the_map_without_overlaps_and_gates_by_first_containing_level() {
        assert_eq!(LAYOUT.version, 8);
        assert!(LAYOUT.props.len() <= 110);
        for (i, a) in LAYOUT.props.iter().enumerate() {
            let half = (a.ty + 2) * 50;
            let first = (0..10)
                .find(|&l| level_bounds(l).unwrap().contains(a.x, a.y, half))
                .unwrap_or_else(|| panic!("prop {} is outside the map", a.id));
            assert_eq!(a.level, first as i64, "prop {}", a.id);
            // Even sizes centre on grid intersections, odd sizes on cell centres.
            let offset = if a.ty == 1 { 50 } else { 0 };
            assert_eq!((a.x.rem_euclid(100), a.y.rem_euclid(100)), (offset, offset));
            // 4: measured from the build-mode grid; 6: from the camera zoom
            // and, where no frame shows the map, from an enemy camp's pattern;
            // 7-8: trees, rocks and grass the user asked for.
            assert!(matches!(a.since, 4 | 6 | 7 | 8), "prop {}", a.id);
            if a.since >= 6 {
                // The filmed starter zone is almost empty and stays as filmed.
                assert!(a.x + half <= -100 || a.y + half <= 400, "prop {}", a.id);
            }
            assert!(LAYOUT.retired.iter().all(|r| r.id != a.id));
            if let Some(old) = LAYOUT.corrected.iter().find(|r| r.id == a.id) {
                assert_eq!((old.ty, old.x, old.y), (a.ty, a.x, a.y));
                assert_ne!(old.prefab, a.prefab);
            }
            for b in &LAYOUT.props[i + 1..] {
                let distance = (a.ty + b.ty + 4) * 50;
                assert_ne!(a.id, b.id);
                assert!(
                    (a.x - b.x).abs() >= distance || (a.y - b.y).abs() >= distance,
                    "props {} and {} overlap",
                    a.id,
                    b.id
                );
            }
        }
    }

    #[test]
    fn v3_save_gets_video_layout_but_keeps_work_in_progress_and_regrowth() {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        p["ps"] = v3_props();
        p["revMapVersion"] = 3.into();
        p["revBoundsVersion"] = 1.into();
        // 1001 (v3 tree at 450,450) is being cleared; 1062 regrew earlier.
        let busy = p["ps"]
            .as_array()
            .unwrap()
            .iter()
            .position(|q| q["id"] == 1001)
            .unwrap();
        p["ps"][busy]["s"] = 1.into();
        p["ps"][busy]["ts"] = 5000.into();
        p["ps"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":1062,"ty":0,"pT":4,"x":1700,"y":1700,"tL":0,"s":0,"ts":0,"tsD":0}));
        let buildings = p["bls"].clone();
        let resources = (p["rF"].clone(), p["rG"].clone());
        initialize(&mut p).unwrap();
        assert_eq!(p["revMapVersion"], 8);
        assert_eq!(p["bls"], buildings);
        assert_eq!((p["rF"].clone(), p["rG"].clone()), resources);
        let props = p["ps"].as_array().unwrap();
        let ids: Vec<i64> = props.iter().map(|q| q["id"].as_i64().unwrap()).collect();
        assert!(ids.contains(&1062));
        let tree = props.iter().find(|q| q["id"] == 1001).unwrap();
        assert_eq!(
            (tree["s"].as_i64(), tree["x"].as_i64()),
            (Some(1), Some(450))
        );
        for id in LAYOUT.retired.iter().map(|r| &r.id) {
            assert_eq!(ids.contains(id), *id == 1001, "id {id}");
        }
        // Only new props under the kept in-progress 3x3 tree are held back.
        for spec in &LAYOUT.props {
            let under_tree = (spec.x - 450).abs() < (spec.ty + 5) * 50
                && (spec.y - 450).abs() < (spec.ty + 5) * 50;
            assert_eq!(ids.contains(&spec.id), !under_tree, "prop {}", spec.id);
        }
        let migrated = p.clone();
        initialize(&mut p).unwrap();
        assert_eq!(p, migrated);
    }

    #[test]
    fn v4_save_gets_new_props_without_regrowing_cleared_video_props() {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        let mut props: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/reconstructed-map-v4-props.json"
        ))
        .unwrap();
        for q in props.as_array_mut().unwrap() {
            q["s"] = 0.into();
            q["ts"] = 0.into();
            q["tsD"] = 0.into();
        }
        // The player cleared video tree 2029 and is clearing authored rock 1009.
        props.as_array_mut().unwrap().retain(|q| q["id"] != 2029);
        let busy = props
            .as_array()
            .unwrap()
            .iter()
            .position(|q| q["id"] == 1009)
            .unwrap();
        props[busy]["s"] = 1.into();
        p["ps"] = props;
        p["revMapVersion"] = 4.into();
        p["revBoundsVersion"] = 1.into();
        let buildings = p["bls"].clone();
        initialize(&mut p).unwrap();
        assert_eq!(p["revMapVersion"], 8);
        assert_eq!(p["bls"], buildings);
        let props = p["ps"].as_array().unwrap();
        let ids: Vec<i64> = props.iter().map(|q| q["id"].as_i64().unwrap()).collect();
        assert!(!ids.contains(&2029));
        assert!(ids.contains(&1009));
        for id in LAYOUT.retired.iter().map(|r| &r.id) {
            assert_eq!(ids.contains(id), *id == 1009, "id {id}");
        }
        // Video props keep their place and take the corrected models.
        for spec in LAYOUT.props.iter().filter(|r| r.since == 4 && r.id != 2029) {
            let q = props.iter().find(|q| q["id"] == spec.id).unwrap();
            assert_eq!(q["pT"], spec.prefab, "video prop {}", spec.id);
        }
        // New props are added unless the in-progress 4x4 rock is in the way.
        for spec in LAYOUT.props.iter().filter(|r| r.since == 6) {
            let distance = (spec.ty + 6) * 50;
            let under_rock = (spec.x + 1600).abs() < distance && (spec.y - 300).abs() < distance;
            assert_eq!(ids.contains(&spec.id), !under_rock, "prop {}", spec.id);
        }
        let migrated = p.clone();
        initialize(&mut p).unwrap();
        assert_eq!(p, migrated);
    }

    #[test]
    fn v5_save_retires_untouched_generated_props_and_corrects_models_in_place() {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        let mut props: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/reconstructed-map-v5-props.json"
        ))
        .unwrap();
        for q in props.as_array_mut().unwrap() {
            q["s"] = 0.into();
            q["ts"] = 0.into();
            q["tsD"] = 0.into();
        }
        // Cleared: video rock 2034 and generated 3001. Being cleared: rock 2008
        // (old model 5) and generated 3002.
        props
            .as_array_mut()
            .unwrap()
            .retain(|q| q["id"] != 2034 && q["id"] != 3001);
        for q in props.as_array_mut().unwrap() {
            if q["id"] == 2008 || q["id"] == 3002 {
                q["s"] = 1.into();
                q["ts"] = 9000.into();
            }
        }
        p["ps"] = props;
        p["revMapVersion"] = 5.into();
        p["revBoundsVersion"] = 1.into();
        let buildings = p["bls"].clone();
        initialize(&mut p).unwrap();
        assert_eq!(p["revMapVersion"], 8);
        assert_eq!(p["bls"], buildings);
        let props = p["ps"].as_array().unwrap();
        let get = |id: i64| props.iter().find(|q| q["id"] == id);
        assert!(get(2034).is_none() && get(3001).is_none());
        let busy = get(2008).unwrap();
        assert_eq!(busy["pT"], 5); // Being cleared: keeps its old model.
        assert_eq!(busy["s"], 1);
        assert_eq!(get(3002).unwrap()["s"], 1);
        assert_eq!(get(2027).unwrap()["pT"], 4); // Untouched: corrected in place.
        assert_eq!(get(2014).unwrap()["pT"], 3);
        for r in LAYOUT.retired.iter().filter(|r| r.id > 3000) {
            assert_eq!(get(r.id).is_some(), r.id == 3002, "id {}", r.id);
        }
        // New props are added unless a kept prop being cleared is in the way.
        for spec in LAYOUT.props.iter().filter(|r| r.since == 6) {
            let blocked = props.iter().filter(|q| q["s"] == 1).any(|q| {
                let distance = (q["ty"].as_i64().unwrap() + spec.ty + 4) * 50;
                (q["x"].as_i64().unwrap() - spec.x).abs() < distance
                    && (q["y"].as_i64().unwrap() - spec.y).abs() < distance
            });
            assert_eq!(get(spec.id).is_some(), !blocked, "prop {}", spec.id);
        }
        let migrated = p.clone();
        initialize(&mut p).unwrap();
        assert_eq!(p, migrated);
    }

    #[test]
    fn v6_save_gets_only_the_props_added_on_request() {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        let mut props: Vec<Value> = LAYOUT
            .props
            .iter()
            .filter(|r| r.since < 7)
            .map(|r| json!({"id":r.id,"ty":r.ty,"pT":r.prefab,"x":r.x,"y":r.y,"tL":r.level,"s":0,"ts":0,"tsD":0}))
            .collect();
        // The player already cleared one v6 prop; it must not come back.
        props.retain(|q| q["id"] != 4001);
        p["ps"] = props.clone().into();
        p["revMapVersion"] = 6.into();
        p["revBoundsVersion"] = 1.into();
        initialize(&mut p).unwrap();
        assert_eq!(p["revMapVersion"], 8);
        let after = p["ps"].as_array().unwrap();
        assert_eq!(after[..props.len()], props[..]);
        let added: Vec<i64> = after[props.len()..]
            .iter()
            .map(|q| q["id"].as_i64().unwrap())
            .collect();
        let expected: Vec<i64> = LAYOUT
            .props
            .iter()
            .filter(|r| r.since >= 7)
            .map(|r| r.id)
            .collect();
        assert_eq!(added, expected);
        let migrated = p.clone();
        initialize(&mut p).unwrap();
        assert_eq!(p, migrated);
    }

    #[test]
    fn cleared_saves_stay_cleared_and_regrown_reused_ids_survive_retirement() {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        p["revBoundsVersion"] = 1.into();
        // A v3 player who cleared everything, then regrew a small prop that took
        // the freed max+1 ID 1061 (authored v3 1061 was a 3x3 tree).
        p["revMapVersion"] = 3.into();
        p["ps"] = json!([]);
        let mut cleared = p.clone();
        initialize(&mut cleared).unwrap();
        assert_eq!(cleared["ps"], json!([]));
        assert_eq!(cleared["revMapVersion"], LAYOUT.version);
        p["ps"] = json!([
            {"id":1061,"ty":0,"pT":3,"x":1700,"y":1700,"tL":0,"s":0,"ts":0,"tsD":0},
            {"id":1005,"ty":0,"pT":2,"x":800,"y":400,"tL":1,"s":0,"ts":0,"tsD":0},
            {"id":1006,"ty":0,"pT":3,"x":1100,"y":600,"tL":0,"s":0,"ts":0,"tsD":0}
        ]);
        initialize(&mut p).unwrap();
        let props = p["ps"].as_array().unwrap();
        assert!(props.iter().any(|q| q["id"] == 1061 && q["x"] == 1700));
        // 1005 regrew in the authored cell with another model (pT 2, not 1).
        assert!(props.iter().any(|q| q["id"] == 1005 && q["pT"] == 2));
        // The untouched authored grass with its exact fingerprint is retired.
        assert!(props.iter().all(|q| q["id"] != 1006));
    }

    #[test]
    fn forest_migration_preserves_buildings_and_never_respawns_removed_obstacles() {
        let mut p = seed();
        let buildings = p["bls"].clone();
        assert!(p["ps"].as_array().unwrap().len() > 40);
        let id = p["ps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["tL"] == 0)
            .unwrap()["id"]
            .clone();
        let (before_gems, before_coins) = (integer(&p["rG"]).unwrap(), integer(&p["rF"]).unwrap());
        apply(&mut p, 1200, std::slice::from_ref(&id), 1000).unwrap();
        let i = index(&p, id.as_i64().unwrap()).unwrap();
        let row = REMOVAL_RULES.for_prop(&p["ps"][i]).unwrap();
        assert_eq!(p["rF"], before_coins - row.cost);
        assert_eq!(p["ps"][i]["s"], 1);
        let end = p["ps"][i]["ts"].as_u64().unwrap();
        assert_eq!(end, 1000 + row.seconds * 1000);
        advance(&mut p, end).unwrap();
        assert_eq!(p["rG"], before_gems + 5);
        assert_eq!(p["pSN"], 1);
        let after = p.clone();
        initialize(&mut p).unwrap();
        assert_eq!(p, after);
        assert_eq!(p["bls"], buildings);
        assert!(apply(&mut p, 1200, &[id], 1001).is_err());
        let mut old: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        old["bls"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":3,"ty":3,"x":450,"y":950,"l":0,"s":0}));
        let kept = old["bls"].clone();
        initialize(&mut old).unwrap();
        assert_eq!(old["bls"], kept);
        assert!(!overlaps(&old, 450, 950, 5).unwrap());
    }

    #[test]
    fn props_block_placement_and_house_level_and_builder_gate_removal() {
        let mut p = seed();
        assert_eq!(
            bounds(&p).unwrap(),
            Bounds {
                min_x: -100,
                min_y: 400,
                maximum: 1900
            }
        );
        assert!(overlaps(&p, 150, 750, 3).unwrap()); // Video tree at (50,750).
        assert!(!overlaps(&p, 750, 1650, 3).unwrap());
        assert!(!overlaps(&p, 250, 1550, 3).unwrap());
        assert!(!overlaps(&p, 1650, 1550, 3).unwrap());
        let locked = p["ps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["tL"].as_i64().unwrap() > 0)
            .unwrap()["id"]
            .clone();
        let before = p.clone();
        assert!(apply(&mut p, 1200, &[locked], 1000).is_err());
        assert_eq!(p, before);
        p["bus"][0]["uBI"] = 77.into();
        let id = p["ps"][0]["id"].clone();
        assert!(apply(&mut p, 1200, &[id], 1000).is_err());
        p["bls"][0]["l"] = 9.into();
        assert_eq!(
            bounds(&p).unwrap(),
            Bounds {
                min_x: -1900,
                min_y: -1900,
                maximum: 1900
            }
        );
    }

    #[test]
    fn regrowth_is_due_only_and_does_not_overlap_or_duplicate_on_retry() {
        let mut p = seed();
        let due = p["pLST"].as_u64().unwrap();
        let spawn = json!({"cid":1204,"timestamp":due,"args":[0,4,1700,1700]});
        let before = p.clone();
        assert!(apply(&mut p, 1204, spawn["args"].as_array().unwrap(), due - 1).is_err());
        assert_eq!(p, before);
        let updated = crate::commands::apply(&p, &json!([spawn]), 2).unwrap();
        assert_eq!(
            updated["ps"].as_array().unwrap().len(),
            p["ps"].as_array().unwrap().len() + 1
        );
        assert_eq!(updated["pLST"], due + 28_800_000);
        assert_eq!(updated["rG"], p["rG"]);
        assert!(
            apply(
                &mut p,
                1204,
                &json!([0, 1, 950, 1050]).as_array().unwrap()[..],
                due
            )
            .is_err()
        );
        let too_early = json!([{"cid":1204,"timestamp":due,"args":[0,4,1700,1700]}]);
        assert!(crate::commands::apply(&updated, &too_early, 2).is_err());
        // Treehouse level 2 (24x21 grid from -500,-200): the free-space search
        // put a native spawn at (-300,200), outside the level-1 rectangle.
        let mut grown = seed();
        grown["ps"] = json!([]);
        let i = grown["bls"]
            .as_array()
            .unwrap()
            .iter()
            .position(|b| b["ty"] == 0)
            .unwrap();
        grown["bls"][i]["l"] = 2.into();
        let level2 = grown.clone();
        apply(
            &mut grown,
            1204,
            &[json!(0), json!(5), json!(-300), json!(200)],
            due,
        )
        .unwrap();
        assert!(
            apply(
                &mut level2.clone(),
                1204,
                &[json!(0), json!(5), json!(-400), json!(200)],
                due
            )
            .is_err()
        );
        // Tile 1443 of the fixed 38x38 map comes back as (1900,1900): only the
        // lower bounds are checked natively.
        let mut grown = level2.clone();
        apply(
            &mut grown,
            1204,
            &[json!(0), json!(5), json!(1900), json!(1900)],
            due,
        )
        .unwrap();
        assert!(
            apply(
                &mut level2.clone(),
                1204,
                &[json!(0), json!(5), json!(2000), json!(1000)],
                due
            )
            .is_err()
        );
    }

    #[test]
    fn legacy_square_regrowth_outside_mesh_is_rejected_without_losing_progress() {
        let mut p = seed();
        // The batch was recorded by a native client against the authored v3
        // forest; replay it against those props, not the later video layout.
        p["ps"] = v3_props();
        p["lUT"] = 1792831290628_u64.into();
        p["pLST"] = 1792607122342_u64.into();
        let commands: Vec<Value> = serde_json::from_str(include_str!(
            "../tests/fixtures/native-regrowth-start-batch.json"
        ))
        .unwrap();
        let before = p.clone();
        assert!(crate::commands::apply(&p, &json!(commands), 2).is_err());
        assert_eq!(p, before);
        // The two old 19x19-client spawns at Y=100/200 are outside the actual
        // 20x15 mesh. Retain the recorded fixture as evidence, not new rules.
        for command in commands
            .into_iter()
            .filter(|c| c["cid"] != 1204 || c["args"][3].as_i64().unwrap() >= 500)
        {
            p = crate::commands::apply(&p, &json!([command.clone()]), 2)
                .unwrap_or_else(|err| panic!("Rejected native command {command}: {err:?}"));
        }
        assert_eq!(p["ps"].as_array().unwrap().len(), 67);
        assert_eq!(p["tSp"], 2);
    }

    #[test]
    fn full_building_footprints_reach_all_four_mesh_edges() {
        let mut p = seed();
        p["ps"] = json!([]);
        // A 3x3 tower can touch every edge of the original 20x15 grid.
        for (x, y) in [(50, 550), (50, 1750), (1750, 550), (1750, 1750)] {
            assert_eq!(buildings::position(&p, 9, x, y, None).unwrap(), (x, y));
        }
        for (x, y) in [(-50, 550), (50, 450), (1850, 550), (50, 1850)] {
            assert!(buildings::position(&p, 9, x, y, None).is_err());
        }
        // Even 4x4 footprints are centered on intersections of cells.
        for (x, y) in [(100, 600), (100, 1700), (1700, 600), (1700, 1700)] {
            assert_eq!(buildings::position(&p, 2, x, y, Some(2)).unwrap(), (x, y));
        }
    }

    #[test]
    fn bounds_migration_only_repositions_outside_buildings_once() {
        let mut p = seed();
        p["revBoundsVersion"] = Value::Null;
        p["bls"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":3,"ty":9,"x":150,"y":150,"l":0,"s":0}));
        let before = p.clone();
        initialize(&mut p).unwrap();
        // Nearest free full footprint; (150,550) is blocked by the video flower at (200,400).
        assert_eq!(p["bls"][3]["x"], 450);
        assert_eq!(p["bls"][3]["y"], 550);
        assert_eq!(
            p["bls"].as_array().unwrap()[..3],
            before["bls"].as_array().unwrap()[..3]
        );
        assert_eq!(p["ps"], before["ps"]);
        assert_eq!(p["rF"], before["rF"]);
        assert_eq!(p["rG"], before["rG"]);
        let migrated = p.clone();
        initialize(&mut p).unwrap();
        assert_eq!(p, migrated);
    }
}

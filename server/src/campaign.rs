//! Campaign rules from the APK. Enemy camps are reconstructed from gameplay
//! videos where a scout frame exists, otherwise an explicit test template.
use crate::{buildings, commands::CommandError, crypto, quests};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

#[derive(Deserialize)]
struct Rules {
    episodes: Vec<Episode>,
}

#[derive(Deserialize)]
pub struct Episode {
    pub id: i64,
    building_type: i64,
    building_level: i64,
    reward_gems: i64,
    pub missions: Vec<Mission>,
}

#[derive(Deserialize)]
pub struct Mission {
    pub id: i64,
    pub initial_coins: i64,
    pub initial_energy: i64,
    #[serde(rename = "type")]
    pub kind: String,
}

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/apk-campaign-rules.json"))
        .expect("APK campaign rules")
});

#[derive(Deserialize)]
struct Layouts {
    missions: Vec<Layout>,
}

#[derive(Deserialize)]
pub(crate) struct Layout {
    #[serde(default)]
    episode: i64,
    #[serde(default)]
    mission: i64,
    pub(crate) name: String,
    /// Treehouse level whose APK area holds the camp; a trap row or a wide
    /// camp can reach past the visible Treehouse's own area.
    #[serde(rename = "houseLevel")]
    pub(crate) house_level: i64,
    pub(crate) buildings: Vec<Placed>,
    props: Vec<Placed>,
}

/// A building (l) or a prop (pT); home forest rows also carry their id.
#[derive(Deserialize)]
pub(crate) struct Placed {
    #[serde(default)]
    id: i64,
    pub(crate) ty: i64,
    #[serde(default)]
    l: i64,
    #[serde(rename = "pT", default)]
    prefab: i64,
    x: i64,
    y: i64,
}

#[derive(Deserialize)]
struct Forest {
    props: Vec<Placed>,
}

static LAYOUTS: LazyLock<Layouts> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/campaign-layouts.json"))
        .expect("video campaign layouts")
});

static FOREST: LazyLock<Forest> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/reconstructed-map.json"))
        .expect("local reconstructed map")
});

fn layout(ep: i64, id: i64) -> Option<&'static Layout> {
    LAYOUTS
        .missions
        .iter()
        .find(|m| m.episode == ep && m.mission == id)
}

/// True when the mission's enemy camp comes from a video scout frame.
pub fn reconstructed(ep: i64, id: i64) -> bool {
    layout(ep, id).is_some()
}

pub fn episode(id: i64) -> Result<&'static Episode, CommandError> {
    RULES
        .episodes
        .iter()
        .find(|e| e.id == id)
        .ok_or(CommandError::Invalid)
}

pub fn mission(ep: i64, id: i64) -> Result<&'static Mission, CommandError> {
    episode(ep)?
        .missions
        .iter()
        .find(|m| m.id == id)
        .ok_or(CommandError::Invalid)
}

fn episode_state(profile: &Value, ep: i64) -> Option<&Value> {
    profile["sP"]["es"]
        .as_array()?
        .iter()
        .find(|e| e["id"] == ep)
}

fn state(profile: &Value, ep: i64, id: i64) -> Option<&Value> {
    episode_state(profile, ep)?["ms"]
        .as_array()?
        .iter()
        .find(|m| m["id"] == id)
}

pub fn normalize(profile: &mut Value) -> Result<(), CommandError> {
    // The early tutorial prototype treated sA as a bit mask. Native AddStar,
    // IsStarAchieved and ThreeStarMissionById prove it is a count (0..3).
    for ep in profile["sP"]["es"]
        .as_array_mut()
        .ok_or(CommandError::Invalid)?
    {
        for m in ep["ms"].as_array_mut().ok_or(CommandError::Invalid)? {
            let stars = m["sA"].as_u64().ok_or(CommandError::Invalid)?;
            if stars > 3 {
                m["sA"] = 3.into();
            }
        }
    }
    Ok(())
}

fn stars(profile: &Value, ep: i64, id: i64) -> i64 {
    state(profile, ep, id)
        .and_then(|m| m["sA"].as_i64())
        .unwrap_or(0)
}

pub fn episode_finished(profile: &Value, ep: i64, perfect: bool) -> Result<bool, CommandError> {
    Ok(episode(ep)?.missions.iter().all(|m| {
        let n = stars(profile, ep, m.id);
        if perfect { n == 3 } else { n > 0 }
    }))
}

pub fn unlocked(profile: &Value, ep: i64, id: i64) -> Result<bool, CommandError> {
    mission(ep, id)?;
    if state(profile, ep, id).is_some_and(|s| s["u"] == true) {
        return Ok(true);
    }
    let e = episode(ep)?;
    if ep != 1 {
        let previous = episode(ep - 1)?
            .missions
            .last()
            .ok_or(CommandError::Invalid)?;
        if stars(profile, ep - 1, previous.id) == 0 {
            return Ok(false);
        }
        if e.building_type != 100
            && !buildings::building_level(profile, e.building_type)
                .is_ok_and(|level| level >= e.building_level - 1)
        {
            return Ok(false);
        }
    }
    let index = e
        .missions
        .iter()
        .position(|m| m.id == id)
        .ok_or(CommandError::Invalid)?;
    Ok(index == 0 || stars(profile, ep, e.missions[index - 1].id) > 0)
}

pub fn remaining(profile: &Value, ep: i64, id: i64) -> Result<(i64, i64), CommandError> {
    let m = mission(ep, id)?;
    let s = state(profile, ep, id);
    let coins = s.and_then(|s| s["cA"].as_i64()).unwrap_or(m.initial_coins);
    let energy = s.and_then(|s| s["eA"].as_i64()).unwrap_or(m.initial_energy);
    if !(0..=m.initial_coins).contains(&coins) || !(0..=m.initial_energy).contains(&energy) {
        return Err(CommandError::Invalid);
    }
    Ok((coins, energy))
}

/// The battle profile for a mission. Missions with a scout frame get that camp
/// (data/campaign-layouts.json); the rest get a one-Treehouse test camp derived
/// from InitializeStartingCamp, deliberately named Test Camp. Neither is an
/// original mission map.
pub fn enemy_camp(
    seed: &Value,
    profile: &Value,
    ep: i64,
    id: i64,
    now: u64,
) -> Result<Value, CommandError> {
    if profile["tSt"] != 1 || !unlocked(profile, ep, id)? || mission(ep, id)?.kind != "attack" {
        return Err(CommandError::Invalid);
    }
    let (coins, energy) = remaining(profile, ep, id)?;
    let mut enemy = battle_profile(seed, profile, now, coins, energy);
    let Some(layout) = layout(ep, id) else {
        enemy["uN"] = crypto::profile_name(&format!("Test Camp {ep}-{id}")).into();
        enemy["bls"]
            .as_array_mut()
            .ok_or(CommandError::Invalid)?
            .retain(|b| b["ty"] == 0);
        crate::map::initialize(&mut enemy)?;
        return Ok(enemy);
    };
    enemy["uN"] = crypto::profile_name(&layout.name).into();
    place(&mut enemy, layout)?;
    Ok(enemy)
}

/// An enemy profile from the APK seed that carries the attacker's army.
pub(crate) fn battle_profile(
    seed: &Value,
    profile: &Value,
    now: u64,
    coins: i64,
    energy: i64,
) -> Value {
    let mut enemy = seed.clone();
    enemy["v"] = 24.into();
    enemy["tSt"] = 1.into();
    enemy["lUT"] = now.into();
    enemy["rF"] = coins.into();
    enemy["rE"] = energy.into();
    // BattleInfo::Initialize reads deployable units from the battle profile,
    // not the home profile (WaterFun+0x334c18 vs +0x334680). CopyUnitsFrom in
    // the APK also carries attacker levels/ready army into that profile.
    // Queued units stay at home and never become deployable through scouting.
    for field in ["uLs", "pLs", "hD", "gEF"] {
        enemy[field] = profile[field].clone();
    }
    for (container, list, counts) in [("wD", "uL", "uLC"), ("pSD", "pL", "pLC")] {
        enemy[container][list] = profile[container][list].clone();
        enemy[container][counts] = profile[container][counts].clone();
    }
    enemy
}

/// GameProfile::OnBattleEndAftermath 0x512a54 for the player's own attack
/// (the client always passes attacker=1, defense missions included): every
/// battle counts in gSs.bSC (+0xb0; wAC +0xb4 counts being attacked), the loot
/// is added and its full reported amount feeds quest type 7.
pub(crate) fn attack_aftermath(
    profile: &mut Value,
    coins: i64,
    energy: i64,
) -> Result<(), CommandError> {
    let battles = profile["gSs"]["bSC"]
        .as_i64()
        .ok_or(CommandError::Invalid)?;
    profile["gSs"]["bSC"] = (battles + 1).into();
    credit(profile, coins, energy)?;
    quests::increase(profile, 7, coins, 0, "candy")?;
    quests::increase(profile, 7, energy, 0, "energy")
}

/// Battle loot up to the free storage; any excess is lost, as in the client.
pub(crate) fn credit(profile: &mut Value, coins: i64, energy: i64) -> Result<(), CommandError> {
    for (field, amount, is_energy) in [("rF", coins, false), ("rE", energy, true)] {
        let balance = profile[field].as_i64().ok_or(CommandError::Invalid)?;
        let accepted = amount.min((buildings::storage(profile, is_energy)? - balance).max(0));
        profile[field] = balance
            .checked_add(accepted)
            .ok_or(CommandError::Invalid)?
            .into();
    }
    Ok(())
}

/// Mystery Camp for the first-run tutorial battle (sp_e1m1, MGD Part 1 01:06).
pub fn tutorial_camp(enemy: &mut Value) -> Result<(), CommandError> {
    place(enemy, layout(1, 1).ok_or(CommandError::Invalid)?)
}

pub(crate) fn place(enemy: &mut Value, layout: &Layout) -> Result<(), CommandError> {
    let mut bls = Vec::new();
    for (b, i) in layout.buildings.iter().zip(0..) {
        let name = buildings::name(b.ty)?;
        bls.push(
            json!({"id":i,"d":name,"ty":b.ty,"l":b.l,"s":0,"sS":0,"x":b.x,"y":b.y,"ts":0,"tsD":0}),
        );
    }
    enemy["bls"] = bls.into();
    // The frame shows only the camp; around it stands the home forest. This is
    // not a home save, so map::initialize (migration, bounds repair) is not used.
    let camp = crate::map::bounds(&json!({"bls":[{"ty":0,"l":layout.house_level}]}))?;
    let video = layout.props.iter().zip(6001..);
    let forest = FOREST
        .props
        .iter()
        .filter(|p| !camp.contains(p.x, p.y, 0))
        .map(|p| (p, p.id));
    let filler = filler_props(layout, &camp);
    let filler = filler.iter().zip(7001..);
    let mut props: Vec<&Placed> = Vec::new();
    let mut ps = Vec::new();
    for (p, id) in video.chain(forest).chain(filler) {
        if ps.len() >= 110 {
            break; // SpawnProp's camp limit.
        }
        let mut blocked = false;
        for b in &layout.buildings {
            let distance = (buildings::squares(b.ty)? + p.ty + 2) * 50;
            blocked |= (b.x - p.x).abs() < distance && (b.y - p.y).abs() < distance;
        }
        for q in &props {
            let distance = (q.ty + p.ty + 4) * 50;
            blocked |= (q.x - p.x).abs() < distance && (q.y - p.y).abs() < distance;
        }
        if !blocked {
            props.push(p);
            ps.push(json!({"id":id,"ty":p.ty,"pT":p.prefab,"x":p.x,"y":p.y,"tL":0,"s":0,"ts":0,"tsD":0}));
        }
    }
    enemy["ps"] = ps.into();
    Ok(())
}

/// Grass, flowers, bushes and rocks between the buildings. The frames show
/// only a few props per camp, so the rest of the camp area is filled with a
/// fixed pseudo-random pattern per camp (a reconstruction, not the original
/// maps): candidates in that order, later dropped by place() where they would
/// overlap a building or another prop. Sizes and prefabs are the ones the home
/// map uses: ty 0 (2x2, pT 1..10) on grid lines, ty 1 (3x3, pT 1..5) on cell
/// centres, ty 2 (4x4, pT 1, 3, 4, 5) on grid lines. The tutorial camp stays
/// as filmed.
fn filler_props(layout: &Layout, camp: &crate::map::Bounds) -> Vec<Placed> {
    if (layout.episode, layout.mission) == (1, 1) {
        return Vec::new();
    }
    let seed = layout
        .name
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    let mix = |x: i64, y: i64, salt: u64| {
        let mut z = seed ^ (x as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
            ^ (y as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f)
            ^ salt;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    let mut cells = Vec::new();
    let grid = |v: i64| v.div_euclid(100) * 100;
    for x in (grid(camp.min_x)..=camp.maximum).step_by(100) {
        for y in (grid(camp.min_y)..=camp.maximum).step_by(100) {
            let roll = mix(x, y, 1);
            let pick = ((roll >> 8) % 10) as i64;
            let (ty, prefab) = match roll % 20 {
                0..=13 => (0, 1 + pick),
                14..=17 => (1, 1 + pick % 5),
                _ => (2, [1, 3, 4, 5][(pick % 4) as usize]),
            };
            let offset = if ty == 1 { 50 } else { 0 };
            let (x, y) = (x + offset, y + offset);
            if camp.contains(x, y, (ty + 2) * 50) {
                cells.push((mix(x, y, 2), ty, prefab, x, y));
            }
        }
    }
    cells.sort_unstable();
    // About one prop per three cells is tried; overlaps thin it further.
    cells.truncate(cells.len() / 3);
    cells
        .into_iter()
        .map(|(_, ty, prefab, x, y)| Placed { id: 0, ty, l: 0, prefab, x, y })
        .collect()
}

/// Defense missions replay a snapshot of the player's own camp. The client
/// spawns the attackers itself from SPDefense.scr (SinglePlayerDefense::
/// PrepareSpawnData 0x6ca2dc) and GameObjectManager::InitFromProfile 0x65597c
/// builds the battle from scout.gameProfile (docs/campaign-defend-native-spec.ru.md).
/// Defend missions start with no loot, so the snapshot holds no resources.
pub fn defense_camp(profile: &Value, ep: i64, id: i64, now: u64) -> Result<Value, CommandError> {
    if profile["tSt"] != 1 || !unlocked(profile, ep, id)? || mission(ep, id)?.kind != "defend" {
        return Err(CommandError::Invalid);
    }
    let (coins, energy) = remaining(profile, ep, id)?;
    let mut camp = profile.clone();
    camp["lUT"] = now.into();
    camp["rF"] = coins.into();
    camp["rE"] = energy.into();
    Ok(camp)
}

pub fn complete(
    profile: &Value,
    report: &Value,
    enemy: &Value,
    ep: i64,
    id: i64,
) -> Result<Value, CommandError> {
    if profile["tSt"] != 1 || report["opponentId"] != -1 || !unlocked(profile, ep, id)? {
        return Err(CommandError::Invalid);
    }
    let defend = mission(ep, id)?.kind == "defend";
    let won = report["won"].as_bool().ok_or(CommandError::Invalid)?;
    let percent = report["percentageDestroyed"]
        .as_u64()
        .filter(|n| *n <= 100)
        .ok_or(CommandError::Invalid)?;
    let mut achieved = report["starsUnlocked"]
        .as_u64()
        .ok_or(CommandError::Invalid)?;
    // Compatibility with the current simplified teaching layout's fourth-star
    // anomaly at total destruction. sA must never contain that invalid count.
    if achieved == 4 && percent == 100 && won && !defend {
        achieved = 3;
    }
    // On defense the client already turns the remaining stars into won/lost
    // (GS_Battle::SetBattleEndState 0x653d68) and percentageDestroyed is the
    // damage the attackers did, so the attack rule 100% = 3 stars is reversed.
    if achieved > 3 || won != (achieved > 0) || (!defend && percent == 100 && achieved != 3) {
        return Err(CommandError::Invalid);
    }
    let (before_coins, before_energy) = remaining(profile, ep, id)?;
    if defend {
        // Whatever the attackers carried off is not the player's loot.
        for field in ["resourcesGathered", "energyGathered"] {
            report[field]
                .as_i64()
                .filter(|n| *n >= 0)
                .ok_or(CommandError::Invalid)?;
        }
    }
    let gathered = |field: &str| {
        if defend {
            Some(0)
        } else {
            report[field].as_i64()
        }
    };
    let coins = gathered("resourcesGathered")
        .filter(|n| {
            *n >= 0 && *n <= before_coins && enemy["rF"].as_i64().is_some_and(|budget| *n <= budget)
        })
        .ok_or(CommandError::Invalid)?;
    let energy = gathered("energyGathered")
        .filter(|n| {
            *n >= 0
                && *n <= before_energy
                && enemy["rE"].as_i64().is_some_and(|budget| *n <= budget)
        })
        .ok_or(CommandError::Invalid)?;
    let finished_before = episode_finished(profile, ep, false)?;
    let perfect_before = episode_finished(profile, ep, true)?;
    let mission_before = stars(profile, ep, id);
    let mut updated = profile.clone();
    attack_aftermath(&mut updated, coins, energy)?;
    crate::heroes::battle_used(&mut updated, report)?;
    let list = updated["sP"]["es"]
        .as_array_mut()
        .ok_or(CommandError::Invalid)?;
    if !list.iter().any(|e| e["id"] == ep) {
        list.push(json!({"id":ep,"u":false,"rC":false,"ms":[]}));
    }
    let episode = list.iter_mut().find(|e| e["id"] == ep).unwrap();
    let missions = episode["ms"].as_array_mut().ok_or(CommandError::Invalid)?;
    if !missions.iter().any(|m| m["id"] == id) {
        missions.push(json!({"id":id,"u":false}));
    }
    let m = missions.iter_mut().find(|m| m["id"] == id).unwrap();
    m["sA"] = mission_before.max(achieved as i64).into();
    m["cA"] = (before_coins - coins).into();
    m["eA"] = (before_energy - energy).into();
    if won {
        if !finished_before && episode_finished(&updated, ep, false)? {
            quests::set_counter(&mut updated, 25, 1, ep, "")?;
        }
        if mission_before == 0 {
            quests::increase(&mut updated, 24, 1, 0, "")?;
        }
        if !perfect_before && episode_finished(&updated, ep, true)? {
            quests::set_counter(&mut updated, 27, 1, ep, "")?;
        }
    }
    // 0x512e60: lost missions count too. 0x512ea4: any mission but 1-1 sets
    // game event flag bit 1.
    quests::increase(&mut updated, 26, 1, 0, "")?;
    if (ep, id) != (1, 1) {
        let flags = updated["gEF"].as_i64().ok_or(CommandError::Invalid)?;
        updated["gEF"] = (flags | 2).into();
    }
    Ok(updated)
}

pub fn claim_episode(profile: &mut Value, ep: i64) -> Result<(), CommandError> {
    if !episode_finished(profile, ep, true)?
        || episode_state(profile, ep).is_none_or(|e| e["rC"] != false)
    {
        return Err(CommandError::Invalid);
    }
    let balance = profile["rG"].as_i64().ok_or(CommandError::Invalid)?;
    let reward = episode(ep)?.reward_gems;
    profile["rG"] = balance
        .checked_add(reward)
        .ok_or(CommandError::Invalid)?
        .into();
    let e = profile["sP"]["es"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|e| e["id"] == ep)
        .unwrap();
    e["rC"] = true.into();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed() -> Value {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        p["tSt"] = 1.into();
        crate::commands::initialize_tutorial_quest(&mut p).unwrap();
        p
    }

    fn report(stars: u64, percent: u64, coins: i64, energy: i64) -> Value {
        json!({"opponentId":-1,"won":stars>0,"starsUnlocked":stars,"percentageDestroyed":percent,"resourcesGathered":coins,"energyGathered":energy})
    }

    fn finish(p: &Value, id: i64, result: Value) -> Value {
        let enemy = enemy_camp(&seed(), p, 1, id, 1000).unwrap();
        complete(p, &result, &enemy, 1, id).unwrap()
    }

    #[test]
    fn ordered_unlocks_and_building_gates_use_apk_requirements() {
        let mut p = seed();
        assert!(unlocked(&p, 1, 1).unwrap());
        assert!(!unlocked(&p, 1, 2).unwrap());
        assert!(unlocked(&p, 1, 8).is_err());
        assert!(unlocked(&p, 7, 1).is_err());
        p = finish(&p, 1, report(1, 50, 0, 0));
        assert!(unlocked(&p, 1, 2).unwrap());
        assert!(!unlocked(&p, 1, 3).unwrap());
        for id in 2..=7 {
            p = finish(&p, id, report(1, 50, 0, 0));
        }
        assert!(episode_finished(&p, 1, false).unwrap());
        assert!(!unlocked(&p, 2, 1).unwrap());
        p["bls"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":3,"ty":3,"l":1,"s":0}));
        assert!(!unlocked(&p, 2, 1).unwrap());
        p["bls"][3]["l"] = 2.into();
        p["bls"][3]["s"] = 1.into();
        assert!(!unlocked(&p, 2, 1).unwrap());
        p["bls"][3]["s"] = 0.into();
        assert!(unlocked(&p, 2, 1).unwrap());
    }

    #[test]
    fn losses_deplete_loot_best_stars_survive_and_other_missions_are_preserved() {
        let p = finish(&seed(), 1, report(2, 60, 120, 25));
        assert_eq!(remaining(&p, 1, 1).unwrap(), (180, 275));
        let p = finish(&p, 2, report(0, 10, 10, 20));
        assert_eq!(remaining(&p, 1, 2).unwrap(), (310, 300));
        assert!(!unlocked(&p, 1, 3).unwrap());
        let p = finish(&p, 1, report(1, 50, 180, 275));
        assert_eq!(stars(&p, 1, 1), 2);
        assert_eq!(remaining(&p, 1, 1).unwrap(), (0, 0));
        assert_eq!(remaining(&p, 1, 2).unwrap(), (310, 300));
        let enemy = enemy_camp(&seed(), &p, 1, 1, 1000).unwrap();
        assert!(reconstructed(1, 1));
        assert_eq!(enemy["v"], 24);
        assert_eq!(enemy["rE"], 0);
        // Mystery Camp: tower, energy storage, Treehouse in place of the tent, coin storage.
        let kinds: Vec<_> = enemy["bls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["ty"].clone())
            .collect();
        assert_eq!(kinds, [json!(9), json!(18), json!(0), json!(7)]);
        assert!(complete(&p, &report(3, 100, 1, 0), &enemy, 1, 1).is_err());
    }

    #[test]
    fn storage_overflow_is_depleted_but_not_added_above_capacity() {
        let mut p = seed();
        p["rF"] = (buildings::storage(&p, false).unwrap() - 5).into();
        p["rE"] = buildings::storage(&p, true).unwrap().into();
        let p = finish(&p, 1, report(3, 100, 300, 300));
        assert_eq!(p["rF"], buildings::storage(&p, false).unwrap());
        assert_eq!(p["rE"], buildings::storage(&p, true).unwrap());
        assert_eq!(remaining(&p, 1, 1).unwrap(), (0, 0));
    }

    #[test]
    fn battle_profile_carries_ready_attacker_army_without_queued_units_or_mutating_home() {
        let mut p = seed();
        p["wD"]["uL"] = json!([0, 1]);
        p["wD"]["uLC"] = json!([6, 3, 0, 0, 0, 0, 0, 0, 0, 0]);
        p["wD"]["uIQ"] = json!([0]);
        p["wD"]["uQC"] = json!([2, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let before = p.clone();
        let enemy = enemy_camp(&seed(), &p, 1, 1, 1000).unwrap();
        assert_eq!(enemy["wD"]["uLC"], p["wD"]["uLC"]);
        assert_eq!(enemy["uLs"], p["uLs"]);
        assert_eq!(enemy["wD"]["uIQ"], json!([]));
        assert_eq!(enemy["wD"]["uQC"][0], 0);
        assert_eq!(enemy["rF"], 300);
        assert_eq!(p, before);
    }

    #[test]
    fn video_layouts_are_valid_attack_camps_inside_their_house_bounds() {
        for e in &RULES.episodes {
            for m in e.missions.iter().filter(|m| m.kind == "attack") {
                assert!(reconstructed(e.id, m.id), "e{}m{}", e.id, m.id);
            }
        }
        assert_eq!(LAYOUTS.missions.len(), 34);
        for m in &LAYOUTS.missions {
            assert_eq!(mission(m.episode, m.mission).unwrap().kind, "attack");
            let house: Vec<_> = m.buildings.iter().filter(|b| b.ty == 0).collect();
            assert!(house.len() <= 1, "{}", m.name);
            assert!(house.iter().all(|b| b.l <= m.house_level), "{}", m.name);
            let camp = crate::map::bounds(&json!({"bls":[{"ty":0,"l":m.house_level}]})).unwrap();
            for (i, a) in m.buildings.iter().enumerate() {
                let half = buildings::squares(a.ty).unwrap() * 50;
                assert!(camp.contains(a.x, a.y, half), "{} ty{}", m.name, a.ty);
                assert_eq!((a.x - half) % 100, 0, "{} ty{} off grid", m.name, a.ty);
                assert_eq!((a.y - half) % 100, 0, "{} ty{} off grid", m.name, a.ty);
                for b in &m.buildings[i + 1..] {
                    let d = half + buildings::squares(b.ty).unwrap() * 50;
                    let apart = (a.x - b.x).abs() >= d || (a.y - b.y).abs() >= d;
                    assert!(apart, "{} overlap", m.name);
                }
            }
            for p in &m.props {
                let half = (p.ty + 2) * 50;
                assert!((0..=2).contains(&p.ty));
                assert!(p.x.abs() + half <= 1900 && p.y.abs() + half <= 1900);
            }
        }
    }

    #[test]
    fn reconstructed_mission_gets_its_camp_and_forest_only_outside_it() {
        let p = finish(&seed(), 1, report(1, 50, 0, 0));
        let enemy = enemy_camp(&seed(), &p, 1, 2, 1000).unwrap();
        assert!(reconstructed(1, 2));
        let m = layout(1, 2).unwrap();
        let bls = enemy["bls"].as_array().unwrap();
        assert_eq!(bls.len(), m.buildings.len());
        assert_eq!(bls[0]["d"], "Treehouse");
        assert_eq!(enemy["rF"], 320);
        assert_eq!(enemy["wD"]["uLC"], p["wD"]["uLC"]);
        let camp = crate::map::bounds(&json!({"bls":[{"ty":0,"l":m.house_level}]})).unwrap();
        let ps = enemy["ps"].as_array().unwrap();
        let id = |q: &Value| q["id"].as_i64().unwrap();
        let video = ps.iter().filter(|q| (6001..7000).contains(&id(q))).count();
        assert_eq!(video, m.props.len());
        let filler: Vec<_> = ps.iter().filter(|q| id(q) > 7000).collect();
        assert!(filler.len() >= 5, "only {} filler props", filler.len());
        assert!(ps.len() > video + filler.len() + 50 && ps.len() <= 110);
        let at = |q: &Value| (q["x"].as_i64().unwrap(), q["y"].as_i64().unwrap());
        for q in ps.iter().filter(|q| id(q) <= 6000) {
            let (x, y) = at(q);
            assert!(!camp.contains(x, y, 0));
        }
        for q in &filler {
            let (x, y) = at(q);
            let ty = q["ty"].as_i64().unwrap();
            assert!(camp.contains(x, y, (ty + 2) * 50));
            let offset = if ty == 1 { 50 } else { 0 };
            assert_eq!((x.rem_euclid(100), y.rem_euclid(100)), (offset, offset));
            for b in bls {
                let (bx, by) = at(b);
                let d = (buildings::squares(b["ty"].as_i64().unwrap()).unwrap() + ty + 2) * 50;
                assert!((bx - x).abs() >= d || (by - y).abs() >= d, "prop over a building");
            }
        }
        let mut ids: Vec<_> = ps.iter().map(id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), ps.len());
    }

    fn at_first_defense() -> Value {
        let mut p = seed();
        let ms = |n: i64| {
            (1..=n)
                .map(|i| json!({"id":i,"u":false,"sA":1}))
                .collect::<Vec<_>>()
        };
        p["sP"]["es"] = json!([
            {"id":1,"u":false,"rC":false,"ms":ms(7)},
            {"id":2,"u":false,"rC":false,"ms":ms(4)}
        ]);
        p["bls"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":3,"ty":3,"l":2,"s":0,"x":250,"y":1550}));
        p
    }

    #[test]
    fn defense_replays_own_camp_without_loot_and_keeps_client_stars() {
        let p = at_first_defense();
        assert!(unlocked(&p, 2, 5).unwrap());
        assert!(enemy_camp(&seed(), &p, 2, 5, 1000).is_err());
        assert!(defense_camp(&p, 2, 4, 1000).is_err());
        let camp = defense_camp(&p, 2, 5, 1000).unwrap();
        assert_eq!(camp["bls"], p["bls"]);
        assert_eq!(camp["ps"], p["ps"]);
        assert_eq!(
            (camp["rF"].clone(), camp["rE"].clone()),
            (json!(0), json!(0))
        );
        // Lost defense: the attackers wrecked the camp; nothing changes but the try.
        let lost = complete(&p, &report(0, 100, 0, 0), &camp, 2, 5).unwrap();
        assert_eq!(stars(&lost, 2, 5), 0);
        assert!(!unlocked(&lost, 2, 6).unwrap());
        // Won with two stars left; reported loot and damage do not touch resources.
        let won = complete(&lost, &report(2, 40, 120, 80), &camp, 2, 5).unwrap();
        assert_eq!(stars(&won, 2, 5), 2);
        assert_eq!(
            (won["rF"].clone(), won["rE"].clone()),
            (p["rF"].clone(), p["rE"].clone())
        );
        assert_eq!(won["bls"], p["bls"]);
        assert_eq!(won["wD"], p["wD"]);
        assert!(unlocked(&won, 2, 6).unwrap());
        assert!(complete(&p, &report(2, 40, -1, 0), &camp, 2, 5).is_err());
        assert!(complete(&p, &report(4, 0, 0, 0), &camp, 2, 5).is_err());
    }

    #[test]
    fn results_validate_counts_and_normalize_the_legacy_fourth_star() {
        let p = seed();
        let enemy = enemy_camp(&p, &p, 1, 1, 1000).unwrap();
        for r in [
            report(7, 100, 0, 0),
            report(2, 100, 0, 0),
            report(3, 101, 0, 0),
            report(0, 10, -1, 0),
            report(3, 100, 301, 0),
        ] {
            assert!(complete(&p, &r, &enemy, 1, 1).is_err());
        }
        let mut p = finish(&p, 1, report(4, 100, 0, 0));
        assert_eq!(stars(&p, 1, 1), 3);
        p["sP"]["es"][0]["ms"][0]["sA"] = 4.into();
        let gems = p["rG"].clone();
        normalize(&mut p).unwrap();
        assert_eq!(stars(&p, 1, 1), 3);
        assert_eq!(p["rG"], gems);
    }

    #[test]
    fn quest_win_and_perfect_episode_rewards_are_claimed_only_once() {
        let mut p = finish(&seed(), 1, report(3, 100, 0, 0));
        assert_eq!(
            p["qs"]["qs"]
                .as_array()
                .unwrap()
                .iter()
                .find(|q| q["i"] == 145)
                .unwrap()["s"],
            2
        );
        let gems = p["rG"].as_i64().unwrap();
        quests::collect(&mut p, 145).unwrap();
        assert_eq!(p["rG"], gems + 3);
        assert!(quests::collect(&mut p, 145).is_err());
        assert!(claim_episode(&mut p, 1).is_err());
        for id in 2..=7 {
            p = finish(&p, id, report(3, 100, 0, 0));
        }
        assert!(episode_finished(&p, 1, true).unwrap());
        claim_episode(&mut p, 1).unwrap();
        assert_eq!(p["rG"], gems + 28);
        assert!(claim_episode(&mut p, 1).is_err());
        let after = finish(&p, 1, report(1, 50, 0, 0));
        assert_eq!(after["sP"]["es"][0]["rC"], true);
        assert_eq!(after["rG"], gems + 28);
    }
}

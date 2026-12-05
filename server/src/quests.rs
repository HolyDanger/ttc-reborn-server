//! APK Quests state machine. `c` is the remaining target, not progress so far.
use crate::commands::CommandError;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::LazyLock};

#[derive(Deserialize)]
struct Rules {
    quests: Vec<Quest>,
    order: Vec<i64>,
}

#[derive(Deserialize)]
struct Quest {
    id: i64,
    parent1: i64,
    parent2: i64,
    gems: i64,
    #[serde(rename = "type")]
    kind: i64,
    treehouse_level: i64,
    goal: i64,
    condition: i64,
    prefix: String,
}

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/apk-quest-rules.json"))
        .expect("verified APK quest table")
});

fn ordered() -> impl Iterator<Item = &'static Quest> {
    static ORDERED: LazyLock<Vec<&Quest>> = LazyLock::new(|| {
        RULES
            .order
            .iter()
            .map(|id| {
                RULES
                    .quests
                    .iter()
                    .find(|q| q.id == *id)
                    .expect("quest order ID")
            })
            .collect()
    });
    ORDERED.iter().copied()
}

/// RefreshQuestsInGod merges the ordered definitions without discarding progress.
/// Reconstruct counters for existing buildings only when adding missing states.
pub fn initialize(profile: &mut Value) -> Result<(), CommandError> {
    let old = profile["qs"]["qs"]
        .as_array()
        .ok_or(CommandError::Invalid)?;
    let mut states = BTreeMap::new();
    for state in old {
        let id = state["i"].as_i64().ok_or(CommandError::Invalid)?;
        if !matches!(state["s"].as_i64(), Some(1..=3))
            || state["c"].as_i64().is_none()
            || states.insert(id, state.clone()).is_some()
        {
            return Err(CommandError::Invalid);
        }
    }
    let mut added = false;
    let merged: Vec<Value> = ordered()
        .map(|q| {
            states.remove(&q.id).unwrap_or_else(|| {
                added = true;
                // Quests::Init increments type 21 once, completing Finish Tutorial.
                if q.id == 0 {
                    json!({"i":0,"s":2,"c":0})
                } else {
                    json!({"i":q.id,"s":1,"c":q.goal})
                }
            })
        })
        .collect();
    profile["qs"]["qs"] = merged.into();
    // Repair the early prototype's inverted quest-0 counter without a reward.
    if profile["qs"]["qs"][0]["s"] != 1 {
        profile["qs"]["qs"][0]["c"] = 0.into();
    }
    if added {
        crate::buildings::refresh_quests(profile)?;
    }
    refresh_visible(profile)
}

fn enabled(profile: &Value, kind: i64) -> bool {
    profile["qs"]["qs"].is_array() && (kind == 21 || profile["tSt"] == 1)
}

fn matches(q: &Quest, kind: i64, condition: i64, prefix: &str) -> bool {
    q.kind == kind
        && (condition == -100 || q.condition == 0 || q.condition == condition)
        && (q.prefix == "any" || prefix.is_empty() || q.prefix == prefix)
}

/// IncreaseCounter updates the first matching active entry in GOD order.
/// Dependencies control visibility, not whether an event counts.
pub fn increase(
    profile: &mut Value,
    kind: i64,
    amount: i64,
    condition: i64,
    prefix: &str,
) -> Result<(), CommandError> {
    if !enabled(profile, kind) {
        return Ok(());
    }
    if amount < 0 {
        return Err(CommandError::Invalid);
    }
    for state in profile["qs"]["qs"].as_array_mut().unwrap() {
        let Some(q) = ordered().find(|q| state["i"] == q.id) else {
            continue;
        };
        if state["s"] == 1 && matches(q, kind, condition, prefix) {
            let left = state["c"]
                .as_i64()
                .ok_or(CommandError::Invalid)?
                .checked_sub(amount)
                .ok_or(CommandError::Invalid)?;
            state["c"] = left.into();
            if left < 1 {
                state["s"] = 2.into();
            }
            break;
        }
    }
    refresh_visible(profile)
}

/// SetCounter updates every matching active entry and retains its best progress.
pub fn set_counter(
    profile: &mut Value,
    kind: i64,
    total: i64,
    condition: i64,
    prefix: &str,
) -> Result<(), CommandError> {
    if !enabled(profile, kind) {
        return Ok(());
    }
    if total < 0 {
        return Err(CommandError::Invalid);
    }
    for state in profile["qs"]["qs"].as_array_mut().unwrap() {
        let Some(q) = ordered().find(|q| state["i"] == q.id) else {
            continue;
        };
        if state["s"] == 1 && matches(q, kind, condition, prefix) {
            let left = q.goal.checked_sub(total).ok_or(CommandError::Invalid)?;
            if left <= 0 {
                // The APK marks completion without overwriting the last counter.
                state["s"] = 2.into();
            } else if left < state["c"].as_i64().ok_or(CommandError::Invalid)? {
                state["c"] = left.into();
            }
        }
    }
    refresh_visible(profile)
}

pub fn collect(profile: &mut Value, id: i64) -> Result<(), CommandError> {
    let rule = ordered()
        .find(|q| q.id == id)
        .ok_or(CommandError::Invalid)?;
    let gems = profile["rG"]
        .as_i64()
        .ok_or(CommandError::Invalid)?
        .checked_add(rule.gems)
        .ok_or(CommandError::Invalid)?;
    let state = profile["qs"]["qs"]
        .as_array_mut()
        .ok_or(CommandError::Invalid)?
        .iter_mut()
        .find(|q| q["i"] == id)
        .ok_or(CommandError::Invalid)?;
    if state["s"] != 2 {
        return Err(CommandError::Invalid);
    }
    state["s"] = 3.into();
    profile["rG"] = gems.into();
    refresh_visible(profile)
}

/// RemoveUnderageQuest skips only name quests, granting no gems. The APK allows
/// this for an unspecified birth year or its explicit underage flavour flag.
pub fn remove_underage(profile: &mut Value, id: i64) -> Result<(), CommandError> {
    let rule = ordered()
        .find(|q| q.id == id)
        .ok_or(CommandError::Invalid)?;
    if rule.kind != 22
        || (profile["bY"].as_i64().ok_or(CommandError::Invalid)? >= 1 && profile["f"] != 1)
    {
        return Err(CommandError::Invalid);
    }
    let state = profile["qs"]["qs"]
        .as_array_mut()
        .ok_or(CommandError::Invalid)?
        .iter_mut()
        .find(|q| q["i"] == id)
        .ok_or(CommandError::Invalid)?;
    state["s"] = 3.into();
    refresh_visible(profile)
}

fn refresh_visible(profile: &mut Value) -> Result<(), CommandError> {
    let states: BTreeMap<i64, i64> = profile["qs"]["qs"]
        .as_array()
        .ok_or(CommandError::Invalid)?
        .iter()
        .map(|q| {
            Ok((
                q["i"].as_i64().ok_or(CommandError::Invalid)?,
                q["s"].as_i64().ok_or(CommandError::Invalid)?,
            ))
        })
        .collect::<Result<_, CommandError>>()?;
    let mut visible: Vec<i64> = profile["qs"]["vQI"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_i64)
        .filter(|id| matches!(states.get(id), Some(1 | 2)))
        .take(3)
        .collect();
    visible.dedup();
    visible.resize(3, -1);
    // Completed entries get priority, even when their parents are not collected.
    for q in ordered().filter(|q| states.get(&q.id) == Some(&2)) {
        if visible.contains(&q.id) {
            continue;
        }
        if let Some(slot) = visible.iter_mut().find(|id| states.get(id) != Some(&2)) {
            *slot = q.id;
        }
    }
    let treehouse = profile["bls"]
        .as_array()
        .and_then(|bs| bs.iter().find(|b| b["ty"] == 0))
        .and_then(|b| b["l"].as_i64())
        .unwrap_or(0);
    for q in ordered() {
        if states.get(&q.id) != Some(&1)
            || visible.contains(&q.id)
            || q.treehouse_level > treehouse
            || [q.parent1, q.parent2]
                .iter()
                .any(|id| *id >= 0 && states.get(id) != Some(&3))
        {
            continue;
        }
        if let Some(slot) = visible.iter_mut().find(|id| **id == -1) {
            *slot = q.id;
        }
    }
    profile["qs"]["vQI"] = json!(visible);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed() -> Value {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        p["lUT"] = 1000.into();
        p["tSt"] = 1.into();
        crate::commands::initialize_tutorial_quest(&mut p).unwrap();
        collect(&mut p, 0).unwrap();
        p
    }

    fn state(p: &Value, id: i64) -> &Value {
        p["qs"]["qs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|q| q["i"] == id)
            .unwrap()
    }

    fn command(p: &Value, cid: i64, args: Value, time: u64) -> Value {
        crate::commands::apply(p, &json!([{"cid":cid,"args":args,"timestamp":time}]), 1).unwrap()
    }

    #[test]
    fn migration_preserves_balances_collected_rewards_and_existing_workshop() {
        let mut p = seed();
        p["v"] = 0.into();
        p["qs"]["qs"] = json!([{"i":0,"s":3,"c":1}]);
        p["bls"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":3,"ty":3,"l":0,"s":0}));
        let before = [p["rG"].clone(), p["rF"].clone(), p["rE"].clone()];
        crate::commands::initialize_tutorial_quest(&mut p).unwrap();
        assert_eq!(p["v"], 24);
        assert_eq!(p["qs"]["qs"].as_array().unwrap().len(), 191);
        assert_eq!(state(&p, 0), &json!({"i":0,"s":3,"c":0}));
        assert_eq!(state(&p, 25)["s"], 2);
        assert_eq!([p["rG"].clone(), p["rF"].clone(), p["rE"].clone()], before);
        let original = p.clone();
        crate::commands::initialize_tutorial_quest(&mut p).unwrap();
        assert_eq!(p, original);
    }

    #[test]
    fn construction_counts_only_when_finished_and_collects_each_reward_once() {
        let p = seed();
        assert!(p["qs"]["vQI"].as_array().unwrap().contains(&json!(25)));
        assert!(!p["qs"]["vQI"].as_array().unwrap().contains(&json!(26)));
        assert!(collect(&mut p.clone(), 25).is_err());
        assert!(collect(&mut p.clone(), 349).is_err());
        let built = command(&p, 1000, json!([3, 250, 1550]), 1000);
        assert_eq!(state(&built, 25)["s"], 1);
        let mut reloaded: Value = serde_json::from_str(&built.to_string()).unwrap();
        crate::simulation::advance(&mut reloaded, 20999).unwrap();
        assert_eq!(state(&reloaded, 25)["s"], 1);
        let done = command(&reloaded, 1004, json!([3, 0]), 21000);
        assert_eq!(state(&done, 25)["s"], 2);
        let rewarded = command(&done, 1400, json!([25]), 21001);
        assert_eq!(rewarded["rG"], p["rG"].as_i64().unwrap() + 5);
        assert!(
            rewarded["qs"]["vQI"]
                .as_array()
                .unwrap()
                .contains(&json!(26))
        );
        let batch = json!([
            {"cid":1400,"args":[25],"timestamp":21002},
            {"cid":3201,"args":[-1],"timestamp":21002}
        ]);
        assert!(crate::commands::apply(&rewarded, &batch, 1).is_err());
        let factory = command(&rewarded, 1000, json!([6, 1650, 1550]), 22000);
        let end = factory["bls"][4]["ts"].as_u64().unwrap();
        let factory = command(&factory, 1004, json!([4, 0]), end);
        assert_eq!(state(&factory, 13)["s"], 2);
        let factory = command(&factory, 1400, json!([13]), end);
        assert_eq!(factory["rG"], rewarded["rG"].as_i64().unwrap() + 1);
        assert!(
            factory["qs"]["vQI"]
                .as_array()
                .unwrap()
                .contains(&json!(43))
        );
    }

    #[test]
    fn higher_level_and_multiple_building_targets_keep_their_best_count() {
        let mut p = seed();
        set_counter(&mut p, 13, 1, 0, "candyfactory").unwrap();
        assert_eq!(state(&p, 13)["s"], 2);
        assert_eq!(state(&p, 15)["c"], 1);
        set_counter(&mut p, 13, 0, 0, "candyfactory").unwrap();
        assert_eq!(state(&p, 15)["c"], 1);
        set_counter(&mut p, 13, 2, 0, "candyfactory").unwrap();
        assert_eq!(state(&p, 15)["s"], 2);
        assert_eq!(state(&p, 11)["s"], 1);
        set_counter(&mut p, 13, 1, 1, "treehouse").unwrap();
        assert_eq!(state(&p, 11)["s"], 2);
    }

    #[test]
    fn training_fills_the_native_twelve_housing_target_without_repeat_rewards() {
        let p = seed();
        let p = command(&p, 1000, json!([3, 250, 1550]), 1000);
        let mut p = command(&p, 1004, json!([3, 0]), 21000);
        for _ in 0..11 {
            p = command(&p, 1700, json!([0]), 22000);
        }
        assert_eq!(state(&p, 26)["s"], 1);
        assert_eq!(state(&p, 26)["c"], 1);
        p = command(&p, 1700, json!([0]), 22000);
        assert_eq!(state(&p, 26)["s"], 2);
        let gems = p["rG"].as_i64().unwrap();
        collect(&mut p, 26).unwrap();
        assert_eq!(p["rG"], gems + 3);
        assert!(collect(&mut p, 26).is_err());
    }

    #[test]
    fn ordinary_events_are_suppressed_during_tutorial() {
        let mut p = seed();
        p["tSt"] = 0.into();
        let before = p["qs"].clone();
        set_counter(&mut p, 13, 1, 0, "workshop").unwrap();
        increase(&mut p, 22, 1, 0, "").unwrap();
        assert_eq!(p["qs"], before);
    }

    #[test]
    fn encoded_unicode_name_completes_name_quest_once_and_rejects_bad_input() {
        let p = seed();
        let encoded = crate::crypto::profile_name("Лагерь Тома");
        let mut changed = crate::commands::change_username(&p, &encoded).unwrap();
        assert_eq!(changed["uN"], encoded);
        assert_eq!(state(&changed, 43)["s"], 2);
        let same = crate::commands::change_username(&changed, &encoded).unwrap();
        assert_eq!(same, changed);
        let gems = changed["rG"].as_i64().unwrap();
        collect(&mut changed, 43).unwrap();
        assert_eq!(changed["rG"], gems + 5);
        assert!(collect(&mut changed, 43).is_err());
        for encoded in [
            "!",
            "",
            &crate::crypto::profile_name("\n"),
            &crate::crypto::profile_name(&"a".repeat(129)),
        ] {
            assert!(crate::commands::change_username(&p, encoded).is_err());
        }
    }

    #[test]
    fn factory_reward_and_automatic_underage_skip_commit_in_one_native_batch() {
        let mut p = seed();
        set_counter(&mut p, 13, 1, 0, "candyfactory").unwrap();
        let batch = json!([
            {"cid":1400,"timestamp":1000,"args":[13]},
            {"cid":1401,"timestamp":1001,"args":[43]}
        ]);
        let done = crate::commands::apply(&p, &batch, 2).unwrap();
        assert_eq!(done["rG"], p["rG"].as_i64().unwrap() + 1);
        assert_eq!(state(&done, 43)["s"], 3);
        assert!(remove_underage(&mut p.clone(), 25).is_err());
        p["bY"] = 2000.into();
        assert!(crate::commands::apply(&p, &batch, 2).is_err());
        assert_eq!(state(&p, 13)["s"], 2);
        p["f"] = 1.into();
        assert!(remove_underage(&mut p, 43).is_ok());
    }
}

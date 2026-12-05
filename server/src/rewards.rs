//! Daily boxes: GameProfile::SpawnRewardBox and the opening commands 2501–2504,
//! from APK defaults. See analysis/native/reward-box-opening-spec.md.
//! Advertisement-backed rewards are not implemented; 2503 only mirrors its native mutation.
use crate::{buildings, commands::CommandError};
use serde_json::{Value, json};

// InitFromCode 0x4748dc..0x47493c: GOD+0x1890 interval, +0x1894 maximum, +0x1898 base time.
const SPAWN_INTERVAL_MS: u64 = 300_000;
const MAX_BOXES: usize = 2;
const BASE_REMOVAL_SECONDS: u64 = 60;

fn roll(state: &mut u32) -> u32 {
    *state = state.wrapping_mul(214013).wrapping_add(2531011);
    ((*state >> 16) & 0x7fff) % 100
}

pub fn spawn(profile: &mut Value, salt: i64, timestamp: u64) -> Result<(), CommandError> {
    if !(0..=i32::MAX as i64).contains(&salt) || profile["tSt"] != 1 {
        return Err(CommandError::Invalid);
    }
    let boxes = profile["rB"].as_array().ok_or(CommandError::Invalid)?;
    if boxes.len() >= 2 {
        return Err(CommandError::Invalid);
    }
    let id = boxes
        .iter()
        .filter_map(|b| b["id"].as_i64())
        .max()
        .unwrap_or(0)
        + 1;
    let mut rng = (timestamp as u32).wrapping_add(salt as u32);
    let first = roll(&mut rng);
    let kind = if first >= 90 {
        2
    } else if first >= 70 {
        1
    } else {
        0
    };
    // InitFromCode 0x47495c..0x474a40; DailyRewardBoxInfo fields.
    let (gem_chance, multiplier, min_gems, max_gems) =
        [(15, 3.0f32, 1, 3), (25, 5.0, 3, 6), (50, 7.0, 5, 8)][kind];
    let second = roll(&mut rng);
    let (coins, energy, gems) = if second >= 100 - gem_chance {
        // Native rand uses the full 15-bit value for the gem range.
        rng = rng.wrapping_mul(214013).wrapping_add(2531011);
        (
            0,
            0,
            min_gems + ((rng >> 16) & 0x7fff) % (max_gems - min_gems),
        )
    } else {
        let energy = second >= (100 - gem_chance) / 2;
        let kind = if energy { 17 } else { 6 };
        let mut rate = 0i64;
        let rules: Value = serde_json::from_str(include_str!("../data/apk-building-rules.json"))
            .expect("APK building rules");
        for building in profile["bls"].as_array().ok_or(CommandError::Invalid)? {
            if building["ty"] == kind {
                let level = building["l"].as_u64().ok_or(CommandError::Invalid)? as usize;
                let row = rules["buildings"]
                    .as_array()
                    .ok_or(CommandError::Invalid)?
                    .iter()
                    .find(|r| r["type"] == kind)
                    .ok_or(CommandError::Invalid)?;
                rate += row["levels"][level]["param1"]
                    .as_i64()
                    .ok_or(CommandError::Invalid)?;
            }
        }
        let amount = (((rate as f32 * multiplier) as i64) / 100 * 100).max(100);
        if energy {
            (0, amount, 0)
        } else {
            (amount, 0, 0)
        }
    };
    profile["rB"].as_array_mut().unwrap().push(json!({"id":id,"ts":0,"tsD":0,"sTs":timestamp,"s":0,"ty":kind,"cs":coins,"es":energy,"gs":gems}));
    if profile["rB"].as_array().unwrap().len() < 2 {
        profile["nDRT"] = (timestamp + 300_000).into();
    }
    Ok(())
}

fn integer(v: &Value) -> Result<i64, CommandError> {
    v.as_i64().ok_or(CommandError::Invalid)
}

fn index(profile: &Value, id: i64) -> Result<usize, CommandError> {
    profile["rB"]
        .as_array()
        .ok_or(CommandError::Invalid)?
        .iter()
        .position(|b| b["id"] == id)
        .ok_or(CommandError::Invalid)
}

fn full(profile: &Value) -> Result<bool, CommandError> {
    Ok(profile["rB"].as_array().ok_or(CommandError::Invalid)?.len() == MAX_BOXES)
}

/// RewardBoxData::GetTimeInSecondsForRemoving 0x545ee0: base * int(ldexpf(1, ty)).
fn removal_seconds(reward_box: &Value) -> Result<u64, CommandError> {
    match reward_box["ty"].as_u64() {
        Some(ty @ 0..=2) => Ok(BASE_REMOVAL_SECONDS << ty),
        _ => Err(CommandError::Invalid),
    }
}

fn release(profile: &mut Value, id: i64) -> Result<(), CommandError> {
    for builder in profile["bus"].as_array_mut().ok_or(CommandError::Invalid)? {
        if builder["rRBI"] == id {
            builder["rRBI"] = (-1).into();
        }
    }
    Ok(())
}

/// UpdateRewardBox 0x51ca2c: a finished timer frees the builder and marks the box
/// ready; the box and its stored content stay until it is opened.
pub fn advance(profile: &mut Value, timestamp: u64) -> Result<(), CommandError> {
    let mut ready = Vec::new();
    for reward_box in profile["rB"].as_array_mut().ok_or(CommandError::Invalid)? {
        if reward_box["s"] == 1
            && reward_box["ts"].as_u64().ok_or(CommandError::Invalid)? <= timestamp
        {
            reward_box["s"] = 2.into();
            reward_box["tsD"] = 0.into();
            ready.push(integer(&reward_box["id"])?);
        }
    }
    for id in ready {
        release(profile, id)?;
    }
    Ok(())
}

pub fn apply(
    profile: &mut Value,
    cid: i64,
    args: &[Value],
    timestamp: u64,
) -> Result<(), CommandError> {
    // ValidateOnServer sends one argument for 2501–2503 and (id, double as 0/1) for 2504.
    let id = match (cid, args) {
        (2504, [id, double]) if matches!(double.as_i64(), Some(0 | 1)) => integer(id)?,
        (2501..=2503, [id]) => integer(id)?,
        _ => return Err(CommandError::Invalid),
    };
    match cid {
        2501 => start(profile, id, timestamp),
        2502 => finish_instantly(profile, id, timestamp),
        // The advertisement callback 2503 calls the same implementation as 2504.
        _ => open_and_remove(profile, id, timestamp),
    }
}

/// StartRemovingRewardBox 0x5218b8.
fn start(profile: &mut Value, id: i64, timestamp: u64) -> Result<(), CommandError> {
    let i = index(profile, id)?;
    if profile["rB"][i]["s"] != 0 {
        return Err(CommandError::Invalid);
    }
    // A free builder is required before the duration is even looked up.
    let count = profile["bC"].as_u64().ok_or(CommandError::Invalid)? as usize;
    let builder = profile["bus"]
        .as_array()
        .ok_or(CommandError::Invalid)?
        .iter()
        .take(count)
        .position(|b| ["uBI", "rPI", "rRBI"].iter().all(|key| b[key] == -1))
        .ok_or(CommandError::Invalid)?;
    let seconds = removal_seconds(&profile["rB"][i])?;
    if full(profile)? {
        // 0x521bd8..0x521bf4 adds the duration in seconds to a millisecond time.
        // Kept as in the APK, not "fixed" to duration * 1000.
        profile["nDRT"] = (timestamp + seconds + SPAWN_INTERVAL_MS).into();
    }
    let reward_box = &mut profile["rB"][i];
    reward_box["s"] = 1.into();
    reward_box["ts"] = (timestamp + seconds * 1000).into();
    reward_box["tsD"] = seconds.into();
    // The APK base time is 60 s, so the native zero-duration branch (open at once) is unreachable.
    profile["bus"][builder]["rRBI"] = id.into();
    Ok(())
}

/// FinishRemovingRewardBoxInstantly 0x522564. It only finishes the timer; the content
/// is credited later by opening the box.
fn finish_instantly(profile: &mut Value, id: i64, timestamp: u64) -> Result<(), CommandError> {
    let i = index(profile, id)?;
    if profile["rB"][i]["s"] != 1 {
        return Err(CommandError::Invalid);
    }
    let remaining = profile["rB"][i]["ts"]
        .as_u64()
        .ok_or(CommandError::Invalid)?
        .checked_sub(timestamp)
        .filter(|ms| *ms > 0)
        .ok_or(CommandError::Invalid)?;
    // floor(ms / 1000) at 0x522640..0x52265c; the UI's 1-second minimum is display only.
    buildings::spend(profile, "rG", buildings::gems_for_time(remaining / 1000))?;
    profile["rB"][i]["ts"] = timestamp.into();
    if full(profile)? {
        profile["nDRT"] = (timestamp + SPAWN_INTERVAL_MS).into();
    }
    advance(profile, timestamp)
}

/// OpenAndRemoveRewardBoxImplementation 0x522ae8. The new-system UI opens spawned
/// boxes directly, so there is no readiness check, and the double flag is not used:
/// it always calls RemoveRewardBoxWithDoubleReward(id, false).
fn open_and_remove(profile: &mut Value, id: i64, timestamp: u64) -> Result<(), CommandError> {
    let i = index(profile, id)?;
    if full(profile)? {
        profile["nDRT"] = (timestamp + SPAWN_INTERVAL_MS).into();
    }
    // Server policy, not native: the APK marks the box ready without ReleaseBuilderFrom.
    // A builder left pointing at the removed id would stay busy, and the id is reused
    // by the next box (max + 1), so the server frees it.
    release(profile, id)?;
    // RemoveRewardBoxWithDoubleReward 0x505120 credits one field: gems, else energy, else coins.
    // AddGems 0x501a60 has no quest counter.
    let reward_box = &profile["rB"][i];
    let (coins, energy, gems) = (
        integer(&reward_box["cs"])?,
        integer(&reward_box["es"])?,
        integer(&reward_box["gs"])?,
    );
    if gems > 0 {
        profile["rG"] = integer(&profile["rG"])?
            .checked_add(gems)
            .ok_or(CommandError::Invalid)?
            .into();
    } else if energy > 0 {
        add_capped(profile, "rE", energy, "energy")?;
    } else if coins > 0 {
        add_capped(profile, "rF", coins, "candy")?;
    }
    profile["rB"].as_array_mut().unwrap().remove(i);
    Ok(())
}

/// AddFood 0x5017b8 / AddEnergy 0x501bcc add min(free capacity, reward); the excess is
/// lost. Quest6 receives the resulting balance, not the amount added.
fn add_capped(
    profile: &mut Value,
    field: &str,
    reward: i64,
    prefix: &str,
) -> Result<(), CommandError> {
    let balance = integer(&profile[field])?;
    let capacity = buildings::storage(profile, field == "rE")?;
    // Server policy, not native: the APK's negative free capacity would reduce a legacy
    // balance that is already above capacity; keep it, as map.rs does for refunds.
    let total = balance + reward.min(capacity - balance).max(0);
    profile[field] = total.into();
    crate::quests::set_counter(profile, 6, total, 0, prefix)
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: u64 = 1792607123342; // fixture lUT + 1 s

    fn profile() -> Value {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        p["tSt"] = 1.into();
        p
    }

    fn with_boxes(boxes: Value) -> Value {
        let mut p = profile();
        p["rB"] = boxes;
        p
    }

    fn reward(id: i64, ty: i64, cs: i64, es: i64, gs: i64) -> Value {
        json!({"id":id,"ts":0,"tsD":0,"sTs":T,"s":0,"ty":ty,"cs":cs,"es":es,"gs":gs})
    }

    fn run(p: &Value, commands: Value) -> Result<Value, CommandError> {
        crate::commands::apply(p, &commands, 2)
    }

    fn command(cid: i64, args: Value, timestamp: u64) -> Value {
        json!({"cid":cid,"timestamp":timestamp,"args":args})
    }

    #[test]
    fn deterministic_apk_boxes_preserve_balances_and_capacity_in_atomic_batches() {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        p["tSt"] = 1.into();
        let before = p.clone();
        let timestamp = 1792784704349;
        let mut same = p.clone();
        spawn(&mut p, 0, timestamp).unwrap();
        spawn(&mut same, 0, timestamp).unwrap();
        assert_eq!(p, same);
        let b = &p["rB"][0];
        assert_eq!(b["id"], 1);
        assert!(
            b["cs"].as_i64().unwrap() + b["es"].as_i64().unwrap() + b["gs"].as_i64().unwrap() > 0
        );
        spawn(&mut p, 1, timestamp).unwrap();
        assert!(spawn(&mut p, 2, timestamp).is_err());
        assert_eq!(
            [&p["rG"], &p["rF"], &p["rE"]],
            [&before["rG"], &before["rF"], &before["rE"]]
        );
        let full = p.clone();
        let invalid = json!([{"cid":2500,"timestamp":timestamp,"args":[0]},{"cid":2300,"timestamp":timestamp,"args":[295446]}]);
        assert!(crate::commands::apply(&p, &invalid, 2).is_err());
        assert_eq!(p, full);
    }

    #[test]
    fn direct_open_of_a_spawned_box_credits_stored_content_once_and_ignores_double_flag() {
        let mut p = profile();
        spawn(&mut p, 0, T).unwrap();
        spawn(&mut p, 1, T).unwrap();
        let first = p["rB"][0].clone();
        let opened: Vec<Value> = [0, 1]
            .iter()
            .map(|double| run(&p, json!([command(2504, json!([1, double]), T + 5)])).unwrap())
            .collect();
        assert_eq!(opened[0], opened[1]); // bool 0/1: same actual reward in this APK
        let o = &opened[0];
        assert_eq!(o["rB"], json!([p["rB"][1]])); // only the opened box is gone, no new roll
        let gained = |f: &str| o[f].as_i64().unwrap() - p[f].as_i64().unwrap();
        let stored = [("rG", "gs"), ("rE", "es"), ("rF", "cs")]
            .into_iter()
            .find(|(_, k)| first[*k].as_i64().unwrap() > 0)
            .unwrap();
        assert_eq!(gained(stored.0), first[stored.1].as_i64().unwrap());
        assert_eq!(o["nDRT"], T + 5 + SPAWN_INTERVAL_MS); // list was full before removal
        assert!(run(o, json!([command(2504, json!([1, 0]), T + 6)])).is_err());
        // The advertisement callback mutates exactly like the direct open.
        assert_eq!(
            run(&p, json!([command(2503, json!([1]), T + 5)])).unwrap(),
            *o
        );
    }

    #[test]
    fn only_one_field_is_credited_in_gems_energy_coins_priority() {
        let p = with_boxes(json!([
            reward(1, 0, 400, 300, 2),
            reward(2, 0, 400, 300, 0),
            reward(3, 0, 400, 0, 0)
        ]));
        let open = |id: i64| run(&p, json!([command(2504, json!([id, 0]), T)])).unwrap();
        let delta =
            |o: &Value| ["rG", "rE", "rF"].map(|f| o[f].as_i64().unwrap() - p[f].as_i64().unwrap());
        assert_eq!(delta(&open(1)), [2, 0, 0]);
        let energy_cap = buildings::storage(&p, true).unwrap() - p["rE"].as_i64().unwrap();
        assert_eq!(delta(&open(2)), [0, 300.min(energy_cap), 0]);
        let coin_cap = buildings::storage(&p, false).unwrap() - p["rF"].as_i64().unwrap();
        assert_eq!(delta(&open(3)), [0, 0, 400.min(coin_cap)]);
    }

    #[test]
    fn resource_credit_is_capped_and_a_legacy_overflow_is_kept() {
        let mut p = with_boxes(json!([reward(1, 0, 500, 0, 0)]));
        let cap = buildings::storage(&p, false).unwrap();
        p["rF"] = (cap - 100).into();
        let near_full = run(&p, json!([command(2504, json!([1, 0]), T)])).unwrap();
        assert_eq!(near_full["rF"], cap); // the remaining 400 coins are lost
        assert_eq!(near_full["rB"], json!([]));
        p["rF"] = (cap + 50).into();
        let overflow = run(&p, json!([command(2504, json!([1, 0]), T)])).unwrap();
        assert_eq!(overflow["rF"], cap + 50);
        assert_eq!(overflow["rB"], json!([]));
    }

    #[test]
    fn builder_start_uses_60_120_240_seconds_and_frees_the_builder_exactly_once() {
        for ty in 0..3u64 {
            let p = with_boxes(json!([
                reward(1, ty as i64, 0, 0, 3),
                reward(2, 0, 100, 0, 0)
            ]));
            let started = run(&p, json!([command(2501, json!([1]), T)])).unwrap();
            let end = T + (60_000 << ty);
            assert_eq!(started["rB"][0]["s"], 1);
            assert_eq!(started["rB"][0]["ts"], end);
            assert_eq!(started["rB"][0]["tsD"], 60 << ty);
            assert_eq!(started["bus"][0]["rRBI"], 1);
            assert_eq!(started["rG"], p["rG"]);
            // bC = 1: the only builder is busy, so the whole batch is rejected.
            assert!(run(&started, json!([command(2501, json!([2]), T + 1)])).is_err());
            let mut waiting = started.clone();
            advance(&mut waiting, end - 1).unwrap();
            assert_eq!(waiting, started);
            let mut ready = started.clone();
            advance(&mut ready, end).unwrap();
            assert_eq!(
                (&ready["rB"][0]["s"], &ready["rB"][0]["tsD"]),
                (&json!(2), &json!(0))
            );
            assert_eq!(ready["bus"][0]["rRBI"], -1);
            assert_eq!(ready["rG"], p["rG"]); // ready, not yet credited
            let again = ready.clone();
            advance(&mut ready, end + 1000).unwrap();
            assert_eq!(ready, again);
            let opened = run(&ready, json!([command(2504, json!([1, 0]), end + 1)])).unwrap();
            assert_eq!(opened["rG"], p["rG"].as_i64().unwrap() + 3);
        }
    }

    #[test]
    fn instant_finish_charges_floor_seconds_and_does_not_credit() {
        let p = with_boxes(json!([reward(1, 0, 0, 0, 3)]));
        let started = run(&p, json!([command(2501, json!([1]), T)])).unwrap();
        let gems = p["rG"].as_i64().unwrap();
        // Remaining 999 ms -> 0 s -> 0 gems; 1000 ms -> 1; 60 000 ms -> 60 s -> 1.
        for (remaining, price) in [(999, 0), (1000, 1), (60_000, 1)] {
            let at = T + 60_000 - remaining;
            let done = run(&started, json!([command(2502, json!([1]), at)])).unwrap();
            assert_eq!(done["rG"], gems - price, "remaining {remaining} ms");
            assert_eq!(done["rB"][0]["s"], 2);
            assert_eq!(done["rB"][0]["ts"], at);
            assert_eq!(done["bus"][0]["rRBI"], -1);
        }
        // 60 500 ms -> 60 s -> 1 gem; 61 000 ms -> 61 s -> 2 gems.
        let mut long = with_boxes(json!([reward(1, 1, 0, 0, 3)]));
        long = run(&long, json!([command(2501, json!([1]), T)])).unwrap();
        for (remaining, price) in [(60_500, 1), (61_000, 2)] {
            let done = run(
                &long,
                json!([command(2502, json!([1]), T + 120_000 - remaining)]),
            )
            .unwrap();
            assert_eq!(done["rG"], gems - price, "remaining {remaining} ms");
        }
        let mut poor = started.clone();
        poor["rG"] = 0.into();
        assert!(run(&poor, json!([command(2502, json!([1]), T + 1000)])).is_err());
        let finished = run(&started, json!([command(2502, json!([1]), T + 1000)])).unwrap();
        // Finishing does not credit; a later open credits the stored gems once.
        let opened = run(&finished, json!([command(2504, json!([1, 1]), T + 1001)])).unwrap();
        assert_eq!(opened["rG"], finished["rG"].as_i64().unwrap() + 3);
        assert!(run(&finished, json!([command(2502, json!([1]), T + 1001)])).is_err());
    }

    #[test]
    fn next_spawn_time_follows_the_native_units_quirk_only_when_the_list_is_full() {
        let full = with_boxes(json!([reward(1, 0, 100, 0, 0), reward(2, 1, 100, 0, 0)]));
        let started = run(&full, json!([command(2501, json!([2]), T)])).unwrap();
        // now + 120 (seconds, not milliseconds) + 300 000 ms.
        assert_eq!(started["nDRT"], T + 120 + SPAWN_INTERVAL_MS);
        let finished = run(&started, json!([command(2502, json!([2]), T + 1000)])).unwrap();
        assert_eq!(finished["nDRT"], T + 1000 + SPAWN_INTERVAL_MS);
        let single = with_boxes(json!([reward(1, 0, 100, 0, 0)]));
        let started = run(&single, json!([command(2501, json!([1]), T)])).unwrap();
        assert_eq!(started["nDRT"], single["nDRT"]);
        let opened = run(&single, json!([command(2504, json!([1, 0]), T)])).unwrap();
        assert_eq!(opened["nDRT"], single["nDRT"]);
    }

    #[test]
    fn direct_open_after_builder_start_frees_the_builder_and_reused_id_starts_clean() {
        let p = with_boxes(json!([reward(1, 0, 100, 0, 0), reward(2, 2, 0, 0, 6)]));
        let started = run(&p, json!([command(2501, json!([2]), T)])).unwrap();
        assert_eq!(started["bus"][0]["rRBI"], 2);
        let opened = run(&started, json!([command(2504, json!([2, 0]), T + 10)])).unwrap();
        assert_eq!(opened["bus"][0]["rRBI"], -1);
        assert_eq!(opened["rG"], p["rG"].as_i64().unwrap() + 6);
        // The next box reuses id 2 (max + 1); no builder may still point at it.
        let respawned = run(&opened, json!([command(2500, json!([7]), T + 20)])).unwrap();
        assert_eq!(respawned["rB"][1]["id"], 2);
        assert_eq!(respawned["rB"][1]["s"], 0);
        assert!(
            respawned["bus"]
                .as_array()
                .unwrap()
                .iter()
                .all(|b| b["rRBI"] == -1)
        );
        let restarted = run(&respawned, json!([command(2501, json!([2]), T + 30)])).unwrap();
        assert_eq!(restarted["bus"][0]["rRBI"], 2);
    }

    #[test]
    fn invalid_box_commands_reject_the_whole_batch() {
        let p = with_boxes(json!([reward(1, 0, 100, 0, 0), reward(2, 3, 100, 0, 0)]));
        let started = run(&p, json!([command(2501, json!([1]), T)])).unwrap();
        // A valid command that does not touch the boxes precedes each bad one; the batch
        // must still be rejected as a whole.
        let toggle = command(1801, json!([0]), T);
        assert!(run(&p, json!([toggle.clone()])).is_ok());
        for (base, bad) in [
            (&p, command(2504, json!([9, 0]), T)),             // unknown id
            (&p, command(2504, json!([1]), T)),                // missing double flag
            (&p, command(2504, json!([1, 2]), T)),             // not a 0/1 flag
            (&p, command(2501, json!([1, 0]), T)),             // extra argument
            (&p, command(2501, json!(["1"]), T)),              // wrong type
            (&p, command(2501, json!([2]), T)),                // impossible box type
            (&p, command(2502, json!([1]), T)),                // not being opened
            (&started, command(2501, json!([1]), T)),          // already started
            (&started, command(2502, json!([1]), T + 60_000)), // timer already finished
        ] {
            let batch = json!([toggle.clone(), bad.clone()]);
            assert!(run(base, batch).is_err(), "accepted {bad}");
        }
    }
}

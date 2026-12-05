use serde::Deserialize;
use serde_json::Value;
use std::sync::LazyLock;

#[derive(Deserialize)]
struct XpRewards {
    levels: Vec<i64>,
    gems: Vec<i64>,
}

static XP_REWARDS: LazyLock<XpRewards> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/apk-xp-rewards.json")).expect("APK XP rewards")
});

/// GameProfile::GetXpCurrentLevel 0x503504: how many level thresholds
/// xB + xR has reached (1 at the start).
pub fn xp_level(profile: &Value) -> Result<i64, CommandError> {
    let xp = profile["xB"].as_i64().ok_or(CommandError::Invalid)?
        + profile["xR"].as_i64().ok_or(CommandError::Invalid)?;
    Ok(XP_REWARDS.levels.iter().take_while(|&&l| xp >= l).count() as i64)
}

/// GameProfile::ClaimXPReward 0x52e3bc: xLR holds the XP of the last claimed
/// level; once xB + xR reaches the next level it grants that level's gems and
/// moves xLR on. Otherwise the command changes nothing.
fn claim_xp_reward(profile: &mut Value) -> Result<(), CommandError> {
    let claimed = profile["xLR"].as_i64().ok_or(CommandError::Invalid)?;
    let xp = profile["xB"].as_i64().ok_or(CommandError::Invalid)?
        + profile["xR"].as_i64().ok_or(CommandError::Invalid)?;
    let table = &*XP_REWARDS;
    let Some(i) = table.levels.iter().position(|&l| l == claimed) else {
        return Ok(());
    };
    let (Some(&next), Some(&gems)) = (table.levels.get(i + 1), table.gems.get(i + 1)) else {
        return Ok(());
    };
    if xp >= next {
        let balance = profile["rG"].as_i64().ok_or(CommandError::Invalid)?;
        profile["rG"] = (balance + gems).into();
        profile["xLR"] = next.into();
    }
    Ok(())
}

#[derive(Debug, PartialEq)]
pub enum CommandError {
    Invalid,
    Unsupported(i64),
}

/// GameUsername is a separate network request, not a numbered profile command.
/// Received_SC_GameUsername and GameProfile::ChangeUsername use StringObfuscator.
pub fn change_username(profile: &Value, encoded: &str) -> Result<Value, CommandError> {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| CommandError::Invalid)?;
    let plain: Vec<u8> = bytes.iter().map(|byte| byte ^ 0xaa).collect();
    let name = std::str::from_utf8(&plain).map_err(|_| CommandError::Invalid)?;
    // Local prototype bounds; the original online moderation is unavailable.
    if name.trim().is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        return Err(CommandError::Invalid);
    }
    let mut updated = profile.clone();
    updated["uN"] = crate::crypto::profile_name(name).into();
    crate::quests::increase(&mut updated, 22, 1, 0, "")?;
    Ok(updated)
}

/// Command IDs and profile fields recovered from GameProfile::SetBirthYear,
/// GameProfile::SetGender, and GameProfile::ToJson in the supplied 1.8.16 APK.
/// Return a new profile only after the entire batch has been validated.
pub fn apply(profile: &Value, batch: &Value, game_id: i64) -> Result<Value, CommandError> {
    let commands = batch.as_array().ok_or(CommandError::Invalid)?;
    if commands.is_empty() || commands.len() > 100 || !profile.is_object() {
        return Err(CommandError::Invalid);
    }
    let mut updated = profile.clone();
    for command in commands {
        let cid = command["cid"].as_i64().ok_or(CommandError::Invalid)?;
        if !matches!(
            cid,
            3200 | 3201
                | 2001
                | 2002
                | 2003
                | 1800
                | 1801
                | 1802
                | 2330
                | 2300
                | 2050
                | 2101
                | 2160
                | 2161
                | 2400
                | 2500
                | 2501
                | 2502
                | 2503
                | 2504
                | 1500
                | 1501
                | 1502
                | 1503
                | 1504
                | 1600
                | 1601
                | 1602
                | 1603
                | 2051
                | 2200
                | 3000
                | 3100
                | 2600
                | 2601
                | 2602
                | 2603
                | 2604
                | 2605
                | 1400
                | 1401
                | 2004
                | 1000
                | 1001
                | 1002
                | 1003
                | 1004
                | 1100
                | 1200
                | 1201
                | 1202
                | 1203
                | 1204
                | 1300
                | 1700
                | 1701
                | 1702
                | 1703
        ) {
            return Err(CommandError::Unsupported(cid));
        }
        let timestamp = command["timestamp"]
            .as_u64()
            .ok_or(CommandError::Invalid)?
            .max(updated["lUT"].as_u64().unwrap_or(0));
        let args = command["args"].as_array().ok_or(CommandError::Invalid)?;
        crate::simulation::advance(&mut updated, timestamp)?;
        if matches!(cid, 1700..=1703) {
            crate::units::apply(&mut updated, cid, args, timestamp)?;
            continue;
        }
        if matches!(cid, 1600..=1603) {
            crate::pranks::apply(&mut updated, cid, args)?;
            continue;
        }
        if matches!(cid, 1500..=1504) {
            crate::laboratory::apply(&mut updated, cid, args)?;
            continue;
        }
        if matches!(cid, 2600..=2605) {
            crate::heroes::apply(&mut updated, cid, args)?;
            continue;
        }
        if cid == 1300 {
            if args.len() != 2 || !matches!(args[1].as_i64(), Some(0 | 1)) {
                return Err(CommandError::Invalid);
            }
            crate::buildings::collect(
                &mut updated,
                args[0].as_i64().ok_or(CommandError::Invalid)?,
                timestamp,
            )?;
            continue;
        }
        if matches!(cid, 1000 | 1001 | 1002 | 1003 | 1004 | 1100) {
            crate::buildings::apply(&mut updated, cid, args, timestamp)?;
            continue;
        }
        if matches!(cid, 1200..=1204) {
            crate::map::apply(&mut updated, cid, args, timestamp)?;
            continue;
        }
        if matches!(cid, 2501..=2504) {
            crate::rewards::apply(&mut updated, cid, args, timestamp)?;
            continue;
        }
        if args.len() != 1 {
            return Err(CommandError::Invalid);
        }
        let value = args[0].as_i64().ok_or(CommandError::Invalid)?;
        match cid {
            2050 if (0..10).contains(&value) => {
                // SpawnUnitInBattle only increments quests of type 18; army
                // consumption is sent separately as command 1703 at battle end.
                crate::units::spawn_quest(&mut updated, value as usize)?;
            }
            2050 => return Err(CommandError::Invalid),
            // SpawnPrankInBattle 0x52cfa4: quest type 15 with the prank prefix only.
            2051 => {
                let prefix = &crate::pranks::prank(value)?.prefix;
                crate::quests::increase(&mut updated, 15, 1, 0, prefix)?;
            }
            // Shop_FillStorage 0x52dcfc: 0 = 10% and 1 = 50% of the coin storage,
            // 2 = up to full; paid with the coin gem curve, added through AddFood.
            2200 => {
                let capacity = crate::buildings::storage(&updated, false)?;
                let balance = updated["rF"].as_i64().ok_or(CommandError::Invalid)?;
                let amount = match value {
                    0 => (capacity as f32 * 0.1f32) as i64,
                    1 => (capacity as f32 * 0.5f32) as i64,
                    2 => capacity - balance,
                    _ => return Err(CommandError::Invalid),
                };
                if amount < 1 || balance > capacity {
                    return Err(CommandError::Invalid);
                }
                crate::buildings::spend(&mut updated, "rG", crate::map::gems_for_food(amount))?;
                crate::buildings::add_food(&mut updated, amount)?;
            }
            // SetAttackNotificationEnabled 0x504114 stores gCf.aNE.
            3000 if matches!(value, 0 | 1) => updated["gCf"]["aNE"] = (value == 1).into(),
            3000 => return Err(CommandError::Invalid),
            // ClaimAwardGems 0x5041d8 moves gAs.aGs into the gems.
            3100 if value == 0 => {
                let award = updated["gAs"]["aGs"]
                    .as_i64()
                    .ok_or(CommandError::Invalid)?;
                let gems = updated["rG"].as_i64().ok_or(CommandError::Invalid)?;
                updated["rG"] = (gems + award).into();
                updated["gAs"]["aGs"] = 0.into();
            }
            3100 => return Err(CommandError::Invalid),
            1400 => crate::quests::collect(&mut updated, value)?,
            1401 => crate::quests::remove_underage(&mut updated, value)?,
            2101 => crate::campaign::claim_episode(&mut updated, value)?,
            // VictoryBox_UpdateLastSeenData (OnEvent_UpdateLastSeenData
            // 0x56ced8) only remembers what the battle selection screen showed.
            2161 if value == 0 => {
                let box_data = updated["vBD"]
                    .as_object_mut()
                    .ok_or(CommandError::Invalid)?;
                let stars = box_data.get("vbSC").cloned().ok_or(CommandError::Invalid)?;
                let state = box_data.get("vbES").cloned().ok_or(CommandError::Invalid)?;
                box_data.insert("vbLSSC".into(), stars);
                box_data.insert("vbLSS".into(), state);
            }
            2161 => return Err(CommandError::Invalid),
            2160 if value == 0 => crate::victory_box::claim(&mut updated)?,
            2160 => return Err(CommandError::Invalid),
            2400 if value == 0 => claim_xp_reward(&mut updated)?,
            2400 => return Err(CommandError::Invalid),
            2500 => crate::rewards::spawn(
                &mut updated,
                value,
                command["timestamp"].as_u64().ok_or(CommandError::Invalid)?,
            )?,
            2004 if value == 0 && updated["tSt"] == 0 => {
                // The UI emits FinishTutorial before CompleteQuest in the
                // same batch. Requiring its reward first rejects valid play.
                updated["tSt"] = 1.into();
                // Built-in GeneralParameters has zero tutorial shield seconds.
                updated["sE"] = timestamp.into();
                updated["nDRT"] = (timestamp + 300_000).into();
                let flags = updated["gEF"].as_u64().ok_or(CommandError::Invalid)?;
                updated["gEF"] = (flags | 4).into();
                // InitFromCode leaves GOD's flavour string empty, so its
                // separate "short" flavour bonus branch does not run.
            }
            2004 => return Err(CommandError::Invalid),
            // SetGameEventFlags replaces the complete mask; it does not OR it.
            2300 if value >= 0 => {
                let before = updated["gEF"].as_i64().ok_or(CommandError::Invalid)?;
                updated["gEF"] = value.into();
                restore_completed_tutorial_ui(&mut updated)?;
                if value & 256 != 0 && before & 256 == 0 {
                    crate::quests::increase(&mut updated, 28, 1, 0, "")?;
                }
            }
            2300 => return Err(CommandError::Invalid),
            3200 if value == -1 || value == 0 || (1900..=2100).contains(&value) => {
                updated["bY"] = value.into()
            }
            3201 if (-1..=2).contains(&value) => updated["gD"] = value.into(),
            3200 | 3201 => return Err(CommandError::Invalid),
            2001 | 2002 => {
                if updated["tSt"].as_i64() != Some(0) {
                    return Err(CommandError::Invalid);
                }
                let step = if cid == 2001 {
                    if value != 0 {
                        return Err(CommandError::Invalid);
                    }
                    updated["tSp"]
                        .as_u64()
                        .and_then(|step| step.checked_add(1))
                        .ok_or(CommandError::Invalid)?
                } else {
                    u64::try_from(value).map_err(|_| CommandError::Invalid)?
                };
                updated["tSp"] = step.into();
            }
            // CommitTutorialStep only flushes the current batch; it does not
            // increase the tutorial step or grant resources in the APK.
            2003 => {
                if value != 0 || updated["tSt"].as_i64() != Some(0) {
                    return Err(CommandError::Invalid);
                }
            }
            1800 => {
                if value != 0 {
                    return Err(CommandError::Invalid);
                }
                crate::units::save_army(&mut updated)?;
            }
            1801 | 1802 => {
                if value != 0 {
                    return Err(CommandError::Invalid);
                }
                let (section, list) = if cid == 1801 {
                    ("wD", "uILB")
                } else {
                    ("pSD", "pILB")
                };
                let current = updated[section]["aR"]
                    .as_i64()
                    .ok_or(CommandError::Invalid)?;
                updated[section]["aR"] = i64::from(current == 0).into();
                for entry in updated[section][list]
                    .as_array_mut()
                    .ok_or(CommandError::Invalid)?
                {
                    *entry = 0.into();
                }
            }
            2330 => {
                if value != 0 {
                    return Err(CommandError::Invalid);
                }
                let flags = updated["gEF"].as_u64().ok_or(CommandError::Invalid)?;
                if flags & 0x8000 == 0 {
                    if updated["bY"].as_i64().ok_or(CommandError::Invalid)? <= 0 {
                        updated["uN"] =
                            crate::crypto::profile_name(&predefined_name(game_id)).into();
                    }
                    updated["gEF"] = (flags | 0x8000).into();
                }
            }
            _ => return Err(CommandError::Unsupported(cid)),
        }
        let last_update = updated["lUT"].as_u64().unwrap_or(0);
        updated["lUT"] = timestamp.max(last_update).into();
    }
    Ok(updated)
}

/// Normalize the extracted constructor seed into the full format parsed by 1.8.16.
pub fn initialize_tutorial_quest(profile: &mut Value) -> Result<(), CommandError> {
    // Migrate names written by the early prototype before StringObfuscator
    // was recovered. Spaces cannot occur in the URL-safe wire encoding.
    if let Some(name) = profile["uN"].as_str().filter(|name| name.contains(' ')) {
        profile["uN"] = crate::crypto::profile_name(name).into();
    }
    // FromJson skips rE below version 19. This seed contains the full fields up
    // to the final version-24 gate (vBD/lRU); v=0 was its constructor default.
    if profile["v"] == 0 {
        if ["rE", "gCT", "iSOB", "vBD", "lRU"]
            .iter()
            .any(|key| profile.get(key).is_none())
        {
            return Err(CommandError::Invalid);
        }
        profile["v"] = 24.into();
    }
    restore_completed_tutorial_ui(profile)?;
    crate::quests::initialize(profile)
}

/// EventManager::UpdateUIFromFlags (0x5ae560..0x5ae76c) uses flag 2
/// for the resource bars, player info, attack and shop controls. Tutorial
/// completion always unlocks it. Repair older prototype saves, and reject a
/// regression to the hidden pre-tutorial HUD when the client resends flags.
/// Other event bits still follow SetGameEventFlags' replacement semantics.
fn restore_completed_tutorial_ui(profile: &mut Value) -> Result<(), CommandError> {
    if profile["tSt"] == 1 {
        let flags = profile["gEF"].as_u64().ok_or(CommandError::Invalid)?;
        profile["gEF"] = (flags | 4).into();
    }
    Ok(())
}

/// Original GeneratePredefinedUsername(long): MSVC-style 32-bit LCG,
/// one of 77 APK words, followed by " Camp " and a number from 100 to 999.
fn predefined_name(game_id: i64) -> String {
    static WORDS: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("../data/apk-name-words.json"))
            .expect("bundled APK word table")
    });
    let state = (game_id as u32).wrapping_mul(214013).wrapping_add(2531011);
    let index = ((state >> 16) & 0x7fff) as usize % 77;
    let next = state.wrapping_mul(214013).wrapping_add(2531011);
    let number = ((next >> 16) & 0x7fff) % 900 + 100;
    format!("{} Camp {}", WORDS[index], number)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn completed_tutorial_hud_survives_legacy_save_and_flag_replacement() {
        let mut profile: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        profile["tSt"] = 1.into();
        profile["gEF"] = 819728.into();
        initialize_tutorial_quest(&mut profile).unwrap();
        assert_eq!(profile["gEF"], 819732);
        let updated = apply(
            &profile,
            &json!([{"cid":2300,"timestamp":profile["lUT"],"args":[524288]}]),
            2,
        )
        .unwrap();
        assert_eq!(updated["gEF"], 524292);
        assert_eq!(updated["tSt"], 1);
        assert_eq!(updated["rG"], profile["rG"]);
        let mut fresh = profile.clone();
        fresh["tSt"] = 0.into();
        fresh["gEF"] = 0.into();
        initialize_tutorial_quest(&mut fresh).unwrap();
        assert_eq!(fresh["gEF"], 0);
    }

    #[test]
    fn final_tutorial_batch_uses_native_finish_before_reward_order() {
        let mut profile: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        initialize_tutorial_quest(&mut profile).unwrap();
        let timestamp = profile["lUT"].as_u64().unwrap() + 1;
        let batch = json!([
            {"cid":2001,"timestamp":timestamp,"args":[0]},
            {"cid":2004,"timestamp":timestamp,"args":[0]},
            {"cid":1400,"timestamp":timestamp,"args":[0]},
            {"cid":2300,"timestamp":timestamp,"args":[294932]}
        ]);
        let mut updated = apply(&profile, &batch, 2).unwrap();
        assert_eq!(updated["tSt"], 1);
        assert_eq!(updated["rG"], 305);
        assert_eq!(updated["sE"], timestamp);
        assert_eq!(updated["nDRT"], timestamp + 300_000);
        assert_eq!(updated["qs"]["qs"][0], json!({"i":0,"s":3,"c":0}));
        initialize_tutorial_quest(&mut updated).unwrap();
        assert_eq!(updated["qs"]["qs"][0]["s"], 3);
        assert_eq!(
            apply(
                &updated,
                &json!([{"cid":1400,"timestamp":timestamp,"args":[0]}]),
                2
            ),
            Err(CommandError::Invalid)
        );
        assert_eq!(profile["rG"], 300);
    }

    #[test]
    fn spawn_command_does_not_consume_army_or_reward_unrestored_quests() {
        let mut profile: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        initialize_tutorial_quest(&mut profile).unwrap();
        let batch = json!([{"cid":2050,"timestamp":profile["lUT"],"args":[1]}]);
        let updated = apply(&profile, &batch, 2).unwrap();
        assert_eq!(updated["wD"], profile["wD"]);
        assert_eq!(updated["qs"], profile["qs"]);
        assert_eq!(updated["qs"]["qs"].as_array().unwrap().len(), 191);
        assert!(
            apply(
                &profile,
                &json!([{"cid":1400,"timestamp":profile["lUT"],"args":[25]}]),
                2
            )
            .is_err()
        );
    }

    #[test]
    fn hero_activation_needs_a_finished_hero_building_and_an_idle_hero() {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        p["tSt"] = 1.into();
        let pick = |p: &Value, hero: i64| {
            apply(
                p,
                &json!([{"cid":2600,"timestamp":p["lUT"],"args":[hero,0]}]),
                2,
            )
        };
        assert!(pick(&p, 0).is_err(), "no Hero Building yet");
        p["bls"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":50,"ty":16,"l":0,"s":1,"x":450,"y":550,"ts":u64::MAX,"tsD":1}));
        assert!(pick(&p, 0).is_err(), "still under construction");
        p["bls"].as_array_mut().unwrap().last_mut().unwrap()["s"] = 0.into();
        assert_eq!(pick(&p, 1).unwrap()["hD"]["aH"], 1);
        p["hD"]["her"][1]["s"] = 1.into();
        p["hD"]["her"][1]["tsR"] = u64::MAX.into();
        assert!(pick(&p, 1).is_err(), "resting");
        p["hD"]["uH"] = 0.into();
        assert!(pick(&p, 0).is_err(), "upgrading");
        assert!(pick(&p, 3).is_err());
    }

    #[test]
    fn shop_fill_cancel_settings_and_award_gems() {
        let mut p: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        p["tSt"] = 1.into();
        let run = |p: &Value, cid: i64, args: Value| {
            apply(p, &json!([{"cid":cid,"timestamp":p["lUT"],"args":args}]), 2)
        };
        let cap = crate::buildings::storage(&p, false).unwrap();
        p["rF"] = 0.into();
        let tenth = run(&p, 2200, json!([0])).unwrap();
        assert_eq!(tenth["rF"], (cap as f32 * 0.1) as i64);
        let full = run(&p, 2200, json!([2])).unwrap();
        assert_eq!(full["rF"], cap);
        assert_eq!(
            p["rG"].as_i64().unwrap() - full["rG"].as_i64().unwrap(),
            crate::map::gems_for_food(cap)
        );
        assert!(run(&full, 2200, json!([2])).is_err(), "already full");
        assert!(run(&p, 2200, json!([3])).is_err());
        // A Treehouse upgrade cancelled: half its coin price back, idle again.
        let upgrading = run(&full, 1001, json!([0])).unwrap();
        let paid = full["rF"].as_i64().unwrap() - upgrading["rF"].as_i64().unwrap();
        let cancelled = run(&upgrading, 1002, json!([0])).unwrap();
        assert_eq!(
            cancelled["rF"],
            upgrading["rF"].as_i64().unwrap() + paid / 2
        );
        assert_eq!(cancelled["bls"][0]["s"], 0);
        assert_eq!(cancelled["bus"][0]["uBI"], -1);
        assert!(run(&cancelled, 1002, json!([0])).is_err());
        let quiet = run(&p, 3000, json!([0])).unwrap();
        assert_eq!(quiet["gCf"]["aNE"], false);
        let mut awarded = p.clone();
        awarded["gAs"]["aGs"] = 7.into();
        let claimed = run(&awarded, 3100, json!([0])).unwrap();
        assert_eq!(claimed["rG"], p["rG"].as_i64().unwrap() + 7);
        assert_eq!(claimed["gAs"]["aGs"], 0);
        assert!(run(&p, 2051, json!([0])).is_ok());
        assert!(run(&p, 2051, json!([4])).is_err());
    }

    #[test]
    fn xp_reward_pays_the_next_level_once() {
        let mut profile: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        profile["xB"] = 20.into();
        profile["xR"] = 0.into();
        profile["xLR"] = 0.into();
        let batch = serde_json::json!([{"cid":2400,"timestamp":profile["lUT"],"args":[0]}]);
        let once = apply(&profile, &batch, 1).unwrap();
        assert_eq!(once["xLR"], 15);
        assert_eq!(once["rG"], profile["rG"].as_i64().unwrap() + 5);
        let twice = apply(&once, &batch, 1).unwrap();
        assert_eq!(twice["rG"], once["rG"]);
        assert_eq!(twice["xLR"], 15);
    }

    #[test]
    fn victory_box_last_seen_copies_only_stars_and_state() {
        let mut profile: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        profile["vBD"]["vbSC"] = 7.into();
        profile["vBD"]["vbES"] = 2.into();
        let batch = json!([{"cid":2161,"timestamp":profile["lUT"],"args":[0]}]);
        let updated = apply(&profile, &batch, 1).unwrap();
        let mut expected = profile.clone();
        expected["vBD"]["vbLSSC"] = 7.into();
        expected["vBD"]["vbLSS"] = 2.into();
        assert_eq!(updated, expected);
        let bad = json!([{"cid":2161,"timestamp":profile["lUT"],"args":[1]}]);
        assert!(apply(&profile, &bad, 1).is_err());
    }

    #[test]
    fn onboarding_updates_only_requested_profile_fields() {
        let original = json!({"bY":0,"gD":0,"lUT":1,"rG":300});
        let batch = json!([
            {"cid":3200,"timestamp":2,"args":[2000]},
            {"cid":3201,"timestamp":3,"args":[-1]}
        ]);
        let updated = apply(&original, &batch, 1).unwrap();
        assert_eq!(updated, json!({"bY":2000,"gD":-1,"lUT":3,"rG":300}));
        assert_eq!(original["bY"], 0);
        assert_eq!(apply(&updated, &batch, 1).unwrap(), updated);
    }

    #[test]
    fn invalid_or_unknown_commands_reject_the_whole_batch() {
        let original = json!({"bY":0,"gD":0});
        let batch = json!([
            {"cid":3200,"timestamp":2,"args":[2000]},
            {"cid":9999,"timestamp":3,"args":[]}
        ]);
        assert_eq!(
            apply(&original, &batch, 1),
            Err(CommandError::Unsupported(9999))
        );
        assert_eq!(original, json!({"bY":0,"gD":0}));
        assert_eq!(
            apply(
                &original,
                &json!([{"cid":3200,"timestamp":2,"args":["bad"]}]),
                1
            ),
            Err(CommandError::Invalid)
        );
    }

    #[test]
    fn startup_commands_follow_apk_profile_layout() {
        let original = json!({"bY":-1,"uN":"old","gEF":0,"tSt":0,"tSp":0,"wD":{"uIS":100,"uIQ":[],"aR":0,"uILB":[2,3]},"pSD":{"aR":1,"pILB":[4]}});
        let batch = json!([
            {"cid":2002,"timestamp":1,"args":[0]},
            {"cid":2330,"timestamp":1,"args":[0]},
            {"cid":1801,"timestamp":1,"args":[0]},
            {"cid":1802,"timestamp":1,"args":[0]},
            {"cid":2001,"timestamp":2,"args":[0]},
            {"cid":2001,"timestamp":3,"args":[0]}
        ]);
        let updated = apply(&original, &batch, 2).unwrap();
        assert_eq!(updated["tSp"], 2);
        assert_eq!(updated["gEF"], 32768);
        assert_eq!(
            updated["wD"],
            json!({"uIS":100,"uIQ":[],"aR":1,"uILB":[0,0]})
        );
        assert_eq!(updated["pSD"], json!({"aR":0,"pILB":[0]}));
        assert_eq!(
            updated["uN"],
            crate::crypto::profile_name(&predefined_name(2))
        );
    }
}

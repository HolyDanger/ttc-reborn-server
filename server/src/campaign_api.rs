use crate::{App, campaign, envelope, error, now_ms, pvp};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use md5::{Digest, Md5};
use serde_json::{Value, json};

fn key(data: &Value) -> String {
    format!("{:x}", sha2::Sha256::digest(data.to_string().as_bytes()))
}

fn timestamp(data: &Value) -> Option<u64> {
    data["timestamp"]
        .as_u64()
        .filter(|ts| *ts > 0 && *ts <= now_ms() + 5000)
}

pub fn scout(app: &App, account: i64, data: &Value) -> Response {
    let Some(ts) = timestamp(data) else {
        return error(StatusCode::BAD_REQUEST, "invalid scout timestamp");
    };
    let (Some(ep), Some(mission)) = (
        data["singlePlayerBattle"]["episodeId"].as_i64(),
        data["singlePlayerBattle"]["missionId"].as_i64(),
    ) else {
        return error(StatusCode::BAD_REQUEST, "missing mission IDs");
    };
    let mut store = app.store.lock().unwrap();
    let scout_key = key(&json!([ep, mission, ts]));
    let enemy = match store.campaign_from_scout(account, &scout_key) {
        Ok(Some(battle)) => match serde_json::from_str::<Value>(&battle.enemy) {
            Ok(enemy) => enemy,
            Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "invalid battle storage"),
        },
        Ok(None) => {
            let Some(profile) = store
                .profile(account)
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            else {
                return error(StatusCode::CONFLICT, "start game first");
            };
            if ts.saturating_add(5000) < profile["lUT"].as_u64().unwrap_or(0) {
                return error(StatusCode::CONFLICT, "stale scout request");
            }
            if campaign::unlocked(&profile, ep, mission) != Ok(true) {
                return error(StatusCode::CONFLICT, "mission is locked or unknown");
            }
            let camp = if campaign::mission(ep, mission).is_ok_and(|m| m.kind == "defend") {
                campaign::defense_camp(&profile, ep, mission, now_ms())
            } else {
                let Some(seed) = std::fs::read(app.runtime.join("apk-default-profile.json"))
                    .ok()
                    .and_then(|s| serde_json::from_slice::<Value>(&s).ok())
                else {
                    return error(StatusCode::SERVICE_UNAVAILABLE, "APK seed missing");
                };
                campaign::enemy_camp(&seed, &profile, ep, mission, now_ms())
            };
            let enemy = match camp {
                Ok(enemy) => enemy,
                Err(_) => return error(StatusCode::CONFLICT, "invalid mission state"),
            };
            if store
                .scout_campaign(account, ep, mission, &scout_key, ts, &enemy.to_string())
                .is_err()
            {
                return error(StatusCode::INTERNAL_SERVER_ERROR, "battle storage error");
            }
            enemy
        }
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "battle storage error"),
    };
    let source = if campaign::mission(ep, mission).is_ok_and(|m| m.kind == "defend") {
        "own-camp-snapshot"
    } else if campaign::reconstructed(ep, mission) {
        "video-reconstruction"
    } else {
        "apk-starter-test-template"
    };
    let god = r#"{"source":"apk-init-from-code","version":1}"#;
    Json(envelope(json!({"gameProfile":enemy,"gameObjectData":god,"gameObjectDataMD5":format!("{:x}",Md5::digest(god.as_bytes())),"gameObjectDataVersion":1,"opponentId":-1,"battleType":3,"battleMode":10,"scoutTime":30000,"teamName":"","singlePlayerBattle":{"episodeId":ep,"missionId":mission},"layoutSource":source,"originalLayout":false}))).into_response()
}

/// Challenge (multiplayer) scouting; battles are stored with episode 0 and
/// mission = camp index + 1. Every request, Next Camp included, picks the
/// following reconstructed camp and abandons the previous unfought one.
pub fn pvp_scout(app: &App, account: i64, data: &Value) -> Response {
    let Some(ts) = timestamp(data) else {
        return error(StatusCode::BAD_REQUEST, "invalid scout timestamp");
    };
    let mut store = app.store.lock().unwrap();
    let scout_key = key(&json!([0, ts]));
    let (index, enemy) = match store.campaign_from_scout(account, &scout_key) {
        Ok(Some(battle)) => match serde_json::from_str::<Value>(&battle.enemy) {
            Ok(enemy) => ((battle.mission - 1) as usize, enemy),
            Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "invalid battle storage"),
        },
        Ok(None) => {
            let Some(profile) = store
                .profile(account)
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            else {
                return error(StatusCode::CONFLICT, "start game first");
            };
            if ts.saturating_add(5000) < profile["lUT"].as_u64().unwrap_or(0) {
                return error(StatusCode::CONFLICT, "stale scout request");
            }
            let Some(seed) = std::fs::read(app.runtime.join("apk-default-profile.json"))
                .ok()
                .and_then(|s| serde_json::from_slice::<Value>(&s).ok())
            else {
                return error(StatusCode::SERVICE_UNAVAILABLE, "APK seed missing");
            };
            let Ok(scouted) = store.pvp_scouts(account) else {
                return error(StatusCode::INTERNAL_SERVER_ERROR, "battle storage error");
            };
            let Ok(mut index) = pvp::choose(&profile, scouted) else {
                return error(StatusCode::CONFLICT, "invalid camp state");
            };
            // CreateRevengeScoutData 0x41c1ec names the defense by its
            // timestamp; revenge leads to that raid's camp, once.
            if let Some(revenge) = data["revengeReplayTimestamp"].as_u64() {
                let raid = store.raids(account).ok().and_then(|bodies| {
                    bodies
                        .iter()
                        .filter_map(|b| serde_json::from_str::<crate::raids::Raid>(b).ok())
                        .find(|r| r.ts == revenge)
                });
                let Some(mut raid) = raid.filter(|r| !r.revenged) else {
                    return error(StatusCode::CONFLICT, "no revenge available");
                };
                index = raid.camp;
                raid.revenged = true;
                if store
                    .update_raid(account, raid.ts, &serde_json::to_string(&raid).unwrap())
                    .is_err()
                {
                    return error(StatusCode::INTERNAL_SERVER_ERROR, "raid storage error");
                }
            }
            let Ok(enemy) = pvp::opponent(&seed, &profile, index, now_ms()) else {
                return error(StatusCode::CONFLICT, "challenge is not available");
            };
            let mission = index as i64 + 1;
            if store
                .scout_campaign(account, 0, mission, &scout_key, ts, &enemy.to_string())
                .is_err()
            {
                return error(StatusCode::INTERNAL_SERVER_ERROR, "battle storage error");
            }
            (index, enemy)
        }
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "battle storage error"),
    };
    // battleType 4 is the regular multiplayer search: ParseAndSetBattleData
    // 0x41c530 counts these scouts (WaterFun+0x334738) and GS_Battle::Initialize
    // 0x655d1c shows Next Camp only from the fifth of them; with type 1 the
    // button never appears (Data::GetAnalyticsBattleTypeName: 1/4/6 = "mp"). Any
    // battleMode but 10 makes LoadServerDataBattle apply the PvP steal factor
    // (AdjustCampResourcesForDefending 0x511fe4) instead of mission loot.
    let god = r#"{"source":"apk-init-from-code","version":1}"#;
    Json(envelope(json!({"gameProfile":enemy,"gameObjectData":god,"gameObjectDataMD5":format!("{:x}",Md5::digest(god.as_bytes())),"gameObjectDataVersion":1,"opponentId":pvp::opponent_id(index),"battleType":4,"battleMode":1,"scoutTime":30000,"teamName":"","layoutSource":"video-reconstruction-pvp","originalLayout":false}))).into_response()
}

/// Visiting a leaderboard camp. Received_SC_GameVisit 0x42617c →
/// LoadServerDataVisit 0x41a2c4 needs gameProfile and the GOD pair
/// (GameObjectDataCache::Put with default keys); opponentTeamName and
/// opponentTeamBadge are optional ("None" without a team).
pub fn visit(app: &App, account: i64, data: &Value) -> Response {
    let Some(game) = data["gameId"].as_i64() else {
        return error(StatusCode::BAD_REQUEST, "missing gameId");
    };
    let store = app.store.lock().unwrap();
    let Some(profile) = store
        .profile(account)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    else {
        return error(StatusCode::CONFLICT, "start game first");
    };
    let camp = if game == account {
        profile
    } else {
        let Some(index) = usize::try_from(game - pvp::OPPONENT_BASE)
            .ok()
            .filter(|&i| i < pvp::camp_count())
        else {
            return error(StatusCode::NOT_FOUND, "no such camp");
        };
        let Some(seed) = std::fs::read(app.runtime.join("apk-default-profile.json"))
            .ok()
            .and_then(|s| serde_json::from_slice::<Value>(&s).ok())
        else {
            return error(StatusCode::SERVICE_UNAVAILABLE, "APK seed missing");
        };
        let Ok(camp) = pvp::opponent(&seed, &profile, index, now_ms()) else {
            return error(StatusCode::CONFLICT, "camp is not available");
        };
        camp
    };
    let god = r#"{"source":"apk-init-from-code","version":1}"#;
    Json(envelope(json!({"gameProfile":camp,"gameObjectData":god,"gameObjectDataMD5":format!("{:x}",Md5::digest(god.as_bytes())),"gameObjectDataVersion":1}))).into_response()
}

/// -1 for campaign missions, the camp's ID for a Challenge battle.
fn opponent(battle: &crate::store::CampaignBattle) -> i64 {
    if battle.episode == 0 {
        pvp::opponent_id((battle.mission - 1) as usize)
    } else {
        -1
    }
}

pub fn start(app: &App, account: i64, data: &Value) -> Response {
    let Some(ts) = timestamp(data) else {
        return error(StatusCode::BAD_REQUEST, "invalid battle start");
    };
    let mut store = app.store.lock().unwrap();
    let battle = match store.active_campaign(account) {
        Ok(Some(battle)) => battle,
        Ok(None) => return error(StatusCode::CONFLICT, "scout a mission first"),
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "battle storage error"),
    };
    if data["opponentId"].as_i64() != Some(opponent(&battle)) {
        return error(StatusCode::BAD_REQUEST, "invalid battle start");
    }
    if ts < battle.scout_timestamp {
        return error(StatusCode::CONFLICT, "stale battle start");
    }
    if store.start_campaign(account, battle.id, ts).is_err() {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "battle storage error");
    }
    Json(envelope(json!({}))).into_response()
}

pub fn stop(app: &App, account: i64, data: &Value) -> Response {
    let mut store = app.store.lock().unwrap();
    let report_key = key(data);
    match store.campaign_from_report(account, &report_key) {
        Ok(Some(id)) => return Json(envelope(json!({"replayId":id}))).into_response(),
        Ok(None) => {}
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "battle storage error"),
    }
    // Tutorial retries can arrive after its FinishTutorial command.
    if store
        .tutorial_battle(account)
        .ok()
        .flatten()
        .and_then(|(_, _, r)| r)
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .is_some_and(|r| r == *data)
    {
        return Json(envelope(json!({"replayId":account}))).into_response();
    }
    let battle = match store.active_campaign(account) {
        Ok(Some(battle)) => battle,
        Ok(None) => return error(StatusCode::CONFLICT, "no active mission"),
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "battle storage error"),
    };
    let Some(ts) = timestamp(data) else {
        return error(StatusCode::BAD_REQUEST, "invalid report timestamp");
    };
    if battle.start_timestamp.is_none_or(|start| ts < start) {
        return error(
            StatusCode::CONFLICT,
            "battle is not started or report is stale",
        );
    }
    let Some(profile) = store
        .profile(account)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "invalid profile storage");
    };
    let Ok(enemy) = serde_json::from_str::<Value>(&battle.enemy) else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "invalid enemy storage");
    };
    let result = if battle.episode == 0 {
        pvp::complete(&profile, data, &enemy, (battle.mission - 1) as usize)
    } else {
        campaign::complete(&profile, data, &enemy, battle.episode, battle.mission)
    };
    let updated = match result {
        Ok(updated) => updated,
        Err(_) => return error(StatusCode::BAD_REQUEST, "invalid mission result"),
    };
    match store.finish_campaign(
        account,
        battle.id,
        &report_key,
        &data.to_string(),
        &updated.to_string(),
    ) {
        Ok(true) => Json(envelope(json!({"replayId":battle.id}))).into_response(),
        _ => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "battle result storage error",
        ),
    }
}

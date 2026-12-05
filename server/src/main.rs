mod battles;
mod buildings;
mod campaign;
mod campaign_api;
mod commands;
mod crypto;
mod heroes;
mod laboratory;
mod map;
mod pranks;
mod pvp;
mod quests;
mod raids;
mod rewards;
mod simulation;
mod store;
mod units;
mod victory_box;

use axum::{
    Json, Router,
    body::{Bytes, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use flate2::read::GzDecoder;
use md5::{Digest, Md5};
use serde_json::{Value, json};
use std::{
    fs::OpenOptions,
    io::{Read, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use store::Store;

#[derive(Clone)]
struct App {
    store: Arc<Mutex<Store>>,
    captures: Arc<Mutex<std::fs::File>>,
    crypto: Arc<crypto::Crypto>,
    runtime: PathBuf,
}

fn campaign_account(app: &App, id: i64) -> bool {
    app.store
        .lock()
        .unwrap()
        .profile(id)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .is_some_and(|p| p["tSt"] == 1)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn envelope(data: Value) -> Value {
    json!({"eC":0,"eM":"","ts":now_ms(),"iS":"","bS":"","bSE":0,"sV":"1.8.16","sS":{"mS":0,"mST":0,"mET":0},"data":data})
}

fn error(status: StatusCode, message: &str) -> Response {
    let mut body = envelope(json!({}));
    body["eC"] = json!(1);
    body["eM"] = json!(message);
    (status, Json(body)).into_response()
}

fn grid_config() -> Value {
    json!({
        "adProviderPriority":[],"fullPageAdProviders":[],"adRewardsProviders":[],
        "adProviderWeights":[],"activeEventGroups":[],"adParallelRequests":0,
        "adLoadTimeout":10,"adRefreshInterval":3600,"adParallelWaitTime":0,
        "adFullScreenTimespan":86400,"cmads":false,"ageScreen":false,
        "adLabel":true,"adsAgeGateOptIn":true,"asrEnabled":false,
        "dontShowFullPageAdsOnSlowConnection":true,
        "ext":{"sOV2":[]},
        "gts":now_ms(),"clientCountryCode":"RU","firstInstall":false,
        "cR":{"eE":false,"aNRE":false,"nFTE":false},
        "cIsCs":[],"cD":{},"eAs":[],"uD":{"cC":"RU"},"dI":{},"c7":{},
        "subscribedPush":false,"ad":{},
        "sDL":{"bUs":["http://127.0.0.1:08080"],"eUs":["/rest/data/1/events"],"xpBUs":[],"xpIUs":[],"xpRUs":[],"xpANUs":[],"xpMNUs":[],"xpDBUs":[],"xpPBUs":[],"xpHUs":[],"xpEPUs":[]}
    })
}

async fn health(State(app): State<App>) -> Json<Value> {
    let accounts = app
        .store
        .lock()
        .unwrap()
        .account_count()
        .unwrap_or_default();
    Json(
        json!({"service":"ttc-revival-server","version":env!("CARGO_PKG_VERSION"),"status":"running","client_compatibility":"in-progress","accounts":accounts}),
    )
}

fn decode_request(headers: &HeaderMap, body: Bytes) -> Result<Vec<u8>, String> {
    if body.starts_with(&[0x1f, 0x8b])
        || headers.get("content-encoding").is_some_and(|v| v == "gzip")
    {
        let mut decoded = Vec::new();
        GzDecoder::new(&body[..])
            .take(4 * 1024 * 1024 + 1)
            .read_to_end(&mut decoded)
            .map_err(|e| e.to_string())?;
        if decoded.len() > 4 * 1024 * 1024 {
            return Err("decompressed body too large".into());
        }
        Ok(decoded)
    } else {
        Ok(body.to_vec())
    }
}

async fn dispatch(State(app): State<App>, request: Request) -> Response {
    let method = request.method().to_string();
    let path = request.uri().path().to_owned();
    let query = request.uri().query().map(str::to_owned);
    let headers = request.headers().clone();
    let body = match to_bytes(request.into_body(), 4 * 1024 * 1024).await {
        Ok(body) => body,
        Err(_) => return error(StatusCode::PAYLOAD_TOO_LARGE, "request too large"),
    };
    let body = match decode_request(&headers, body) {
        Ok(body) => body,
        Err(message) => return error(StatusCode::BAD_REQUEST, &message),
    };
    let mut parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let params: std::collections::HashMap<String, String> =
        serde_urlencoded::from_str(query.as_deref().unwrap_or("")).unwrap_or_default();
    let protocol_headers: serde_json::Map<String, Value> = headers
        .iter()
        .filter(|(name, _)| name.as_str().starts_with("ttfb-"))
        .map(|(name, value)| {
            (
                name.to_string(),
                json!(value.to_str().unwrap_or("<binary>")),
            )
        })
        .collect();
    let capture = json!({"time":now_ms(),"method":method,"path":path,"query":query,"protocol_headers":protocol_headers,"content_type":headers.get("content-type").and_then(|v|v.to_str().ok()),"body":String::from_utf8_lossy(&body)});
    if let Ok(mut file) = app.captures.lock() {
        let _ = writeln!(file, "{capture}");
    }
    tracing::info!(%method, %path, bytes=body.len(), "client request");
    if path.starts_with("/api/") && !path.ends_with("/game/new") {
        let Some(id) = params
            .get("gid")
            .and_then(|value| value.parse::<i64>().ok())
        else {
            return error(StatusCode::UNAUTHORIZED, "missing game ID");
        };
        let key = match app.store.lock().unwrap().game_key(id) {
            Ok(Some(key)) => key,
            _ => return error(StatusCode::UNAUTHORIZED, "unknown game account"),
        };
        let timestamp = headers
            .get("ttfb-message-timestamp")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let digest = headers
            .get("ttfb-message-digest")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if crypto::verify_request(
            &key,
            query.as_deref().unwrap_or(""),
            timestamp,
            &body,
            digest,
        )
        .is_err()
        {
            return error(StatusCode::UNAUTHORIZED, "invalid game signature");
        }
        if timestamp
            .parse::<u64>()
            .ok()
            .is_none_or(|time| now_ms().abs_diff(time) > 300_000)
        {
            return error(StatusCode::UNAUTHORIZED, "expired game request");
        }
        if let Some(encrypted) = parsed.get("data").and_then(Value::as_str) {
            match crypto::decode_game_value(&key, encrypted) {
                Ok(decoded) => {
                    if let Ok(mut file) = app.captures.lock() {
                        let _ = writeln!(
                            file,
                            "{}",
                            json!({"time":now_ms(),"game_id":id,"path":path,"decoded_data":decoded})
                        );
                    }
                    parsed["data"] = match serde_json::from_str::<Value>(&decoded) {
                        Ok(data) => data,
                        Err(_) => return error(StatusCode::BAD_REQUEST, "invalid decoded JSON"),
                    };
                }
                Err(_) => return error(StatusCode::BAD_REQUEST, "invalid encrypted game data"),
            }
        }
    }
    match (method.as_str(), path.as_str()) {
        ("PUT", "/rest/register/external/v1/users") => {
            let device = parsed
                .get("installationId")
                .and_then(Value::as_str)
                .or_else(|| params.get("u").map(String::as_str));
            match app.store.lock().unwrap().register(device) {
                Ok((id, session)) => Json(json!({"userId":id,"sessionId":session})).into_response(),
                Err(e) => {
                    tracing::error!(%e, "registration failed");
                    error(StatusCode::INTERNAL_SERVER_ERROR, "storage error")
                }
            }
        }
        (_, path)
            if path.starts_with("/rest/talkingFriends/v4/")
                || path.starts_with("/rest/ads/providers/") =>
        {
            Json(grid_config()).into_response()
        }
        (_, path) if path == "/rest/data" || path.starts_with("/rest/data/") => {
            StatusCode::NO_CONTENT.into_response()
        }
        ("POST", "/api/v1/game/devices") => {
            Json(envelope(json!({"devices":[params.get("gid").unwrap()]}))).into_response()
        }
        ("POST", "/api/v1/game/ping") => Json(envelope(json!({"ts":now_ms()}))).into_response(),
        ("POST", "/api/v1/leaderboards/get") => {
            // GameManager::Received_SC_LeaderboardsGet 0x426e18 requires
            // "global" and "local" lists of {gid, username (obfuscated), score,
            // xpLevel}; any failure resets the session and drops queued
            // commands. Besides the player, the reconstructed Challenge camps
            // are ranked with the medals they show when scouted.
            let id = params["gid"].parse::<i64>().unwrap();
            let Some(profile) = app
                .store
                .lock()
                .unwrap()
                .profile(id)
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            else {
                return error(StatusCode::CONFLICT, "start the game first");
            };
            let rank = profile["ra"].as_i64().unwrap_or(0);
            let mut board = vec![json!({
                "gid": id,
                "username": profile["uN"],
                "score": rank,
                "xpLevel": commands::xp_level(&profile).unwrap_or(1),
            })];
            for i in 0..pvp::camp_count() {
                let Some((name, _, factor, level)) = pvp::camp(i) else {
                    continue;
                };
                board.push(json!({
                    "gid": pvp::opponent_id(i),
                    "username": crypto::profile_name(name),
                    "score": ((rank as f64 * factor).round() as i64).max(20),
                    "xpLevel": level,
                }));
            }
            board.sort_by_key(|e| std::cmp::Reverse(e["score"].as_i64().unwrap_or(0)));
            let position = board.iter().position(|e| e["gid"] == id).unwrap_or(0) + 1;
            let percentile = (position * 100).div_ceil(board.len()) as i64;
            Json(envelope(json!({
                "global": board.clone(),
                "local": board,
                "rankPercentileGlobal": percentile,
                "rankPercentileLocal": percentile,
                "rankPercentileTeams": 0,
                "countryCode": "",
            })))
            .into_response()
        }
        // Received_SC_GameAge 0x4250f4 / GameGender 0x4250fc accept any reply.
        ("POST", "/api/v1/game/age" | "/api/v1/game/gender") => {
            Json(envelope(json!({}))).into_response()
        }
        ("POST", "/api/v1/team/search") => {
            // Received_SC_TeamSearch 0x427ae4 reads TeamSearchData (ts, p, n,
            // tms). There are no teams on a local server.
            Json(envelope(json!({"ts":now_ms(),"p":0,"n":0,"tms":[]}))).into_response()
        }
        ("POST", "/api/v1/battle/replay/load") => {
            // GameManager::Received_SC_ReplayLoad 0x42637c needs every listed
            // key; LoadServerDataReplay 0x41a074 reads replayPack.battleCamp,
            // its GOD and attackerTreehouseLevel, ParseReplayData 0x41c890 the
            // base64 recording. Only the player's own Challenge battles have one.
            let id = params["gid"].parse::<i64>().unwrap();
            let Some(replay_id) = parsed["data"]["replayId"].as_i64() else {
                return error(StatusCode::BAD_REQUEST, "missing replayId");
            };
            let battle = app.store.lock().unwrap().pvp_battle(id, replay_id);
            let Ok(Some((camp, enemy, report))) = battle else {
                return error(StatusCode::NOT_FOUND, "no such replay");
            };
            let (Ok(mut enemy), Ok(report)) = (
                serde_json::from_str::<Value>(&enemy),
                serde_json::from_str::<Value>(&report),
            ) else {
                return error(StatusCode::INTERNAL_SERVER_ERROR, "invalid battle storage");
            };
            let god = r#"{"source":"apk-init-from-code","version":1}"#;
            // With its flag false LoadServerDataReplay 0x41a0f4..118 passes
            // battleCamp itself to GameProfile::Load and reads opponentId
            // (0x41a254) from the same object: the camp profile is flat here,
            // not wrapped in gameProfile.
            enemy["opponentId"] = pvp::opponent_id(camp as usize).into();
            Json(envelope(json!({
                "replayId": replay_id,
                "cloudStorageUrl": "",
                "cloudStorageBucket": "",
                "cloudStorageFile": "",
                "gameProfileVersion": 24,
                "clientVersion": "1.8.16",
                "replayPack": {
                    "replay": report["replay"],
                    "battleCamp": enemy,
                    "battleCampGameObjectData": god,
                    "battleCampGameObjectDataMD5": format!("{:x}", Md5::digest(god.as_bytes())),
                    "attackerTreehouseLevel": report["attackerTreehouseLevel"].as_i64().unwrap_or(0),
                },
            })))
            .into_response()
        }
        ("POST", "/api/v1/battle/replay/list") => {
            // GameManager::Received_SC_ReplayList 0x419c14 fails, and the
            // client resets the session, unless both logs are present. Only
            // raids on the player are recorded.
            let id = params["gid"].parse::<i64>().unwrap();
            let store = app.store.lock().unwrap();
            let profile = store
                .profile(id)
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok());
            let god = r#"{"source":"apk-init-from-code","version":1}"#;
            let god_md5 = format!("{:x}", Md5::digest(god.as_bytes()));
            let defense_log: Vec<Value> = match (profile, store.raids(id)) {
                (Some(profile), Ok(bodies)) => bodies
                    .iter()
                    .filter_map(|b| serde_json::from_str::<raids::Raid>(b).ok())
                    .filter_map(|r| raids::entry(&r, &profile, &god_md5).ok())
                    .collect(),
                _ => Vec::new(),
            };
            let attack_log = match store
                .profile(id)
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            {
                Some(profile) => attack_log(&store, id, &profile, &god_md5),
                None => Vec::new(),
            };
            Json(envelope(
                json!({"attackLog":attack_log,"defenseLog":defense_log}),
            ))
            .into_response()
        }
        ("POST", "/api/v1/game/username") => {
            let Some(encoded) = parsed["data"]["username"].as_str() else {
                return error(StatusCode::BAD_REQUEST, "missing username");
            };
            let id = params["gid"].parse::<i64>().unwrap();
            let mut store = app.store.lock().unwrap();
            let Some(profile) = store
                .profile(id)
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            else {
                return error(StatusCode::CONFLICT, "start the game first");
            };
            let updated = match commands::change_username(&profile, encoded) {
                Ok(updated) => updated,
                Err(_) => return error(StatusCode::BAD_REQUEST, "invalid username"),
            };
            if store.save_clock_profile(id, &updated.to_string()).is_err() {
                return error(StatusCode::INTERNAL_SERVER_ERROR, "profile storage error");
            }
            Json(envelope(json!({"uN":updated["uN"]}))).into_response()
        }
        ("POST", "/api/v1/game/player") => {
            let id = params["gid"].parse::<i64>().unwrap();
            let key = app
                .store
                .lock()
                .unwrap()
                .game_key(id)
                .ok()
                .flatten()
                .unwrap();
            let player = parsed["data"]["pD"]
                .as_str()
                .and_then(|s| crypto::decode_game_value(&key, s).ok())
                .and_then(|s| serde_json::from_str::<Value>(&s).ok());
            // The original APK uses these placeholders for its platform UID
            // lookup. They are not Google credentials or proof of account ownership.
            if player != Some(json!({"p":"uid","si":"sig"})) {
                return error(
                    StatusCode::NOT_IMPLEMENTED,
                    "external account linking is unavailable",
                );
            }
            // UserServices::ParseSavedGameData requires all four fields even
            // for an unlinked identity. eC belongs to the lookup data here.
            Json(envelope(json!({"eC":1,"tHL":0,"xL":0,"uN":"","gI":0}))).into_response()
        }
        ("POST", "/api/v1/battle/start") => {
            let id = params["gid"].parse::<i64>().unwrap();
            if campaign_account(&app, id) {
                return campaign_api::start(&app, id, &parsed["data"]);
            }
            if parsed["data"]["opponentId"] != -1 {
                return error(
                    StatusCode::NOT_IMPLEMENTED,
                    "only the tutorial battle is available",
                );
            }
            match app.store.lock().unwrap().tutorial_battle(id) {
                Ok(Some(_)) => Json(envelope(json!({}))).into_response(),
                Ok(_) => error(StatusCode::CONFLICT, "no active tutorial battle"),
                Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "battle storage error"),
            }
        }
        ("POST", "/api/v1/battle/stop") => {
            let id = params["gid"].parse::<i64>().unwrap();
            if campaign_account(&app, id) {
                return campaign_api::stop(&app, id, &parsed["data"]);
            }
            if parsed["data"]["opponentId"] != -1 {
                return error(
                    StatusCode::NOT_IMPLEMENTED,
                    "only the tutorial battle is available",
                );
            }
            let mut store = app.store.lock().unwrap();
            match store.tutorial_battle(id) {
                Ok(Some((_, _, Some(_)))) => {
                    return Json(envelope(json!({"replayId":id}))).into_response();
                }
                Ok(Some(_)) => {}
                Ok(None) => return error(StatusCode::CONFLICT, "no tutorial battle"),
                Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "battle storage error"),
            }
            let profile = match store
                .profile(id)
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            {
                Some(p) => p,
                None => return error(StatusCode::INTERNAL_SERVER_ERROR, "profile storage error"),
            };
            let updated = match battles::complete(&profile, &parsed["data"]) {
                Ok(p) => p,
                Err(_) => return error(StatusCode::BAD_REQUEST, "invalid tutorial battle result"),
            };
            if store
                .finish_tutorial_battle(id, &parsed["data"].to_string(), &updated.to_string())
                .is_err()
            {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "battle result storage error",
                );
            }
            Json(envelope(json!({"replayId":id}))).into_response()
        }
        ("POST", "/api/v1/battle/scout") => {
            let id = params["gid"].parse::<i64>().unwrap();
            if !campaign_account(&app, id) {
                return error(StatusCode::CONFLICT, "finish the tutorial first");
            }
            campaign_api::pvp_scout(&app, id, &parsed["data"])
        }
        ("POST", "/api/v1/game/visit") => {
            let id = params["gid"].parse::<i64>().unwrap();
            campaign_api::visit(&app, id, &parsed["data"])
        }
        ("POST", "/api/v1/singleplayer/battle/scout") => {
            let id = params["gid"].parse::<i64>().unwrap();
            if campaign_account(&app, id) {
                return campaign_api::scout(&app, id, &parsed["data"]);
            }
            if parsed["data"]["singlePlayerBattle"] != json!({"episodeId":1,"missionId":1}) {
                return error(
                    StatusCode::NOT_IMPLEMENTED,
                    "only the first tutorial mission is available",
                );
            }
            let id = params["gid"].parse::<i64>().unwrap();
            let mut store = app.store.lock().unwrap();
            let existing = match store.tutorial_battle(id) {
                Ok(battle) => battle,
                Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "battle storage error"),
            };
            let enemy = if let Some((_, enemy, _)) = existing {
                match serde_json::from_str::<Value>(&enemy) {
                    Ok(mut enemy) => {
                        if enemy["uN"] == "Tutorial Camp" {
                            enemy["uN"] = crypto::profile_name("Tutorial Camp").into();
                        }
                        enemy
                    }
                    Err(_) => {
                        return error(StatusCode::INTERNAL_SERVER_ERROR, "battle data is invalid");
                    }
                }
            } else {
                let mut profile = match store
                    .profile(id)
                    .ok()
                    .flatten()
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                {
                    Some(profile)
                        if profile["tSt"] == 0
                            && profile["tSp"].as_u64().is_some_and(|step| step >= 20) =>
                    {
                        profile
                    }
                    _ => return error(StatusCode::CONFLICT, "tutorial battle is not unlocked"),
                };
                let mut enemy: Value =
                    match std::fs::read(app.runtime.join("apk-default-profile.json"))
                        .ok()
                        .and_then(|s| serde_json::from_slice(&s).ok())
                    {
                        Some(enemy) => enemy,
                        None => {
                            return error(StatusCode::SERVICE_UNAVAILABLE, "APK defaults missing");
                        }
                    };
                // Mystery Camp reconstructed from the 2018 tutorial video; the
                // original downloaded sp_e1m1 profile was not preserved.
                enemy["uN"] = crypto::profile_name("Tutorial Camp").into();
                enemy["tSt"] = 1.into();
                enemy["lUT"] = now_ms().into();
                enemy["rF"] = 300.into(); // MissionInfo sp_e1m1, InitFromCode.
                enemy["rE"] = 300.into();
                if campaign::tutorial_camp(&mut enemy).is_err() {
                    return error(StatusCode::INTERNAL_SERVER_ERROR, "invalid tutorial map");
                }
                // GiveUnitsForFirstAttack in the original Tutorial.def.
                profile["wD"]["uL"] = json!([1]);
                profile["wD"]["uLC"] = json!([0, 3, 0, 0, 0, 0, 0, 0, 0, 0]);
                let battle_id = uuid::Uuid::new_v4().to_string();
                if store
                    .begin_tutorial_battle(
                        id,
                        &battle_id,
                        &enemy.to_string(),
                        &profile.to_string(),
                        now_ms(),
                    )
                    .is_err()
                {
                    return error(StatusCode::INTERNAL_SERVER_ERROR, "battle storage error");
                }
                enemy
            };
            let god = r#"{"source":"apk-init-from-code","version":1}"#;
            Json(envelope(json!({"gameProfile":enemy,"gameObjectData":god,"gameObjectDataMD5":format!("{:x}",Md5::digest(god.as_bytes())),"gameObjectDataVersion":1,"opponentId":-1,"battleType":3,"battleMode":1,"scoutTime":30000,"teamName":"","singlePlayerBattle":{"episodeId":1,"missionId":1}}))).into_response()
        }
        ("POST", "/api/v1/game/stop") => {
            // The APK uses this checkpoint when leaving camp for a loading
            // scene. Received_SC_GameStop consumes only the success envelope.
            let id = params["gid"].parse::<i64>().unwrap();
            let mut store = app.store.lock().unwrap();
            match store.profile(id) {
                Ok(Some(body)) => {
                    let mut profile = match serde_json::from_str::<Value>(&body) {
                        Ok(profile) => profile,
                        Err(_) => {
                            return error(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "stored profile is invalid",
                            );
                        }
                    };
                    if simulation::advance(&mut profile, now_ms()).is_err()
                        || store.save_clock_profile(id, &profile.to_string()).is_err()
                    {
                        return error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "checkpoint storage error",
                        );
                    }
                }
                Ok(None) => {}
                Err(_) => {
                    return error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "checkpoint storage error",
                    );
                }
            }
            Json(envelope(json!({}))).into_response()
        }
        ("POST", "/api/v1/game/command") => {
            let id = params["gid"].parse::<i64>().unwrap();
            let mut store = app.store.lock().unwrap();
            if parsed["data"].as_array().is_some_and(|batch| {
                batch.iter().any(|command| {
                    command["timestamp"]
                        .as_u64()
                        .is_some_and(|ts| ts > now_ms() + 5000)
                })
            }) {
                return error(
                    StatusCode::BAD_REQUEST,
                    "game command timestamp is in the future",
                );
            }
            let batch_digest = format!(
                "{:x}",
                sha2::Sha256::digest(parsed["data"].to_string().as_bytes())
            );
            match store.has_command_batch(id, &batch_digest) {
                Ok(true) => return Json(envelope(json!({}))).into_response(),
                Ok(false) => {}
                Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "command storage error"),
            }
            let profile = match store.profile(id) {
                Ok(Some(body)) => match serde_json::from_str::<Value>(&body) {
                    Ok(profile) => profile,
                    Err(_) => {
                        return error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "stored profile is invalid",
                        );
                    }
                },
                Ok(None) => {
                    return error(StatusCode::CONFLICT, "start game before sending commands");
                }
                Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "profile storage error"),
            };
            match commands::apply(&profile, &parsed["data"], id) {
                Ok(updated) => {
                    match store.save_profile_batch(id, &updated.to_string(), &batch_digest) {
                        Ok(true) => Json(envelope(json!({}))).into_response(),
                        _ => error(StatusCode::INTERNAL_SERVER_ERROR, "profile storage error"),
                    }
                }
                Err(commands::CommandError::Unsupported(cid)) => {
                    tracing::warn!(cid, "unsupported game command");
                    error(StatusCode::NOT_IMPLEMENTED, "game command not implemented")
                }
                Err(commands::CommandError::Invalid) => {
                    error(StatusCode::BAD_REQUEST, "invalid command batch")
                }
            }
        }
        ("POST", "/api/v1/game/start") => {
            let id = params
                .get("gid")
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap();
            let seed = match std::fs::read(app.runtime.join("apk-default-profile.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            {
                Some(mut seed) if seed.is_object() => {
                    seed["lUT"] = json!(now_ms());
                    seed
                }
                _ => {
                    return error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "starter camp has not been extracted from APK yet",
                    );
                }
            };
            let mut store = app.store.lock().unwrap();
            let mut profile = match store.load_or_create_profile(id, &seed.to_string()) {
                Ok(profile) => match serde_json::from_str::<Value>(&profile) {
                    Ok(profile) => profile,
                    Err(_) => {
                        return error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "stored profile is invalid",
                        );
                    }
                },
                Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "profile storage error"),
            };
            if map::initialize(&mut profile).is_err()
                || commands::initialize_tutorial_quest(&mut profile).is_err()
                || campaign::normalize(&mut profile).is_err()
            {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "invalid building timer state",
                );
            }
            // The previous session ended at lUT; LoadServerDataHomeCamp shows
            // the raid message for defenses newer than lastAccessed.
            let last_accessed = profile["lUT"].as_u64().unwrap_or(0);
            let now = now_ms();
            let Ok(previous) = store.raids(id) else {
                return error(StatusCode::INTERNAL_SERVER_ERROR, "raid storage error");
            };
            let mut raids: Vec<raids::Raid> = previous
                .iter()
                .filter_map(|body| serde_json::from_str(body).ok())
                .collect();
            // TTC_RAIDS=0 switches raids off.
            let raid = match raids::roll_if(
                std::env::var("TTC_RAIDS").map_or(true, |v| v != "0"),
                &profile,
                now,
                raids.first().map(|r| r.ts),
                &mut rand::thread_rng(),
            ) {
                Ok(raid) => raid,
                Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "invalid raid state"),
            };
            if let Some(raid) = &raid
                && raids::apply(&mut profile, raid).is_err()
            {
                return error(StatusCode::INTERNAL_SERVER_ERROR, "invalid raid state");
            }
            if simulation::advance(&mut profile, now).is_err() {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "invalid building timer state",
                );
            }
            let saved = match &raid {
                Some(raid) => store.save_raid(
                    id,
                    raid.ts,
                    &serde_json::to_string(raid).unwrap(),
                    &profile.to_string(),
                ),
                None => store.save_clock_profile(id, &profile.to_string()),
            };
            if saved.is_err() {
                return error(StatusCode::INTERNAL_SERVER_ERROR, "profile storage error");
            }
            if let Some(raid) = raid {
                raids.insert(0, raid);
            }
            let god = r#"{"source":"apk-init-from-code","version":1}"#;
            let god_md5 = format!("{:x}", Md5::digest(god.as_bytes()));
            let defense_log: Vec<Value> = raids
                .iter()
                .filter_map(|r| raids::entry(r, &profile, &god_md5).ok())
                .collect();
            Json(envelope(json!({"flavour":2,"version":1,"gameProfile":profile,"gameObjectData":god,"gameObjectDataMD5":god_md5,"gameObjectDataVersion":1,"gameId":id,"lastAccessed":last_accessed,"teamData":null,"attackLog":attack_log(&store, id, &profile, &god_md5),"defenseLog":defense_log}))).into_response()
        }
        ("POST", "/api/v1/game/new" | "/api/v2/game/new") => {
            let data = parsed.get("data").unwrap_or(&parsed);
            let (Some(a), Some(b)) = (
                data.get("a").and_then(Value::as_str),
                data.get("b").and_then(Value::as_str),
            ) else {
                return error(StatusCode::BAD_REQUEST, "missing public key");
            };
            match app.crypto.exchange(a, b) {
                Ok(exchange) => match app.store.lock().unwrap().create_game(&exchange.secret) {
                    Ok(id) => {
                        tracing::info!(game_id = id, "DH exchange complete");
                        Json(envelope(json!({"a":exchange.a,"b":exchange.b,"gI":id})))
                            .into_response()
                    }
                    Err(e) => {
                        tracing::error!(%e,"game account failed");
                        error(StatusCode::INTERNAL_SERVER_ERROR, "storage error")
                    }
                },
                Err(e) => {
                    tracing::warn!(%e,"DH exchange rejected");
                    error(StatusCode::BAD_REQUEST, "invalid key exchange")
                }
            }
        }
        (_, path) if path.starts_with("/api/") => error(
            StatusCode::NOT_IMPLEMENTED,
            "game operation not implemented",
        ),
        _ => error(StatusCode::NOT_FOUND, "unknown endpoint"),
    }
}

async fn logged_dispatch(State(app): State<App>, request: Request) -> Response {
    let path = request.uri().path().to_owned();
    let response = dispatch(State(app.clone()), request).await;
    if let Ok(mut file) = app.captures.lock() {
        let _ = writeln!(
            file,
            "{}",
            json!({"time":now_ms(),"path":path,"response_status":response.status().as_u16()})
        );
    }
    response
}

/// The player's own finished Challenge battles for the History screen.
fn attack_log(store: &store::Store, id: i64, profile: &Value, god_md5: &str) -> Vec<Value> {
    store
        .pvp_reports(id)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(camp, ts, report, enemy)| {
            let report = serde_json::from_str::<Value>(&report).ok()?;
            let enemy = serde_json::from_str::<Value>(&enemy).ok()?;
            raids::attack_entry(camp as usize, ts as u64, &report, &enemy, profile, god_md5).ok()
        })
        .collect()
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()))
        .init();
    let runtime = PathBuf::from(std::env::var("TTC_DATA_DIR").unwrap_or_else(|_| "runtime".into()));
    std::fs::create_dir_all(&runtime)?;
    let app = App {
        runtime: runtime.clone(),
        store: Arc::new(Mutex::new(Store::open(&runtime.join("ttc.sqlite3"))?)),
        captures: Arc::new(Mutex::new(
            OpenOptions::new()
                .append(true)
                .create(true)
                .open(runtime.join("requests.jsonl"))?,
        )),
        crypto: Arc::new(
            crypto::Crypto::new(serde_json::from_slice(&std::fs::read(
                runtime.join("client-constants.json"),
            )?)?)
            .map_err(std::io::Error::other)?,
        ),
    };
    let router = Router::new()
        .route("/healthz", get(health))
        .fallback(logged_dispatch)
        .with_state(app);
    let bind = std::env::var("TTC_BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
    let listener = tokio::net::TcpListener::bind(&bind).await?;
    tracing::info!(address=%bind, compatibility="in-progress", "TTC research server listening");
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

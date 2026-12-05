//! The first teaching attack only. The client still runs combat; this local
//! prototype validates bounded results, not an authoritative replay simulation.
use crate::commands::CommandError;
use serde_json::{Value, json};

pub fn complete(profile: &Value, report: &Value) -> Result<Value, CommandError> {
    let mut updated = profile.clone();
    if report["opponentId"] != -1 || profile["tSt"] != 0 {
        return Err(CommandError::Invalid);
    }
    let won = report["won"].as_bool().ok_or(CommandError::Invalid)?;
    let stars = report["starsUnlocked"]
        .as_u64()
        .filter(|v| *v <= 7)
        .ok_or(CommandError::Invalid)?;
    let percent = report["percentageDestroyed"]
        .as_u64()
        .filter(|v| *v <= 100)
        .ok_or(CommandError::Invalid)?;
    if won != (stars != 0) || (percent == 100 && !won) {
        return Err(CommandError::Invalid);
    }
    // The current teaching layout contains only its starter Treehouse:
    // 20% of 300 coins is lootable; there are no energy generators/stores.
    let coins = report["resourcesGathered"]
        .as_i64()
        .filter(|v| (0..=60).contains(v))
        .ok_or(CommandError::Invalid)?;
    let energy = report["energyGathered"]
        .as_i64()
        .filter(|v| *v == 0)
        .ok_or(CommandError::Invalid)?;
    crate::campaign::attack_aftermath(&mut updated, coins, energy)?;
    // sA is a count, not a mask. Bound the early teaching layout's anomaly.
    updated["sP"] = json!({"es":[{"id":1,"u":false,"rC":false,"ms":[{"id":1,"sA":stars.min(3),"cA":300-coins,"eA":300-energy,"u":false}]}]});
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_mission_loot_and_star_count_follow_apk_profile_format() {
        let profile: Value =
            serde_json::from_str(include_str!("../tests/fixtures/apk-start-profile.json")).unwrap();
        let report = json!({"opponentId":-1,"won":true,"starsUnlocked":4,"percentageDestroyed":100,"resourcesGathered":60,"energyGathered":0});
        let updated = complete(&profile, &report).unwrap();
        assert_eq!(updated["rF"], 2560);
        assert_eq!(
            updated["sP"]["es"][0]["ms"][0],
            json!({"id":1,"sA":3,"cA":240,"eA":300,"u":false})
        );
        let mut invalid = report;
        invalid["resourcesGathered"] = 61.into();
        assert!(complete(&profile, &invalid).is_err());
        assert_eq!(profile["rF"], 2500);
    }
}

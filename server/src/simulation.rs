use crate::{buildings, commands::CommandError, units};
use serde_json::Value;

pub fn advance(profile: &mut Value, timestamp: u64) -> Result<(), CommandError> {
    buildings::advance(profile, timestamp)?;
    units::advance(
        profile,
        profile["lUT"].as_u64().ok_or(CommandError::Invalid)?,
    )?;
    // Small onboarding-only fixtures need no prop table.
    if profile.get("ps").is_some() {
        crate::map::advance(profile, timestamp)?;
    }
    if profile.get("rB").is_some() {
        crate::rewards::advance(profile, timestamp)?;
    }
    crate::laboratory::update(profile)?;
    crate::pranks::advance(profile)?;
    crate::heroes::update(profile)?;
    crate::victory_box::update(profile)
}

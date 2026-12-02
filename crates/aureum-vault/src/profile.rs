//! The household's profile: a couple of first-run answers and which optional
//! parts of the app are shown. Switching a feature off only hides its pages;
//! nothing is deleted.

use crate::{Result, Vault, invalid};
use aureum_core::Cents;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const PROFILE_KEY: &str = "profile";

/// Optional parts of the app the owner can switch on or off.
pub const FEATURES: [&str; 5] = [
    "two_budgets",
    "retirement",
    "amazon",
    "claude_handoff",
    "guide",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Profile {
    /// Retired households get the decumulation pages by default.
    pub retired: bool,
    /// Feature name to on or off. A feature not listed is on.
    #[serde(default)]
    pub features: BTreeMap<String, bool>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ProfileStatus {
    /// None until the first-run questions are answered.
    pub profile: Option<Profile>,
    /// The vault already holds transactions, so it was set up before
    /// profiles existed and everything stays on.
    pub has_data: bool,
}

impl Vault {
    pub fn finish_setup(
        &mut self,
        profile: &Profile,
        state: Option<String>,
        state_tax_override_bps: Option<u32>,
        monthly_spending_floor: Option<Cents>,
    ) -> Result<ProfileStatus> {
        if state
            .as_deref()
            .is_some_and(|state| aureum_core::state_tax::code(state).is_none())
        {
            return invalid("Choose a US state or the District of Columbia.");
        }
        self.configure_vault(|v| {
            let mut household = v.household()?;
            household.state = state;
            household.state_tax_override_bps = state_tax_override_bps;
            household.monthly_spending_floor = monthly_spending_floor;
            v.save_household(&household)?;
            v.save_profile(profile)
        })
    }

    /// Both setup paths write through existing vault operations and publish their status together.
    pub(crate) fn configure_vault(
        &mut self,
        configure: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<ProfileStatus> {
        self.conn.execute_batch("SAVEPOINT configure_vault")?;
        let result = configure(self).and_then(|()| {
            let status = self.profile()?;
            self.conn.execute_batch("RELEASE configure_vault")?;
            Ok(status)
        });
        if result.is_err() {
            self.conn
                .execute_batch("ROLLBACK TO configure_vault; RELEASE configure_vault")?;
        }
        result
    }

    pub fn profile(&self) -> Result<ProfileStatus> {
        let profile = self
            .meta_get(PROFILE_KEY)?
            .and_then(|json| serde_json::from_str(&json).ok());
        let has_data: bool =
            self.conn
                .query_row("SELECT EXISTS (SELECT 1 FROM transactions)", [], |r| {
                    r.get(0)
                })?;
        Ok(ProfileStatus { profile, has_data })
    }

    pub fn save_profile(&mut self, profile: &Profile) -> Result<()> {
        if let Some(unknown) = profile
            .features
            .keys()
            .find(|k| !FEATURES.contains(&k.as_str()))
        {
            return invalid(format!("There is no feature called {unknown}."));
        }
        let json = serde_json::to_string(profile)
            .map_err(|e| crate::Error::Invalid(format!("The profile could not be saved: {e}")))?;
        self.meta_set(PROFILE_KEY, &json)
    }
}

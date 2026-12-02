//! Tax facts as saved by the owner, and the federal estimate and
//! owe-or-refund projection run on them.

use crate::{Error, Result, Vault};

const TAX_FACTS_KEY: &str = "tax_facts";

impl Vault {
    /// Federal tax facts as saved by the owner (the engine's `Assumptions`
    /// plus the people they refer to), or `None` before any are saved.
    pub fn tax_facts(&self) -> Result<Option<serde_json::Value>> {
        Ok(self
            .meta_get(TAX_FACTS_KEY)?
            .and_then(|json| serde_json::from_str(&json).ok()))
    }

    pub fn save_tax_facts(&mut self, facts: &serde_json::Value) -> Result<()> {
        self.meta_set(TAX_FACTS_KEY, &facts.to_string())
    }

    pub fn tax_projection(
        &self,
        facts: &serde_json::Value,
    ) -> Result<aureum_core::tax_projection::Projection> {
        let household = self.household()?;
        project(
            facts,
            household.state.as_deref(),
            household.state_tax_override_bps,
        )
    }
}

/// Runs the federal estimate on `{ "assumptions": ..., "people": [...] }`.
pub fn federal_estimate(facts: &serde_json::Value) -> Result<aureum_core::federal_tax::Report> {
    let assumptions: aureum_core::federal_tax::Assumptions = serde_json::from_value(
        facts.get("assumptions").cloned().unwrap_or_default(),
    )
    .map_err(|e| Error::Invalid(format!("The tax facts are not in the expected shape: {e}.")))?;
    let people: Vec<aureum_core::scenarios::Person> = serde_json::from_value(
        facts
            .get("people")
            .cloned()
            .unwrap_or_else(|| serde_json::json!([])),
    )
    .map_err(|e| {
        Error::Invalid(format!(
            "The people list is not in the expected shape: {e}."
        ))
    })?;
    aureum_core::federal_tax::estimate(&assumptions, &people)
        .map_err(|code| Error::Invalid(format!("The estimate could not run ({code}).")))
}

/// The owe-or-refund projection on the saved tax facts shape, which adds
/// `payments` and `state` to the federal estimate's input.
pub fn tax_projection(
    facts: &serde_json::Value,
) -> Result<aureum_core::tax_projection::Projection> {
    project(facts, None, None)
}

fn project(
    facts: &serde_json::Value,
    household_state: Option<&str>,
    override_bps: Option<u32>,
) -> Result<aureum_core::tax_projection::Projection> {
    let federal = federal_estimate(facts)?;
    let payments: aureum_core::tax_projection::Payments = serde_json::from_value(
        facts
            .get("payments")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({})),
    )
    .map_err(|e| Error::Invalid(format!("The payments are not in the expected shape: {e}.")))?;
    let people: Vec<aureum_core::scenarios::Person> = serde_json::from_value(
        facts
            .get("people")
            .cloned()
            .unwrap_or_else(|| serde_json::json!([])),
    )
    .map_err(|e| {
        Error::Invalid(format!(
            "The people list is not in the expected shape: {e}."
        ))
    })?;
    let state = match facts.get("state") {
        Some(value) => value.as_str(),
        None => household_state,
    };
    aureum_core::tax_projection::project_with_state_tax(
        &federal.assumptions,
        &people,
        &payments,
        state,
        override_bps,
    )
    .map_err(Error::Invalid)
}

import assert from "node:assert/strict";
import { test } from "node:test";
import { setFiling, withAge, type Facts } from "../src/tax-facts.ts";

const facts: Facts = {
  state: "virginia",
  payments: { federal_withholding: "123.45", virginia_estimates_paid: "67.89" },
  people: [{ id: "owner", name: "Test filer", age_months: 779 }],
  assumptions: {
    tax_year: 2026, rule_version: "us-federal-2026-v1", filing_status: "single",
    residency: "us_resident", deduction: "standard", full_year_facts: true, unsupported_effects: [],
    taxpayers: [{ person_id: "owner", age_65_or_older: false, blind: false, senior_ssn_eligible: null }],
  },
};

test("changing birth month updates age and retains state and payments", () => {
  const edited = withAge(facts, "owner", 780);
  assert.equal(edited.people[0].age_months, 780);
  assert.equal(edited.assumptions.taxpayers[0].age_65_or_older, true);
  assert.equal(edited.state, facts.state);
  assert.deepEqual(edited.payments, facts.payments);
});

test("joint and single filing edits retain state and payments", () => {
  const joint = setFiling(facts, "married_filing_jointly");
  assert.equal(joint.people.length, 2);
  assert.equal(joint.assumptions.filing_status, "married_filing_jointly");
  assert.equal(joint.state, facts.state);
  assert.deepEqual(joint.payments, facts.payments);
  assert.deepEqual(setFiling(joint, "single"), facts);
});

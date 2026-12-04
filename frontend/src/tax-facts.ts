export type Taxpayer = { person_id: string; age_65_or_older: boolean | null; blind: boolean | null; senior_ssn_eligible: boolean | null };
type Assumptions = {
  tax_year: number; rule_version: string; filing_status: string | null; residency: string | null; deduction: string | null;
  full_year_facts: boolean | null; unsupported_effects: string[] | null; taxpayers: Taxpayer[];
  [amount: string]: unknown;
};
type Person = { id: string; name: string; age_months: number };
export type Facts = { assumptions: Assumptions; people: Person[]; payments?: Record<string, string>; state?: string | null };

/** Sets a person's age at the end of the tax year and the over-65 flag that follows from it. */
export function withAge(f: Facts, id: string, ageMonths: number): Facts {
  const over65 = ageMonths >= 780;
  return {
    ...f,
    assumptions: {
      ...f.assumptions,
      taxpayers: f.assumptions.taxpayers.map(t => t.person_id === id
        ? { ...t, age_65_or_older: over65, senior_ssn_eligible: over65 ? (t.senior_ssn_eligible ?? true) : null }
        : t),
    },
    people: f.people.map(p => p.id === id ? { ...p, age_months: ageMonths } : p),
  };
}

export function setFiling(f: Facts, status: string): Facts {
  const joint = status === "married_filing_jointly";
  let people = f.people.slice(0, 1);
  let taxpayers = f.assumptions.taxpayers.slice(0, 1);
  if (joint) {
    const spouse = f.people[1] ?? { id: "spouse", name: "Spouse", age_months: f.people[0].age_months };
    people = [f.people[0], spouse];
    taxpayers = [taxpayers[0], f.assumptions.taxpayers[1] ?? { person_id: spouse.id, age_65_or_older: false, blind: false, senior_ssn_eligible: null }];
  }
  let next: Facts = { ...f, assumptions: { ...f.assumptions, filing_status: status, taxpayers }, people };
  for (const p of people) next = withAge(next, p.id, p.age_months);
  return next;
}

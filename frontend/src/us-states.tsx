import { input } from "./ui";

const STATES: Record<string, string> = {
  AL: "Alabama", AK: "Alaska", AZ: "Arizona", AR: "Arkansas",
  CA: "California", CO: "Colorado", CT: "Connecticut",
  DE: "Delaware", DC: "District of Columbia",
  FL: "Florida", GA: "Georgia", HI: "Hawaii",
  ID: "Idaho", IL: "Illinois", IN: "Indiana", IA: "Iowa",
  KS: "Kansas", KY: "Kentucky", LA: "Louisiana",
  ME: "Maine", MD: "Maryland", MA: "Massachusetts", MI: "Michigan",
  MN: "Minnesota", MS: "Mississippi", MO: "Missouri", MT: "Montana",
  NE: "Nebraska", NV: "Nevada", NH: "New Hampshire", NJ: "New Jersey",
  NM: "New Mexico", NY: "New York", NC: "North Carolina", ND: "North Dakota",
  OH: "Ohio", OK: "Oklahoma", OR: "Oregon", PA: "Pennsylvania",
  RI: "Rhode Island", SC: "South Carolina", SD: "South Dakota",
  TN: "Tennessee", TX: "Texas", UT: "Utah", VT: "Vermont", VA: "Virginia",
  WA: "Washington", WV: "West Virginia", WI: "Wisconsin", WY: "Wyoming",
};

export function stateName(code: string): string {
  return Object.hasOwn(STATES, code) ? STATES[code] : code;
}

export function stateCode(value: string | null | undefined): string {
  const code = value === "virginia" ? "VA" : value ?? "";
  return Object.hasOwn(STATES, code) ? code : "";
}

export function StateSelect({ value, onChange, emptyLabel }: {
  value: string | null | undefined; onChange: (code: string | null) => void; emptyLabel: string;
}) {
  return (
    <select className={input} value={stateCode(value)} onChange={e => onChange(e.target.value || null)}>
      <option value="">{emptyLabel}</option>
      {Object.entries(STATES).map(([code, name]) => <option key={code} value={code}>{name}</option>)}
    </select>
  );
}

export const RATE_HINT = "Leave blank for the state estimate. A custom percent applies to federal adjusted gross income and can include local taxes.";
export const RATE_ERROR = "Enter a rate from 0% to 100% with up to two decimal places.";

export function rateInBps(text: string): number | null {
  const value = text.trim();
  return /^(?:\d+(?:\.\d{0,2})?|\.\d{1,2})$/.test(value) && Number(value) <= 100
    ? Math.round(Number(value) * 100)
    : null;
}

import { createContext, useContext } from "react";
import type { Profile, ProfileStatus } from "./api";

/** Optional parts of the app. Switching one off only hides it; nothing is deleted. */
export type FeatureKey = "two_budgets" | "retirement" | "amazon" | "claude_handoff" | "guide";

export const FEATURES: { key: FeatureKey; label: string; about: string; startsOn: (p: Pick<Profile, "retired">) => boolean }[] = [
  { key: "two_budgets", label: "Everyday and Decum budgets", about: "The Two budgets tab, the January review and the Overview strip: everyday spending paid by recurring income, and a yearly Decum budget drawn from savings.", startsOn: p => p.retired },
  { key: "retirement", label: "Retirement planning", about: "The Retirement page (plans, RMDs, if one of us dies) and the Household summary.", startsOn: p => p.retired },
  { key: "amazon", label: "Amazon order split", about: "Load Amazon's order history on the Review page to split each card charge into its items.", startsOn: () => false },
  { key: "claude_handoff", label: "Copies for Claude", about: "Buttons that save figures and rows to Downloads for Claude to read, and load edits Claude saved there.", startsOn: () => false },
  { key: "guide", label: "Setup guide (AI)", about: "A guide that looks at summaries of your data and proposes categories, rules, expected payments and budgets for you to apply. Uses your own AI provider key.", startsOn: () => false },
];

export type Features = Record<FeatureKey, boolean>;

/** Every feature on: a vault set up before profiles existed keeps everything. */
export const ALL_ON = Object.fromEntries(FEATURES.map(f => [f.key, true])) as Features;

/** The switches a profile gives: its own choice where it made one, else the starting default. */
export function featuresOf(profile: Profile | null): Features {
  if (!profile) return ALL_ON;
  return Object.fromEntries(FEATURES.map(f => [f.key, profile.features[f.key] ?? f.startsOn(profile)])) as Features;
}

/** A new profile with every switch written out, so later default changes don't flip it. */
export function newProfile(retired: boolean): Profile {
  return { retired, features: Object.fromEntries(FEATURES.map(f => [f.key, f.startsOn({ retired })])) };
}

/** Whether to ask the first-run questions: a new vault with no profile and no transactions. Never for a read-only copy, which can't save the answers; it opens with every page so its data can be looked at. */
export function needsFirstRun(status: ProfileStatus, readOnly: boolean): boolean {
  return !readOnly && !status.profile && !status.has_data;
}

export const FeaturesContext = createContext<Features>(ALL_ON);
export const useFeature = (key: FeatureKey) => useContext(FeaturesContext)[key];

/** The saved profile (null for a vault set up before profiles) and a way to change it. */
export const ProfileContext = createContext<{ profile: Profile | null; save: (p: Profile) => Promise<void> }>({ profile: null, save: async () => {} });

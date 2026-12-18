// Centralized UI visibility flags for desktop surfaces.
// Keep underlying implementations, CLI/RPC, data, and safety guards intact so
// features under polish (such as Drove) can be re-enabled from one place.
export const UI_FEATURES = {
  drove: false,
};

export const DROVE_HIDDEN_SKILL_IDS = new Set([
  "drove",
  "drove-add",
  "drove-setup",
]);

export function isDroveSkillId(rawName) {
  const clean = String(rawName ?? "").trim().replace(/^[/\$]+/, "").toLowerCase();
  return DROVE_HIDDEN_SKILL_IDS.has(clean);
}

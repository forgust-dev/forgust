import i18next from "i18next";

// What the CI pages say outside a component: read as it is said, in the language chosen then.
const say = i18next.getFixedT(null, "ci");

/** A Forgust runner job's phases (`step`: the job's scripts), by kind. */
const KINDS = ["prepare", "image_pull", "container_start", "services", "cache_restore", "artifacts_download", "step", "cache_save", "artifacts_upload", "cleanup"] as const;
/** What each is called, in the language chosen as it is read. */
export const PHASE: Record<string, string> = Object.defineProperties({}, Object.fromEntries(KINDS.map((k) => [k, { enumerable: true, get: () => say(`phase.${k}`) }])));

/** What a phase is called: its step's name (a command as typed, without its "Run "), else its kind's. */
export function phaseLabel(kind: string, name?: string | null) {
  const step = kind === "step" ? name : undefined;
  return { label: step?.replace(/^Run /, "") || (PHASE[kind] ?? kind), command: !!step?.startsWith("Run ") };
}

/** Why a job failed, in words: the server's reason; one not in the catalog reads as-is. */
export const whyFailed = (reason: string) => i18next.t(`failure.${reason as "script_failure"}`, { defaultValue: reason.replaceAll("_", " ") });

/** A share in percent, its decimals as given: "84.40" is "84.40%", "84,40 %". */
export function share(n: string): string {
  const digits = n.split(".")[1]?.length ?? 0;
  return (Number(n) / 100).toLocaleString(i18next.language, { style: "percent", minimumFractionDigits: digits, maximumFractionDigits: digits, useGrouping: false });
}

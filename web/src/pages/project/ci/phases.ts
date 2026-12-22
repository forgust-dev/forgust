/** A Forgust runner job's phases, by kind (`step`: the job's scripts). */
export const PHASE: Record<string, string> = {
  prepare: "Prepare",
  image_pull: "Image pull",
  container_start: "Container start",
  services: "Services",
  cache_restore: "Restore cache",
  artifacts_download: "Download artifacts",
  step: "Steps",
  cache_save: "Save cache",
  artifacts_upload: "Upload artifacts",
  cleanup: "Clean up",
};

/** What a phase is called: its step's name (a command as typed, without its "Run "), else its kind's. */
export function phaseLabel(kind: string, name?: string | null) {
  const step = kind === "step" ? name : undefined;
  return { label: step?.replace(/^Run /, "") || (PHASE[kind] ?? kind), command: !!step?.startsWith("Run ") };
}

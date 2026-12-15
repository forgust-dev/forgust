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

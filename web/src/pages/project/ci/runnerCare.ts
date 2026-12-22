import { bytes, type S } from "../../../api/client";
import { percent } from "../../../components/numbers";

// What a runner needs its keeper to look at: the same words in the list (`short`) and on its page.

export type Care = { short: string; long: string };

const GB = 1024 ** 3;

/** Whether a disk is nearly full: under a tenth of it left, and less than a few jobs may fill. */
export const nearlyFull = (d: S["MachineDisk"]) => d.free_bytes < d.total_bytes / 10 && d.free_bytes < 50 * GB;

/** What a disk holds, in words: "jobs and caches". */
export function holds(d: S["MachineDisk"]): string {
  const known = ["jobs", "caches"].filter((h) => d.holds.includes(h));
  return known.length ? known.join(" and ") : "the runner's files";
}

/** What to say of a runner's release, which should be the server's. */
const RELEASE: Record<S["RunnerRelease"], { short: string; why: string } | null> = {
  current: null,
  older: { short: "Older than the server", why: "older than the server's. Upgrade the runner for the latest fixes." },
  expiring: { short: "Older than the server", why: "which the server's next minor release will refuse. Upgrade the runner." },
  unsupported: { short: "Refused by this server", why: "which this server refuses. Use the runner of the server's release." },
};

/** What to look at on a runner. */
export function runnerCare(r: S["RunnerDto"]): Care[] {
  const m = r.machine;
  if (!m) return [];
  const care: Care[] = [];
  const release = RELEASE[m.release];
  if (release) care.push({ short: release.short, long: `It runs release ${m.version || "?"}, ${release.why}` });
  // what its machine says is of now only while it is connected
  if (m.connected && m.resources) {
    for (const d of m.resources.disks.filter(nearlyFull))
      care.push({
        short: "Disk nearly full",
        long: `The disk with its ${holds(d)} is nearly full: ${bytes(d.free_bytes)} left of ${bytes(d.total_bytes)} (${percent(d.free_bytes, d.total_bytes)}). Jobs fail once it is.`,
      });
    const asked = (m.executors ?? []).reduce((n, e) => n + e.slots_total * (e.limits?.memory_bytes ?? 0), 0);
    if (asked > m.resources.memory_bytes)
      care.push({
        short: "More memory promised than it has",
        long: `Its jobs may use ${bytes(asked)} together, more than its ${bytes(m.resources.memory_bytes)} of memory: some may be stopped when all run at once. Give it fewer slots, or its jobs less memory.`,
      });
  }
  return care;
}

/** The same for a list: each short warning once, with all it stands for (two disks nearly full). */
export function careInShort(r: S["RunnerDto"]): Care[] {
  const said = new Map<string, string[]>();
  for (const c of runnerCare(r)) said.set(c.short, [...(said.get(c.short) ?? []), c.long]);
  return [...said].map(([short, long]) => ({ short, long: long.join("\n") }));
}

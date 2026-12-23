import i18next from "i18next";
import type { S } from "../../../api/client";
import { size } from "../../../words";
import { percent } from "../../../components/numbers";
import { share } from "./phases";

// What a runner needs its keeper to look at: the same words in the list (`short`) and on its page.

// read as it is said, in the language chosen then
const say = i18next.getFixedT(null, "ci");

export type Care = { short: string; long: string };

const GB = 1024 ** 3;

/** Whether a disk is nearly full: under a tenth of it left, and less than a few jobs may fill. */
export const nearlyFull = (d: S["MachineDisk"]) => d.free_bytes < d.total_bytes / 10 && d.free_bytes < 50 * GB;

/** What a disk holds, in words: "jobs and caches", "ses jobs et ses caches". */
export function holds(d: S["MachineDisk"]): string {
  const [jobs, caches] = ["jobs", "caches"].map((h) => d.holds.includes(h));
  return say(jobs && caches ? "holds.both" : jobs ? "holds.jobs" : caches ? "holds.caches" : "holds.files");
}

/** What to say of a runner's release, which should be the server's: the keys of its words. */
const RELEASE: { [R in S["RunnerRelease"]]: { short: "older_short" | "unsupported_short"; long: Exclude<R, "current"> } | null } = {
  current: null,
  older: { short: "older_short", long: "older" },
  expiring: { short: "older_short", long: "expiring" },
  unsupported: { short: "unsupported_short", long: "unsupported" },
};

/** What to look at on a runner. */
export function runnerCare(r: S["RunnerDto"]): Care[] {
  const m = r.machine;
  if (!m) return [];
  const care: Care[] = [];
  const release = RELEASE[m.release];
  if (release) care.push({ short: say(`care.${release.short}`), long: say(`care.${release.long}`, { version: m.version || "?" }) });
  // what its machine says is of now only while it is connected
  if (m.connected && m.resources) {
    for (const d of m.resources.disks.filter(nearlyFull))
      care.push({
        short: say("care.disk_short"),
        long: say("care.disk", { what: holds(d), free: size(d.free_bytes), total: size(d.total_bytes), share: share(percent(d.free_bytes, d.total_bytes).replace("%", "")) }),
      });
    const asked = (m.executors ?? []).reduce((n, e) => n + e.slots_total * (e.limits?.memory_bytes ?? 0), 0);
    if (asked > m.resources.memory_bytes)
      care.push({
        short: say("care.memory_short"),
        long: say("care.memory", { asked: size(asked), has: size(m.resources.memory_bytes) }),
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

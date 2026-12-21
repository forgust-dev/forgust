import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { api, listAnd, timeAgo, type S } from "../api/client";
import { about, auditSentence, RIGHT } from "./auditWords";
import { Empty, Pager, Q } from "./ui";

type Ev = S["AuditEvent"];
/** A row: an event, or an administrator's rights used in one place within one hour
 *  (`admin_bypass`: each page they open there can add one), newest first. */
type Row = { e: Ev; more: Ev[] };

function rows(events: Ev[]): Row[] {
  const out: Row[] = [];
  const open = new Map<string, Row>();
  for (const e of events) {
    if (e.action !== "admin_bypass") {
      out.push({ e, more: [] });
      continue;
    }
    const hour = new Date(e.created_at);
    hour.setMinutes(0, 0, 0);
    const key = `${e.principal_id} ${e.target_type} ${e.target_id} ${hour.getTime()}`;
    const row = open.get(key);
    if (row) row.more.push(e);
    else {
      const r = { e, more: [] };
      open.set(key, r);
      out.push(r);
    }
  }
  return out;
}

const clock = (ts: string) => new Date(ts).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });

/** An administrator's rights used several times in a place within the hour, in one line. */
function Rights({ r, where }: { r: Row; where: boolean }) {
  const all = [r.e, ...r.more];
  const rights = [...new Set(all.map((e) => RIGHT[String((e.details as Record<string, unknown>).action)] ?? String((e.details as Record<string, unknown>).action)))];
  const who = r.e.principal_name ? <strong>{r.e.principal_name}</strong> : "An administrator";
  return (
    <>
      {who} used administrator rights{where ? <> in {about(r.e)}</> : null}: {listAnd(rights)} · {all.length} times between {clock(r.more[r.more.length - 1].created_at)} and{" "}
      {clock(r.e.created_at)}
    </>
  );
}

/**
 * The audit events at `path`, newest first, `perPage` at a time (what the endpoint
 * returns per call; it pages with `before=<id>`), each in a sentence. `target`: the list
 * mixes projects and groups (the admin's), so each says which one it is about.
 */
export function AuditEvents({ path, perPage, target = false }: { path: string; perPage: number; target?: boolean }) {
  // the `before` cursor of each page shown so far, the first page having none
  const [cursors, setCursors] = useState<(number | undefined)[]>([undefined]);
  const before = cursors[cursors.length - 1];
  const q = useQuery({
    queryKey: ["audit", path, before],
    queryFn: () => api.get<Ev[]>(before == null ? path : `${path}?before=${before}`),
  });
  const page = cursors.length;
  const older = () => {
    const last = q.data?.at(-1);
    if (last) setCursors((c) => [...c, last.id]);
  };
  return (
    <div className="stack">
      <Q q={q}>
        {(events) =>
          events.length === 0 ? (
            <Empty>{page === 1 ? "No events." : "No older events."}</Empty>
          ) : (
            <div className="list">
              {rows(events).map((r) => (
                <div className="item small" key={r.e.id}>
                  {/* the event's name for whoever looks it up in the catalogue */}
                  <span className="grow" title={r.e.action}>
                    {r.more.length > 0 ? <Rights r={r} where={target} /> : auditSentence(r.e, target)}
                  </span>
                  <span className="faint nowrap" title={`${new Date(r.e.created_at).toLocaleString()}${r.e.ip ? ` · from ${r.e.ip}` : ""}`}>
                    {timeAgo(r.e.created_at)}
                  </span>
                </div>
              ))}
            </div>
          )
        }
      </Q>
      <Pager page={page} count={q.data?.length ?? 0} perPage={perPage} onPage={(n) => (n < page ? setCursors((c) => c.slice(0, n)) : older())} labels={["Newer", "Older"]} />
    </div>
  );
}

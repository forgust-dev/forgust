import { Fragment, useState, type ReactNode } from "react";
import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { api, type S } from "../api/client";
import { ago, listed, moment } from "../words";
import { about, AuditSentence, rightWord } from "./auditWords";
import { Empty, Pager, Q, When } from "./ui";

type Ev = S["AuditEvent"];
/** A row: an event, or several alike within one clock hour, newest first: an administrator's
 *  rights used in one place (`admin_bypass`: each page they open there can add one), or the
 *  sessions that ended on their own the same way (`session_expired`: dozens when many sat idle). */
type Row = { e: Ev; more: Ev[] };

const detail = (e: Ev, k: string) => String((e.details as Record<string, unknown>)[k] ?? "");

/** What makes events one row, or null for one alone. */
function together(e: Ev): string | null {
  if (e.action === "admin_bypass") return `${e.action} ${e.principal_id} ${e.target_type} ${e.target_id}`;
  if (e.action === "session_expired") return `${e.action} ${detail(e, "reason")}`;
  return null;
}

function rows(events: Ev[]): Row[] {
  const out: Row[] = [];
  const open = new Map<string, Row>();
  for (const e of events) {
    const alike = together(e);
    if (alike == null) {
      out.push({ e, more: [] });
      continue;
    }
    const hour = new Date(e.created_at);
    hour.setMinutes(0, 0, 0);
    const key = `${alike} ${hour.getTime()}`;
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

/** An hour as the reader writes it, "08:35 AM" kept on one line. */
const clock = (ts: string) => {
  const lng = i18next.language;
  const own = navigator.languages.find((l) => l === lng || l.startsWith(`${lng}-`)) ?? lng;
  return new Date(ts).toLocaleTimeString(own, { hour: "2-digit", minute: "2-digit" }).replace(/ /g, "\u00a0");
};

/** When a row's events happened: all `at` one minute (01:08), or `between` two (01:08 and 01:52). */
function span(r: Row) {
  const first = clock(r.more[r.more.length - 1].created_at);
  const last = clock(r.e.created_at);
  return { when: first === last ? ("at" as const) : ("between" as const), first, last };
}

/** Nodes as a sentence lists them: "a, b and c". */
function And({ nodes }: { nodes: ReactNode[] }) {
  const { t } = useTranslation("audit");
  const row = (xs: ReactNode[]) =>
    xs.map((x, i) => (
      <Fragment key={i}>
        {i > 0 && ", "}
        {x}
      </Fragment>
    ));
  if (nodes.length < 2) return <>{nodes}</>;
  return <Trans t={t} i18nKey="and" components={{ list: <>{row(nodes.slice(0, -1))}</>, last: <>{nodes.at(-1)}</> }} />;
}

/** An administrator's rights used several times in a place within the hour, in one line. */
function Rights({ r, where }: { r: Row; where: boolean }) {
  const { t } = useTranslation("audit");
  const all = [r.e, ...r.more];
  const rights = [...new Set(all.map((e) => rightWord(detail(e, "action"))))];
  const { when, first, last } = span(r);
  return (
    <Trans
      t={t}
      i18nKey={`rights.${when}`}
      count={all.length}
      values={{ rights: listed(rights), first, last }}
      components={{
        who: <>{r.e.principal_name ? <strong>{r.e.principal_name}</strong> : t("who.administrator")}</>,
        in: <When on={where} />,
        about: <>{about(r.e)}</>,
      }}
    />
  );
}

/** Sessions that ended on their own the same way within the hour, in one line: whose, three
 *  named and the others counted. */
function Expired({ r }: { r: Row }) {
  const { t } = useTranslation("audit");
  const all = [r.e, ...r.more];
  const whose: Ev[] = [];
  for (const e of all) if (!whose.some((w) => w.target_type === e.target_type && w.target_id === e.target_id)) whose.push(e);
  const named = whose.slice(0, whose.length > 4 ? 3 : 4).map((e) => about(e));
  if (whose.length > named.length) named.push(t("others", { count: whose.length - named.length }));
  const { when, first, last } = span(r);
  const why = detail(r.e, "reason") === "idle" ? "idle" : "limit";
  return <Trans t={t} i18nKey={`ended.${why}_${when}`} count={all.length} values={{ first, last }} components={{ whose: <And nodes={named} /> }} />;
}

/**
 * The audit events at `path`, newest first, `perPage` at a time (what the endpoint
 * returns per call; it pages with `before=<id>`), each in a sentence. `target`: the list
 * mixes projects and groups (the admin's), so each says which one it is about.
 */
export function AuditEvents({ path, perPage, target = false }: { path: string; perPage: number; target?: boolean }) {
  const { t } = useTranslation(["audit", "common"]);
  // the `before` cursor of each page shown so far, the first page having none
  const [cursors, setCursors] = useState<(number | undefined)[]>([undefined]);
  const before = cursors[cursors.length - 1];
  const q = useQuery({
    queryKey: ["audit", path, before],
    queryFn: () => api.get<Ev[]>(before == null ? path : `${path}?before=${before}`),
    placeholderData: keepPreviousData,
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
            <Empty>{t(page === 1 ? "list.none" : "list.none_older")}</Empty>
          ) : (
            <div className="list">
              {rows(events).map((r) => (
                <div className="item small" key={r.e.id}>
                  {/* the event's name for whoever looks it up in the catalogue */}
                  <span className="grow" title={r.e.action}>
                    {r.more.length === 0 ? <AuditSentence e={r.e} where={target} /> : r.e.action === "session_expired" ? <Expired r={r} /> : <Rights r={r} where={target} />}
                  </span>
                  <span className="faint nowrap" title={r.e.ip ? t("list.when_from", { when: moment(r.e.created_at), ip: r.e.ip }) : moment(r.e.created_at)}>
                    {ago(r.e.created_at)}
                  </span>
                </div>
              ))}
            </div>
          )
        }
      </Q>
      <Pager q={q} page={page} count={q.data?.length ?? 0} perPage={perPage} onPage={(n) => (n < page ? setCursors((c) => c.slice(0, n)) : older())} labels={[t("common:pager.newer"), t("common:pager.older")]} />
    </div>
  );
}

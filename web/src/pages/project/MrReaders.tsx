import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { Boxes, CircleAlert } from "lucide-react";
import { api, plural, qs, type S } from "../../api/client";
import { PathCode } from "../../components/ui";
import { blockTitle, whoKnows } from "./blocks";
import { contractElement } from "./mapWords";
import { useMrAct, useMrBlocks, useMrCodeOwners } from "./mrQueries";
import type { Ctx } from "./Project";

/** The rows shown, the others counted: the server names who to ask for the first blocks only. */
const SHOWN = 8;

type ReaderRow = { id: string; reader?: S["MrReader"]; k: S["MapContractChange"] };

/** While it is open, a row a block and a contract's file it reads that the merge request takes
 *  something from: the file, an operation, a type. Not its migrations: the block named with them
 *  runs them, nothing tells who reads the tables. */
function readerRows(m: S["MrDetail"], mb: S["MrBlocks"] | undefined): ReaderRow[] {
  if (m.state !== "opened" || !mb?.changes) return [];
  return mb.changes.contracts
    .filter((k) => k.how === "removed" || k.removed.length > 0 || k.more_removed > 0)
    .flatMap((k) => k.readers.map((id) => ({ id, reader: mb.readers.find((r) => r.block.id === id), k })));
}

/** How many blocks read a contract's file the open merge request takes something from. */
export function useReadersCount(ctx: Ctx, m: S["MrDetail"]): number {
  const q = useMrBlocks(ctx, m);
  return new Set(readerRows(m, q.data).map((r) => r.id)).size;
}

/** What the file loses: itself, or its first element named and how many more. */
function lost(k: S["MapContractChange"]): ReactNode {
  if (k.how === "removed") return "which this removes";
  const [first, ...rest] = k.removed;
  if (!first) return <>which loses {plural(k.more_removed, "element")}</>;
  const more = rest.length + k.more_removed;
  return (
    <>
      which loses {contractElement(first, k.kind)}
      {more > 0 && ` and ${more} more`}
    </>
  );
}

/** On an open merge request's overview, the blocks that read a contract's file it takes something
 *  from, a row each file: what the file loses, who knows the block, and asking them to review (each
 *  person once, and not those the Blocks or Code owners fact offers). Nothing when no other block
 *  reads what it removes. */
export function ReadersCard({ ctx, m }: { ctx: Ctx; m: S["MrDetail"] }) {
  const q = useMrBlocks(ctx, m);
  const co = useMrCodeOwners(ctx, m.iid);
  const act = useMrAct(ctx, m.iid);
  const mb = q.data;
  const rows = readerRows(m, mb);
  if (!mb || rows.length === 0) return null;
  const smart = (extra: Record<string, string>) => `${ctx.web}/-/smart_view${qs({ mr: m.iid, ...extra })}`;
  const changed = new Set(mb.blocks.map((t) => t.block.id));
  const shown = rows.slice(0, SHOWN);
  const owners = co.data?.sections.length ? co.data.suggested_reviewers : [];
  const offered = new Set([...mb.suggested_reviewers, ...owners].map((u) => u.id));
  const asks = shown.map((r) => (r.reader?.suggested_reviewers ?? []).filter((u) => !offered.has(u.id) && !!offered.add(u.id)));
  const ask = (ids: number[]) =>
    act(() => api.put(`/projects/${ctx.p.id}/merge_requests/${m.iid}`, { reviewer_ids: [...m.reviewers.map((r) => r.id), ...ids] }), "Asked to review");
  return (
    <section id="mr-readers" className="card mr-readers" aria-label="Read by other blocks">
      <header className="row wrap" style={{ gap: 8 }}>
        <Boxes size={16} aria-hidden />
        <strong>Read by other blocks</strong>
        <span className="muted small">what this removes may break them</span>
        <Link className="small" to={smart({})}>
          See them in the Smart View
        </Link>
      </header>
      <ul>
        {shown.map((r, i) => {
          const b = r.reader?.block;
          const who = b ? whoKnows(b, 2) : [];
          const also = changed.has(r.id);
          return (
            <li key={`${r.k.path} ${r.id}`}>
              <CircleAlert size={15} role="img" aria-label="Needs care:" />
              <div className="grow">
                <div>
                  <Link to={smart({ block: r.id })}>{b ? blockTitle(b) : r.id}</Link> reads <PathCode text={r.k.path} />, {lost(r.k)}.
                </div>
                {(who.length > 0 || also) && (
                  <div className="small faint">
                    {[who.length > 0 && `Known by ${who.join(", ")}`, also && "this changes it too"].filter(Boolean).join(" · ")}
                  </div>
                )}
              </div>
              {m.can_edit && asks[i].length > 0 && (
                <button className="btn small" onClick={() => ask(asks[i].map((u) => u.id))}>
                  Ask {asks[i].map((u) => `@${u.username}`).join(", ")} to review
                </button>
              )}
            </li>
          );
        })}
      </ul>
      {rows.length > shown.length && <span className="small faint">and {rows.length - shown.length} more</span>}
    </section>
  );
}

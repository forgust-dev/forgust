import { Trans, useTranslation } from "react-i18next";
import { CircleAlert } from "lucide-react";
import type { S } from "../../api/client";
import { Avatar, StateBadge } from "../../components/ui";
import { BlockName, Faces } from "./blockMark";
import { blockTitle, experts, firstName, isWhole } from "./blocks";
import { andSome } from "./mapWords";
import { FactWords, type To } from "./MrSmartCard";
import type { MrSmart } from "./mrSmart";

// What a merge request does to the blocks of the Smart View, in a line: in the list, and in its diff.
// Worked out in mrSmart.ts, as its page's card: they say the same.

type Block = S["MapBlock"];

/** The first of them, and how many more. */
function First({ blocks, to }: { blocks: Block[]; to: To }) {
  const { t } = useTranslation("mergeRequests");
  const [b, ...more] = blocks;
  return (
    <>
      <BlockName b={b} to={to(b.id)} />
      {more.length > 0 && (
        <span className="tab-count" title={t("line.more", { list: more.map(blockTitle).join(", ") })}>
          +{more.length}
        </span>
      )}
    </>
  );
}

/** In the list: the block it changes most, what it may break, what goes and what comes. Nothing of the
 *  whole repository's block, which every merge request changes. */
export function SmartLine({ s, to }: { s: MrSmart; to: To }) {
  const { t } = useTranslation("mergeRequests");
  const come = s.changes?.blocks_added ?? [];
  const gone = s.changes?.blocks_removed ?? [];
  const changed = s.changed.map((x) => x.block).filter((b) => !isWhole(b) && !come.some((c) => c.id === b.id));
  if (!changed.length && !s.alerts.length && !come.length && !gone.length) return null;
  return (
    <span className="mr-line">
      {changed.length > 0 && (
        <span className="mr-line-part">
          <First blocks={changed} to={to} />
        </span>
      )}
      {s.alerts.map((a) => (
        <StateBadge key={a.kind} tone="warn" icon={CircleAlert}>
          <FactWords f={a} max={1} to={to} />
        </StateBadge>
      ))}
      {gone.length > 0 && (
        <span className="mr-line-part">
          <b className="danger-text">{t("line.removes")}</b>
          <First blocks={gone} to={to} />
        </span>
      )}
      {come.length > 0 && (
        <span className="mr-line-part">
          <b className="ok-text">{t("line.new")}</b>
          <First blocks={come} to={to} />
        </span>
      )}
    </span>
  );
}

/** In the diff, under what a contract loses: who still reads it, and who knows them. */
export function StillRead({ blocks, to }: { blocks: Block[]; to: To }) {
  const { t } = useTranslation("mergeRequests");
  const who = blocks.flatMap((b) => experts(b, 1)).filter((p, i, all) => all.findIndex((x) => x.name === p.name) === i);
  return (
    <div className="diff-said">
      <CircleAlert size={16} aria-hidden />
      <p>
        <Trans
          t={t}
          i18nKey="line.still"
          count={blocks.length}
          components={{
            names: (
              <>
                {andSome(
                  blocks.map((b) => <BlockName key={b.id} b={b} to={to(b.id)} />),
                  3,
                )}
              </>
            ),
            b: <strong />,
          }}
        />
      </p>
      {who.length === 1 ? (
        <span className="diff-said-who">
          <Avatar name={who[0].name} username={who[0].username} />
          {t("line.knows", { name: firstName(who[0].name) })}
        </span>
      ) : (
        <Faces people={who.slice(0, 3)} />
      )}
    </div>
  );
}

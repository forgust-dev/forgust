/* What a merge does to the other open merge requests: said by whatever button merges it. */
import { Link } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import type { S } from "../../api/client";
import { FileNames, andSome } from "./mapWords";
import type { Ctx } from "./Project";

/** The ones it puts in conflict, each fine until then, and over which files. */
export function ClashWords({ ctx, iid, clashes }: { ctx: Ctx; iid: number; clashes: S["GraphConflict"][] }) {
  const { t } = useTranslation("mergeRequests");
  const others = clashes.flatMap((c) => c.iids.filter((n) => n !== iid));
  const files = [...new Set(clashes.flatMap((c) => c.files))];
  const link = (n: number) => (
    <Link key={n} to={`${ctx.web}/-/merge_requests/${n}`}>
      !{n}
    </Link>
  );
  return (
    <span title={files.join("\n")}>
      <Trans t={t} i18nKey="ready.clash" count={clashes.length} components={{ mrs: <>{andSome(others.map(link), 3)}</>, files: <FileNames of={files} /> }} />
    </span>
  );
}

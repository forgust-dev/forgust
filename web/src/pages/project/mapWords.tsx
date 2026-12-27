import type { ReactNode } from "react";
import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { Link } from "react-router-dom";
import type { S } from "../../api/client";

/** What a contract's types are called: an OpenAPI description's schemas; a `.proto`'s messages
 *  and enums, a GraphQL schema's types (`map.schema`, `map.type` in the catalog). */
export const TYPES_WORD: Record<S["MapContractKind"], "schema" | "type"> = { openapi: "schema", proto: "type", graphql: "type" };

/** Words as a sentence lists them: "a, b and c". */
export const andList = (items: ReactNode[]) => {
  // what stands between the last two: " and "
  const and = i18next.t("and", { list: "", last: "" });
  return items.map((n, i) => (
    <span key={i}>
      {i > 0 && (i === items.length - 1 ? and : ", ")}
      {n}
    </span>
  ));
};

/** The same, `max` of them at most and the others counted: "a, b and 2 more"; `more`, those there are
 *  beside `items`. */
export const andSome = (items: ReactNode[], max: number, more = 0) => {
  const others = Math.max(0, items.length - max) + more;
  return andList(others ? [...items.slice(0, max), i18next.getFixedT(null, "mergeRequests")("map.more", { count: others })] : items);
};

/** Files as a sentence names them, by their last names: three at most, else two and how many more. */
export function FileNames({ of }: { of: string[] }) {
  const { t } = useTranslation();
  const names = shortest(of);
  const shown = names.length > 3 ? 2 : names.length;
  const more = names.length - shown;
  return (
    <>
      {andList([
        ...names.slice(0, shown).map((n) => (
          <span key={n} className="mono">
            {n}
          </span>
        )),
        ...(more ? [t("more_files", { count: more })] : []),
      ])}
    </>
  );
}

/** Files by their last names, as much of their paths as tells them apart. */
export function shortest(files: string[]): string[] {
  const parts = files.map((f) => f.split("/"));
  for (let n = 1; ; n++) {
    const names = parts.map((p) => p.slice(-n).join("/"));
    if (new Set(names).size === files.length || parts.every((p) => p.length <= n)) return names;
  }
}

/** Why there is no map: what is wrong in its assay.toml (`file`), as the server says it. */
export function NoMap({ why, file }: { why: string; file: string }) {
  const { t } = useTranslation("mergeRequests");
  return (
    <Trans
      t={t}
      i18nKey="map.error"
      components={{ a: <Link to={file} />, why: <>{why.replace(/^assay\.toml: /, "").split("`").map((words, i) => (i % 2 ? <code key={i}>{words}</code> : words))}</> }}
    />
  );
}

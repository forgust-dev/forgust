import type { ReactNode } from "react";
import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { Link } from "react-router-dom";
import type { S } from "../../api/client";
import { listed } from "../../words";
import { kindWord } from "./blockMark";
import { linkVerb } from "./blocks";
import { chapterTitle } from "./mapHistory";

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

/** Names in a line: `a, b and c`; past `max`, `a, b, c and 9 more`. */
const names = (list: string[], max = 6) => (list.length > max ? say("history.names_more", { names: list.slice(0, max - 1).join(", "), count: list.length - max + 1 }) : listed(list));
// read as it is said, in the language chosen then: what shows it calls `useTranslation`
const say = i18next.getFixedT(null, "smartView");

/** What a commit changed to the map, in words: the blocks that came or went together in a line, and
 *  the links of a block that came or went alike (an image built from the whole repository's).
 *  `name`: what a block is called, by its id. */
export function changeLines(ch: S["ChapterChanges"], name: (id: string) => string): string[] {
  // a block it added, as the map has it; one it removed, as the chapter knew it
  const blocks = (did: "adds" | "removes", list: S["ChapterBlock"][], call: (b: S["ChapterBlock"]) => string) =>
    list.length === 1
      ? [say(`history.${did}`, { name: call(list[0]), kind: kindWord(list[0].kind) })]
      : list.length
        ? [say(`history.${did}_many`, { count: list.length, names: names(list.map(call)) })]
        : [];
  const out = [
    ...blocks("adds", ch.blocks_added, (b) => name(b.id)),
    ...blocks("removes", ch.blocks_removed, chapterTitle),
    ...ch.blocks_renamed.map((r) => say("history.renames", { from: chapterTitle(r.from), to: chapterTitle(r.to) })),
    ...ch.kinds_changed.map((k) => say("history.kind", { name: name(k.id), from: kindWord(k.from), to: kindWord(k.to) })),
  ];
  const links = (list: S["MapLink"][], now: boolean) => {
    const alike = new Map<string, S["MapLink"][]>();
    for (const l of list) alike.set(`${l.from} ${l.kind}`, [...(alike.get(`${l.from} ${l.kind}`) ?? []), l]);
    for (const [first, ...more] of alike.values()) {
      out.push(say("tip.link", { from: name(first.from), verb: linkVerb(first.kind, now ? "now" : "gone"), to: names([first, ...more].map((l) => name(l.to))) }));
    }
  };
  links(ch.links_added, true);
  links(ch.links_removed, false);
  return out;
}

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

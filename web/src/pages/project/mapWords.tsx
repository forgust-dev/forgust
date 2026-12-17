import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import type { S } from "../../api/client";

/** What a contract's types are called: an OpenAPI description's schemas; a `.proto`'s messages
 *  and enums, a GraphQL schema's types. */
export const TYPES_WORD: Record<S["MapContractKind"], string> = { openapi: "schema", proto: "type", graphql: "type" };

/** Words as a sentence lists them: "a, b and c". */
export const andList = (items: ReactNode[]) =>
  items.map((n, i) => (
    <span key={i}>
      {i > 0 && (i === items.length - 1 ? " and " : ", ")}
      {n}
    </span>
  ));

/** The same, `max` of them at most and the others counted: "a, b and 2 more"; `more`, those there are
 *  beside `items`. */
export const andSome = (items: ReactNode[], max: number, more = 0) => {
  const others = Math.max(0, items.length - max) + more;
  return andList(others ? [...items.slice(0, max), `${others} more`] : items);
};

/** Why there is no map: what is wrong in its assay.toml (`file`), as the server says it. */
export const NoMap = ({ why, file }: { why: string; file: string }) => (
  <>
    <Link to={file}>assay.toml</Link> has an error, so nothing is mapped until it is fixed:{" "}
    {why.replace(/^assay\.toml: /, "").split("`").map((words, i) => (i % 2 ? <code key={i}>{words}</code> : words))}
  </>
);

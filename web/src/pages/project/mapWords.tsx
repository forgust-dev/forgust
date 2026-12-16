import type { ReactNode } from "react";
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

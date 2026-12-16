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

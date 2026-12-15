import type { ReactNode } from "react";
import type { S } from "../../api/client";
import { PathCode } from "../../components/ui";

/** What a contract's types are called: an OpenAPI description's schemas; a `.proto`'s messages
 *  and enums, a GraphQL schema's types. */
export const TYPES_WORD: Record<S["MapContractKind"], string> = { openapi: "schema", proto: "type", graphql: "type" };

/** An element of a contract, named: `GET /pets`, `rpc Payments.Charge`, the schema `Pet`, the
 *  type `Order.Line`, the field `Pet.name`. */
export function contractElement(e: S["MapContractElement"], of: S["MapContractKind"]): ReactNode {
  if (e.kind === "operation") return <PathCode text={e.name} />;
  // a narrow column breaks a nested name after its dots, never inside a field's number
  const name = (e.schema ? `${e.schema}.${e.name}` : e.name).replace(" = ", " = ");
  return (
    <>
      the {e.kind === "schema" ? TYPES_WORD[of] : e.kind} <PathCode text={name} at="." />
    </>
  );
}

/** Words as a sentence lists them: "a, b and c". */
export const andList = (items: ReactNode[]) =>
  items.map((n, i) => (
    <span key={i}>
      {i > 0 && (i === items.length - 1 ? " and " : ", ")}
      {n}
    </span>
  ));

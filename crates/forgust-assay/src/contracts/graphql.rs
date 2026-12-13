//! The elements of a GraphQL schema: the fields of its root types as operations (`query orders`,
//! `mutation refund`: whatever the root types are named), its other types (objects, interfaces,
//! inputs, enums, unions, scalars), their fields and its enums' values. What a file extends
//! (`extend type Query`) counts as what it declares. A document of operations alone, a client's
//! queries, is no schema. Arguments, directives, a field's type and a union's members are not
//! compared. A root type whose `schema { }` is in another file is told as any type.

use std::collections::BTreeSet;

use apollo_parser::Parser;
use apollo_parser::cst::{self, CstNode, Definition};

use super::line_of;
use crate::{Element, ElementKind};

/// How deep the parser goes: a schema's types nest a few levels; past this, the file is not read.
const MAX_DEPTH: usize = 200;

/// The elements of a GraphQL document's text; none when it is no schema (it declares no type) or
/// declares nothing to compare; or why a schema could not be read. A client's operations that do
/// not parse are no schema either: said of no file.
pub(super) fn read(text: &str) -> Result<Option<BTreeSet<Element>>, String> {
    let tree = Parser::new(text).recursion_limit(MAX_DEPTH).parse();
    let doc = tree.document();
    if !doc.definitions().any(|d| declares(&d)) {
        return Ok(None);
    }
    if let Some(e) = tree.errors().next() {
        return Err(format!("does not parse: {} (line {})", e.message(), line_of(text, e.index())));
    }
    // the operations' root types: as the schema names them, else by their usual names
    let mut roots = [("query", "Query".to_string()), ("mutation", "Mutation".to_string()), ("subscription", "Subscription".to_string())];
    for d in doc.definitions() {
        let named = match &d {
            Definition::SchemaDefinition(s) => s.root_operation_type_definitions(),
            Definition::SchemaExtension(s) => s.root_operation_type_definitions(),
            _ => continue,
        };
        for r in named {
            let op = r.operation_type().map(|o| o.syntax().text().to_string()).unwrap_or_default();
            if let Some(root) = roots.iter_mut().find(|(o, _)| *o == op) {
                root.1 = name(r.named_type().and_then(|t| t.name()));
            }
        }
    }
    let root = |ty: &str| roots.iter().find(|(_, t)| t == ty).map(|(op, _)| *op);
    let mut out = BTreeSet::new();
    let mut add = |kind, schema: Option<&str>, name: String| {
        if !name.is_empty() {
            out.insert(Element { kind, schema: schema.map(str::to_string), name });
        }
    };
    for d in doc.definitions() {
        // a type's name, whether the file declares it (else extends it), its fields and values
        let (ty, declared, fields, values): (String, bool, Vec<String>, Vec<String>) = match &d {
            Definition::ObjectTypeDefinition(t) => (name(t.name()), true, fields(t.fields_definition()), vec![]),
            Definition::ObjectTypeExtension(t) => (name(t.name()), false, fields(t.fields_definition()), vec![]),
            Definition::InterfaceTypeDefinition(t) => (name(t.name()), true, fields(t.fields_definition()), vec![]),
            Definition::InterfaceTypeExtension(t) => (name(t.name()), false, fields(t.fields_definition()), vec![]),
            Definition::InputObjectTypeDefinition(t) => (name(t.name()), true, inputs(t.input_fields_definition()), vec![]),
            Definition::InputObjectTypeExtension(t) => (name(t.name()), false, inputs(t.input_fields_definition()), vec![]),
            Definition::EnumTypeDefinition(t) => (name(t.name()), true, vec![], values(t.enum_values_definition())),
            Definition::EnumTypeExtension(t) => (name(t.name()), false, vec![], values(t.enum_values_definition())),
            Definition::UnionTypeDefinition(t) => (name(t.name()), true, vec![], vec![]),
            Definition::ScalarTypeDefinition(t) => (name(t.name()), true, vec![], vec![]),
            _ => continue,
        };
        // a root's fields are the operations; an interface or an input is never a root
        let op = match &d {
            Definition::ObjectTypeDefinition(_) | Definition::ObjectTypeExtension(_) => root(&ty),
            _ => None,
        };
        if let Some(op) = op {
            for f in fields {
                add(ElementKind::Operation, None, format!("{op} {f}"));
            }
            continue;
        }
        if declared {
            add(ElementKind::Schema, None, ty.clone());
        }
        for f in fields {
            add(ElementKind::Field, Some(&ty), f);
        }
        for v in values {
            add(ElementKind::Value, Some(&ty), v);
        }
    }
    Ok((!out.is_empty()).then_some(out))
}

/// Whether a definition is a schema's: a type, a directive, the schema itself, or what extends
/// them; not an operation or a fragment.
fn declares(d: &Definition) -> bool {
    !matches!(d, Definition::OperationDefinition(_) | Definition::FragmentDefinition(_))
}

fn name(n: Option<cst::Name>) -> String {
    n.map(|n| n.text().to_string()).unwrap_or_default()
}

fn fields(d: Option<cst::FieldsDefinition>) -> Vec<String> {
    d.into_iter().flat_map(|d| d.field_definitions()).map(|f| name(f.name())).collect()
}

fn inputs(d: Option<cst::InputFieldsDefinition>) -> Vec<String> {
    d.into_iter().flat_map(|d| d.input_value_definitions()).map(|f| name(f.name())).collect()
}

fn values(d: Option<cst::EnumValuesDefinition>) -> Vec<String> {
    d.into_iter().flat_map(|d| d.enum_value_definitions()).map(|v| name(v.enum_value().and_then(|e| e.name()))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(text: &str) -> Vec<String> {
        read(text)
            .unwrap()
            .unwrap()
            .iter()
            .map(|e| {
                let word = match e.kind {
                    ElementKind::Operation => "",
                    ElementKind::Schema => "type ",
                    ElementKind::Field => "field ",
                    ElementKind::Value => "value ",
                };
                match &e.schema {
                    Some(s) => format!("{word}{s}.{}", e.name),
                    None => format!("{word}{}", e.name),
                }
            })
            .collect()
    }

    #[test]
    fn reads_the_operations_types_fields_and_values_of_a_schema() {
        let text = r#"
            "The shop's API"
            schema { query: ShopQuery mutation: ShopMutation }
            directive @auth(role: Role!) repeatable on FIELD_DEFINITION

            type ShopQuery {
              "One order"
              order(id: ID!): Order @auth(role: USER)
              orders(filter: OrderFilter, first: Int = 20): [Order!]!
            }
            extend type ShopQuery { search(text: String!): [SearchResult!]! }
            type ShopMutation { refund(order: ID!): Order }

            interface Node { id: ID! }
            interface Timestamped implements Node { id: ID! createdAt: DateTime! }
            type Order implements Node & Timestamped {
              id: ID!
              createdAt: DateTime!
              lines: [Line!]!
              status: Status @deprecated(reason: "use state")
            }
            type Line { sku: String! }
            input OrderFilter { status: Status since: DateTime }
            enum Status { PAID REFUNDED @deprecated }
            extend enum Status { DISPUTED }
            union SearchResult = Order | Line
            scalar DateTime @specifiedBy(url: "https://scalars.graphql.org/andimarek/date-time")
            enum Role { ADMIN USER }
        "#;
        assert_eq!(
            names(text),
            [
                "mutation refund",
                "query order",
                "query orders",
                "query search",
                "type DateTime",
                "type Line",
                "type Node",
                "type Order",
                "type OrderFilter",
                "type Role",
                "type SearchResult",
                "type Status",
                "type Timestamped",
                "field Line.sku",
                "field Node.id",
                "field Order.createdAt",
                "field Order.id",
                "field Order.lines",
                "field Order.status",
                "field OrderFilter.since",
                "field OrderFilter.status",
                "field Timestamped.createdAt",
                "field Timestamped.id",
                "value Role.ADMIN",
                "value Role.USER",
                "value Status.DISPUTED",
                "value Status.PAID",
                "value Status.REFUNDED",
            ]
        );
    }

    #[test]
    fn a_schema_in_several_files_is_read_file_by_file() {
        // its roots by their usual names, unless an extension of the schema names them
        assert_eq!(
            names("extend type Query { me: User }\nextend type Subscription { orderPaid: Order }\n"),
            ["query me", "subscription orderPaid"]
        );
        assert_eq!(names("extend schema { mutation: Writes }\nextend type Writes { pay: Int }\n"), ["mutation pay"]);
        // the type it extends is declared elsewhere: its fields here are this file's
        assert_eq!(names("extend type User { orders: [Order] }\n"), ["field User.orders"]);
    }

    #[test]
    fn a_clients_operations_are_no_schema() {
        assert_eq!(
            read("query Orders($first: Int) { orders(first: $first) { id ...Line } }\nfragment Line on Order { lines { sku } }\n"),
            Ok(None)
        );
        // nor when they do not parse: nothing is said of them
        assert_eq!(read("query Orders { orders { id }\n"), Ok(None));
        assert_eq!(read(""), Ok(None));
    }

    #[test]
    fn a_schema_that_does_not_parse() {
        let broken = read("type Order {\n  id: ID!\n  lines: [Line!\n}\n").unwrap_err();
        assert!(broken.starts_with("does not parse: ") && broken.contains("(line "), "{broken}");
        // nested past the limit: an error, not an overflowed stack
        let deep = format!("type A {{ a: {}Int{} }}\n", "[".repeat(20_000), "]".repeat(20_000));
        assert!(read(&deep).unwrap_err().starts_with("does not parse: "));
    }
}

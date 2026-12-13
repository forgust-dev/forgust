//! The elements of a Protocol Buffers file: its services' methods (`rpc Payments.Charge`), its
//! messages and enums (a nested one by its dotted name, `Order.Line`), their fields and values,
//! each with its number (`amount = 2`): what the wire carries, so a field numbered again is one
//! removed and one added. Its package is not compared, nor a field's type, nor its options; its
//! imports are not followed.

use std::collections::BTreeSet;

use prost_types::{DescriptorProto, EnumDescriptorProto, FieldDescriptorProto};

use super::line_of;
use crate::{Element, ElementKind};

/// The elements of a `.proto`'s text; none when it declares nothing (imports or options only); or
/// why it could not be read.
pub(super) fn read(path: &str, text: &str) -> Result<Option<BTreeSet<Element>>, String> {
    let file = protox_parse::parse(path, text).map_err(|e| {
        if text.lines().any(edition) {
            "written in an edition of Protocol Buffers (edition = \"…\"), which assay does not read yet".to_string()
        } else {
            match e.span() {
                Some(at) => format!("does not parse: {e} (line {})", line_of(text, at.start)),
                None => format!("does not parse: {e}"),
            }
        }
    })?;
    let mut out = BTreeSet::new();
    for s in &file.service {
        for m in &s.method {
            out.insert(Element { kind: ElementKind::Operation, schema: None, name: format!("rpc {}.{}", s.name(), m.name()) });
        }
    }
    for m in &file.message_type {
        message("", m, &mut out);
    }
    for e in &file.enum_type {
        enumeration("", e, &mut out);
    }
    for x in &file.extension {
        extension(x, &mut out);
    }
    Ok((!out.is_empty()).then_some(out))
}

/// Whether a line declares the file's edition (`edition = "2023";`), which follows proto3 and
/// which protox-parse does not read yet: not an enum's value named so (`edition = 1;`).
fn edition(line: &str) -> bool {
    let rest = line.trim_start().strip_prefix("edition").map(str::trim_start);
    rest.and_then(|r| r.strip_prefix('=')).is_some_and(|r| r.trim_start().starts_with(['"', '\'']))
}

fn message(scope: &str, m: &DescriptorProto, out: &mut BTreeSet<Element>) {
    // a map field's entry: the field is the message's, and its entry no type written in the file
    if m.options.as_ref().and_then(|o| o.map_entry) == Some(true) {
        return;
    }
    let name = format!("{scope}{}", m.name());
    out.insert(Element { kind: ElementKind::Schema, schema: None, name: name.clone() });
    for f in &m.field {
        out.insert(Element { kind: ElementKind::Field, schema: Some(name.clone()), name: numbered(f) });
    }
    for x in &m.extension {
        extension(x, out);
    }
    let scope = format!("{name}.");
    for n in &m.nested_type {
        message(&scope, n, out);
    }
    for e in &m.enum_type {
        enumeration(&scope, e, out);
    }
}

fn enumeration(scope: &str, e: &EnumDescriptorProto, out: &mut BTreeSet<Element>) {
    let name = format!("{scope}{}", e.name());
    out.insert(Element { kind: ElementKind::Schema, schema: None, name: name.clone() });
    for v in &e.value {
        out.insert(Element { kind: ElementKind::Value, schema: Some(name.clone()), name: format!("{} = {}", v.name(), v.number()) });
    }
}

/// A field this file adds to a message (proto2's `extend`, a custom option's): one of that
/// message's, as the file names it.
fn extension(x: &FieldDescriptorProto, out: &mut BTreeSet<Element>) {
    let of = x.extendee().trim_start_matches('.').to_string();
    out.insert(Element { kind: ElementKind::Field, schema: Some(of), name: numbered(x) });
}

/// A field as its message knows it: its name and its number.
fn numbered(f: &FieldDescriptorProto) -> String {
    format!("{} = {}", f.name(), f.number())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(text: &str) -> Vec<String> {
        let read = read("shop.proto", text).unwrap().unwrap();
        read.iter()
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
    fn reads_the_services_messages_fields_and_values_of_a_proto3_file() {
        let text = r#"
            syntax = "proto3";
            package shop.v1;
            // imports are not followed: theirs is no element of this file's
            import "google/api/annotations.proto";
            import "shop/v1/money.proto";

            service Payments {
              rpc Charge(ChargeRequest) returns (ChargeReply) {
                option (google.api.http) = { post: "/v1/charges" body: "*" };
              }
              rpc Watch(stream ChargeRequest) returns (stream ChargeReply);
            }
            message ChargeRequest {
              string payment_id = 1;
              shop.v1.Money amount = 2;
              map<string, string> metadata = 3;
              oneof source { Card card = 4; string wallet = 5; }
              reserved 6, 7;
              reserved "old";
              message Card {
                string number = 1;
                enum Brand { BRAND_UNSPECIFIED = 0; VISA = 1; }
                Brand brand = 2;
              }
            }
            message ChargeReply { string id = 1; Status status = 2; }
            enum Status {
              option allow_alias = true;
              STATUS_UNSPECIFIED = 0;
              PAID = 1;
              SETTLED = 1;
            }
        "#;
        assert_eq!(
            names(text),
            [
                "rpc Payments.Charge",
                "rpc Payments.Watch",
                "type ChargeReply",
                "type ChargeRequest",
                "type ChargeRequest.Card",
                "type ChargeRequest.Card.Brand",
                "type Status",
                "field ChargeReply.id = 1",
                "field ChargeReply.status = 2",
                "field ChargeRequest.amount = 2",
                "field ChargeRequest.card = 4",
                "field ChargeRequest.metadata = 3",
                "field ChargeRequest.payment_id = 1",
                "field ChargeRequest.wallet = 5",
                "field ChargeRequest.Card.brand = 2",
                "field ChargeRequest.Card.number = 1",
                "value ChargeRequest.Card.Brand.BRAND_UNSPECIFIED = 0",
                "value ChargeRequest.Card.Brand.VISA = 1",
                "value Status.PAID = 1",
                "value Status.SETTLED = 1",
                "value Status.STATUS_UNSPECIFIED = 0",
            ]
        );
    }

    #[test]
    fn reads_proto2_groups_and_extensions() {
        let text = r#"
            syntax = "proto2";
            message Order {
              required int64 id = 1;
              optional int32 quantity = 2 [default = 1];
              repeated group Line = 3 { optional string sku = 4; }
              extensions 100 to 199;
            }
            extend Order { optional string note = 100; }
        "#;
        assert_eq!(
            names(text),
            [
                "type Order",
                "type Order.Line",
                "field Order.id = 1",
                "field Order.line = 3",
                "field Order.note = 100",
                "field Order.quantity = 2",
                "field Order.Line.sku = 4"
            ]
        );
    }

    #[test]
    fn what_a_proto_file_cannot_be_read_as() {
        // imports and options only: nothing to compare
        assert_eq!(read("all.proto", "syntax = \"proto3\";\nimport public \"a.proto\";\noption go_package = \"x\";\n"), Ok(None));
        let broken = read("shop.proto", "syntax = \"proto3\";\nmessage A {\n  string a = ;\n}\n").unwrap_err();
        assert!(broken.starts_with("does not parse: ") && broken.ends_with("(line 3)"), "{broken}");
        // cut short: its end is no line
        let cut = read("shop.proto", "syntax = \"proto3\";\nmessage A {\n  string a = 1;\n").unwrap_err();
        assert!(cut.starts_with("does not parse: ") && cut.ends_with("end of file"), "{cut}");
        let editions = read("shop.proto", "edition = \"2023\";\nmessage A { string a = 1; }\n").unwrap_err();
        assert!(editions.starts_with("written in an edition of Protocol Buffers"), "{editions}");
        // an enum's value named so is no edition
        assert!(!edition("  edition = 1;"));
        // messages nested past what protox-parse allows: an error, not an overflowed stack
        let deep = format!("syntax = \"proto3\";\n{}{}", "message M {\n".repeat(5000), "}\n".repeat(5000));
        assert!(read("deep.proto", &deep).unwrap_err().starts_with("does not parse: "));
    }
}

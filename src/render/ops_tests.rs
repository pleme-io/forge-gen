use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::render::{Request, Status, execute};

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/ops")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join("forge-gen-ops-tests")
        .join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("spec")).unwrap();
    dir
}

fn request(dir: &Path) -> Request {
    Request {
        target: String::from("go-ops"),
        input: dir.join("spec"),
        out: dir.join("out.go"),
        package: String::from("ops"),
        template_dir: None,
        properties: BTreeMap::new(),
        check: false,
    }
}

const MINIMAL: &str = "family: orders\nops:\n  - name: get_order\n    verb: get\n    params:\n      - {name: order_id, type: string, required: true}\n    row:\n      - {name: order_id, type: string, required: true}\n";

fn render(dir: &Path, name: &str, body: &str) -> (Status, String) {
    std::fs::write(dir.join("spec").join(name), body).unwrap();
    let receipt = execute(&request(dir));
    let text = std::fs::read_to_string(dir.join("out.go")).unwrap_or_default();
    (receipt.status, if receipt.problems.is_empty() { text } else { receipt.problems.join("\n") })
}

fn example_text() -> String {
    std::fs::read_to_string(example().join("ops/ops_gen.go")).unwrap()
}

#[test]
fn the_committed_example_has_no_drift() {
    let ex = example();
    let receipt = execute(&Request {
        target: String::from("go-ops"),
        input: ex.join("spec/ops"),
        out: ex.join("ops/ops_gen.go"),
        package: String::from("ops"),
        template_dir: None,
        properties: BTreeMap::new(),
        check: true,
    });
    assert_eq!(receipt.status, Status::Clean, "{receipt:?}");
    assert_eq!(receipt.inputs, 2);
}

#[test]
fn every_op_has_a_spec_row_a_params_struct_a_row_struct_and_a_reader_method() {
    let text = example_text();
    for (name, go, result) in [
        ("get_order", "GetOrder", "GetOrderRow"),
        ("list_orders", "ListOrders", "[]ListOrdersRow"),
        ("list_payments", "ListPayments", "[]ListPaymentsRow"),
    ] {
        assert!(text.contains(&format!("Name: \"{name}\", Verb: ")), "{name}");
        assert!(text.contains(&format!("type {go}Params struct")), "{name}");
        assert!(text.contains(&format!("type {go}Row struct {{")), "{name}");
        assert!(
            text.contains(&format!(
                "\t{go}(ctx context.Context, p {go}Params) ({result}, error)\n"
            )),
            "{name}"
        );
    }
    assert!(text.contains("type ListPaymentsParams struct{}"));
    assert!(text.contains("Verb: VerbGet, Params: []Param{{Name: \"order_id\", Type: \"string\", Required: true}}"));
    assert!(text.contains("{Name: \"status\", Type: \"string\", Enum: []string{\"pending\", \"paid\", \"cancelled\"}}"));
    assert!(text.contains("Params: nil, Columns: []Column{"));
}

#[test]
fn mask_kinds_are_constants_and_column_metadata() {
    let text = example_text();
    for (kind, ident) in [("full", "MaskFull"), ("partial", "MaskPartial"), ("hash", "MaskHash")] {
        assert!(text.contains(&format!("const {ident} MaskKind = \"{kind}\"\n")));
    }
    assert!(text.contains("{Name: \"customer_email\", Type: \"string\", Mask: MaskPartial}"));
    assert!(text.contains("{Name: \"card_number\", Type: \"string\", Mask: MaskFull}"));
    assert!(text.contains("{Name: \"order_id\", Type: \"string\"}"));
}

#[test]
fn params_validate_required_and_enum_and_optional_numbers_are_pointers() {
    let text = example_text();
    assert!(text.contains("\tif p.OrderID == \"\" {\n\t\treturn fmt.Errorf(\"get_order: order_id is required\")"));
    assert!(text.contains("\tcase \"\", \"pending\", \"paid\", \"cancelled\":"));
    assert!(text.contains("\tLimit  *int32 `json:\"limit,omitempty\"`"));
}

#[test]
fn mask_kinds_are_configured_by_property() {
    let dir = scratch("maskprop");
    std::fs::write(
        dir.join("spec/orders.yaml"),
        MINIMAL.replace(
            "row:\n      - {name: order_id, type: string, required: true}",
            "row:\n      - {name: order_id, type: string, required: true, mask: last4}",
        ),
    )
    .unwrap();
    let mut req = request(&dir);
    assert_eq!(execute(&req).status, Status::Error);
    req.properties
        .insert(String::from("maskKinds"), String::from("full,last4"));
    assert_eq!(execute(&req).status, Status::Written);
    let text = std::fs::read_to_string(dir.join("out.go")).unwrap();
    assert!(text.contains("const MaskLast4 MaskKind = \"last4\""));
    assert!(!text.contains("MaskHash"));
    req.properties
        .insert(String::from("maskKinds"), String::from("full,none"));
    assert!(execute(&req).problems[0].contains("none is the absent mask"));
}

#[test]
fn refusals_name_the_faulty_declaration() {
    let cases = [
        (MINIMAL.replace("verb: get", "verb: delete"), "verb \"delete\" is not one of get, list"),
        (MINIMAL.replace("name: get_order", "name: GetOrder"), "op \"GetOrder\" must match"),
        (
            MINIMAL.replace("params:\n      - {name: order_id, type: string, required: true}", "params:\n      - {name: order_id, type: string, mask: full}"),
            "op get_order params: field \"order_id\": mask applies to row fields only",
        ),
        (
            MINIMAL.replace(
                "row:\n      - {name: order_id, type: string, required: true}",
                "row:\n      - {name: order_id, type: string, required: true, mask: secret}",
            ),
            "mask \"secret\" is not one of full, partial, hash",
        ),
        (
            MINIMAL.replace("params:\n      - {name: order_id", "params:\n      - {name: validate"),
            "reserves (Validate)",
        ),
        (
            MINIMAL.replace("    row:\n      - {name: order_id, type: string, required: true}\n", "    row: []\n"),
            "row needs at least one field",
        ),
        (format!("{MINIMAL}extra: 1\n"), "unknown field `extra`"),
    ];
    for (i, (body, expected)) in cases.iter().enumerate() {
        let dir = scratch(&format!("refuse-{i}"));
        let (status, problems) = render(&dir, "orders.yaml", body);
        assert_eq!(status, Status::Error, "{expected}");
        assert!(problems.contains(expected), "{expected:?} not in {problems:?}");
    }
    let dir = scratch("filename");
    assert!(render(&dir, "sales.yaml", MINIMAL).1.contains("file name must be orders.yaml"));
}

#[test]
fn a_reader_method_declared_by_two_families_is_refused() {
    let dir = scratch("collide");
    std::fs::write(dir.join("spec/orders.yaml"), MINIMAL).unwrap();
    let (status, problems) = render(&dir, "sales.yaml", &MINIMAL.replace("family: orders", "family: sales"));
    assert_eq!(status, Status::Error);
    assert!(problems.contains("op get_order becomes Reader method GetOrder, already declared by family orders"), "{problems}");
}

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
        layout: crate::render::Layout::Single,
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
        layout: crate::render::Layout::Single,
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
        assert!(text.contains(&format!("Name: \"{name}\", Method: \"{go}\", Verb: ")), "{name}");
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
    assert!(text.contains("Verb: VerbGet, Description: \"One order by id.\", Params: []Param{{Name: \"order_id\", Type: \"string\", Required: true}}"));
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

const ENVELOPE: &str = "family: orders\nbackend: warehouse\nops:\n  - id: orders.recent\n    method: RecentOrders\n    verb: list\n    description: Orders of the last day.\n    resource: orders\n    caps: {rows: 500, timeout: 30s}\n    mask: [pii]\n    credential: reader\n    deny: [internal_notes]\n    ran: \"orders recent --since {since}\"\n    params:\n      - name: since\n    returns:\n      - {name: order_id, type: string, required: true}\n";

#[test]
fn the_safety_envelope_is_first_class_spec_data() {
    let dir = scratch("envelope");
    let (status, text) = render(&dir, "orders.yaml", ENVELOPE);
    assert_eq!(status, Status::Written, "{text}");
    assert!(
        text.contains("\t{Family: \"orders\", Backend: \"warehouse\", ID: \"orders.recent\", Name: \"orders.recent\", Method: \"RecentOrders\", Verb: VerbList, Description: \"Orders of the last day.\", Resource: \"orders\", Caps: Caps{Rows: 500, Timeout: 30 * time.Second}, Masks: []string{\"pii\"}, Credential: \"reader\", Deny: []string{\"internal_notes\"}, Ran: \"orders recent --since {since}\", Params: []Param{{Name: \"since\", Type: \"string\"}}, Columns: []Column{{Name: \"order_id\", Type: \"string\"}}},\n"),
        "{text}"
    );
    assert!(text.contains("\tRecentOrders(ctx context.Context, p RecentOrdersParams) ([]RecentOrdersRow, error)\n"));
    assert!(text.contains("\tSince string `json:\"since,omitempty\"`"));
    assert!(text.contains("if s.Name == name || (s.ID != \"\" && s.ID == name) {"));
}

#[test]
fn durations_map_to_go_time_units() {
    use super::go_duration;
    assert_eq!(go_duration("250ms").as_deref(), Some("250 * time.Millisecond"));
    assert_eq!(go_duration("2h").as_deref(), Some("2 * time.Hour"));
    assert_eq!(go_duration("0s"), None);
    assert_eq!(go_duration("1.5s"), None);
    assert_eq!(go_duration("5d"), None);
}

#[test]
fn envelope_refusals_name_the_op() {
    let cases = [
        (
            ENVELOPE.replace("    returns:\n", "    row:\n      - {name: x, type: string}\n    returns:\n"),
            "op orders.recent: row and returns are one field; declare one",
        ),
        (ENVELOPE.replace("timeout: 30s", "timeout: soon"), "caps.timeout \"soon\" must be"),
        (ENVELOPE.replace("rows: 500", "rows: 0"), "caps.rows must be at least 1"),
        (ENVELOPE.replace("  - id: orders.recent\n", "  - method: X\n").replace("    method: RecentOrders\n", ""), "an op needs name or id"),
        (ENVELOPE.replace("id: orders.recent", "id: Orders..recent"), "op id \"Orders..recent\" must be"),
        (ENVELOPE.replace("method: RecentOrders", "method: recent"), "method \"recent\" must match"),
        (ENVELOPE.replace("mask: [pii]", "mask: [pii, pii]"), "mask must list distinct"),
        (ENVELOPE.replace("deny: [internal_notes]", "deny: [\"\"]"), "deny must list distinct non-empty entries"),
        (ENVELOPE.replace("    caps: {rows: 500, timeout: 30s}\n", "    caps: {rows: 5, burst: 2}\n"), "unknown field `burst`"),
    ];
    for (i, (body, expected)) in cases.iter().enumerate() {
        let dir = scratch(&format!("envelope-refuse-{i}"));
        let (status, problems) = render(&dir, "orders.yaml", body);
        assert_eq!(status, Status::Error, "{expected}");
        assert!(problems.contains(expected), "{expected:?} not in {problems:?}");
    }
}

#[test]
fn mask_categories_are_closed_only_when_configured() {
    let dir = scratch("categories");
    std::fs::write(dir.join("spec/orders.yaml"), ENVELOPE).unwrap();
    let mut req = request(&dir);
    req.properties
        .insert(String::from("maskCategories"), String::from("secret"));
    assert!(execute(&req).problems[0].contains("mask category \"pii\" is not one of secret"));
    req.properties
        .insert(String::from("maskCategories"), String::from("pii,secret"));
    assert_eq!(execute(&req).status, Status::Written);
}

#[test]
fn x_keys_and_ext_reach_templates_at_family_op_and_field_level() {
    let dir = scratch("ext");
    let body = ENVELOPE
        .replace("backend: warehouse\n", "backend: warehouse\nx-team: data\n")
        .replace("    verb: list\n", "    verb: list\n    ext:\n      tier: gold\n")
        .replace("      - name: since\n", "      - name: since\n        x-format: date\n");
    std::fs::write(dir.join("spec/orders.yaml"), body).unwrap();
    std::fs::create_dir_all(dir.join("tpl/append")).unwrap();
    std::fs::write(
        dir.join("tpl/append/ext.j2"),
        "var Ext = {{ (families[0].ext.team ~ \"/\" ~ ops[0].ext.tier ~ \"/\" ~ ops[0].params[0].ext.format)|goquote }}\n",
    )
    .unwrap();
    let mut req = request(&dir);
    req.template_dir = Some(dir.join("tpl"));
    let receipt = execute(&req);
    assert_eq!(receipt.status, Status::Written, "{receipt:?}");
    assert!(std::fs::read_to_string(dir.join("out.go")).unwrap().ends_with("var Ext = \"data/gold/date\"\n"));
}

#[test]
fn declared_types_apply_to_params_and_rows() {
    let dir = scratch("types");
    let body = ENVELOPE
        .replace("backend: warehouse\n", "backend: warehouse\ntypes:\n  Sensitive: string\n")
        .replace("{name: order_id, type: string, required: true}", "{name: order_id, type: Sensitive, required: true}");
    let (status, text) = render(&dir, "orders.yaml", &body);
    assert_eq!(status, Status::Written, "{text}");
    assert!(text.contains("\tOrderID Sensitive `json:\"order_id\"`"));
    assert!(text.contains("{Name: \"order_id\", Type: \"Sensitive\"}"));
}

fn per_family(dir: &Path) -> Request {
    let mut req = request(dir);
    req.out = dir.join("ops");
    req.layout = crate::render::Layout::PerFamily;
    req
}

#[test]
fn per_family_layout_writes_one_package_and_reader_per_family() {
    let dir = scratch("perfamily");
    std::fs::write(dir.join("spec/orders.yaml"), MINIMAL).unwrap();
    std::fs::write(
        dir.join("spec/sales.yaml"),
        MINIMAL.replace("family: orders", "family: sales"),
    )
    .unwrap();
    let receipts = crate::render::execute_all(&per_family(&dir));
    assert_eq!(
        receipts.iter().map(|r| r.status).collect::<Vec<_>>(),
        [Status::Written, Status::Written],
        "{receipts:?}"
    );
    for family in ["orders", "sales"] {
        let text = std::fs::read_to_string(dir.join("ops").join(family).join("zz_generated.go")).unwrap();
        assert!(text.contains(&format!("\npackage {family}\n")));
        assert!(text.contains(&format!("{{Family: \"{family}\", Name: \"get_order\"")));
        assert!(text.contains("type Reader interface {\n\tGetOrder(ctx context.Context, p GetOrderParams) (GetOrderRow, error)\n}"));
    }
    let mut check = per_family(&dir);
    check.check = true;
    assert_eq!(execute(&check).status, Status::Clean);
}

#[test]
fn per_family_check_reports_a_family_that_is_gone() {
    let dir = scratch("orphan");
    std::fs::write(dir.join("spec/orders.yaml"), MINIMAL).unwrap();
    std::fs::write(
        dir.join("spec/sales.yaml"),
        MINIMAL.replace("family: orders", "family: sales"),
    )
    .unwrap();
    let _ = crate::render::execute_all(&per_family(&dir));
    std::fs::remove_file(dir.join("spec/sales.yaml")).unwrap();
    for check in [true, false] {
        let mut req = per_family(&dir);
        req.check = check;
        let receipt = execute(&req);
        assert_eq!(receipt.status, Status::Drift, "check={check}");
        assert!(receipt.out.ends_with("sales/zz_generated.go"));
        assert_eq!(
            receipt.problems,
            vec![String::from("no family declares this generated file; remove it")]
        );
    }
}

#[test]
fn per_family_refuses_a_keyword_package_and_other_targets_refuse_the_layout() {
    let dir = scratch("keyword");
    std::fs::write(dir.join("spec/type.yaml"), MINIMAL.replace("family: orders", "family: type")).unwrap();
    assert!(execute(&per_family(&dir)).problems[0].contains("family \"type\" is a Go keyword"));
    let mut events = per_family(&dir);
    events.target = String::from("go-events");
    assert_eq!(
        execute(&events).problems,
        vec![String::from("target go-events has no per-family layout")]
    );
}

#[test]
fn the_committed_per_family_example_has_no_drift() {
    let ex = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/ops-per-family");
    let requests = crate::commands::render::from_manifest(&ex.join("forge-gen.toml"), true).unwrap();
    let receipts = crate::render::execute_all(&requests[0]);
    assert_eq!(receipts.len(), 2, "{receipts:?}");
    assert!(receipts.iter().all(|r| r.status == Status::Clean), "{receipts:?}");
}

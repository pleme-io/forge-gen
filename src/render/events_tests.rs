use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::*;
use crate::render::{Request, Status, execute, read_locks};

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/events")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join("forge-gen-events-tests")
        .join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("spec")).unwrap();
    dir
}

fn request(input: PathBuf, out: PathBuf, check: bool) -> Request {
    Request {
        target: String::from("go-events"),
        input,
        out,
        package: String::from("events"),
        template_dir: None,
        properties: BTreeMap::new(),
        check,
    }
}

fn copy_example(dir: &Path) {
    for entry in std::fs::read_dir(example().join("spec/events")).unwrap() {
        let path = entry.unwrap().path();
        std::fs::copy(&path, dir.join("spec").join(path.file_name().unwrap())).unwrap();
    }
}

fn spec(dir: &Path, name: &str, body: &str) {
    std::fs::write(dir.join("spec").join(name), body).unwrap();
}

fn refusal(body: &str, name: &str) -> String {
    let dir = scratch(&name.replace('.', "-"));
    spec(&dir, name, body);
    let receipt = execute(&request(dir.join("spec"), dir.join("out.go"), false));
    assert_eq!(receipt.status, Status::Error, "{receipt:?}");
    receipt.problems.join("\n")
}

const MINIMAL: &str = "subject: orders.created\nversion: 1\nstream: ORDERS\nfields:\n  - name: order_id\n    type: string\n    required: true\n";

#[test]
fn the_committed_example_has_no_drift() {
    let ex = example();
    let receipt = execute(&request(
        ex.join("spec/events"),
        ex.join("events/events_gen.go"),
        true,
    ));
    assert_eq!(receipt.status, Status::Clean, "{receipt:?}");
    assert_eq!(receipt.inputs, 3);
}

#[test]
fn the_registry_carries_subject_version_dataschema_stream_and_fingerprint() {
    let text = std::fs::read_to_string(example().join("events/events_gen.go")).unwrap();
    let locks = read_locks(&text);
    assert_eq!(
        locks.iter().map(|l| l.key.as_str()).collect::<Vec<_>>(),
        ["orders.created.v1", "orders.created.v2", "payments.settled.v1"]
    );
    for lock in &locks {
        let (subject, version) = lock.key.rsplit_once(".v").unwrap();
        assert!(
            text.contains(&format!(
                "{{Subject: \"{subject}\", Version: {version}, DataSchema: "
            )),
            "{subject}"
        );
        assert!(text.contains(&format!("Fingerprint: \"{}\"}}", lock.value)));
    }
    assert!(text.contains("DataSchema: \"urn:schema:orders.created:v1\", Stream: \"ORDERS\""));
    assert!(text.contains("DataSchema: \"urn:example:payments:settled:1\", Stream: \"PAYMENTS\""));
}

#[test]
fn payload_structs_carry_types_tags_and_validation() {
    let text = std::fs::read_to_string(example().join("events/events_gen.go")).unwrap();
    assert!(text.contains("type OrdersCreatedV1 struct {"));
    assert!(text.contains("\tOrderID    string    `json:\"order_id\"`"));
    assert!(text.contains("\tCouponPercent *int32    `json:\"coupon_percent,omitempty\"`"));
    assert!(text.contains("\tSettledAt time.Time `json:\"settled_at,omitempty\"`"));
    assert!(text.contains("\tif p.OrderID == \"\" {"));
    assert!(text.contains("\tif p.CreatedAt.IsZero() {"));
    assert!(text.contains("\tcase \"pending\", \"paid\", \"cancelled\":"));
    assert!(text.contains("\tcase \"\", \"web\", \"mobile\", \"store\":"));
    assert!(!text.contains("p.Receipt"));
}

#[test]
fn json_schema_spellings_fingerprint_like_the_short_ones() {
    let short = go::resolve_fields(
        Path::new("x"),
        "x",
        &serde_yaml::from_str::<Vec<FieldSpec>>("- {name: a, type: time}\n- {name: b, type: int64}")
            .unwrap(),
        &[],
        None,
    )
    .unwrap();
    let long = go::resolve_fields(
        Path::new("x"),
        "x",
        &serde_yaml::from_str::<Vec<FieldSpec>>(
            "- {name: a, type: string, format: date-time}\n- {name: b, type: integer}",
        )
        .unwrap(),
        &[],
        None,
    )
    .unwrap();
    assert_eq!(fingerprint("s", 1, &short), fingerprint("s", 1, &long));
}

#[test]
fn a_description_change_keeps_the_fingerprint() {
    let dir = scratch("description");
    spec(&dir, "orders.created.v1.yaml", MINIMAL);
    let out = dir.join("out.go");
    assert_eq!(execute(&request(dir.join("spec"), out.clone(), false)).status, Status::Written);
    spec(
        &dir,
        "orders.created.v1.yaml",
        &MINIMAL.replace("    required: true\n", "    required: true\n    description: the order\n"),
    );
    assert_eq!(execute(&request(dir.join("spec"), out, true)).status, Status::Clean);
}

#[test]
fn a_published_version_is_frozen_and_a_new_version_appends() {
    let dir = scratch("frozen");
    copy_example(&dir);
    let out = dir.join("out.go");
    assert_eq!(execute(&request(dir.join("spec"), out.clone(), false)).status, Status::Written);
    let v1 = dir.join("spec/orders.created.v1.yaml");
    let original = std::fs::read_to_string(&v1).unwrap();
    std::fs::write(&v1, original.replace("type: int64", "type: int32")).unwrap();
    let receipt = execute(&request(dir.join("spec"), out.clone(), true));
    assert_eq!(receipt.status, Status::Frozen);
    assert!(receipt.problems[0].starts_with("orders.created.v1 is published and frozen"));
    std::fs::write(&v1, &original).unwrap();
    spec(
        &dir,
        "orders.created.v3.yaml",
        &MINIMAL.replace("version: 1", "version: 3"),
    );
    assert_eq!(execute(&request(dir.join("spec"), out.clone(), true)).status, Status::Drift);
    assert_eq!(execute(&request(dir.join("spec"), out.clone(), false)).status, Status::Written);
    std::fs::remove_file(dir.join("spec/orders.created.v3.yaml")).unwrap();
    let removed = execute(&request(dir.join("spec"), out, true));
    assert_eq!(removed.status, Status::Frozen);
    assert!(removed.problems[0].contains("orders.created.v3"));
}

#[test]
fn versions_sort_numerically() {
    let dir = scratch("numeric");
    spec(&dir, "orders.created.v2.yaml", &MINIMAL.replace("version: 1", "version: 2"));
    spec(&dir, "orders.created.v10.yaml", &MINIMAL.replace("version: 1", "version: 10"));
    let out = dir.join("out.go");
    execute(&request(dir.join("spec"), out.clone(), false));
    let keys: Vec<String> = read_locks(&std::fs::read_to_string(out).unwrap())
        .into_iter()
        .map(|l| l.key)
        .collect();
    assert_eq!(keys, ["orders.created.v2", "orders.created.v10"]);
}

#[test]
fn the_dataschema_prefix_is_a_property() {
    let dir = scratch("prefix");
    spec(&dir, "orders.created.v1.yaml", MINIMAL);
    let mut req = request(dir.join("spec"), dir.join("out.go"), false);
    req.properties
        .insert(String::from("dataschemaPrefix"), String::from("urn:example:events"));
    execute(&req);
    let text = std::fs::read_to_string(dir.join("out.go")).unwrap();
    assert!(text.contains("DataSchema: \"urn:example:events:orders.created:v1\""));
}

#[test]
fn refusals_name_the_faulty_declaration() {
    let cases = [
        (
            MINIMAL.replace("type: string\n    required", "type: int64\n    enum: [a]\n    required"),
            "enum applies to type string only",
        ),
        (MINIMAL.replace("type: string", "type: uuid4"), "has type \"uuid4\""),
        (MINIMAL.replace("order_id", "validate"), "reserves (Schema, Validate)"),
        (MINIMAL.replace("order_id", "Order"), "must match [a-z][a-z0-9_]*"),
        (
            format!("{MINIMAL}  - name: order_id\n    type: string\n"),
            "declared twice",
        ),
        (
            format!("{MINIMAL}    mask: full\n"),
            "mask applies to row fields only",
        ),
        (MINIMAL.replace("version: 1", "version: 0"), "version starts at 1"),
        (MINIMAL.replace("stream: ORDERS", "stream: \"A.B\""), "stream \"A.B\""),
        (
            MINIMAL.replace("    required: true\n", "    required: true\n    color: red\n"),
            "unknown field `color`",
        ),
        (
            format!("{MINIMAL}  - name: s\n    type: string\n    enum: [\"a b\"]\n"),
            "enum value \"a b\"",
        ),
    ];
    for (body, expected) in cases {
        let problems = refusal(&body, "orders.created.v1.yaml");
        assert!(problems.contains(expected), "{expected:?} not in {problems:?}");
        assert!(problems.contains("orders.created.v1.yaml"), "{problems}");
    }
    assert!(refusal(MINIMAL, "orders.v1.yaml").contains("file name must be orders.created.v1.yaml"));
    assert!(
        refusal(&MINIMAL.replace("orders.created", "Orders"), "Orders.v1.yaml")
            .contains("subject \"Orders\"")
    );
}

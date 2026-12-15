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
        layout: crate::render::Layout::Single,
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
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = scratch(&format!("refusal-{n}"));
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
    assert_eq!(receipt.inputs, 4);
}

#[test]
fn the_registry_carries_subject_version_dataschema_stream_and_fingerprint() {
    let text = std::fs::read_to_string(example().join("events/events_gen.go")).unwrap();
    let locks = read_locks(&text);
    assert_eq!(
        locks.iter().map(|l| l.key.as_str()).collect::<Vec<_>>(),
        ["cdc.<schema>.<table>.<op>.v1", "orders.created.v1", "orders.created.v2", "payments.settled.v1"]
    );
    for lock in &locks {
        let (subject, version) = lock.key.rsplit_once(".v").unwrap();
        assert!(
            text.contains(&format!(
                "{{Subject: \"{subject}\", Version: {version}, DataSchema: "
            )),
            "{subject}"
        );
        assert!(text.contains(&format!("Fingerprint: \"{}\"", lock.value)));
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

fn resolve(yaml: &str, types: &go::Types) -> Vec<Field> {
    go::resolve_fields(
        Path::new("x"),
        "x",
        &serde_yaml::from_str::<Vec<FieldSpec>>(yaml).unwrap(),
        &go::Rules {
            reserved: &[],
            allow_mask: None,
            types,
            default_kind: None,
        },
    )
    .unwrap()
}

#[test]
fn json_schema_spellings_fingerprint_like_the_short_ones() {
    let none = go::Types::default();
    let short = resolve(
        "- {name: a, type: time}\n- {name: b, type: int64}\n- {name: c, type: strings}\n- {name: d, type: map}\n- {name: e, type: float}",
        &none,
    );
    let long = resolve(
        "- {name: a, type: string, format: date-time}\n- {name: b, type: integer}\n- {name: c, type: array, items: {type: string}}\n- {name: d, type: object, additionalProperties: {type: string}}\n- {name: e, type: number}",
        &none,
    );
    assert_eq!(
        fingerprint("s", 1, "S", false, &short),
        fingerprint("s", 1, "S", false, &long)
    );
    let go_types: Vec<&str> = long.iter().map(|f| f.go_type.as_str()).collect();
    assert_eq!(
        go_types,
        ["time.Time", "*int64", "[]string", "map[string]string", "*float64"]
    );
}

#[test]
fn int_is_go_int_and_lists_and_maps_check_length_when_required() {
    let none = go::Types::default();
    let fields = resolve(
        "- {name: n, type: int, required: true}\n- {name: l, type: \"[]string\", required: true}\n- {name: m, type: \"map[string]string\", required: true}",
        &none,
    );
    assert_eq!(fields[0].go_type, "int");
    assert_eq!(fields[0].zero_check, None);
    assert_eq!(fields[1].zero_check.as_deref(), Some("len(p.L) == 0"));
    assert_eq!(fields[2].zero_check.as_deref(), Some("len(p.M) == 0"));
}

#[test]
fn a_declared_type_is_emitted_by_name_never_as_its_base() {
    let types = go::Types::from_property(Some(&String::from("Sensitive:string"))).unwrap();
    let fields = resolve(
        "- {name: a, type: Sensitive, required: true, enum: [x]}\n- {name: b, type: Sensitive}",
        &types,
    );
    assert_eq!(fields[0].go_type, "Sensitive");
    assert_eq!(fields[0].kind, "Sensitive");
    assert_eq!(fields[0].zero_check.as_deref(), Some("p.A == \"\""));
    assert_eq!(fields[1].go_type, "Sensitive");
    let mut qualified = go::Types::default();
    qualified
        .declare(
            "Count",
            &serde_yaml::from_str("{base: int64, go: secure.Count, import: example.com/secure}").unwrap(),
        )
        .unwrap();
    let fields = resolve("- {name: c, type: Count}", &qualified);
    assert_eq!(fields[0].go_type, "*secure.Count");
    assert_eq!(fields[0].import.as_deref(), Some("example.com/secure"));
    assert_eq!(
        fingerprint("s", 1, "S", false, &resolve("- {name: a, type: Sensitive}", &types)),
        fingerprint("s", 1, "S", false, &resolve("- {name: a, type: Sensitive}", &types))
    );
    assert_ne!(
        fingerprint("s", 1, "S", false, &resolve("- {name: a, type: Sensitive}", &types)),
        fingerprint("s", 1, "S", false, &resolve("- {name: a, type: string}", &types))
    );
}

#[test]
fn type_declarations_refuse_bad_shapes() {
    let mut t = go::Types::default();
    let base = |b: &str| go::TypeDeclSpec::Base(b.to_string());
    assert!(t.declare("lower", &base("string")).unwrap_err().contains("[A-Z]"));
    assert!(t.declare("Map", &base("string")).is_ok());
    assert!(go::Types::default().declare("Thing", &base("Other")).unwrap_err().contains("has base"));
    let qualified_no_import = serde_yaml::from_str("{base: string, go: pkg.Thing}").unwrap();
    assert!(go::Types::default().declare("Thing", &qualified_no_import).unwrap_err().contains("needs import"));
    let mut twice = go::Types::default();
    twice.declare("Thing", &base("string")).unwrap();
    assert!(twice.declare("Thing", &base("int64")).unwrap_err().contains("declared twice"));
    assert!(go::Types::from_property(Some(&String::from("Thing"))).is_err());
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
            "enum applies to string types only",
        ),
        (MINIMAL.replace("type: string", "type: uuid4"), "has type \"uuid4\""),
        (MINIMAL.replace("order_id", "validate"), "reserves (Schema, Validate); set goName"),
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
            .contains("subject \"Orders\" must be dot-separated")
    );
}

const PATTERN: &str = "subject: cdc.<schema>.<table>.<op>\nversion: 1\nstream: CDC\npattern: true\nfields:\n  - {name: after, type: map}\n";

#[test]
fn a_pattern_subject_carries_its_tokens_and_matches_by_position() {
    let dir = scratch("pattern");
    spec(&dir, "cdc.schema.table.op.v1.yaml", PATTERN);
    let out = dir.join("out.go");
    let receipt = execute(&request(dir.join("spec"), out.clone(), false));
    assert_eq!(receipt.status, Status::Written, "{receipt:?}");
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.contains("{Subject: \"cdc.<schema>.<table>.<op>\", Version: 1"));
    assert!(text.contains(", Pattern: true, Tokens: []Token{{Name: \"schema\", Position: 1}, {Name: \"table\", Position: 2}, {Name: \"op\", Position: 3}}}"));
    assert!(text.contains("type CdcSchemaTableOpV1 struct {"));
    assert!(text.contains("func (s Schema) Matches(subject string) bool {"));
    assert_eq!(read_locks(&text)[0].key, "cdc.<schema>.<table>.<op>.v1");
}

#[test]
fn the_pattern_flag_and_its_tokens_are_checked_both_ways() {
    let no_tokens = refusal(&MINIMAL.replace("stream: ORDERS", "stream: ORDERS\npattern: true"), "orders.created.v1.yaml");
    assert!(no_tokens.contains("pattern: true needs at least one <token>"), "{no_tokens}");
    let unflagged = refusal(&PATTERN.replace("pattern: true\n", ""), "cdc.schema.table.op.v1.yaml");
    assert!(unflagged.contains("has tokens; set pattern: true"), "{unflagged}");
    let repeated = refusal(&PATTERN.replace("<op>", "<table>"), "cdc.schema.table.table.v1.yaml");
    assert!(repeated.contains("repeats a token"), "{repeated}");
}

#[test]
fn pattern_and_stream_are_in_the_fingerprint() {
    let fields = resolve("- {name: a, type: string}", &go::Types::default());
    let base = fingerprint("s", 1, "S", false, &fields);
    assert_ne!(base, fingerprint("s", 1, "T", false, &fields));
    assert_ne!(base, fingerprint("s", 1, "S", true, &fields));
    let dir = scratch("stream");
    spec(&dir, "orders.created.v1.yaml", MINIMAL);
    let out = dir.join("out.go");
    execute(&request(dir.join("spec"), out.clone(), false));
    spec(&dir, "orders.created.v1.yaml", &MINIMAL.replace("stream: ORDERS", "stream: SALES"));
    assert_eq!(execute(&request(dir.join("spec"), out, true)).status, Status::Frozen);
}

#[test]
fn an_explicit_type_names_the_struct_and_keeps_the_fingerprint() {
    let dir = scratch("typename");
    spec(&dir, "orders.created.v1.yaml", MINIMAL);
    let out = dir.join("out.go");
    execute(&request(dir.join("spec"), out.clone(), false));
    spec(&dir, "orders.created.v1.yaml", &MINIMAL.replace("stream: ORDERS", "stream: ORDERS\ntype: OrderPlaced"));
    assert_eq!(execute(&request(dir.join("spec"), out.clone(), false)).status, Status::Written);
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.contains("type OrderPlaced struct {"));
    assert!(!text.contains("OrdersCreatedV1"));
    let reserved = refusal(&MINIMAL.replace("stream: ORDERS", "stream: ORDERS\ntype: Schema"), "orders.created.v1.yaml");
    assert!(reserved.contains("becomes type Schema, a name the generated code reserves"), "{reserved}");
    let lower = refusal(&MINIMAL.replace("stream: ORDERS", "stream: ORDERS\ntype: placed"), "orders.created.v1.yaml");
    assert!(lower.contains("type \"placed\" must match"), "{lower}");
}

#[test]
fn go_name_renames_a_field_that_collides_with_a_generated_identifier() {
    let dir = scratch("goname");
    spec(
        &dir,
        "orders.created.v1.yaml",
        &format!("{MINIMAL}  - name: schema\n    type: string\n    goName: SchemaName\n"),
    );
    let out = dir.join("out.go");
    assert_eq!(execute(&request(dir.join("spec"), out.clone(), false)).status, Status::Written);
    assert!(std::fs::read_to_string(&out).unwrap().contains("\tSchemaName string `json:\"schema,omitempty\"`"));
    let refused = refusal(&format!("{MINIMAL}  - name: schema\n    type: string\n"), "orders.created.v1.yaml");
    assert!(refused.contains("becomes Schema, a name the generated code reserves (Schema, Validate); set goName"), "{refused}");
}

#[test]
fn a_types_section_declares_named_scalars_for_its_file() {
    let dir = scratch("types");
    spec(
        &dir,
        "orders.created.v1.yaml",
        &format!("{MINIMAL}  - name: card\n    type: Sensitive\n    required: true\ntypes:\n  Sensitive: string\n"),
    );
    let out = dir.join("out.go");
    assert_eq!(execute(&request(dir.join("spec"), out.clone(), false)).status, Status::Written);
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.contains("\tCard    Sensitive `json:\"card\"`"), "{text}");
    assert!(text.contains("\tif p.Card == \"\" {"));
    let unknown = refusal(&format!("{MINIMAL}  - name: card\n    type: Sensitive\n"), "orders.created.v1.yaml");
    assert!(unknown.contains("has type \"Sensitive\""), "{unknown}");
}

#[test]
fn x_keys_and_ext_pass_through_to_templates() {
    let dir = scratch("ext");
    spec(
        &dir,
        "orders.created.v1.yaml",
        &format!("{MINIMAL}x-owner: billing\next:\n  tier: gold\n").replace(
            "    required: true\n",
            "    required: true\n    x-pii: none\n",
        ),
    );
    std::fs::create_dir_all(dir.join("tpl/append")).unwrap();
    std::fs::write(
        dir.join("tpl/append/ext.j2"),
        "{% for e in events %}var Owner = {{ e.ext.owner|goquote }} + {{ e.ext.tier|goquote }} + {{ e.fields[0].ext.pii|goquote }}\n{% endfor %}",
    )
    .unwrap();
    let mut req = request(dir.join("spec"), dir.join("out.go"), false);
    req.template_dir = Some(dir.join("tpl"));
    assert_eq!(execute(&req).status, Status::Written);
    assert!(std::fs::read_to_string(dir.join("out.go")).unwrap().ends_with("var Owner = \"billing\" + \"gold\" + \"none\"\n"));
    let both = refusal(&format!("{MINIMAL}x-owner: a\next:\n  owner: b\n"), "orders.created.v1.yaml");
    assert!(both.contains("x-owner and ext.owner are both declared"), "{both}");
}

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::render::{Request, Status, execute, read_locks, sha256_hex};

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/migrations")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join("forge-gen-migrations-tests")
        .join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("migrations")).unwrap();
    dir
}

fn request(dir: &Path, check: bool) -> Request {
    Request {
        target: String::from("go-migrations"),
        input: dir.join("migrations"),
        out: dir.join("out.go"),
        package: String::from("migrations"),
        template_dir: None,
        properties: BTreeMap::new(),
        check,
        layout: crate::render::Layout::Single,
    }
}

fn sql(dir: &Path, name: &str, body: &str) {
    std::fs::write(dir.join("migrations").join(name), body).unwrap();
}

#[test]
fn the_committed_example_has_no_drift() {
    let ex = example();
    let receipt = execute(&Request {
        target: String::from("go-migrations"),
        input: ex.join("migrations"),
        out: ex.join("schema/migrations_gen.go"),
        package: String::from("schema"),
        template_dir: None,
        properties: BTreeMap::new(),
        check: true,
        layout: crate::render::Layout::Single,
    });
    assert_eq!(receipt.status, Status::Clean, "{receipt:?}");
    assert_eq!(receipt.inputs, 3);
}

#[test]
fn the_list_is_ordered_and_carries_version_name_sha_and_sql() {
    let ex = example();
    let text = std::fs::read_to_string(ex.join("schema/migrations_gen.go")).unwrap();
    let mut last = 0;
    for entry in std::fs::read_dir(ex.join("migrations")).unwrap() {
        let path = entry.unwrap().path();
        let body = std::fs::read(&path).unwrap();
        let stem = path.file_stem().unwrap().to_str().unwrap().to_string();
        let (digits, name) = stem.split_once('_').unwrap();
        let version: u64 = digits.parse().unwrap();
        let row = format!(
            "{{Version: {version}, Name: \"{name}\", SHA256: \"{}\", SQL: sql{digits}",
            sha256_hex(&body)
        );
        assert!(text.contains(&row), "{row}");
        last = last.max(version);
    }
    let rows: Vec<u64> = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("{Version: "))
        .map(|l| l.split(',').next().unwrap().parse().unwrap())
        .collect();
    assert_eq!(rows, (1..=last).collect::<Vec<_>>());
    assert!(text.contains("CREATE TABLE orders ("));
}

#[test]
fn an_edited_migration_fails_check_and_write() {
    let dir = scratch("edited");
    sql(&dir, "0001_create_orders.sql", "CREATE TABLE orders (id TEXT);\n");
    assert_eq!(execute(&request(&dir, false)).status, Status::Written);
    sql(&dir, "0001_create_orders.sql", "CREATE TABLE orders (id BIGINT);\n");
    for check in [true, false] {
        let receipt = execute(&request(&dir, check));
        assert_eq!(receipt.status, Status::Frozen);
        assert!(receipt.problems[0].starts_with("0001 is published and frozen"));
    }
}

#[test]
fn a_removed_or_renamed_migration_fails_check() {
    let dir = scratch("removed");
    sql(&dir, "0001_create_orders.sql", "CREATE TABLE orders (id TEXT);\n");
    sql(&dir, "0002_add_status.sql", "ALTER TABLE orders ADD status TEXT;\n");
    execute(&request(&dir, false));
    std::fs::remove_file(dir.join("migrations/0002_add_status.sql")).unwrap();
    let removed = execute(&request(&dir, true));
    assert_eq!(removed.status, Status::Frozen);
    assert!(removed.problems[0].contains("was removed"));
    sql(&dir, "0002_add_state.sql", "ALTER TABLE orders ADD status TEXT;\n");
    assert_eq!(execute(&request(&dir, true)).status, Status::Frozen);
}

#[test]
fn a_new_migration_appends_and_an_inserted_one_is_refused() {
    let dir = scratch("append");
    sql(&dir, "0001_create_orders.sql", "CREATE TABLE orders (id TEXT);\n");
    sql(&dir, "0003_add_index.sql", "CREATE INDEX o ON orders (id);\n");
    execute(&request(&dir, false));
    sql(&dir, "0004_add_total.sql", "ALTER TABLE orders ADD total BIGINT;\n");
    assert_eq!(execute(&request(&dir, true)).status, Status::Drift);
    assert_eq!(execute(&request(&dir, false)).status, Status::Written);
    let keys: Vec<String> = read_locks(&std::fs::read_to_string(dir.join("out.go")).unwrap())
        .into_iter()
        .map(|l| l.key)
        .collect();
    assert_eq!(keys, ["0001", "0003", "0004"]);
    sql(&dir, "0002_backfill.sql", "UPDATE orders SET total = 0;\n");
    let inserted = execute(&request(&dir, true));
    assert_eq!(inserted.status, Status::Frozen);
    assert_eq!(
        inserted.problems,
        vec![String::from(
            "0002 is new but sorts before published 0004; append only"
        )]
    );
}

#[test]
fn sql_with_a_backtick_is_quoted_not_raw() {
    let dir = scratch("backtick");
    sql(&dir, "0001_create.sql", "CREATE TABLE `t` (id INT);\n");
    execute(&request(&dir, false));
    let text = std::fs::read_to_string(dir.join("out.go")).unwrap();
    assert!(text.contains("const sql0001Create = \"CREATE TABLE `t` (id INT);\\n\"\n"));
}

#[test]
fn refusals_name_the_file() {
    let cases: [(&[(&str, &str)], &str); 5] = [
        (&[("1_a.sql", "SELECT 1;")], "file name must be NNNN_name.sql"),
        (&[("0001_Bad.sql", "SELECT 1;")], "file name must be NNNN_name.sql"),
        (&[("0000_zero.sql", "SELECT 1;")], "versions start at 1"),
        (&[("0001_empty.sql", "  \n")], "migration is empty"),
        (
            &[("0001_a.sql", "SELECT 1;"), ("0001_b.sql", "SELECT 2;")],
            "version 0001 is declared twice (a and b)",
        ),
    ];
    for (i, (files, expected)) in cases.iter().enumerate() {
        let dir = scratch(&format!("refuse-{i}"));
        for (name, body) in *files {
            sql(&dir, name, body);
        }
        let receipt = execute(&request(&dir, false));
        assert_eq!(receipt.status, Status::Error);
        assert!(receipt.problems[0].contains(expected), "{:?}", receipt.problems);
    }
    let dir = scratch("widths");
    sql(&dir, "0001_a.sql", "SELECT 1;");
    sql(&dir, "00002_b.sql", "SELECT 2;");
    assert!(execute(&request(&dir, false)).problems[0].contains("same number of digits"));
}

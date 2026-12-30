use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::render::{Layout, Request, Status, execute};

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/python-client")
}

fn request(input: PathBuf, out: PathBuf, properties: &[(&str, &str)], check: bool) -> Request {
    Request {
        target: String::from("python-client"),
        input,
        out,
        package: String::from("shelf"),
        template_dir: None,
        properties: properties.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect::<BTreeMap<_, _>>(),
        check,
        layout: Layout::Single,
    }
}

fn scratch() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join("forge-gen-python-client").join(format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn spec() -> String {
    std::fs::read_to_string(example().join("openapi.yaml")).unwrap()
}

fn rendered(spec: &str, properties: &[(&str, &str)]) -> Result<String, String> {
    let dir = scratch();
    std::fs::write(dir.join("s.yaml"), spec).unwrap();
    let r = execute(&request(dir.join("s.yaml"), dir.join("o.py"), properties, false));
    if r.status == Status::Written {
        Ok(std::fs::read_to_string(dir.join("o.py")).unwrap())
    } else {
        assert!(!dir.join("o.py").exists());
        Err(r.problems.join("\n"))
    }
}

#[test]
fn the_committed_client_is_what_the_contract_renders_and_an_edit_is_drift() {
    let out = example().join("python/shelf.py");
    let r = execute(&request(example().join("openapi.yaml"), out.clone(), &[], true));
    assert_eq!(r.status, Status::Clean, "{r:?}");
    let edited = scratch().join("o.py");
    std::fs::write(&edited, std::fs::read_to_string(out).unwrap().replace("removeThing", "dropThing")).unwrap();
    assert_eq!(execute(&request(example().join("openapi.yaml"), edited, &[], true)).status, Status::Drift);
}

#[test]
fn chosen_operations_carry_only_the_models_they_need() {
    let py = rendered(&spec(), &[("operations", "removeThing, getLabel")]).unwrap();
    assert!(py.contains("def remove_thing(") && py.contains("def get_label(") && py.contains("class Problem("));
    for gone in ["def list_things(", "class Thing(", "class NewThing(", "StrEnum", "TypeAdapter"] {
        assert!(!py.contains(gone), "{gone}");
    }
    let why = rendered(&spec(), &[("operations", "removeThing,sellThing")]).unwrap_err();
    assert!(why.ends_with("operations: sellThing is not in the contract"), "{why}");
}

#[test]
fn an_answer_takes_a_new_field_and_a_body_does_not() {
    let py = rendered(&spec(), &[]).unwrap();
    assert!(py.contains("class NewThing(_Body):") && py.contains("class Thing(_Answer):"));
}

#[test]
fn async_awaits_every_call() {
    let py = rendered(&spec(), &[("mode", "async")]).unwrap();
    assert!(py.contains("httpx.AsyncClient(") && py.contains("async def add_thing(") && py.contains("await self._send("));
    assert!(!py.contains("= self._send(") && !py.contains("\n    def add_thing("));
}

#[test]
fn a_stream_is_a_loop_and_says_how_it_ends() {
    let py = rendered(&spec(), &[]).unwrap();
    assert!(py.contains(") -> Iterator[Thing]:") && py.contains("yield Thing.model_validate_json(one)"));
    let py = rendered(&spec(), &[("mode", "async")]).unwrap();
    assert!(py.contains(") -> AsyncIterator[Thing]:") && py.contains("async for one in self._follow("));
    let py = rendered(&spec(), &[("operations", "getLabel")]).unwrap();
    assert!(!py.contains("_follow") && !py.contains("import time") && !py.contains("Iterator"));
}

#[test]
fn what_it_cannot_say_in_types_is_refused_by_name() {
    for (from, to, why) in [
        ("notes: {type: object}", "notes: {type: object, properties: {a: {type: string}}}", "Thing.notes: an object inside another needs a name"),
        ("notes: {type: object}", "notes: {type: string, format: ipv4}", "Thing.notes: format ipv4 is not supported"),
        ("notes: {type: object}", "notes: {allOf: []}", "Thing.notes: allOf is not supported"),
        ("notes: {type: object}", "notes: {anyOf: [{type: string}, {type: integer}]}", "Thing.notes: anyOf is supported for one schema or null"),
        ("notes: {type: object}", "Name: {type: string}", "Thing: two entries both become name"),
        ("$ref: \"#/components/schemas/State\"", "$ref: \"#/components/schemas/Gone\"", "names nothing"),
        ("operationId: getLabel", "operationId: listThings", "listThings: the method name list_things is taken"),
        ("operationId: getLabel", "summary2: x", "has no operationId"),
        ("      x-effect: change\n", "", "addThing: does not say x-effect, and others do"),
        ("    delete:\n", "    options:\n", "options is not supported"),
        ("in: path, required: true", "in: cookie", "parameter name is in \"cookie\""),
        ("/things/{name}/label:", "/things/label:", "name is not in the path"),
        ("        - {name: Last-Event-ID, in: header, schema: {type: string}}\n", "", "takes the header Last-Event-ID"),
        ("        \"204\": {description: nothing comes after the last one}\n", "", "a stream answers 204"),
        ("text/plain: {schema: {type: string}}", "text/plain: {}", "content without a schema"),
        ("\"204\": {description: gone}", "\"404\": {description: gone}", "needs one answer that is a success"),
    ] {
        let changed = spec().replacen(from, to, 1);
        assert_ne!(changed, spec(), "{from}");
        let changed = if from == "\"204\": {description: gone}" { changed.replacen("        \"404\": {$ref: \"#/components/responses/Refused\"}\n", "", 1) } else { changed };
        let got = rendered(&changed, &[]).unwrap_err();
        assert!(got.contains(why), "{got}\nwant {why}");
    }
    let reserved = spec().replace("NewThing", "Client");
    assert!(rendered(&reserved, &[]).unwrap_err().ends_with("Client: is a name the generated code reserves"));
    assert!(rendered(&spec(), &[("mode", "fast")]).unwrap_err().contains("not one of sync, async"));
    assert!(rendered(&spec(), &[("colour", "red")]).unwrap_err().contains("is no property of python-client"));
}

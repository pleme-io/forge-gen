use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Serialize;
use serde_yaml::{Mapping, Value};

use super::{LockEntry, LockPolicy, Plan, RenderError, Target, schema::snake, sha256_hex};

pub struct PythonClient;

const RESERVED: &[&str] = &[
    "Any", "BaseModel", "Client", "ConfigDict", "Field", "Final", "Literal", "OPERATIONS",
    "Operation", "RefusedError", "Iterator", "AsyncIterator", "StrEnum", "TypeAdapter", "None", "True", "False",
];

const KEYWORDS: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda",
    "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with", "yield", "self",
];

const MODEL_NAMES: &[&str] = &[
    "construct", "copy", "dict", "fields", "from_orm", "json", "model_computed_fields",
    "model_config", "model_construct", "model_copy", "model_dump", "model_dump_json",
    "model_extra", "model_fields", "model_fields_set", "model_json_schema", "model_post_init",
    "model_rebuild", "model_validate", "model_validate_json", "model_validate_strings",
    "parse_file", "parse_obj", "parse_raw", "schema", "schema_json", "update_forward_refs",
    "validate",
];

const METHODS: &[&str] = &["get", "put", "post", "delete", "patch"];

const SCHEMA_KEYS: &[&str] = &[
    "$ref", "additionalProperties", "anyOf", "default", "description", "enum", "format", "items",
    "maxLength", "maximum", "minLength", "minimum", "pattern", "properties", "required", "title",
    "type",
];

#[derive(Debug, Serialize)]
struct Member {
    name: String,
    line: String,
}

#[derive(Debug, Serialize)]
struct Model {
    name: String,
    kind: &'static str,
    doc: String,
    strict: bool,
    members: Vec<Member>,
}

#[derive(Debug, Serialize)]
struct Param {
    name: String,
    wire: String,
    place: String,
    ty: String,
    required: bool,
}

#[derive(Debug, Serialize)]
struct Call {
    id: String,
    name: String,
    method: String,
    path: String,
    url: String,
    doc: String,
    params: Vec<Param>,
    body: String,
    answer: &'static str,
    ty: String,
    traits: Vec<(String, String)>,
}

const LAST_SEEN: &str = "last_event_id";

struct Reader<'a> {
    input: &'a Path,
    root: &'a Mapping,
}

fn get<'v>(m: &'v Mapping, key: &str) -> Option<&'v Value> {
    m.get(Value::String(key.to_string()))
}

fn text<'v>(m: &'v Mapping, key: &str) -> Option<&'v str> {
    get(m, key).and_then(Value::as_str)
}

fn quote(s: &str) -> String {
    serde_json::to_string(&s.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default()
}

fn verbatim(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

fn ident(wire: &str) -> String {
    let s = snake(wire);
    if KEYWORDS.contains(&s.as_str()) || MODEL_NAMES.contains(&s.as_str()) {
        s + "_"
    } else {
        s
    }
}

fn constant(value: &str) -> String {
    let s: String = snake(value)
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' })
        .collect();
    match s.chars().next() {
        None => String::from("EMPTY"),
        Some(c) if c.is_ascii_digit() => format!("V_{s}"),
        Some(_) => s,
    }
}

impl<'a> Reader<'a> {
    fn no(&self, at: &str, why: impl std::fmt::Display) -> RenderError {
        RenderError::input(self.input, format!("{at}: {why}"))
    }

    fn map<'v>(&self, at: &str, v: &'v Value) -> Result<&'v Mapping, RenderError> {
        v.as_mapping().ok_or_else(|| self.no(at, "is not an object"))
    }

    fn follow<'v>(&self, at: &str, v: &'v Value) -> Result<&'v Mapping, RenderError>
    where
        'a: 'v,
    {
        let m = self.map(at, v)?;
        let Some(link) = text(m, "$ref") else {
            return Ok(m);
        };
        let mut here: &'v Value = self
            .root
            .iter()
            .find(|(k, _)| k.as_str() == Some("components"))
            .map(|(_, v)| v)
            .ok_or_else(|| self.no(at, "a $ref and no components"))?;
        let rest = link
            .strip_prefix("#/components/")
            .ok_or_else(|| self.no(at, format!("$ref {link} is outside #/components/")))?;
        for part in rest.split('/') {
            here = here
                .as_mapping()
                .and_then(|m| get(m, part))
                .ok_or_else(|| self.no(at, format!("$ref {link} names nothing")))?;
        }
        self.map(link, here)
    }

    fn schemas(&self) -> Mapping {
        get(self.root, "components")
            .and_then(Value::as_mapping)
            .and_then(|c| get(c, "schemas"))
            .and_then(Value::as_mapping)
            .cloned()
            .unwrap_or_default()
    }

    fn known(&self, at: &str, m: &Mapping) -> Result<(), RenderError> {
        for k in m.keys() {
            let k = k.as_str().unwrap_or_default();
            if !SCHEMA_KEYS.contains(&k) && !k.starts_with("x-") {
                return Err(self.no(at, format!("{k} is not supported")));
            }
        }
        Ok(())
    }

    fn ty(&self, at: &str, v: &Value, seen: &mut BTreeSet<String>) -> Result<String, RenderError> {
        let m = self.map(at, v)?;
        self.known(at, m)?;
        if let Some(link) = text(m, "$ref") {
            let name = link
                .strip_prefix("#/components/schemas/")
                .ok_or_else(|| self.no(at, format!("$ref {link} is no schema")))?;
            self.follow(at, v)?;
            seen.insert(name.to_string());
            return Ok(name.to_string());
        }
        if let Some(arms) = get(m, "anyOf").and_then(Value::as_sequence) {
            let real: Vec<&Value> = arms
                .iter()
                .filter(|a| a.as_mapping().and_then(|a| text(a, "type")) != Some("null"))
                .collect();
            if let ([one], true) = (real.as_slice(), arms.len() == 2) {
                return Ok(self.ty(at, one, seen)? + " | None");
            }
            return Err(self.no(at, "anyOf is supported for one schema or null"));
        }
        if let Some(values) = get(m, "enum").and_then(Value::as_sequence) {
            let all: Option<Vec<String>> =
                values.iter().map(|v| v.as_str().map(verbatim)).collect();
            let all = all.ok_or_else(|| self.no(at, "enum takes strings"))?;
            return Ok(format!("Literal[{}]", all.join(", ")));
        }
        Ok(match text(m, "type") {
            Some("string") => match text(m, "format") {
                Some("date-time") => String::from("datetime"),
                Some("date") => String::from("date"),
                None => String::from("str"),
                Some(f) => return Err(self.no(at, format!("format {f} is not supported"))),
            },
            Some("integer") => String::from("int"),
            Some("number") => String::from("float"),
            Some("boolean") => String::from("bool"),
            Some("array") => match get(m, "items") {
                Some(items) => format!("list[{}]", self.ty(at, items, seen)?),
                None => String::from("list[Any]"),
            },
            Some("object") => {
                if get(m, "properties").is_some() {
                    return Err(self.no(at, "an object inside another needs a name under components/schemas"));
                }
                match get(m, "additionalProperties") {
                    Some(v) if v.is_mapping() => format!("dict[str, {}]", self.ty(at, v, seen)?),
                    _ => String::from("dict[str, Any]"),
                }
            }
            Some(t) => return Err(self.no(at, format!("type {t} is not supported"))),
            None if m.keys().all(|k| k.as_str() == Some("description")) => String::from("Any"),
            None => return Err(self.no(at, "has no type")),
        })
    }

    fn rules(m: &Mapping) -> Vec<String> {
        [("maxLength", "max_length"), ("minLength", "min_length"), ("maximum", "le"), ("minimum", "ge")]
            .iter()
            .filter_map(|(k, py)| get(m, k).and_then(Value::as_i64).map(|n| format!("{py}={n}")))
            .chain(text(m, "pattern").map(|p| format!("pattern={}", verbatim(p))))
            .collect()
    }

    fn model(&self, name: &str, v: &Value, strict: bool, seen: &mut BTreeSet<String>) -> Result<Model, RenderError> {
        let m = self.map(name, v)?;
        self.known(name, m)?;
        let doc = text(m, "description").map(quote).unwrap_or_default();
        if let Some(values) = get(m, "enum").and_then(Value::as_sequence) {
            let mut members = Vec::new();
            for v in values {
                let v = v.as_str().ok_or_else(|| self.no(name, "enum takes strings"))?;
                let member = constant(v);
                members.push(Member { line: format!("{member} = {}", verbatim(v)), name: member });
            }
            self.unique(name, &members)?;
            return Ok(Model { name: name.to_string(), kind: "enum", doc, strict, members });
        }
        let Some(props) = get(m, "properties").and_then(Value::as_mapping) else {
            let line = self.ty(name, v, seen)?;
            return Ok(Model { name: name.to_string(), kind: "alias", doc, strict, members: vec![Member { name: String::new(), line }] });
        };
        let required: BTreeSet<&str> = get(m, "required")
            .and_then(Value::as_sequence)
            .map(|s| s.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let mut members = Vec::new();
        for (k, p) in props {
            let wire = k.as_str().unwrap_or_default();
            let at = format!("{name}.{wire}");
            let rules = self.map(&at, p)?;
            let mut ty = self.ty(&at, p, seen)?;
            let field = ident(wire);
            let mut args = Vec::new();
            if !required.contains(wire) {
                if !ty.ends_with(" | None") && ty != "Any" {
                    ty += " | None";
                }
                args.push(String::from("default=None"));
            }
            if field != wire {
                args.push(format!("validation_alias={0}, serialization_alias={0}", verbatim(wire)));
            }
            args.extend(Self::rules(rules));
            if let Some(d) = text(rules, "description") {
                args.push(format!("description={}", quote(d)));
            }
            let line = match args.as_slice() {
                [] => format!("{field}: {ty}"),
                [one] if one == "default=None" => format!("{field}: {ty} = None"),
                all => format!("{field}: {ty} = Field({})", all.join(", ")),
            };
            members.push(Member { name: field, line });
        }
        self.unique(name, &members)?;
        Ok(Model { name: name.to_string(), kind: "object", doc, strict, members })
    }

    fn unique(&self, at: &str, members: &[Member]) -> Result<(), RenderError> {
        let mut seen = BTreeSet::new();
        for m in members {
            if !seen.insert(&m.name) {
                return Err(self.no(at, format!("two entries both become {}", m.name)));
            }
        }
        Ok(())
    }

    fn json<'v>(&self, at: &str, m: &'v Mapping) -> Result<Option<(&'v str, &'v Value)>, RenderError> {
        let Some(content) = get(m, "content").and_then(Value::as_mapping) else {
            return Ok(None);
        };
        let mut all = content.iter();
        match (all.next(), all.next()) {
            (Some((kind, v)), None) => {
                let schema = v.as_mapping().and_then(|v| get(v, "schema"));
                let schema = schema.ok_or_else(|| self.no(at, "content without a schema"))?;
                Ok(Some((kind.as_str().unwrap_or_default(), schema)))
            }
            _ => Err(self.no(at, "one kind of content is supported")),
        }
    }
}

struct Found {
    calls: Vec<Call>,
    asked: BTreeSet<String>,
    answered: BTreeSet<String>,
    problems: BTreeSet<String>,
}

fn one_call(r: &Reader<'_>, path: &str, shared: Option<&Value>, method: &str, op: &Mapping, found: &mut Found) -> Result<(), RenderError> {
    let at = format!("{} {path}", method.to_uppercase());
    let id = text(op, "operationId").ok_or_else(|| r.no(&at, "has no operationId"))?;
    let mut params = Vec::new();
    for list in [shared, get(op, "parameters")].into_iter().flatten() {
        for p in list.as_sequence().ok_or_else(|| r.no(&at, "parameters is a list"))? {
            let p = r.follow(&at, p)?;
            let wire = text(p, "name").ok_or_else(|| r.no(&at, "a parameter without a name"))?;
            let place = text(p, "in").unwrap_or_default();
            if !["path", "query", "header"].contains(&place) {
                return Err(r.no(&at, format!("parameter {wire} is in {place:?}")));
            }
            let schema = get(p, "schema").ok_or_else(|| r.no(&at, format!("parameter {wire} has no schema")))?;
            let bare = if place == "header" { wire.strip_prefix("X-").unwrap_or(wire) } else { wire };
            params.push(Param {
                name: ident(&bare.replace('-', "_")).to_lowercase().replace("__", "_"),
                wire: wire.to_string(),
                place: place.to_string(),
                ty: r.ty(&format!("{at} {wire}"), schema, &mut found.asked)?,
                required: place == "path" || get(p, "required").and_then(Value::as_bool).unwrap_or(false),
            });
        }
    }
    params.sort_by_key(|p| !p.required);
    let mut url = path.to_string();
    for p in params.iter().filter(|p| p.place == "path") {
        let hole = format!("{{{}}}", p.wire);
        if !url.contains(&hole) {
            return Err(r.no(&at, format!("{} is not in the path", p.wire)));
        }
        url = url.replace(&hole, &format!("{{_part({})}}", p.name));
    }
    let body = match get(op, "requestBody") {
        None => String::new(),
        Some(b) => match r.json(&at, r.follow(&at, b)?)? {
            Some(("application/json", schema)) => r.ty(&at, schema, &mut found.asked)?,
            _ => return Err(r.no(&at, "a request body is application/json")),
        },
    };
    let responses = get(op, "responses").and_then(Value::as_mapping).ok_or_else(|| r.no(&at, "has no responses"))?;
    let (mut answer, mut ty, mut good, mut ends) = ("none", String::from("None"), 0, false);
    for (code, resp) in responses {
        let code = code.as_str().map(str::to_string).or_else(|| code.as_u64().map(|n| n.to_string())).unwrap_or_default();
        let content = r.json(&at, r.follow(&at, resp)?)?;
        if !code.starts_with('2') {
            if let Some(("application/json", schema)) = content {
                let name = r.ty(&at, schema, &mut found.answered)?;
                found.problems.insert(name);
            }
            continue;
        }
        if code == "204" && content.is_none() {
            ends = true;
            continue;
        }
        good += 1;
        if let Some((kind, schema)) = content {
            if kind == "text/event-stream" {
                if method != "get" || !params.iter().any(|p| p.name == LAST_SEEN) {
                    return Err(r.no(&at, "a stream is read with get and takes the header Last-Event-ID, to go on after a cut"));
                }
                answer = "stream";
                ty = r.ty(&at, schema, &mut found.answered)?;
            } else if kind == "application/json" {
                answer = "json";
                ty = r.ty(&at, schema, &mut found.answered)?;
            } else {
                answer = "text";
                ty = String::from("str");
            }
        }
    }
    if answer == "stream" && !ends {
        return Err(r.no(&at, "a stream answers 204 when nothing comes after the last one"));
    }
    if good + usize::from(ends && answer != "stream") != 1 {
        return Err(r.no(&at, "needs one answer that is a success"));
    }
    let traits = op
        .iter()
        .filter_map(|(k, v)| Some((k.as_str()?.strip_prefix("x-")?, v.as_str()?)))
        .map(|(k, v)| (ident(k), v.to_string()))
        .collect();
    found.calls.push(Call {
        id: id.to_string(),
        name: ident(id),
        method: method.to_uppercase(),
        path: path.to_string(),
        url: if url == path { verbatim(path) } else { format!("f{}", verbatim(&url)) },
        doc: quote(text(op, "summary").or_else(|| text(op, "description")).unwrap_or(id)),
        params,
        body,
        answer,
        ty,
        traits,
    });
    Ok(())
}

fn wanted(properties: &BTreeMap<String, String>) -> Option<BTreeSet<String>> {
    properties.get("operations").map(|all| {
        all.split([',', ' ']).filter(|s| !s.is_empty()).map(str::to_string).collect()
    })
}

fn reach(r: &Reader<'_>, all: &Mapping, from: BTreeSet<String>) -> Result<BTreeSet<String>, RenderError> {
    let mut done = BTreeSet::new();
    let mut next: Vec<String> = from.into_iter().collect();
    while let Some(name) = next.pop() {
        if !done.insert(name.clone()) {
            continue;
        }
        let mut seen = BTreeSet::new();
        r.model(&name, get(all, &name).ok_or_else(|| r.no(&name, "is no schema"))?, false, &mut seen)?;
        next.extend(seen);
    }
    Ok(done)
}

fn plan(input: &Path, properties: &BTreeMap<String, String>) -> Result<Plan, RenderError> {
    let raw = std::fs::read(input).map_err(|e| RenderError::input(input, e))?;
    let doc: Value = serde_yaml::from_slice(&raw).map_err(|e| RenderError::input(input, e))?;
    let root = doc.as_mapping().ok_or_else(|| RenderError::input(input, "is not an object"))?;
    let r = Reader { input, root };
    for k in properties.keys() {
        if !["operations", "mode"].contains(&k.as_str()) {
            return Err(r.no(k, "is no property of python-client (operations, mode)"));
        }
    }
    let mode = properties.get("mode").map_or("sync", String::as_str);
    if !["sync", "async"].contains(&mode) {
        return Err(r.no("mode", format!("{mode:?} is not one of sync, async")));
    }
    let info = get(root, "info").and_then(Value::as_mapping).ok_or_else(|| r.no("info", "is missing"))?;
    let title = text(info, "title").unwrap_or("api");
    let mut found = Found { calls: Vec::new(), asked: BTreeSet::new(), answered: BTreeSet::new(), problems: BTreeSet::new() };
    let mut left = wanted(properties);
    let paths = get(root, "paths").and_then(Value::as_mapping).ok_or_else(|| r.no("paths", "is missing"))?;
    for (path, item) in paths {
        let path = path.as_str().unwrap_or_default();
        let item = r.map(path, item)?;
        for (method, op) in item {
            let method = method.as_str().unwrap_or_default();
            if method == "parameters" || method.starts_with("x-") {
                continue;
            }
            if !METHODS.contains(&method) {
                return Err(r.no(path, format!("{method} is not supported")));
            }
            let op = r.map(path, op)?;
            let id = text(op, "operationId").unwrap_or_default();
            if let Some(names) = left.as_mut() {
                if !names.remove(id) {
                    continue;
                }
            }
            one_call(&r, path, get(item, "parameters"), method, op, &mut found)?;
        }
    }
    if let Some(name) = left.unwrap_or_default().first() {
        return Err(r.no("operations", format!("{name} is not in the contract")));
    }
    let mut names = BTreeSet::new();
    for c in &found.calls {
        if !names.insert(&c.name) || c.name.starts_with('_') || c.name == "close" {
            return Err(r.no(&c.id, format!("the method name {} is taken", c.name)));
        }
    }
    let all = r.schemas();
    let answered = reach(&r, &all, found.answered)?;
    let mut every = reach(&r, &all, found.asked)?;
    every.extend(answered.iter().cloned());
    let mut models = Vec::new();
    for name in &every {
        if RESERVED.contains(&name.as_str()) {
            return Err(r.no(name, "is a name the generated code reserves"));
        }
        let v = get(&all, name).ok_or_else(|| r.no(name, "is no schema"))?;
        models.push(r.model(name, v, !answered.contains(name), &mut BTreeSet::new())?);
    }
    let mut traits: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for c in &found.calls {
        for (k, v) in &c.traits {
            traits.entry(k).or_default().insert(v);
        }
    }
    for c in &found.calls {
        if let Some(k) = traits.keys().find(|k| !c.traits.iter().any(|(have, _)| have == *k)) {
            return Err(r.no(&c.id, format!("does not say x-{k}, and others do")));
        }
    }
    let traits: Vec<(String, String)> = traits
        .into_iter()
        .map(|(k, v)| (k.to_string(), format!("Literal[{}]", v.into_iter().map(verbatim).collect::<Vec<_>>().join(", "))))
        .collect();
    let used = |word: &str| {
        let part = |s: &str| s.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| w == word);
        models.iter().flat_map(|m| &m.members).any(|m| part(m.line.split(" = ").next().unwrap_or_default().trim_start_matches(&m.name[..])))
            || found.calls.iter().any(|c| part(&c.ty) || part(&c.body) || c.params.iter().any(|p| part(&p.ty)))
    };
    let problem = match found.problems.iter().collect::<Vec<_>>().as_slice() {
        [] => String::new(),
        [one] => (*one).clone(),
        _ => return Err(r.no("responses", "every refusal has one schema")),
    };
    let context = serde_json::json!({
        "title": title,
        "version": text(info, "version").unwrap_or_default(),
        "doc": quote(&format!("{title}: {}", text(info, "description").unwrap_or("a typed client"))),
        "asynchronous": mode == "async",
        "uses": {
            "any": used("Any"), "date": used("date"), "datetime": used("datetime"),
            "literal": used("Literal") || !traits.is_empty(),
            "field": models.iter().flat_map(|m| &m.members).any(|m| m.line.contains(" = Field(")),
            "enums": models.iter().any(|m| m.kind == "enum"),
            "lists": found.calls.iter().any(|c| ["json", "stream"].contains(&c.answer) && !every.contains(&c.ty)),
            "streams": found.calls.iter().any(|c| c.answer == "stream"),
            "path": found.calls.iter().any(|c| c.params.iter().any(|p| p.place == "path")),
        },
        "models": models,
        "named": every,
        "calls": found.calls,
        "traits": traits,
        "problem": problem,
    });
    Ok(Plan {
        context,
        locks: vec![LockEntry { key: title.replace(' ', "-"), value: format!("sha256:{}", sha256_hex(&raw)) }],
        inputs: 1,
    })
}

impl Target for PythonClient {
    fn name(&self) -> &'static str {
        "python-client"
    }

    fn comment(&self) -> &'static str {
        "#"
    }

    fn entry(&self) -> &'static str {
        "file.py.j2"
    }

    fn lock_policy(&self) -> LockPolicy {
        LockPolicy { ordered: false, rewritable: true }
    }

    fn templates(&self) -> &'static [(&'static str, &'static str)] {
        &[("file.py.j2", include_str!("templates/python-client/file.py.j2"))]
    }

    fn plan(&self, input: &Path, properties: &BTreeMap<String, String>) -> Result<Plan, RenderError> {
        plan(input, properties)
    }
}

#[cfg(test)]
#[path = "python_client_tests.rs"]
mod tests;

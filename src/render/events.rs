use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::go::{self, Field, FieldSpec, Rules, TypeDeclSpec, Types};
use super::{LockEntry, Plan, RenderError, Target, sha256_hex, sorted_files};

pub struct GoEvents;

pub const DEFAULT_DATASCHEMA_PREFIX: &str = "urn:schema";
const FIELD_RESERVED: &[&str] = &["Schema", "Validate"];
const TYPE_RESERVED: &[&str] = &["Schema", "Schemas", "SchemaFor", "Token"];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EventSpec {
    subject: String,
    version: u32,
    stream: String,
    #[serde(default)]
    pattern: bool,
    #[serde(default, rename = "type")]
    go_type: Option<String>,
    #[serde(default)]
    dataschema: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    types: BTreeMap<String, TypeDeclSpec>,
    fields: Vec<FieldSpec>,
    #[serde(default)]
    ext: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Token {
    pub name: String,
    pub position: usize,
}

#[derive(Debug, Serialize)]
struct Event {
    index: usize,
    subject: String,
    version: u32,
    key: String,
    stream: String,
    pattern: bool,
    tokens: Vec<Token>,
    tokens_literal: String,
    dataschema: String,
    fingerprint: String,
    go_name: String,
    description: String,
    fields: Vec<Field>,
    columns: Vec<go::Column>,
    ext: serde_json::Map<String, serde_json::Value>,
}

fn segment_ok(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn token_name(segment: &str) -> Option<&str> {
    segment
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
}

pub fn subject_tokens(subject: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    for (position, segment) in subject.split('.').enumerate() {
        match token_name(segment) {
            Some(name) if segment_ok(name) => tokens.push(Token {
                name: name.to_string(),
                position,
            }),
            Some(_) => return Err(format!("token {segment:?} must be <[a-z][a-z0-9_-]*>")),
            None if segment_ok(segment) => {}
            None => {
                return Err(format!(
                    "subject {subject:?} must be dot-separated segments of [a-z][a-z0-9_-]* or <token>"
                ));
            }
        }
    }
    let names: BTreeSet<&str> = tokens.iter().map(|t| t.name.as_str()).collect();
    if names.len() != tokens.len() {
        return Err(format!("subject {subject:?} repeats a token"));
    }
    Ok(tokens)
}

fn stream_ok(s: &str) -> bool {
    !s.is_empty()
        && s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn exported_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_uppercase())
        && chars.all(|c| c.is_ascii_alphanumeric())
}

#[must_use]
pub fn fingerprint(subject: &str, version: u32, stream: &str, pattern: bool, fields: &[Field]) -> String {
    let canonical = serde_json::json!({
        "subject": subject,
        "version": version,
        "stream": stream,
        "pattern": pattern,
        "fields": fields.iter().map(Field::fingerprint_value).collect::<Vec<_>>(),
    });
    format!("sha256:{}", sha256_hex(canonical.to_string().as_bytes()))
}

fn load(path: &Path, prefix: &str, shared: &Types) -> Result<(Event, Types), RenderError> {
    let text = std::fs::read_to_string(path).map_err(|e| RenderError::input(path, e))?;
    let mut value: serde_yaml::Value =
        serde_yaml::from_str(&text).map_err(|e| RenderError::input(path, e))?;
    go::split_ext(&mut value, &["fields"]).map_err(|e| RenderError::input(path, e))?;
    let spec: EventSpec = serde_yaml::from_value(value).map_err(|e| RenderError::input(path, e))?;
    let fail = |reason: String| Err(RenderError::input(path, reason));
    let tokens = subject_tokens(&spec.subject).map_err(|e| RenderError::input(path, e))?;
    match (spec.pattern, tokens.is_empty()) {
        (true, true) => return fail(format!("subject {:?}: pattern: true needs at least one <token>", spec.subject)),
        (false, false) => return fail(format!("subject {:?} has tokens; set pattern: true", spec.subject)),
        _ => {}
    }
    if spec.version == 0 {
        return fail(String::from("version starts at 1"));
    }
    if !stream_ok(&spec.stream) {
        return fail(format!("stream {:?} must match [A-Za-z0-9_-]+", spec.stream));
    }
    let key = format!("{}.v{}", spec.subject, spec.version);
    let bare = key.replace(['<', '>'], "");
    let file = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if file != format!("{key}.yaml") && file != format!("{bare}.yaml") {
        return fail(format!("file name must be {bare}.yaml"));
    }
    if spec.fields.is_empty() {
        return fail(format!("{key}: fields needs at least one field"));
    }
    let types = shared.merged(&spec.types).map_err(|e| RenderError::input(path, e))?;
    let rules = Rules {
        reserved: FIELD_RESERVED,
        allow_mask: None,
        types: &types,
        default_kind: None,
    };
    let fields = go::resolve_fields(path, &key, &spec.fields, &rules)?;
    let go_name = match spec.go_type {
        Some(t) if exported_ident(&t) => t,
        Some(t) => return fail(format!("type {t:?} must match [A-Z][A-Za-z0-9]*")),
        None => format!(
            "{}V{}",
            go::pascal(&spec.subject.replace(['<', '>'], "")),
            spec.version
        ),
    };
    if TYPE_RESERVED.contains(&go_name.as_str()) {
        return fail(format!(
            "{key} becomes type {go_name}, a name the generated code reserves ({}); set type",
            TYPE_RESERVED.join(", ")
        ));
    }
    let tokens_literal = if tokens.is_empty() {
        String::new()
    } else {
        format!(
            "[]Token{{{}}}",
            tokens
                .iter()
                .map(|t| format!("{{Name: {}, Position: {}}}", go::quote(&t.name), t.position))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    Ok((
        Event {
            index: 0,
            fingerprint: fingerprint(&spec.subject, spec.version, &spec.stream, spec.pattern, &fields),
            dataschema: spec
                .dataschema
                .unwrap_or_else(|| format!("{prefix}:{}:v{}", spec.subject, spec.version)),
            go_name,
            columns: fields.iter().map(Field::column).collect(),
            description: spec.description.unwrap_or_default(),
            subject: spec.subject,
            version: spec.version,
            stream: spec.stream,
            pattern: spec.pattern,
            tokens,
            tokens_literal,
            key,
            fields,
            ext: spec.ext,
        },
        types,
    ))
}

impl Target for GoEvents {
    fn name(&self) -> &'static str {
        "go-events"
    }

    fn templates(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("file.go.j2", include_str!("templates/go-events/file.go.j2")),
            ("event.j2", include_str!("templates/go-events/event.j2")),
            (
                "validate_field.j2",
                include_str!("templates/go-events/validate_field.j2"),
            ),
        ]
    }

    fn plan(
        &self,
        input: &Path,
        properties: &BTreeMap<String, String>,
    ) -> Result<Plan, RenderError> {
        let prefix = properties
            .get("dataschemaPrefix")
            .map_or(DEFAULT_DATASCHEMA_PREFIX, String::as_str);
        let shared = Types::from_property(properties.get("types")).map_err(|reason| {
            RenderError::Property {
                entry: format!("types: {reason}"),
            }
        })?;
        let files = sorted_files(input, "yaml")?;
        if files.is_empty() {
            return Err(RenderError::input(input, "no <subject>.v<N>.yaml files"));
        }
        let mut events = Vec::new();
        let mut local_types: BTreeMap<String, String> = BTreeMap::new();
        for file in &files {
            let (event, types) = load(file, prefix, &shared)?;
            for name in types.local_names() {
                if TYPE_RESERVED.contains(&name) {
                    return Err(RenderError::input(
                        file,
                        format!("declared type {name} is a name the generated code reserves ({})", TYPE_RESERVED.join(", ")),
                    ));
                }
                local_types.insert(name.to_string(), event.key.clone());
            }
            events.push(event);
        }
        events.sort_by(|a, b| (&a.subject, a.version).cmp(&(&b.subject, b.version)));
        let mut names = BTreeSet::new();
        for (index, event) in events.iter_mut().enumerate() {
            if !names.insert(event.go_name.clone()) || local_types.contains_key(&event.go_name) {
                return Err(RenderError::input(
                    input,
                    format!("{} and another declaration both become type {}", event.key, event.go_name),
                ));
            }
            event.index = index;
        }
        let all_fields: Vec<&Field> = events.iter().flat_map(|e| &e.fields).collect();
        let needs_fmt = all_fields.iter().any(|f| go::validates(f));
        let imports = go::imports(&all_fields, needs_fmt, &["strings"]);
        let locks = events
            .iter()
            .map(|e| LockEntry {
                key: e.key.clone(),
                value: e.fingerprint.clone(),
            })
            .collect();
        Ok(Plan {
            context: serde_json::json!({ "events": events, "imports": imports }),
            locks,
            inputs: files.len(),
        })
    }
}

#[cfg(test)]
#[path = "events_tests.rs"]
mod tests;

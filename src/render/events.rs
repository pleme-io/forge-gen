use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::go::{self, Field, FieldSpec};
use super::{LockEntry, Plan, RenderError, Target, sha256_hex, sorted_files};

pub struct GoEvents;

pub const DEFAULT_DATASCHEMA_PREFIX: &str = "urn:schema";
const RESERVED: &[&str] = &["Schema", "Validate"];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EventSpec {
    subject: String,
    version: u32,
    stream: String,
    #[serde(default)]
    dataschema: Option<String>,
    #[serde(default)]
    description: Option<String>,
    fields: Vec<FieldSpec>,
}

#[derive(Debug, Serialize)]
struct Event {
    index: usize,
    subject: String,
    version: u32,
    key: String,
    stream: String,
    dataschema: String,
    fingerprint: String,
    go_name: String,
    description: String,
    fields: Vec<Field>,
    columns: Vec<go::Column>,
}

fn segment_ok(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn subject_ok(s: &str) -> bool {
    s.split('.').all(segment_ok)
}

fn stream_ok(s: &str) -> bool {
    !s.is_empty()
        && s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

#[must_use]
pub fn fingerprint(subject: &str, version: u32, fields: &[Field]) -> String {
    let canonical = serde_json::json!({
        "subject": subject,
        "version": version,
        "fields": fields.iter().map(Field::fingerprint_value).collect::<Vec<_>>(),
    });
    format!("sha256:{}", sha256_hex(canonical.to_string().as_bytes()))
}

fn load(path: &Path, prefix: &str) -> Result<Event, RenderError> {
    let text = std::fs::read_to_string(path).map_err(|e| RenderError::input(path, e))?;
    let spec: EventSpec = serde_yaml::from_str(&text).map_err(|e| RenderError::input(path, e))?;
    let fail = |reason: String| Err(RenderError::input(path, reason));
    if !subject_ok(&spec.subject) {
        return fail(format!(
            "subject {:?} must be dot-separated segments of [a-z][a-z0-9_-]*",
            spec.subject
        ));
    }
    if spec.version == 0 {
        return fail(String::from("version starts at 1"));
    }
    if !stream_ok(&spec.stream) {
        return fail(format!("stream {:?} must match [A-Za-z0-9_-]+", spec.stream));
    }
    let key = format!("{}.v{}", spec.subject, spec.version);
    let expected = format!("{key}.yaml");
    if path.file_name().and_then(|n| n.to_str()) != Some(expected.as_str()) {
        return fail(format!("file name must be {expected}"));
    }
    if spec.fields.is_empty() {
        return fail(format!("{key}: fields needs at least one field"));
    }
    let fields = go::resolve_fields(path, &key, &spec.fields, RESERVED, None)?;
    Ok(Event {
        index: 0,
        fingerprint: fingerprint(&spec.subject, spec.version, &fields),
        dataschema: spec
            .dataschema
            .unwrap_or_else(|| format!("{prefix}:{}:v{}", spec.subject, spec.version)),
        go_name: format!("{}V{}", go::pascal(&spec.subject), spec.version),
        columns: fields.iter().map(Field::column).collect(),
        description: spec.description.unwrap_or_default(),
        subject: spec.subject,
        version: spec.version,
        stream: spec.stream,
        key,
        fields,
    })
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
        let files = sorted_files(input, "yaml")?;
        if files.is_empty() {
            return Err(RenderError::input(input, "no <subject>.v<N>.yaml files"));
        }
        let mut events = files
            .iter()
            .map(|f| load(f, prefix))
            .collect::<Result<Vec<_>, _>>()?;
        events.sort_by(|a, b| (&a.subject, a.version).cmp(&(&b.subject, b.version)));
        let mut names = BTreeSet::new();
        for (index, event) in events.iter_mut().enumerate() {
            if !names.insert(event.go_name.clone()) {
                return Err(RenderError::input(
                    input,
                    format!("{} and another event both become type {}", event.key, event.go_name),
                ));
            }
            event.index = index;
        }
        let all_fields: Vec<&Field> = events.iter().flat_map(|e| &e.fields).collect();
        let needs_fmt = all_fields.iter().any(|f| go::validates(f));
        let imports = go::imports(&all_fields, needs_fmt, &[]);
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

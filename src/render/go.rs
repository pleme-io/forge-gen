use std::collections::BTreeSet;
use std::path::Path;

use minijinja::{Environment, Value};
use serde::{Deserialize, Serialize};

use super::RenderError;

const INITIALISMS: &[&str] = &[
    "api", "cpu", "dns", "eof", "html", "http", "https", "id", "ip", "json", "sql", "ssh", "tcp",
    "tls", "ttl", "ui", "uid", "uri", "url", "uuid", "xml",
];

const KEYWORDS: &[&str] = &[
    "break", "case", "chan", "const", "continue", "default", "defer", "else", "fallthrough",
    "for", "func", "go", "goto", "if", "import", "interface", "map", "package", "range", "return",
    "select", "struct", "switch", "type", "var",
];

#[must_use]
pub fn pascal(s: &str) -> String {
    s.split(['_', '.', '-', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let lower = w.to_ascii_lowercase();
            if INITIALISMS.contains(&lower.as_str()) {
                lower.to_ascii_uppercase()
            } else {
                let mut chars = w.chars();
                chars.next().map_or_else(String::new, |c| {
                    c.to_ascii_uppercase().to_string() + chars.as_str()
                })
            }
        })
        .collect()
}

#[must_use]
pub fn camel(s: &str) -> String {
    let p = pascal(s);
    let lead = p.chars().take_while(char::is_ascii_uppercase).count();
    let cut = match lead {
        0 => 0,
        n if n == p.len() => n,
        1 => 1,
        n => n - 1,
    };
    let candidate = p[..cut].to_ascii_lowercase() + &p[cut..];
    if KEYWORDS.contains(&candidate.as_str()) {
        candidate + "_"
    } else {
        candidate
    }
}

#[must_use]
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[must_use]
pub fn literal(s: &str) -> String {
    if s.contains('`') || s.contains('\r') {
        quote(s)
    } else {
        format!("`{s}`")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Column {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub tag: String,
}

#[must_use]
pub fn struct_fields(columns: &[Column]) -> String {
    let name_w = columns.iter().map(|c| c.name.len()).max().unwrap_or(0);
    let type_w = columns.iter().map(|c| c.kind.len()).max().unwrap_or(0);
    columns
        .iter()
        .map(|c| {
            if c.tag.is_empty() {
                format!("\t{:name_w$} {}", c.name, c.kind)
            } else {
                format!("\t{:name_w$} {:type_w$} `{}`", c.name, c.kind, c.tag)
            }
            .trim_end()
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn register_filters(env: &mut Environment<'static>) {
    env.add_filter("pascal", |s: String| pascal(&s));
    env.add_filter("camel", |s: String| camel(&s));
    env.add_filter("goquote", |s: String| quote(&s));
    env.add_filter("goliteral", |s: String| literal(&s));
    env.add_filter(
        "gofields",
        |v: Value| -> Result<String, minijinja::Error> {
            let columns: Vec<Column> = serde_json::to_value(&v)
                .and_then(serde_json::from_value)
                .map_err(|e| {
                    minijinja::Error::new(minijinja::ErrorKind::InvalidOperation, e.to_string())
                })?;
            Ok(struct_fields(&columns))
        },
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    String,
    Bool,
    Int32,
    Int64,
    Float64,
    Time,
    Bytes,
}

impl FieldType {
    pub const NAMES: &str = "string, bool, int32, int64, float64, time, bytes";

    #[must_use]
    pub fn parse(kind: &str, format: Option<&str>) -> Option<Self> {
        match (kind, format) {
            ("string", Some("date-time")) | ("time", None) => Some(Self::Time),
            ("string", Some("byte")) | ("bytes", None) => Some(Self::Bytes),
            ("string", None) => Some(Self::String),
            ("bool" | "boolean", None) => Some(Self::Bool),
            ("int32", None) | ("integer", Some("int32")) => Some(Self::Int32),
            ("int64" | "integer", None) | ("integer", Some("int64")) => Some(Self::Int64),
            ("float64" | "number", None) | ("number", Some("double")) => Some(Self::Float64),
            _ => None,
        }
    }

    #[must_use]
    pub const fn canonical(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Bool => "bool",
            Self::Int32 => "int32",
            Self::Int64 => "int64",
            Self::Float64 => "float64",
            Self::Time => "time",
            Self::Bytes => "bytes",
        }
    }

    #[must_use]
    pub const fn go(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Bool => "bool",
            Self::Int32 => "int32",
            Self::Int64 => "int64",
            Self::Float64 => "float64",
            Self::Time => "time.Time",
            Self::Bytes => "[]byte",
        }
    }

    #[must_use]
    pub const fn zero_check(self) -> Option<&'static str> {
        match self {
            Self::String => Some("{} == \"\""),
            Self::Time => Some("{}.IsZero()"),
            Self::Bytes => Some("len({}) == 0"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldSpec {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default, rename = "enum")]
    pub values: Vec<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub mask: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Field {
    pub name: String,
    pub go_name: String,
    pub kind: FieldType,
    pub go_type: String,
    pub tag: String,
    pub required: bool,
    #[serde(rename = "enum")]
    pub values: Vec<String>,
    pub enum_cases: String,
    pub description: String,
    pub zero_check: Option<String>,
    pub mask: Option<String>,
}

impl Field {
    #[must_use]
    pub fn column(&self) -> Column {
        Column {
            name: self.go_name.clone(),
            kind: self.go_type.clone(),
            tag: self.tag.clone(),
        }
    }

    #[must_use]
    pub fn fingerprint_value(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name,
            "type": self.kind.canonical(),
            "required": self.required,
            "enum": self.values,
        })
    }
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn is_enum_value(s: &str) -> bool {
    !s.is_empty()
        && s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '/'))
}

pub fn resolve_fields(
    path: &Path,
    owner: &str,
    specs: &[FieldSpec],
    reserved: &[&str],
    allow_mask: Option<&[&str]>,
) -> Result<Vec<Field>, RenderError> {
    let fail = |reason: String| Err(RenderError::input(path, format!("{owner}: {reason}")));
    let mut seen = BTreeSet::new();
    let mut fields = Vec::with_capacity(specs.len());
    for spec in specs {
        if !is_ident(&spec.name) {
            return fail(format!(
                "field {:?} must match [a-z][a-z0-9_]*",
                spec.name
            ));
        }
        let go_name = pascal(&spec.name);
        if reserved.contains(&go_name.as_str()) {
            return fail(format!(
                "field {:?} becomes {go_name}, a name the generated code reserves ({})",
                spec.name,
                reserved.join(", ")
            ));
        }
        if !seen.insert(go_name.clone()) {
            return fail(format!("field {:?} is declared twice (as {go_name})", spec.name));
        }
        let Some(kind) = FieldType::parse(&spec.kind, spec.format.as_deref()) else {
            return fail(format!(
                "field {:?} has type {:?}{}; accepted: {}",
                spec.name,
                spec.kind,
                spec.format
                    .as_deref()
                    .map(|f| format!(" format {f:?}"))
                    .unwrap_or_default(),
                FieldType::NAMES
            ));
        };
        if !spec.values.is_empty() {
            if kind != FieldType::String {
                return fail(format!(
                    "field {:?}: enum applies to type string only, not {}",
                    spec.name,
                    kind.canonical()
                ));
            }
            if let Some(bad) = spec.values.iter().find(|v| !is_enum_value(v)) {
                return fail(format!(
                    "field {:?}: enum value {bad:?} must match [A-Za-z0-9_.:/-]+",
                    spec.name
                ));
            }
            let unique: BTreeSet<&String> = spec.values.iter().collect();
            if unique.len() != spec.values.len() {
                return fail(format!("field {:?}: enum repeats a value", spec.name));
            }
        }
        let mask = match (&spec.mask, allow_mask) {
            (None, _) => None,
            (Some(m), Some(allowed)) if allowed.contains(&m.as_str()) => Some(m.clone()),
            (Some(m), Some(allowed)) => {
                return fail(format!(
                    "field {:?}: mask {m:?} is not one of {}",
                    spec.name,
                    allowed.join(", ")
                ));
            }
            (Some(_), None) => {
                return fail(format!("field {:?}: mask applies to row fields only", spec.name));
            }
        };
        let pointer = !spec.required && kind.zero_check().is_none();
        let go_type = if pointer {
            format!("*{}", kind.go())
        } else {
            kind.go().to_string()
        };
        let tag = if spec.required {
            format!("json:\"{}\"", spec.name)
        } else {
            format!("json:\"{},omitempty\"", spec.name)
        };
        let mut cases: Vec<String> = Vec::new();
        if !spec.required && !spec.values.is_empty() {
            cases.push(quote(""));
        }
        cases.extend(spec.values.iter().map(|v| quote(v)));
        fields.push(Field {
            name: spec.name.clone(),
            go_name: go_name.clone(),
            kind,
            go_type,
            tag,
            required: spec.required,
            values: spec.values.clone(),
            enum_cases: cases.join(", "),
            description: spec.description.clone().unwrap_or_default(),
            zero_check: kind
                .zero_check()
                .filter(|_| spec.required)
                .map(|t| t.replace("{}", &format!("p.{go_name}"))),
            mask,
        });
    }
    Ok(fields)
}

#[must_use]
pub fn imports(fields: &[&Field], needs_fmt: bool, extra: &[&str]) -> Vec<String> {
    let mut set: BTreeSet<String> = extra.iter().map(|s| (*s).to_string()).collect();
    if needs_fmt {
        set.insert(String::from("fmt"));
    }
    if fields.iter().any(|f| f.kind == FieldType::Time) {
        set.insert(String::from("time"));
    }
    set.into_iter().collect()
}

#[must_use]
pub fn validates(field: &Field) -> bool {
    field.zero_check.is_some() || !field.values.is_empty()
}

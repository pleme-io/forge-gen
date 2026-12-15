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
pub fn is_keyword(s: &str) -> bool {
    KEYWORDS.contains(&s)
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
pub enum Base {
    String,
    Bool,
    Int,
    Int32,
    Int64,
    Float64,
    Time,
    Bytes,
    Strings,
    Map,
}

impl Base {
    pub const NAMES: &str = "string, bool, int, int32, int64, float, float64, time, bytes, strings ([]string, array of string), map (map[string]string, object of string)";

    #[must_use]
    pub fn parse(
        kind: &str,
        format: Option<&str>,
        items: Option<&str>,
        values: Option<&str>,
    ) -> Option<Self> {
        match (kind, format, items, values) {
            ("string", Some("date-time"), None, None) | ("time", None, None, None) => Some(Self::Time),
            ("string", Some("byte"), None, None) | ("bytes", None, None, None) => Some(Self::Bytes),
            ("string", None, None, None) => Some(Self::String),
            ("bool" | "boolean", None, None, None) => Some(Self::Bool),
            ("int", None, None, None) => Some(Self::Int),
            ("int32", None, None, None) | ("integer", Some("int32"), None, None) => Some(Self::Int32),
            ("int64" | "integer", None, None, None) | ("integer", Some("int64"), None, None) => {
                Some(Self::Int64)
            }
            ("float" | "float64" | "number", None, None, None)
            | ("number", Some("double"), None, None) => Some(Self::Float64),
            ("strings" | "[]string", None, None, None) | ("array", None, Some("string"), None) => {
                Some(Self::Strings)
            }
            ("map" | "map[string]string", None, None, None)
            | ("object", None, None, Some("string")) => Some(Self::Map),
            _ => None,
        }
    }

    #[must_use]
    pub fn by_name(name: &str) -> Option<Self> {
        Self::parse(name, None, None, None)
    }

    #[must_use]
    pub const fn canonical(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Int32 => "int32",
            Self::Int64 => "int64",
            Self::Float64 => "float64",
            Self::Time => "time",
            Self::Bytes => "bytes",
            Self::Strings => "strings",
            Self::Map => "map",
        }
    }

    #[must_use]
    pub const fn go(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Int32 => "int32",
            Self::Int64 => "int64",
            Self::Float64 => "float64",
            Self::Time => "time.Time",
            Self::Bytes => "[]byte",
            Self::Strings => "[]string",
            Self::Map => "map[string]string",
        }
    }

    #[must_use]
    pub const fn zero_check(self) -> Option<&'static str> {
        match self {
            Self::String => Some("{} == \"\""),
            Self::Time => Some("{}.IsZero()"),
            Self::Bytes | Self::Strings | Self::Map => Some("len({}) == 0"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum TypeDeclSpec {
    Base(String),
    Full {
        base: String,
        #[serde(default)]
        go: Option<String>,
        #[serde(default)]
        import: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TypeDecl {
    pub name: String,
    pub go: String,
    pub base: Base,
    pub import: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Types {
    pub declared: std::collections::BTreeMap<String, TypeDecl>,
}

fn exported_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_uppercase())
        && chars.all(|c| c.is_ascii_alphanumeric())
}

fn go_type_ref(s: &str) -> bool {
    match s.split_once('.') {
        Some((pkg, name)) => {
            pkg.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && pkg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && exported_ident(name)
        }
        None => exported_ident(s),
    }
}

impl Types {
    pub fn from_property(raw: Option<&String>) -> Result<Self, String> {
        let mut types = Self::default();
        for entry in raw.map(String::as_str).unwrap_or_default().split(',') {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            let Some((name, base)) = entry.split_once(':') else {
                return Err(format!("types entry {entry:?} must be Name:base"));
            };
            types.declare(name.trim(), &TypeDeclSpec::Base(base.trim().to_string()))?;
        }
        Ok(types)
    }

    pub fn declare(&mut self, name: &str, spec: &TypeDeclSpec) -> Result<(), String> {
        if !exported_ident(name) {
            return Err(format!("type {name:?} must match [A-Z][A-Za-z0-9]*"));
        }
        if Base::by_name(name).is_some() {
            return Err(format!("type {name:?} shadows a built-in type"));
        }
        let (base, go, import) = match spec {
            TypeDeclSpec::Base(b) => (b.as_str(), None, None),
            TypeDeclSpec::Full { base, go, import } => (base.as_str(), go.clone(), import.clone()),
        };
        let Some(base) = Base::by_name(base) else {
            return Err(format!(
                "type {name:?} has base {base:?}; accepted: {}",
                Base::NAMES
            ));
        };
        let go = go.unwrap_or_else(|| name.to_string());
        if !go_type_ref(&go) {
            return Err(format!("type {name:?}: go {go:?} must be Name or pkg.Name"));
        }
        if go.contains('.') != import.is_some() {
            return Err(format!(
                "type {name:?}: a pkg.Name go type needs import, and import needs a pkg.Name go type"
            ));
        }
        let decl = TypeDecl {
            name: name.to_string(),
            go,
            base,
            import,
        };
        match self.declared.get(name) {
            Some(existing) if *existing != decl => {
                Err(format!("type {name:?} is declared twice, differently"))
            }
            _ => {
                self.declared.insert(name.to_string(), decl);
                Ok(())
            }
        }
    }

    pub fn merged(
        &self,
        section: &std::collections::BTreeMap<String, TypeDeclSpec>,
    ) -> Result<Self, String> {
        let mut out = self.clone();
        for (name, spec) in section {
            out.declare(name, spec)?;
        }
        Ok(out)
    }

    #[must_use]
    pub fn local_names(&self) -> Vec<&str> {
        self.declared
            .values()
            .filter(|d| !d.go.contains('.'))
            .map(|d| d.go.as_str())
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemSpec {
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldSpec {
    pub name: String,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub items: Option<ItemSpec>,
    #[serde(default, rename = "additionalProperties")]
    pub additional_properties: Option<ItemSpec>,
    #[serde(default)]
    pub required: bool,
    #[serde(default, rename = "enum")]
    pub values: Vec<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub mask: Option<String>,
    #[serde(default, rename = "goName")]
    pub go_name: Option<String>,
    #[serde(default)]
    pub ext: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Field {
    pub name: String,
    pub go_name: String,
    pub kind: String,
    pub base: Base,
    pub go_type: String,
    pub import: Option<String>,
    pub tag: String,
    pub required: bool,
    #[serde(rename = "enum")]
    pub values: Vec<String>,
    pub enum_cases: String,
    pub description: String,
    pub zero_check: Option<String>,
    pub mask: Option<String>,
    pub ext: serde_json::Map<String, serde_json::Value>,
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
            "type": self.kind,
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

pub struct Rules<'a> {
    pub reserved: &'a [&'a str],
    pub allow_mask: Option<&'a [&'a str]>,
    pub types: &'a Types,
    pub default_kind: Option<&'a str>,
}

pub fn resolve_fields(
    path: &Path,
    owner: &str,
    specs: &[FieldSpec],
    rules: &Rules<'_>,
) -> Result<Vec<Field>, RenderError> {
    let fail = |reason: String| Err(RenderError::input(path, format!("{owner}: {reason}")));
    let mut seen = BTreeSet::new();
    let mut fields = Vec::with_capacity(specs.len());
    for spec in specs {
        if !is_ident(&spec.name) {
            return fail(format!("field {:?} must match [a-z][a-z0-9_]*", spec.name));
        }
        let go_name = match &spec.go_name {
            Some(g) if exported_ident(g) => g.clone(),
            Some(g) => {
                return fail(format!(
                    "field {:?}: goName {g:?} must match [A-Z][A-Za-z0-9]*",
                    spec.name
                ));
            }
            None => pascal(&spec.name),
        };
        if rules.reserved.contains(&go_name.as_str()) {
            return fail(format!(
                "field {:?} becomes {go_name}, a name the generated code reserves ({}); set goName to rename the Go field",
                spec.name,
                rules.reserved.join(", ")
            ));
        }
        if !seen.insert(go_name.clone()) {
            return fail(format!("field {:?} is declared twice (as {go_name})", spec.name));
        }
        let Some(kind) = spec.kind.as_deref().or(rules.default_kind) else {
            return fail(format!("field {:?} needs a type", spec.name));
        };
        let base = Base::parse(
            kind,
            spec.format.as_deref(),
            spec.items.as_ref().map(|i| i.kind.as_str()),
            spec.additional_properties.as_ref().map(|i| i.kind.as_str()),
        );
        let (canonical, go_base, base, import) = match (base, rules.types.declared.get(kind)) {
            (Some(b), _) => (b.canonical().to_string(), b.go().to_string(), b, None),
            (None, Some(decl)) if spec.format.is_none() && spec.items.is_none() && spec.additional_properties.is_none() => {
                (decl.name.clone(), decl.go.clone(), decl.base, decl.import.clone())
            }
            _ => {
                let declared: Vec<&str> = rules.types.declared.keys().map(String::as_str).collect();
                return fail(format!(
                    "field {:?} has type {kind:?}{}{}{}; accepted: {}{}",
                    spec.name,
                    spec.format.as_deref().map(|f| format!(" format {f:?}")).unwrap_or_default(),
                    spec.items.as_ref().map(|i| format!(" items {:?}", i.kind)).unwrap_or_default(),
                    spec.additional_properties
                        .as_ref()
                        .map(|i| format!(" additionalProperties {:?}", i.kind))
                        .unwrap_or_default(),
                    Base::NAMES,
                    if declared.is_empty() {
                        String::from("; no declared types")
                    } else {
                        format!("; declared: {}", declared.join(", "))
                    }
                ));
            }
        };
        if !spec.values.is_empty() {
            if base != Base::String {
                return fail(format!(
                    "field {:?}: enum applies to string types only, not {canonical}",
                    spec.name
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
        let mask = match (&spec.mask, rules.allow_mask) {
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
        let pointer = !spec.required && base.zero_check().is_none();
        let go_type = if pointer { format!("*{go_base}") } else { go_base };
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
            kind: canonical,
            base,
            go_type,
            import: if import.is_none() && base == Base::Time && !rules.types.declared.contains_key(kind) {
                Some(String::from("time"))
            } else {
                import
            },
            tag,
            required: spec.required,
            values: spec.values.clone(),
            enum_cases: cases.join(", "),
            description: spec.description.clone().unwrap_or_default(),
            zero_check: base
                .zero_check()
                .filter(|_| spec.required)
                .map(|t| t.replace("{}", &format!("p.{go_name}"))),
            mask,
            ext: spec.ext.clone(),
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
    set.extend(fields.iter().filter_map(|f| f.import.clone()));
    set.into_iter().collect()
}

#[must_use]
pub fn validates(field: &Field) -> bool {
    field.zero_check.is_some() || !field.values.is_empty()
}

pub fn split_ext(value: &mut serde_yaml::Value, nested: &[&str]) -> Result<(), String> {
    let serde_yaml::Value::Mapping(map) = value else {
        return Ok(());
    };
    let mut ext = serde_yaml::Mapping::new();
    if let Some(declared) = map.remove("ext") {
        match declared {
            serde_yaml::Value::Mapping(m) => ext = m,
            serde_yaml::Value::Null => {}
            _ => return Err(String::from("ext must be a mapping")),
        }
    }
    let x_keys: Vec<String> = map
        .keys()
        .filter_map(|k| k.as_str())
        .filter(|k| k.starts_with("x-"))
        .map(str::to_string)
        .collect();
    for key in x_keys {
        let short = key.trim_start_matches("x-").to_string();
        if short.is_empty() {
            return Err(String::from("x- needs a name"));
        }
        if ext.contains_key(short.as_str()) {
            return Err(format!("{key} and ext.{short} are both declared"));
        }
        if let Some(v) = map.remove(key.as_str()) {
            ext.insert(serde_yaml::Value::String(short), v);
        }
    }
    if !ext.is_empty() {
        map.insert(serde_yaml::Value::String(String::from("ext")), serde_yaml::Value::Mapping(ext));
    }
    for key in nested {
        if let Some(serde_yaml::Value::Sequence(items)) = map.get_mut(*key) {
            for item in items {
                split_ext(item, &[])?;
            }
        }
    }
    Ok(())
}

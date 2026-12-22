use std::collections::BTreeSet;
use std::path::Path;

use serde_yaml::{Mapping, Value};

use super::{LockEntry, RenderError, go, sha256_hex};

const KEYWORDS: &[&str] = &[
    "type",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "enum",
    "const",
    "minimum",
    "minLength",
    "minItems",
    "pattern",
    "default",
    "deprecated",
    "oneOf",
    "$ref",
    "description",
    "title",
];

const ROOT_KEYS: &[&str] = &["$schema", "$id", "title", "description", "x-contract", "$defs"];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SchemaError {
    #[error("$defs.{def}: {keyword} is not supported{detail}")]
    Unsupported {
        def: String,
        keyword: String,
        detail: String,
    },
    #[error("$defs.{def}: {reason}")]
    Invalid { def: String, reason: String },
    #[error("{0}")]
    Root(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rest {
    Exact,
    Any,
    Some,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alt {
    pub literal: String,
    pub rest: Rest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    pub source: String,
    pub alts: Vec<Alt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Text {
    pub exact: Option<String>,
    pub min_length: Option<u64>,
    pub pattern: Option<Pattern>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    Text(Text),
    Int(Option<i64>),
    Bool,
    Free,
    Any,
    Named(String),
    List { items: Box<Ty>, min: Option<u64> },
    Map(Box<Ty>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Default {
    Bool(bool),
    Int(i64),
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub json: String,
    pub ty: Ty,
    pub required: bool,
    pub nullable: bool,
    pub default: Option<Default>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    String,
    Integer,
    Boolean,
    Array,
    Object,
}

impl Kind {
    #[must_use]
    pub const fn json(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Integer => "integer",
            Self::Boolean => "boolean",
            Self::Array => "array",
            Self::Object => "object",
        }
    }

    #[must_use]
    pub const fn noun(self) -> &'static str {
        match self {
            Self::String => "a string",
            Self::Integer => "an integer",
            Self::Boolean => "a boolean",
            Self::Array => "a list",
            Self::Object => "an object",
        }
    }

    #[must_use]
    pub const fn arm(self) -> &'static str {
        match self {
            Self::String => "Word",
            Self::Integer => "Int",
            Self::Boolean => "Flag",
            Self::Array => "List",
            Self::Object => "Map",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arm {
    pub kind: Kind,
    pub ty: Ty,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shape {
    Object { fields: Vec<Field>, strict: bool },
    Enum(Vec<String>),
    Alias(Ty),
    Sum(Vec<Arm>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeDef {
    pub name: String,
    pub shape: Shape,
}

impl TypeDef {
    #[must_use]
    pub fn noun(&self) -> String {
        words(&self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contract {
    pub name: String,
    pub wire: String,
    pub revision: String,
    pub digest: String,
    pub types: Vec<TypeDef>,
}

impl Contract {
    #[must_use]
    pub fn lock(&self) -> LockEntry {
        LockEntry {
            key: self.name.clone(),
            value: format!("{} {}", self.revision, self.digest),
        }
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&TypeDef> {
        self.types.iter().find(|t| t.name == name)
    }

    #[must_use]
    pub fn is_object(&self, ty: &Ty) -> bool {
        matches!(ty, Ty::Named(n) if matches!(self.get(n).map(|t| &t.shape), Some(Shape::Object { .. })))
    }

    #[must_use]
    pub fn patterns(&self) -> Vec<&Pattern> {
        fn walk<'a>(ty: &'a Ty, out: &mut Vec<&'a Pattern>) {
            match ty {
                Ty::Text(Text { pattern: Some(p), .. }) if !out.iter().any(|o| o.source == p.source) => {
                    out.push(p);
                }
                Ty::List { items: inner, .. } | Ty::Map(inner) => walk(inner, out),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for t in &self.types {
            match &t.shape {
                Shape::Object { fields, .. } => fields.iter().for_each(|f| walk(&f.ty, &mut out)),
                Shape::Alias(ty) => walk(ty, &mut out),
                Shape::Sum(arms) => arms.iter().for_each(|a| walk(&a.ty, &mut out)),
                Shape::Enum(_) => {}
            }
        }
        out
    }

    #[must_use]
    pub fn pattern_index(&self, source: &str) -> usize {
        self.patterns()
            .iter()
            .position(|p| p.source == source)
            .unwrap_or_default()
    }

    #[must_use]
    pub fn label(&self, items: &Ty) -> Option<String> {
        match items {
            Ty::Named(n) if self.is_object(items) => Some(article(&words(n))),
            _ => None,
        }
    }
}

#[must_use]
pub fn words(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() && i > 0 {
            out.push(' ');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

#[must_use]
pub fn snake(name: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = name.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if *c == '-' || *c == ' ' || *c == '.' {
            out.push('_');
            continue;
        }
        if c.is_ascii_uppercase() {
            let prev_lower = i > 0 && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit());
            let next_lower = chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
            let prev_upper = i > 0 && chars[i - 1].is_ascii_uppercase();
            if prev_lower || (prev_upper && next_lower) {
                out.push('_');
            }
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

#[must_use]
pub fn article(noun: &str) -> String {
    match noun.chars().next() {
        Some('a' | 'e' | 'i' | 'o' | 'u') => format!("an {noun}"),
        _ => format!("a {noun}"),
    }
}

fn ident_ok(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_uppercase()) && chars.all(|c| c.is_ascii_alphanumeric())
}

#[must_use]
pub fn variant(value: &str) -> String {
    go::pascal(value)
}

fn pattern(def: &str, source: &str) -> Result<Pattern, SchemaError> {
    let refuse = || SchemaError::Unsupported {
        def: def.to_string(),
        keyword: String::from("pattern"),
        detail: format!(
            " as {source:?}; the supported form is ^literal$ or ^(literal|literal.+|literal.*)$"
        ),
    };
    let body = source
        .strip_prefix('^')
        .and_then(|s| s.strip_suffix('$'))
        .ok_or_else(refuse)?;
    let inner = body
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(body);
    let mut alts = Vec::new();
    for raw in inner.split('|') {
        let (literal, rest) = if let Some(l) = raw.strip_suffix(".+") {
            (l, Rest::Some)
        } else if let Some(l) = raw.strip_suffix(".*") {
            (l, Rest::Any)
        } else {
            (raw, Rest::Exact)
        };
        if literal.is_empty() && rest == Rest::Exact
            || literal
                .chars()
                .any(|c| "\\^$.|?*+()[]{}".contains(c))
        {
            return Err(refuse());
        }
        alts.push(Alt {
            literal: literal.to_string(),
            rest,
        });
    }
    Ok(Pattern {
        source: source.to_string(),
        alts,
    })
}

struct Loader<'a> {
    defs: &'a Mapping,
    types: Vec<TypeDef>,
    names: BTreeSet<String>,
}

fn key<'v>(node: &'v Mapping, k: &str) -> Option<&'v Value> {
    node.get(Value::String(k.to_string()))
}

fn text_of(v: &Value) -> Option<&str> {
    v.as_str()
}

impl Loader<'_> {
    fn unsupported(def: &str, keyword: &str, detail: impl Into<String>) -> SchemaError {
        SchemaError::Unsupported {
            def: def.to_string(),
            keyword: keyword.to_string(),
            detail: detail.into(),
        }
    }

    fn invalid(def: &str, reason: impl Into<String>) -> SchemaError {
        SchemaError::Invalid {
            def: def.to_string(),
            reason: reason.into(),
        }
    }

    fn mapping<'v>(def: &str, node: &'v Value) -> Result<&'v Mapping, SchemaError> {
        let m = node
            .as_mapping()
            .ok_or_else(|| Self::invalid(def, "a schema is a mapping"))?;
        for k in m.keys() {
            let name = k.as_str().unwrap_or_default();
            if !KEYWORDS.contains(&name) {
                return Err(Self::unsupported(def, name, ""));
            }
        }
        Ok(m)
    }

    fn claim(&mut self, def: &str, name: &str) -> Result<(), SchemaError> {
        if !ident_ok(name) {
            return Err(Self::invalid(def, format!("type name {name} must match [A-Z][A-Za-z0-9]*")));
        }
        let taken = key(self.defs, name).is_some() && name != def;
        if taken || !self.names.insert(name.to_string()) {
            return Err(Self::invalid(
                def,
                format!("an inline schema becomes type {name}, which another declaration names"),
            ));
        }
        Ok(())
    }

    fn kind_of(def: &str, node: &Mapping) -> Result<(Option<String>, bool), SchemaError> {
        match key(node, "type") {
            None => Ok((None, false)),
            Some(Value::String(s)) => Ok((Some(s.clone()), false)),
            Some(Value::Sequence(items)) => {
                let names: Vec<&str> = items.iter().filter_map(text_of).collect();
                match names.as_slice() {
                    [t, "null"] | ["null", t] => Ok((Some((*t).to_string()), true)),
                    _ => Err(Self::unsupported(def, "type", format!(" as {names:?}; one type, optionally with null"))),
                }
            }
            Some(_) => Err(Self::invalid(def, "type is a string or a list")),
        }
    }

    fn only(def: &str, node: &Mapping, kind: &str, allowed: &[&str]) -> Result<(), SchemaError> {
        for k in node.keys().filter_map(text_of) {
            if !allowed.contains(&k) && !["type", "default", "deprecated", "description", "title"].contains(&k) {
                return Err(Self::unsupported(def, k, format!(" on {kind}")));
            }
        }
        Ok(())
    }

    fn uint(def: &str, node: &Mapping, k: &str) -> Result<Option<u64>, SchemaError> {
        key(node, k)
            .map(|v| v.as_u64().ok_or_else(|| Self::invalid(def, format!("{k} is a non-negative integer"))))
            .transpose()
    }

    fn enum_values(def: &str, node: &Mapping) -> Result<Option<Vec<String>>, SchemaError> {
        let Some(raw) = key(node, "enum") else {
            return Ok(None);
        };
        let items = raw
            .as_sequence()
            .ok_or_else(|| Self::invalid(def, "enum is a list"))?;
        let mut values = Vec::new();
        let mut variants = BTreeSet::new();
        for item in items {
            let v = item
                .as_str()
                .ok_or_else(|| Self::unsupported(def, "enum", " with a value that is not a string"))?;
            let name = variant(v);
            if !name.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) || name == "Self" {
                return Err(Self::invalid(def, format!("enum value {v:?} makes no identifier")));
            }
            if !variants.insert(name.clone()) {
                return Err(Self::invalid(def, format!("enum values collide as {name}")));
            }
            values.push(v.to_string());
        }
        if values.is_empty() {
            return Err(Self::invalid(def, "enum is empty"));
        }
        Ok(Some(values))
    }

    fn shape(&mut self, def: &str, owner: &str, node: &Value) -> Result<(Shape, bool), SchemaError> {
        let m = Self::mapping(def, node)?;
        if let Some(arms) = key(m, "oneOf") {
            Self::only(def, m, "oneOf", &["oneOf"])?;
            return Ok((Shape::Sum(self.arms(def, owner, arms)?), false));
        }
        let (kind, nullable) = Self::kind_of(def, m)?;
        if kind.as_deref() == Some("object") && key(m, "properties").is_some() {
            if nullable {
                return Err(Self::unsupported(def, "type", " null on an object with properties"));
            }
            return Ok((self.object(def, owner, m)?, false));
        }
        if kind.as_deref() == Some("string") {
            if let Some(values) = Self::enum_values(def, m)? {
                Self::only(def, m, "an enum", &["enum"])?;
                return Ok((Shape::Enum(values), nullable));
            }
        }
        let (ty, nullable) = self.ty(def, owner, node)?;
        Ok((Shape::Alias(ty), nullable))
    }

    fn arms(&mut self, def: &str, owner: &str, raw: &Value) -> Result<Vec<Arm>, SchemaError> {
        let items = raw
            .as_sequence()
            .ok_or_else(|| Self::invalid(def, "oneOf is a list"))?;
        let mut arms = Vec::new();
        let mut kinds = BTreeSet::new();
        for item in items {
            let m = Self::mapping(def, item)?;
            let (kind, nullable) = Self::kind_of(def, m)?;
            let kind = match kind.as_deref() {
                Some("string") => Kind::String,
                Some("integer") => Kind::Integer,
                Some("boolean") => Kind::Boolean,
                Some("array") => Kind::Array,
                Some("object") => Kind::Object,
                _ => {
                    return Err(Self::unsupported(def, "oneOf", " with an arm that names no single JSON type"));
                }
            };
            if nullable {
                return Err(Self::unsupported(def, "oneOf", " with a nullable arm"));
            }
            if !kinds.insert(kind) {
                return Err(Self::unsupported(def, "oneOf", format!(" with two {} arms", kind.json())));
            }
            let (ty, _) = self.ty(def, &format!("{owner}{}", kind.arm()), item)?;
            arms.push(Arm { kind, ty });
        }
        if arms.len() < 2 {
            return Err(Self::unsupported(def, "oneOf", " with fewer than two arms"));
        }
        Ok(arms)
    }

    fn object(&mut self, def: &str, owner: &str, m: &Mapping) -> Result<Shape, SchemaError> {
        Self::only(def, m, "an object", &["properties", "required", "additionalProperties"])?;
        let strict = match key(m, "additionalProperties") {
            None | Some(Value::Bool(true)) => false,
            Some(Value::Bool(false)) => true,
            Some(_) => {
                return Err(Self::unsupported(def, "additionalProperties", " as a schema beside properties"));
            }
        };
        let required: Vec<String> = match key(m, "required") {
            None => Vec::new(),
            Some(v) => v
                .as_sequence()
                .ok_or_else(|| Self::invalid(def, "required is a list"))?
                .iter()
                .map(|r| r.as_str().map(str::to_string).ok_or_else(|| Self::invalid(def, "required lists names")))
                .collect::<Result<_, _>>()?,
        };
        let props = key(m, "properties")
            .and_then(Value::as_mapping)
            .ok_or_else(|| Self::invalid(def, "properties is a mapping"))?;
        let mut fields = Vec::new();
        for (k, node) in props {
            let json = k
                .as_str()
                .ok_or_else(|| Self::invalid(def, "a property name is a string"))?
                .to_string();
            if go::pascal(&json).is_empty() {
                return Err(Self::invalid(def, format!("property {json:?} makes no identifier")));
            }
            let field_owner = format!("{owner}{}", go::pascal(&json));
            let (ty, nullable) = self.ty(def, &field_owner, node)?;
            let default = self.default(def, &json, node, &ty)?;
            fields.push(Field {
                required: required.contains(&json),
                json,
                ty,
                nullable,
                default,
            });
        }
        if let Some(missing) = required.iter().find(|r| !fields.iter().any(|f| &f.json == *r)) {
            return Err(Self::invalid(def, format!("required names {missing}, which properties does not hold")));
        }
        let mut seen = BTreeSet::new();
        for f in &fields {
            if !seen.insert(go::pascal(&f.json)) || !seen.insert(format!("snake:{}", snake(&f.json))) {
                return Err(Self::invalid(def, format!("property {} collides with another as an identifier", f.json)));
            }
        }
        Ok(Shape::Object { fields, strict })
    }

    fn default(&self, def: &str, json: &str, node: &Value, ty: &Ty) -> Result<Option<Default>, SchemaError> {
        let Some(raw) = node.as_mapping().and_then(|m| key(m, "default")) else {
            return Ok(None);
        };
        let bad = || Self::invalid(def, format!("{json}: default does not fit its type"));
        match (ty, raw) {
            (Ty::Bool, Value::Bool(b)) => Ok(Some(Default::Bool(*b))),
            (Ty::Int(_), Value::Number(n)) => n.as_i64().map(|i| Some(Default::Int(i))).ok_or_else(bad),
            (Ty::Text(_), Value::String(s)) => Ok(Some(Default::Text(s.clone()))),
            (Ty::Named(n), Value::String(s)) => {
                let values = match self.types.iter().find(|t| &t.name == n).map(|t| &t.shape) {
                    Some(Shape::Enum(values)) => Some(values.clone()),
                    _ => key(self.defs, n)
                        .and_then(Value::as_mapping)
                        .and_then(|m| Self::enum_values(n, m).ok().flatten()),
                };
                match values {
                    Some(values) if values.contains(s) => Ok(Some(Default::Text(s.clone()))),
                    _ => Err(bad()),
                }
            }
            _ => Err(Self::unsupported(def, "default", format!(" on {json}; defaults are booleans, integers, strings or enum values"))),
        }
    }

    fn ty(&mut self, def: &str, owner: &str, node: &Value) -> Result<(Ty, bool), SchemaError> {
        let m = Self::mapping(def, node)?;
        if let Some(r) = key(m, "$ref") {
            Self::only(def, m, "a $ref", &["$ref"])?;
            let target = r
                .as_str()
                .and_then(|s| s.strip_prefix("#/$defs/"))
                .ok_or_else(|| Self::unsupported(def, "$ref", " outside #/$defs/"))?;
            if key(self.defs, target).is_none() {
                return Err(Self::invalid(def, format!("$ref names {target}, which $defs does not hold")));
            }
            return Ok((Ty::Named(target.to_string()), false));
        }
        if key(m, "oneOf").is_some() || key(m, "enum").is_some() || (key(m, "properties").is_some()) {
            let (shape, nullable) = self.shape(def, owner, node)?;
            if let Shape::Alias(ty) = shape {
                return Ok((ty, nullable));
            }
            self.claim(def, owner)?;
            self.types.push(TypeDef {
                name: owner.to_string(),
                shape,
            });
            return Ok((Ty::Named(owner.to_string()), nullable));
        }
        let (kind, nullable) = Self::kind_of(def, m)?;
        let ty = match kind.as_deref() {
            Some("string") => {
                Self::only(def, m, "a string", &["const", "minLength", "pattern"])?;
                Ty::Text(Text {
                    exact: match key(m, "const") {
                        None => None,
                        Some(Value::String(s)) => Some(s.clone()),
                        Some(_) => return Err(Self::unsupported(def, "const", " with a value that is not a string")),
                    },
                    min_length: Self::uint(def, m, "minLength")?,
                    pattern: match key(m, "pattern") {
                        None => None,
                        Some(Value::String(s)) => Some(pattern(def, s)?),
                        Some(_) => return Err(Self::invalid(def, "pattern is a string")),
                    },
                })
            }
            Some("integer") => {
                Self::only(def, m, "an integer", &["minimum"])?;
                Ty::Int(match key(m, "minimum") {
                    None => None,
                    Some(v) => Some(v.as_i64().ok_or_else(|| Self::invalid(def, "minimum is an integer"))?),
                })
            }
            Some("boolean") => {
                Self::only(def, m, "a boolean", &[])?;
                Ty::Bool
            }
            Some("array") => {
                Self::only(def, m, "an array", &["items", "minItems"])?;
                let items = key(m, "items").ok_or_else(|| Self::unsupported(def, "array", " without items"))?;
                let (items, item_null) = self.ty(def, &format!("{owner}Item"), items)?;
                if item_null {
                    return Err(Self::unsupported(def, "items", " that admit null"));
                }
                Ty::List {
                    items: Box::new(items),
                    min: Self::uint(def, m, "minItems")?,
                }
            }
            Some("object") => {
                Self::only(def, m, "an object", &["additionalProperties"])?;
                match key(m, "additionalProperties") {
                    None | Some(Value::Bool(true)) => Ty::Free,
                    Some(Value::Bool(false)) => {
                        return Err(Self::unsupported(def, "additionalProperties", " false on an object with no properties"));
                    }
                    Some(values) => {
                        let (v, value_null) = self.ty(def, &format!("{owner}Value"), values)?;
                        if value_null {
                            return Err(Self::unsupported(def, "additionalProperties", " that admit null"));
                        }
                        Ty::Map(Box::new(v))
                    }
                }
            }
            Some(other) => return Err(Self::unsupported(def, "type", format!(" as {other}"))),
            None if m.is_empty() => Ty::Any,
            None => return Err(Self::unsupported(def, "a schema", " with no type, $ref or oneOf")),
        };
        Ok((ty, nullable))
    }
}

fn contract_field(x: &Mapping, k: &str) -> Result<String, SchemaError> {
    match key(x, k) {
        Some(Value::String(s)) if !s.is_empty() => Ok(s.clone()),
        Some(Value::Number(n)) => Ok(n.to_string()),
        _ => Err(SchemaError::Root(format!("x-contract.{k} is a non-empty string"))),
    }
}

fn contract_list(x: &Mapping, k: &str, defs: &Mapping) -> Result<BTreeSet<String>, SchemaError> {
    let Some(raw) = key(x, k) else {
        return Ok(BTreeSet::new());
    };
    let names = raw
        .as_sequence()
        .ok_or_else(|| SchemaError::Root(format!("x-contract.{k} is a list of $defs names")))?;
    names
        .iter()
        .map(|n| match n.as_str() {
            Some(s) if key(defs, s).is_some() => Ok(s.to_string()),
            _ => Err(SchemaError::Root(format!("x-contract.{k} names {n:?}, which $defs does not hold"))),
        })
        .collect()
}

pub fn parse(bytes: &[u8]) -> Result<Contract, SchemaError> {
    let root: Value = serde_yaml::from_slice(bytes).map_err(|e| SchemaError::Root(e.to_string()))?;
    let root = root
        .as_mapping()
        .ok_or_else(|| SchemaError::Root(String::from("the schema is a mapping")))?;
    if let Some(k) = root.keys().filter_map(Value::as_str).find(|k| !ROOT_KEYS.contains(k)) {
        return Err(SchemaError::Root(format!("top-level {k} is not supported; known: {}", ROOT_KEYS.join(", "))));
    }
    let x = key(root, "x-contract")
        .and_then(Value::as_mapping)
        .ok_or_else(|| SchemaError::Root(String::from("x-contract is required: name, wire, revision")))?;
    let defs = key(root, "$defs")
        .and_then(Value::as_mapping)
        .ok_or_else(|| SchemaError::Root(String::from("$defs is required")))?;
    let strict = contract_list(x, "strict", defs)?;
    let lenient = contract_list(x, "lenient", defs)?;
    if let Some(both) = strict.intersection(&lenient).next() {
        return Err(SchemaError::Root(format!("x-contract lists {both} as both strict and lenient")));
    }
    let mut loader = Loader {
        defs,
        types: Vec::new(),
        names: BTreeSet::new(),
    };
    for (k, node) in defs {
        let def = k
            .as_str()
            .ok_or_else(|| SchemaError::Root(String::from("a $defs name is a string")))?;
        loader.claim(def, def)?;
        let (shape, nullable) = loader.shape(def, def, node)?;
        if nullable {
            return Err(Loader::unsupported(def, "type", " null on a $defs entry"));
        }
        if let Shape::Object { strict: s, .. } = &shape {
            if strict.contains(def) && !s {
                return Err(Loader::invalid(def, "x-contract lists it strict, so it needs additionalProperties: false"));
            }
            if lenient.contains(def) && *s {
                return Err(Loader::invalid(def, "x-contract lists it lenient, but it says additionalProperties: false"));
            }
        } else if strict.contains(def) || lenient.contains(def) {
            return Err(Loader::invalid(def, "x-contract strict and lenient list objects only"));
        }
        let at = loader.types.len();
        loader.types.push(TypeDef {
            name: def.to_string(),
            shape,
        });
        let last = loader.types.len() - 1;
        if at != last {
            let t = loader.types.remove(last);
            loader.types.insert(at, t);
        }
    }
    Ok(Contract {
        name: contract_field(x, "name")?,
        wire: contract_field(x, "wire")?,
        revision: contract_field(x, "revision")?,
        digest: format!("sha256:{}", sha256_hex(bytes)),
        types: loader.types,
    })
}

pub fn load(path: &Path) -> Result<Contract, RenderError> {
    if !path.is_file() {
        return Err(RenderError::input(path, "is not a schema file"));
    }
    let bytes = std::fs::read(path).map_err(|e| RenderError::input(path, e))?;
    parse(&bytes).map_err(|e| RenderError::input(path, e))
}

use std::path::Path;

use serde::Serialize;

use super::super::go;
use super::super::schema::{self, Contract, Default, Field, Pattern, Rest, Shape, Text, Ty, TypeDef};
use super::{defaulted, kind_name, kinds_noun, label_for, reserved, shape_kind};
use crate::render::RenderError;

const RESERVED: &[&str] = &[
    "Text", "Field", "Value", "Map", "BTreeMap", "Result", "Option", "String", "Vec", "Serialize",
    "Deserialize", "Self",
];

const KEYWORDS: &[&str] = &[
    "as", "break", "const", "continue", "else", "enum", "extern", "false", "fn", "for", "if",
    "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "static",
    "struct", "trait", "true", "type", "unsafe", "use", "where", "while", "async", "await", "dyn",
    "abstract", "become", "box", "do", "final", "macro", "override", "priv", "typeof", "unsized",
    "virtual", "yield", "try", "gen",
];

const UNRAW: &[&str] = &["self", "super", "crate", "Self", "_"];

#[derive(Debug, Serialize)]
struct RustField {
    attr: String,
    name: String,
    ty: String,
}

#[derive(Debug, Serialize)]
struct RustVariant {
    name: String,
    value: String,
}

#[derive(Debug, Serialize)]
struct RustArm {
    name: String,
    ty: String,
    kind: &'static str,
    check: String,
}

#[derive(Debug, Serialize)]
struct RustDefault {
    field: String,
    value: String,
}

#[derive(Debug, Serialize)]
pub struct RustType {
    name: String,
    snake: String,
    kind: &'static str,
    noun: String,
    strict: bool,
    fields: Vec<RustField>,
    checks: Vec<String>,
    variants: Vec<RustVariant>,
    one_of: String,
    alias: String,
    check: String,
    arms: Vec<RustArm>,
    arms_noun: String,
    defaults: Vec<RustDefault>,
}

fn quote(s: &str) -> String {
    format!("{s:?}")
}

fn base(ty: &Ty) -> String {
    match ty {
        Ty::Text(_) => String::from("String"),
        Ty::Int(_) => String::from("i64"),
        Ty::Bool => String::from("bool"),
        Ty::Free => String::from("Map<String, Value>"),
        Ty::Any => String::from("Value"),
        Ty::Named(n) => n.clone(),
        Ty::List { items, .. } => format!("Vec<{}>", base(items)),
        Ty::Map(v) => format!("BTreeMap<String, {}>", base(v)),
    }
}

fn ident(json: &str) -> String {
    let s = schema::snake(json);
    if KEYWORDS.contains(&s.as_str()) {
        format!("r#{s}")
    } else {
        s
    }
}

fn matcher(p: &Pattern) -> String {
    p.alts
        .iter()
        .map(|a| match a.rest {
            Rest::Exact => format!("s == {}", quote(&a.literal)),
            Rest::Any => format!("s.starts_with({})", quote(&a.literal)),
            Rest::Some => format!(
                "(s.len() > {} && s.starts_with({}))",
                a.literal.len(),
                quote(&a.literal)
            ),
        })
        .collect::<Vec<_>>()
        .join(" || ")
}

fn text(t: &Text) -> String {
    let mut rules = Vec::new();
    if let Some(e) = &t.exact {
        rules.push(format!("exact: Some({})", quote(e)));
    }
    if let Some(n) = t.min_length {
        rules.push(format!("min_length: {n}"));
    }
    if let Some(p) = &t.pattern {
        rules.push(format!(
            "pattern: Some(({}, |s| {}))",
            quote(&p.source),
            matcher(p)
        ));
    }
    if rules.is_empty() {
        String::from("&|v, p| text(v, p, &Text::ANY)")
    } else {
        format!(
            "&|v, p| text(v, p, &Text {{ {}, ..Text::ANY }})",
            rules.join(", ")
        )
    }
}

fn check(c: &Contract, ty: &Ty) -> String {
    match ty {
        Ty::Text(t) => text(t),
        Ty::Int(m) => format!(
            "&|v, p| integer(v, p, {})",
            m.map_or_else(|| String::from("None"), |m| format!("Some({m})"))
        ),
        Ty::Bool => String::from("&boolean"),
        Ty::Free => String::from("&free"),
        Ty::Any => String::from("&anything"),
        Ty::Named(n) => format!("&check_{}", schema::snake(n)),
        Ty::List { items, min } => format!(
            "&|v, p| list(v, p, {}, {}, {})",
            min.unwrap_or(0),
            quote(&label_for(c, items)),
            check(c, items)
        ),
        Ty::Map(v) => format!("&|v, p| dict(v, p, {})", check(c, v)),
    }
}

fn literal(d: &Default, ty: &Ty) -> String {
    match (d, ty) {
        (Default::Bool(b), _) => b.to_string(),
        (Default::Int(i), _) => i.to_string(),
        (Default::Text(s), Ty::Named(n)) => format!("{n}::{}", go::pascal(s)),
        (Default::Text(s), _) => format!("String::from({})", quote(s)),
    }
}

fn field(f: &Field) -> RustField {
    let name = ident(&f.json);
    let mut attrs = Vec::new();
    if name.trim_start_matches("r#") != f.json {
        attrs.push(format!("rename = {}", quote(&f.json)));
    }
    let optional = !f.required || f.nullable;
    if !f.required {
        attrs.push(String::from("default, skip_serializing_if = \"Option::is_none\""));
    }
    RustField {
        attr: if attrs.is_empty() {
            String::new()
        } else {
            format!("#[serde({})]", attrs.join(", "))
        },
        name,
        ty: if optional {
            format!("Option<{}>", base(&f.ty))
        } else {
            base(&f.ty)
        },
    }
}

fn empty(t: &TypeDef) -> RustType {
    RustType {
        name: t.name.clone(),
        snake: schema::snake(&t.name),
        kind: shape_kind(t),
        noun: t.noun(),
        strict: false,
        fields: Vec::new(),
        checks: Vec::new(),
        variants: Vec::new(),
        one_of: String::new(),
        alias: String::new(),
        check: String::new(),
        arms: Vec::new(),
        arms_noun: String::new(),
        defaults: Vec::new(),
    }
}

fn one(c: &Contract, t: &TypeDef) -> RustType {
    match &t.shape {
        Shape::Object { fields, strict } => RustType {
            strict: *strict,
            fields: fields.iter().map(field).collect(),
            checks: fields
                .iter()
                .map(|f| {
                    format!(
                        "Field {{ name: {}, required: {}, nullable: {}, check: {} }},",
                        quote(&f.json),
                        f.required,
                        f.nullable,
                        check(c, &f.ty)
                    )
                })
                .collect(),
            defaults: defaulted(fields)
                .filter(|f| !matches!(f.ty, Ty::Free | Ty::Any | Ty::List { .. } | Ty::Map(_)))
                .map(|f| RustDefault {
                    field: ident(&f.json),
                    value: literal(f.default.as_ref().unwrap_or(&Default::Bool(false)), &f.ty),
                })
                .collect(),
            ..empty(t)
        },
        Shape::Enum(values) => RustType {
            variants: values
                .iter()
                .map(|v| RustVariant {
                    name: go::pascal(v),
                    value: quote(v),
                })
                .collect(),
            one_of: values.iter().map(|v| quote(v)).collect::<Vec<_>>().join(", "),
            ..empty(t)
        },
        Shape::Alias(ty) => RustType {
            alias: base(ty),
            check: check(c, ty),
            ..empty(t)
        },
        Shape::Sum(arms) => RustType {
            arms: arms
                .iter()
                .map(|a| RustArm {
                    name: a.kind.arm().to_string(),
                    ty: base(&a.ty),
                    kind: kind_name(a.kind),
                    check: check(c, &a.ty),
                })
                .collect(),
            arms_noun: kinds_noun(arms),
            ..empty(t)
        },
    }
}

pub fn types(input: &Path, c: &Contract) -> Result<Vec<RustType>, RenderError> {
    let names: Vec<String> = c.types.iter().map(|t| t.name.clone()).collect();
    reserved(input, &names, RESERVED)?;
    for t in &c.types {
        if let Shape::Object { fields, .. } = &t.shape {
            if let Some(f) = fields.iter().find(|f| UNRAW.contains(&schema::snake(&f.json).as_str())) {
                return Err(RenderError::input(
                    input,
                    format!("$defs.{}: property {} makes no Rust field name", t.name, f.json),
                ));
            }
        }
    }
    Ok(c.types.iter().map(|t| one(c, t)).collect())
}

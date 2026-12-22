use std::path::Path;

use serde::Serialize;

use super::super::go::{self, Column};
use super::super::schema::{Contract, Default, Field, Pattern, Rest, Shape, Text, Ty, TypeDef};
use super::{defaulted, kind_name, kinds_noun, label_for, reserved, shape_kind};
use crate::render::RenderError;

const RESERVED: &[&str] = &["Invalid", "ContractName", "ContractWire", "ContractRevision", "ContractDigest"];
const FIELD_RESERVED: &[&str] = &["Validate", "WithDefaults", "MarshalJSON", "UnmarshalJSON", "Valid"];

#[derive(Debug, Serialize)]
struct GoArm {
    field: String,
    kind: &'static str,
    deref: bool,
    check: String,
}

#[derive(Debug, Serialize)]
struct GoDefault {
    field: String,
    value: String,
}

#[derive(Debug, Serialize)]
pub struct GoType {
    name: String,
    kind: &'static str,
    noun: String,
    strict: bool,
    fields: String,
    checks: Vec<String>,
    defaults: Vec<GoDefault>,
    consts: String,
    cases: String,
    values: String,
    alias: String,
    check: String,
    arms: Vec<GoArm>,
    arms_noun: String,
}

fn base(ty: &Ty) -> String {
    match ty {
        Ty::Text(_) => String::from("string"),
        Ty::Int(_) => String::from("int64"),
        Ty::Bool => String::from("bool"),
        Ty::Free => String::from("map[string]any"),
        Ty::Any => String::from("json.RawMessage"),
        Ty::Named(n) => n.clone(),
        Ty::List { items, .. } => format!("[]{}", base(items)),
        Ty::Map(v) => format!("map[string]{}", base(v)),
    }
}

fn nilable(ty: &Ty) -> bool {
    matches!(ty, Ty::Free | Ty::Any | Ty::List { .. } | Ty::Map(_))
}

fn omit(f: &Field) -> &'static str {
    match (f.required, nilable(&f.ty)) {
        (true, _) => "",
        (false, true) => ",omitzero",
        (false, false) => ",omitempty",
    }
}

fn field_type(f: &Field) -> String {
    if (f.required && !f.nullable) || nilable(&f.ty) {
        base(&f.ty)
    } else {
        format!("*{}", base(&f.ty))
    }
}

fn matcher(p: &Pattern) -> String {
    p.alts
        .iter()
        .map(|a| match a.rest {
            Rest::Exact => format!("s == {}", go::quote(&a.literal)),
            Rest::Any => format!("strings.HasPrefix(s, {})", go::quote(&a.literal)),
            Rest::Some => format!(
                "len(s) > {} && strings.HasPrefix(s, {})",
                a.literal.len(),
                go::quote(&a.literal)
            ),
        })
        .collect::<Vec<_>>()
        .join(" || ")
}

#[derive(Debug, Serialize)]
pub struct GoPattern {
    name: String,
    body: String,
}

pub fn patterns(c: &Contract) -> Vec<GoPattern> {
    c.patterns()
        .iter()
        .enumerate()
        .map(|(i, p)| GoPattern {
            name: format!("pattern{i}"),
            body: matcher(p),
        })
        .collect()
}

fn text(c: &Contract, t: &Text) -> String {
    let mut rules = Vec::new();
    if let Some(e) = &t.exact {
        rules.push(format!("exact({})", go::quote(e)));
    }
    if let Some(n) = t.min_length {
        rules.push(format!("minLength({n})"));
    }
    if let Some(p) = &t.pattern {
        rules.push(format!(
            "matches({}, pattern{})",
            go::quote(&p.source),
            c.pattern_index(&p.source)
        ));
    }
    format!("text({})", rules.join(", "))
}

fn check(c: &Contract, ty: &Ty) -> String {
    match ty {
        Ty::Text(t) => text(c, t),
        Ty::Int(None) => String::from("integer()"),
        Ty::Int(Some(m)) => format!("integer({m})"),
        Ty::Bool => String::from("boolean()"),
        Ty::Free => String::from("free()"),
        Ty::Any => String::from("anything()"),
        Ty::Named(n) => format!("check{n}"),
        Ty::List { items, min } => format!(
            "list({}, {}, {})",
            min.unwrap_or(0),
            go::quote(&label_for(c, items)),
            check(c, items)
        ),
        Ty::Map(v) => format!("dict({})", check(c, v)),
    }
}

fn literal(d: &Default, ty: &Ty) -> String {
    match (d, ty) {
        (Default::Bool(b), _) => b.to_string(),
        (Default::Int(i), _) => format!("int64({i})"),
        (Default::Text(s), Ty::Named(n)) => format!("{n}{}", go::pascal(s)),
        (Default::Text(s), _) => go::quote(s),
    }
}

fn object(c: &Contract, t: &TypeDef, fields: &[Field], strict: bool) -> GoType {
    let columns: Vec<Column> = fields
        .iter()
        .map(|f| Column {
            name: go::pascal(&f.json),
            kind: field_type(f),
            tag: format!("json:\"{}{}\"", f.json, omit(f)),
        })
        .collect();
    let checks = fields
        .iter()
        .map(|f| {
            let mut parts = vec![format!("name: {}", go::quote(&f.json))];
            if f.required {
                parts.push(String::from("required: true"));
            }
            if f.nullable {
                parts.push(String::from("nullable: true"));
            }
            parts.push(format!("check: {}", check(c, &f.ty)));
            format!("{{{}}},", parts.join(", "))
        })
        .collect();
    GoType {
        strict,
        fields: go::struct_fields(&columns),
        checks,
        defaults: defaulted(fields)
            .filter(|f| !nilable(&f.ty))
            .map(|f| GoDefault {
                field: go::pascal(&f.json),
                value: literal(f.default.as_ref().unwrap_or(&Default::Bool(false)), &f.ty),
            })
            .collect(),
        ..empty(t)
    }
}

fn empty(t: &TypeDef) -> GoType {
    GoType {
        name: t.name.clone(),
        kind: shape_kind(t),
        noun: t.noun(),
        strict: false,
        fields: String::new(),
        checks: Vec::new(),
        defaults: Vec::new(),
        consts: String::new(),
        cases: String::new(),
        values: String::new(),
        alias: String::new(),
        check: String::new(),
        arms: Vec::new(),
        arms_noun: String::new(),
    }
}

fn one(c: &Contract, t: &TypeDef) -> GoType {
    match &t.shape {
        Shape::Object { fields, strict } => object(c, t, fields, *strict),
        Shape::Enum(values) => {
            let names: Vec<String> = values
                .iter()
                .map(|v| format!("{}{}", t.name, go::pascal(v)))
                .collect();
            let columns: Vec<Column> = names
                .iter()
                .zip(values)
                .map(|(n, v)| Column {
                    name: n.clone(),
                    kind: format!("{} = {}", t.name, go::quote(v)),
                    tag: String::new(),
                })
                .collect();
            GoType {
                consts: go::struct_fields(&columns),
                cases: names.join(", "),
                values: values
                    .iter()
                    .map(|v| go::quote(v))
                    .collect::<Vec<_>>()
                    .join(", "),
                ..empty(t)
            }
        }
        Shape::Alias(ty) => GoType {
            alias: base(ty),
            check: check(c, ty),
            ..empty(t)
        },
        Shape::Sum(arms) => GoType {
            fields: go::struct_fields(
                &arms
                    .iter()
                    .map(|a| Column {
                        name: a.kind.arm().to_string(),
                        kind: if nilable(&a.ty) {
                            base(&a.ty)
                        } else {
                            format!("*{}", base(&a.ty))
                        },
                        tag: String::new(),
                    })
                    .collect::<Vec<_>>(),
            ),
            arms: arms
                .iter()
                .map(|a| GoArm {
                    field: a.kind.arm().to_string(),
                    kind: kind_name(a.kind),
                    deref: !nilable(&a.ty),
                    check: check(c, &a.ty),
                })
                .collect(),
            arms_noun: kinds_noun(arms),
            ..empty(t)
        },
    }
}

pub fn types(input: &Path, c: &Contract) -> Result<Vec<GoType>, RenderError> {
    let mut names = Vec::new();
    for t in &c.types {
        names.push(t.name.clone());
        match &t.shape {
            Shape::Enum(values) => {
                names.extend(values.iter().map(|v| format!("{}{}", t.name, go::pascal(v))));
            }
            Shape::Object { fields, .. } => {
                names.push(format!("Decode{}", t.name));
                if let Some(f) = fields
                    .iter()
                    .find(|f| FIELD_RESERVED.contains(&go::pascal(&f.json).as_str()))
                {
                    return Err(RenderError::input(
                        input,
                        format!(
                            "$defs.{}: property {} becomes a Go field a generated method names",
                            t.name, f.json
                        ),
                    ));
                }
            }
            Shape::Alias(_) | Shape::Sum(_) => names.push(format!("Decode{}", t.name)),
        }
    }
    reserved(input, &names, RESERVED)?;
    Ok(c.types.iter().map(|t| one(c, t)).collect())
}

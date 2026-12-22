use std::path::Path;

use serde::Serialize;

use super::super::schema::{self, Contract, Default, Field, Pattern, Rest, Shape, Text, Ty, TypeDef};
use super::{defaulted, kind_name, kinds_noun, label_for, reserved, shape_kind};
use crate::render::RenderError;

#[derive(Debug, Serialize)]
pub struct BlueType {
    snake: String,
    upper: String,
    kind: &'static str,
    noun: String,
    a_noun: String,
    set: String,
    example: String,
    body: String,
    decoder: String,
    defaults: String,
    default_key: String,
    default_value: String,
}

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '#' if chars.peek() == Some(&'{') => out.push_str("\\#"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn upper(name: &str) -> String {
    schema::snake(name).to_ascii_uppercase()
}

fn matcher(p: &Pattern) -> Doc {
    Doc::Infix("or", p.alts
        .iter()
        .map(|a| match a.rest {
            Rest::Exact => format!("s == {}", quote(&a.literal)),
            Rest::Any => format!("starts_with?(s, {})", quote(&a.literal)),
            Rest::Some => format!(
                "length(s) > {} and starts_with?(s, {})",
                a.literal.chars().count(),
                quote(&a.literal)
            ),
        })
        .map(atom)
        .collect())
}

fn rules(t: &Text) -> Doc {
    let mut parts = Vec::new();
    if let Some(e) = &t.exact {
        parts.push(atom(format!("exact: {}", quote(e))));
    }
    if let Some(n) = t.min_length {
        parts.push(atom(format!("min_length: {n}")));
    }
    if let Some(p) = &t.pattern {
        parts.push(atom(format!("pattern: {}", quote(&p.source))));
        parts.push(entry("matches: ", lambda("s", matcher(p))));
    }
    bracket("{", parts, "}")
}

const WIDTH: usize = 80;

#[derive(Debug, Clone)]
enum Doc {
    Atom(String),
    Seq {
        open: String,
        items: Vec<Doc>,
        close: &'static str,
        commas: bool,
    },
    Lambda {
        params: String,
        body: Box<Doc>,
    },
    Entry(String, Box<Doc>),
    Infix(&'static str, Vec<Doc>),
}

fn atom(s: impl Into<String>) -> Doc {
    Doc::Atom(s.into())
}

fn call(name: &str, items: Vec<Doc>) -> Doc {
    Doc::Seq {
        open: format!("{name}("),
        items,
        close: ")",
        commas: true,
    }
}

fn bracket(open: &str, items: Vec<Doc>, close: &'static str) -> Doc {
    Doc::Seq {
        open: open.to_string(),
        items,
        close,
        commas: true,
    }
}

fn lambda(params: &str, body: Doc) -> Doc {
    Doc::Lambda {
        params: params.to_string(),
        body: Box::new(body),
    }
}

fn entry(prefix: &str, value: Doc) -> Doc {
    Doc::Entry(prefix.to_string(), Box::new(value))
}

impl Doc {
    fn flat(&self) -> String {
        match self {
            Self::Atom(s) => s.clone(),
            Self::Seq {
                open,
                items,
                close,
                commas,
            } => format!(
                "{open}{}{close}",
                items
                    .iter()
                    .map(Self::flat)
                    .collect::<Vec<_>>()
                    .join(if *commas { ", " } else { " " })
            ),
            Self::Lambda { params, body } => format!("({params}) -> {}", body.flat()),
            Self::Entry(prefix, value) => format!("{prefix}{}", value.flat()),
            Self::Infix(op, items) => items
                .iter()
                .map(Self::flat)
                .collect::<Vec<_>>()
                .join(&format!(" {op} ")),
        }
    }

    fn render(&self, indent: usize, column: usize, trailing: usize) -> String {
        let flat = self.flat();
        if column + flat.chars().count() + trailing <= WIDTH {
            return flat;
        }
        let pad = " ".repeat(indent);
        let inner = " ".repeat(indent + 2);
        match self {
            Self::Atom(s) => s.clone(),
            Self::Seq {
                open,
                items,
                close,
                commas,
            } => {
                let mut out = format!("{open}\n");
                for (i, item) in items.iter().enumerate() {
                    let last = i + 1 == items.len();
                    let comma = if *commas && !last { "," } else { "" };
                    out.push_str(&inner);
                    out.push_str(&item.render(indent + 2, indent + 2, comma.len()));
                    out.push_str(comma);
                    out.push('\n');
                }
                out.push_str(&pad);
                out.push_str(close);
                out
            }
            Self::Lambda { params, body } => format!(
                "fn({params})\n{inner}{}\n{pad}end",
                body.render(indent + 2, indent + 2, 0)
            ),
            Self::Entry(prefix, value) => format!(
                "{prefix}{}",
                value.render(indent, column + prefix.chars().count(), trailing)
            ),
            Self::Infix(op, items) => {
                let tail = op.len() + 1;
                items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| {
                        let last = i + 1 == items.len();
                        let at = if i == 0 { column } else { indent + 2 };
                        let text = item.render(indent + 2, at, if last { trailing } else { tail });
                        if last { text } else { format!("{text} {op}") }
                    })
                    .collect::<Vec<_>>()
                    .join(&format!("\n{inner}"))
            }
        }
    }
}

fn checker(c: &Contract, ty: &Ty, v: &str, p: &str, depth: usize) -> Result<Doc, Doc> {
    match ty {
        Ty::Bool => Ok(call("kind_problems", [v, p, "boolean?", "\"a boolean\""].map(atom).to_vec())),
        Ty::Free => Ok(call("kind_problems", [v, p, "map?", "\"an object\""].map(atom).to_vec())),
        Ty::Any => Err(atom("anything_problems")),
        Ty::Named(n) => Err(atom(format!("problems_{}", schema::snake(n)))),
        Ty::Text(t) => Ok(call("text_problems", vec![atom(v), atom(p), rules(t)])),
        Ty::Int(m) => Ok(call(
            "integer_problems",
            vec![
                atom(v),
                atom(p),
                atom(m.map_or_else(|| String::from("nil"), |m| m.to_string())),
            ],
        )),
        Ty::List { items, min } => Ok(call(
            "list_problems",
            vec![
                atom(v),
                atom(p),
                atom(min.unwrap_or(0).to_string()),
                atom(quote(&label_for(c, items))),
                check(c, items, depth + 1),
            ],
        )),
        Ty::Map(inner) => Ok(call(
            "dict_problems",
            vec![atom(v), atom(p), check(c, inner, depth + 1)],
        )),
    }
}

fn check(c: &Contract, ty: &Ty, depth: usize) -> Doc {
    let (v, p) = (format!("v{depth}"), format!("p{depth}"));
    match checker(c, ty, &v, &p, depth) {
        Ok(body) => lambda(&format!("{v}, {p}"), body),
        Err(named) => named,
    }
}

fn literal(d: &Default) -> String {
    match d {
        Default::Bool(b) => b.to_string(),
        Default::Int(i) => i.to_string(),
        Default::Text(s) => quote(s),
    }
}

fn field(c: &Contract, f: &Field) -> Doc {
    bracket(
        "{",
        vec![
            atom(format!("name: {}", quote(&f.json))),
            atom(format!("required: {}", f.required)),
            atom(format!("nullable: {}", f.nullable)),
            entry("check: ", check(c, &f.ty, 0)),
        ],
        "}",
    )
}

fn body(c: &Contract, t: &TypeDef) -> String {
    let doc = match &t.shape {
        Shape::Object { fields, strict } => call(
            "object_problems",
            vec![
                atom("value"),
                atom("path"),
                atom(quote(&t.noun())),
                atom(strict.to_string()),
                bracket("[", fields.iter().map(|f| field(c, f)).collect(), "]"),
            ],
        ),
        Shape::Sum(arms) => call(
            "sum_problems",
            vec![
                atom("value"),
                atom("path"),
                atom(quote(&kinds_noun(arms))),
                bracket(
                    "[",
                    arms.iter()
                        .map(|a| {
                            bracket(
                                "[",
                                vec![atom(quote(kind_name(a.kind))), check(c, &a.ty, 0)],
                                "]",
                            )
                        })
                        .collect(),
                    "]",
                ),
            ],
        ),
        Shape::Enum(_) => match twin(c, t) {
            Some(u) => call(&format!("problems_{}", schema::snake(&u.name)), vec![atom("value"), atom("path")]),
            None => call(
                "text_problems",
                vec![atom("value"), atom("path"), atom(format!("{{one_of: {}}}", upper(&t.name)))],
            ),
        },
        Shape::Alias(ty) => match checker(c, ty, "value", "path", 0) {
            Ok(doc) => doc,
            Err(named) => call(&named.flat(), vec![atom("value"), atom("path")]),
        },
    };
    doc.render(2, 2, 0)
}

fn decoder(t: &TypeDef) -> String {
    let s = schema::snake(&t.name);
    call(
        "decode",
        vec![atom("text"), atom(quote(&t.noun())), atom(format!("problems_{s}"))],
    )
    .render(2, 2, 0)
}

fn twin<'a>(c: &'a Contract, t: &TypeDef) -> Option<&'a TypeDef> {
    let Shape::Enum(values) = &t.shape else { return None };
    c.types.iter().take_while(|u| u.name != t.name).find(|u| matches!(&u.shape, Shape::Enum(w) if w == values))
}

fn words_doc(prefix: &str, values: &[String]) -> String {
    let words = values.iter().all(|v| !v.is_empty() && !v.chars().any(|c| c.is_whitespace() || "[]\\".contains(c)));
    let list = if words {
        Doc::Seq { open: String::from("%w["), items: values.iter().map(|v| atom(v.clone())).collect(), close: "]", commas: false }
    } else {
        bracket("[", values.iter().map(|v| atom(quote(v))).collect(), "]")
    };
    entry(prefix, list).render(0, 0, 0)
}

fn one(c: &Contract, t: &TypeDef) -> BlueType {
    let defaults: Vec<&Field> = match &t.shape {
        Shape::Object { fields, .. } => defaulted(fields).collect(),
        _ => Vec::new(),
    };
    let upper_name = upper(&t.name);
    BlueType {
        snake: schema::snake(&t.name),
        kind: shape_kind(t),
        noun: t.noun(),
        a_noun: schema::article(&t.noun()),
        set: match &t.shape {
            Shape::Enum(values) => match twin(c, t) {
                Some(u) => format!("{upper_name} = {}", upper(&u.name)),
                None => words_doc(&format!("{upper_name} = "), values),
            },
            _ => String::new(),
        },
        example: match &t.shape {
            Shape::Enum(values) => quote(&values[0]),
            _ => String::new(),
        },
        body: body(c, t),
        decoder: decoder(t),
        defaults: if defaults.is_empty() {
            String::new()
        } else {
            entry(
                &format!("{upper_name}_DEFAULTS = "),
                bracket(
                    "{",
                    defaults
                        .iter()
                        .map(|f| {
                            atom(format!(
                                "{} => {}",
                                quote(&f.json),
                                literal(f.default.as_ref().unwrap_or(&Default::Bool(false)))
                            ))
                        })
                        .collect(),
                    "}",
                ),
            )
            .render(0, 0, 0)
        },
        default_key: defaults.first().map(|f| quote(&f.json)).unwrap_or_default(),
        default_value: defaults
            .first()
            .and_then(|f| f.default.as_ref())
            .map(literal)
            .unwrap_or_default(),
        upper: upper_name,
    }
}

pub fn types(input: &Path, c: &Contract) -> Result<Vec<BlueType>, RenderError> {
    let mut names = Vec::new();
    for t in &c.types {
        let s = schema::snake(&t.name);
        names.push(format!("problems_{s}"));
        if matches!(t.shape, Shape::Enum(_)) {
            names.push(upper(&t.name));
        } else {
            names.push(format!("decode_{s}"));
            names.push(format!("{}_DEFAULTS", upper(&t.name)));
        }
    }
    reserved(input, &names, &["CONTRACT_NAME", "CONTRACT_WIRE", "CONTRACT_REVISION", "CONTRACT_DIGEST"])?;
    Ok(c.types.iter().map(|t| one(c, t)).collect())
}

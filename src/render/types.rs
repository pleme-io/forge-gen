use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Serialize;

use super::schema::{self, Contract, Field, Kind, Shape, Ty, TypeDef};
use super::{LockPolicy, Plan, RenderError, Target};

#[path = "types_blue.rs"]
mod blue;
#[path = "types_go.rs"]
mod golang;
#[path = "types_rust.rs"]
mod rust;

pub struct GoTypes;
pub struct RustTypes;
pub struct BlueTypes;

#[derive(Debug, Serialize)]
struct Meta {
    name: String,
    wire: String,
    revision: String,
    digest: String,
}

fn meta(c: &Contract) -> Meta {
    Meta {
        name: c.name.clone(),
        wire: c.wire.clone(),
        revision: c.revision.clone(),
        digest: c.digest.clone(),
    }
}

fn reserved(input: &Path, names: &[String], reserved: &[&str]) -> Result<(), RenderError> {
    let mut seen = BTreeSet::new();
    for n in names {
        if reserved.contains(&n.as_str()) {
            return Err(RenderError::input(
                input,
                format!("{n} is a name the generated code reserves ({})", reserved.join(", ")),
            ));
        }
        if !seen.insert(n.clone()) {
            return Err(RenderError::input(input, format!("two declarations both become {n}")));
        }
    }
    Ok(())
}

fn defaulted(fields: &[Field]) -> impl Iterator<Item = &Field> {
    fields
        .iter()
        .filter(|f| f.default.is_some() && (!f.required || f.nullable))
}

fn plan_with<C: Serialize>(
    input: &Path,
    build: impl FnOnce(&Contract) -> Result<C, RenderError>,
) -> Result<Plan, RenderError> {
    let contract = schema::load(input)?;
    let types = build(&contract)?;
    Ok(Plan {
        context: serde_json::json!({
            "contract": meta(&contract),
            "types": types,
            "patterns": golang::patterns(&contract),
        }),
        locks: vec![contract.lock()],
        inputs: 1,
    })
}

const REWRITE: LockPolicy = LockPolicy {
    ordered: false,
    rewritable: true,
};

impl Target for GoTypes {
    fn name(&self) -> &'static str {
        "go-types"
    }

    fn lock_policy(&self) -> LockPolicy {
        REWRITE
    }

    fn templates(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("file.go.j2", include_str!("templates/go-types/file.go.j2")),
            ("type.j2", include_str!("templates/go-types/type.j2")),
        ]
    }

    fn plan(&self, input: &Path, _: &BTreeMap<String, String>) -> Result<Plan, RenderError> {
        plan_with(input, |c| golang::types(input, c))
    }
}

impl Target for RustTypes {
    fn name(&self) -> &'static str {
        "rust-types"
    }

    fn entry(&self) -> &'static str {
        "file.rs.j2"
    }

    fn lock_policy(&self) -> LockPolicy {
        REWRITE
    }

    fn templates(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("file.rs.j2", include_str!("templates/rust-types/file.rs.j2")),
            ("type.j2", include_str!("templates/rust-types/type.j2")),
        ]
    }

    fn plan(&self, input: &Path, _: &BTreeMap<String, String>) -> Result<Plan, RenderError> {
        plan_with(input, |c| rust::types(input, c))
    }
}

impl Target for BlueTypes {
    fn name(&self) -> &'static str {
        "blue-types"
    }

    fn comment(&self) -> &'static str {
        "#"
    }

    fn entry(&self) -> &'static str {
        "file.b.j2"
    }

    fn lock_policy(&self) -> LockPolicy {
        REWRITE
    }

    fn templates(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("file.b.j2", include_str!("templates/blue-types/file.b.j2")),
            ("type.j2", include_str!("templates/blue-types/type.j2")),
        ]
    }

    fn plan(&self, input: &Path, _: &BTreeMap<String, String>) -> Result<Plan, RenderError> {
        plan_with(input, |c| blue::types(input, c))
    }
}

fn kinds_noun(arms: &[schema::Arm]) -> String {
    arms.iter()
        .map(|a| a.kind.noun())
        .collect::<Vec<_>>()
        .join(" or ")
}

fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Integer => "number",
        other => other.json(),
    }
}

fn shape_kind(t: &TypeDef) -> &'static str {
    match t.shape {
        Shape::Object { .. } => "object",
        Shape::Enum(_) => "enum",
        Shape::Alias(_) => "alias",
        Shape::Sum(_) => "sum",
    }
}

fn label_for(c: &Contract, items: &Ty) -> String {
    c.label(items).unwrap_or_default()
}

#[cfg(test)]
#[path = "types_tests.rs"]
mod tests;

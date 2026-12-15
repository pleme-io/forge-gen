use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::go::{self, Field, FieldSpec};
use super::{Plan, RenderError, Target, sorted_files};

pub struct GoOps;

pub const DEFAULT_MASK_KINDS: &str = "full,partial,hash";
const PARAM_RESERVED: &[&str] = &["Validate"];
const ROW_RESERVED: &[&str] = &[];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FamilySpec {
    family: String,
    ops: Vec<OpSpec>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OpSpec {
    name: String,
    verb: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    params: Vec<FieldSpec>,
    row: Vec<FieldSpec>,
}

#[derive(Debug, Serialize)]
struct Op {
    family: String,
    name: String,
    verb: String,
    verb_ident: String,
    go_name: String,
    result: String,
    description: String,
    params: Vec<Field>,
    row: Vec<Field>,
    param_columns: Vec<go::Column>,
    row_columns: Vec<go::Column>,
    params_literal: String,
    columns_literal: String,
}

#[derive(Debug, Serialize)]
struct Mask {
    kind: String,
    ident: String,
}

fn ident_ok(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn params_literal(fields: &[Field]) -> String {
    if fields.is_empty() {
        return String::from("nil");
    }
    let items: Vec<String> = fields
        .iter()
        .map(|f| {
            let mut parts = vec![
                format!("Name: {}", go::quote(&f.name)),
                format!("Type: {}", go::quote(&f.kind)),
            ];
            if f.required {
                parts.push(String::from("Required: true"));
            }
            if !f.values.is_empty() {
                let values: Vec<String> = f.values.iter().map(|v| go::quote(v)).collect();
                parts.push(format!("Enum: []string{{{}}}", values.join(", ")));
            }
            format!("{{{}}}", parts.join(", "))
        })
        .collect();
    format!("[]Param{{{}}}", items.join(", "))
}

fn columns_literal(fields: &[Field]) -> String {
    let items: Vec<String> = fields
        .iter()
        .map(|f| {
            let mut parts = vec![
                format!("Name: {}", go::quote(&f.name)),
                format!("Type: {}", go::quote(&f.kind)),
            ];
            if let Some(mask) = &f.mask {
                parts.push(format!("Mask: Mask{}", go::pascal(mask)));
            }
            format!("{{{}}}", parts.join(", "))
        })
        .collect();
    format!("[]Column{{{}}}", items.join(", "))
}

fn mask_kinds(properties: &BTreeMap<String, String>) -> Result<Vec<String>, RenderError> {
    let raw = properties
        .get("maskKinds")
        .map_or(DEFAULT_MASK_KINDS, String::as_str);
    let kinds: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(str::to_string)
        .collect();
    let unique: BTreeSet<&String> = kinds.iter().collect();
    if kinds.is_empty() || unique.len() != kinds.len() || !kinds.iter().all(|k| ident_ok(k)) {
        return Err(RenderError::Property {
            entry: format!("maskKinds={raw} (a comma list of distinct [a-z][a-z0-9_]* names)"),
        });
    }
    if kinds.iter().any(|k| k == "none") {
        return Err(RenderError::Property {
            entry: format!("maskKinds={raw} (none is the absent mask, not a kind)"),
        });
    }
    Ok(kinds)
}

fn load(path: &Path, kinds: &[&str]) -> Result<(String, Vec<Op>), RenderError> {
    let text = std::fs::read_to_string(path).map_err(|e| RenderError::input(path, e))?;
    let spec: FamilySpec = serde_yaml::from_str(&text).map_err(|e| RenderError::input(path, e))?;
    let fail = |reason: String| Err(RenderError::input(path, reason));
    if !ident_ok(&spec.family) {
        return fail(format!("family {:?} must match [a-z][a-z0-9_]*", spec.family));
    }
    let expected = format!("{}.yaml", spec.family);
    if path.file_name().and_then(|n| n.to_str()) != Some(expected.as_str()) {
        return fail(format!("file name must be {expected}"));
    }
    if spec.ops.is_empty() {
        return fail(format!("{}: ops needs at least one op", spec.family));
    }
    let mut ops = Vec::with_capacity(spec.ops.len());
    for op in spec.ops {
        if !ident_ok(&op.name) {
            return fail(format!("op {:?} must match [a-z][a-z0-9_]*", op.name));
        }
        let (verb_ident, list) = match op.verb.as_str() {
            "get" => ("VerbGet", false),
            "list" => ("VerbList", true),
            other => return fail(format!("op {}: verb {other:?} is not one of get, list", op.name)),
        };
        if op.row.is_empty() {
            return fail(format!("op {}: row needs at least one field", op.name));
        }
        let owner = format!("op {} params", op.name);
        let types = go::Types::default();
        let rules = go::Rules { reserved: PARAM_RESERVED, allow_mask: None, types: &types, default_kind: None };
        let params = go::resolve_fields(path, &owner, &op.params, &rules)?;
        let owner = format!("op {} row", op.name);
        let rules = go::Rules { reserved: ROW_RESERVED, allow_mask: Some(kinds), types: &types, default_kind: None };
        let row = go::resolve_fields(path, &owner, &op.row, &rules)?;
        let go_name = go::pascal(&op.name);
        ops.push(Op {
            family: spec.family.clone(),
            verb_ident: verb_ident.to_string(),
            result: if list {
                format!("[]{go_name}Row")
            } else {
                format!("{go_name}Row")
            },
            description: op.description.unwrap_or_default(),
            param_columns: params.iter().map(Field::column).collect(),
            row_columns: row.iter().map(Field::column).collect(),
            params_literal: params_literal(&params),
            columns_literal: columns_literal(&row),
            name: op.name,
            verb: op.verb,
            go_name,
            params,
            row,
        });
    }
    Ok((spec.family, ops))
}

impl Target for GoOps {
    fn name(&self) -> &'static str {
        "go-ops"
    }

    fn templates(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("file.go.j2", include_str!("templates/go-ops/file.go.j2")),
            ("op.j2", include_str!("templates/go-ops/op.j2")),
            (
                "validate_field.j2",
                include_str!("templates/go-ops/validate_field.j2"),
            ),
        ]
    }

    fn plan(
        &self,
        input: &Path,
        properties: &BTreeMap<String, String>,
    ) -> Result<Plan, RenderError> {
        let kinds = mask_kinds(properties)?;
        let kind_refs: Vec<&str> = kinds.iter().map(String::as_str).collect();
        let files = sorted_files(input, "yaml")?;
        if files.is_empty() {
            return Err(RenderError::input(input, "no <family>.yaml files"));
        }
        let mut ops = Vec::new();
        let mut owners: BTreeMap<String, String> = BTreeMap::new();
        for file in &files {
            let (family, family_ops) = load(file, &kind_refs)?;
            for op in family_ops {
                if let Some(first) = owners.insert(op.go_name.clone(), family.clone()) {
                    return Err(RenderError::input(
                        file,
                        format!(
                            "op {} becomes Reader method {}, already declared by family {first}",
                            op.name, op.go_name
                        ),
                    ));
                }
                ops.push(op);
            }
        }
        let fields: Vec<&Field> = ops.iter().flat_map(|o| o.params.iter().chain(&o.row)).collect();
        let needs_fmt = ops.iter().flat_map(|o| &o.params).any(go::validates);
        let imports = go::imports(&fields, needs_fmt, &["context"]);
        let masks: Vec<Mask> = kinds
            .iter()
            .map(|k| Mask {
                ident: format!("Mask{}", go::pascal(k)),
                kind: k.clone(),
            })
            .collect();
        Ok(Plan {
            context: serde_json::json!({ "ops": ops, "masks": masks, "imports": imports }),
            locks: Vec::new(),
            inputs: files.len(),
        })
    }
}

#[cfg(test)]
#[path = "ops_tests.rs"]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::go::{self, Field, FieldSpec, Rules, TypeDeclSpec, Types};
use super::{Layout, Plan, RenderError, Target, Unit, sorted_files};

pub struct GoOps;

pub const DEFAULT_MASK_KINDS: &str = "full,partial,hash";
const PARAM_RESERVED: &[&str] = &["Validate"];
const ROW_RESERVED: &[&str] = &[];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FamilySpec {
    family: String,
    #[serde(default)]
    backend: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    types: BTreeMap<String, TypeDeclSpec>,
    ops: Vec<OpSpec>,
    #[serde(default)]
    ext: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CapsSpec {
    #[serde(default)]
    rows: Option<u64>,
    #[serde(default)]
    timeout: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OpSpec {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    method: Option<String>,
    verb: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    resource: Option<String>,
    #[serde(default)]
    params: Vec<FieldSpec>,
    #[serde(default)]
    row: Option<Vec<FieldSpec>>,
    #[serde(default)]
    returns: Option<Vec<FieldSpec>>,
    #[serde(default)]
    caps: Option<CapsSpec>,
    #[serde(default)]
    mask: Vec<String>,
    #[serde(default)]
    credential: Option<String>,
    #[serde(default)]
    deny: Vec<String>,
    #[serde(default)]
    ran: Option<String>,
    #[serde(default)]
    ext: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Caps {
    rows: Option<u64>,
    timeout: Option<String>,
    timeout_go: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct Op {
    family: String,
    backend: String,
    id: String,
    name: String,
    label: String,
    verb: String,
    verb_ident: String,
    go_name: String,
    result: String,
    description: String,
    resource: String,
    caps: Caps,
    masks: Vec<String>,
    credential: String,
    deny: Vec<String>,
    ran: String,
    params: Vec<Field>,
    row: Vec<Field>,
    param_columns: Vec<go::Column>,
    row_columns: Vec<go::Column>,
    params_literal: String,
    columns_literal: String,
    spec_literal: String,
    ext: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize)]
struct Family {
    family: String,
    backend: String,
    description: String,
    ext: serde_json::Map<String, serde_json::Value>,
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

fn dotted_ok(s: &str) -> bool {
    s.split('.').all(ident_ok)
}

fn exported_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_uppercase())
        && chars.all(|c| c.is_ascii_alphanumeric())
}

pub fn go_duration(raw: &str) -> Option<String> {
    let digits: String = raw.chars().take_while(char::is_ascii_digit).collect();
    let unit = match &raw[digits.len()..] {
        "ns" => "Nanosecond",
        "us" => "Microsecond",
        "ms" => "Millisecond",
        "s" => "Second",
        "m" => "Minute",
        "h" => "Hour",
        _ => return None,
    };
    let n: u64 = digits.parse().ok().filter(|n| *n > 0)?;
    Some(format!("{n} * time.{unit}"))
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
                parts.push(format!("Enum: {}", strings_literal(&f.values)));
            }
            format!("{{{}}}", parts.join(", "))
        })
        .collect();
    format!("[]Param{{{}}}", items.join(", "))
}

fn strings_literal(values: &[String]) -> String {
    let quoted: Vec<String> = values.iter().map(|v| go::quote(v)).collect();
    format!("[]string{{{}}}", quoted.join(", "))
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

fn spec_literal(op: &Op) -> String {
    let mut parts = vec![format!("Family: {}", go::quote(&op.family))];
    let optional = [
        ("Backend", &op.backend),
        ("ID", &op.id),
    ];
    parts.extend(
        optional
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| format!("{k}: {}", go::quote(v))),
    );
    parts.push(format!("Name: {}", go::quote(&op.name)));
    parts.push(format!("Method: {}", go::quote(&op.go_name)));
    parts.push(format!("Verb: {}", op.verb_ident));
    for (k, v) in [
        ("Description", &op.description),
        ("Resource", &op.resource),
    ] {
        if !v.is_empty() {
            parts.push(format!("{k}: {}", go::quote(v)));
        }
    }
    let mut caps = Vec::new();
    if let Some(rows) = op.caps.rows {
        caps.push(format!("Rows: {rows}"));
    }
    if let Some(t) = &op.caps.timeout_go {
        caps.push(format!("Timeout: {t}"));
    }
    if !caps.is_empty() {
        parts.push(format!("Caps: Caps{{{}}}", caps.join(", ")));
    }
    if !op.masks.is_empty() {
        parts.push(format!("Masks: {}", strings_literal(&op.masks)));
    }
    if !op.credential.is_empty() {
        parts.push(format!("Credential: {}", go::quote(&op.credential)));
    }
    if !op.deny.is_empty() {
        parts.push(format!("Deny: {}", strings_literal(&op.deny)));
    }
    if !op.ran.is_empty() {
        parts.push(format!("Ran: {}", go::quote(&op.ran)));
    }
    parts.push(format!("Params: {}", op.params_literal));
    parts.push(format!("Columns: {}", op.columns_literal));
    format!("{{{}}}", parts.join(", "))
}

fn name_list(
    property: &str,
    raw: Option<&str>,
) -> Result<Option<Vec<String>>, RenderError> {
    let Some(raw) = raw else { return Ok(None) };
    let kinds: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(str::to_string)
        .collect();
    let unique: BTreeSet<&String> = kinds.iter().collect();
    if kinds.is_empty() || unique.len() != kinds.len() || !kinds.iter().all(|k| ident_ok(k)) {
        return Err(RenderError::Property {
            entry: format!("{property}={raw} (a comma list of distinct [a-z][a-z0-9_]* names)"),
        });
    }
    if kinds.iter().any(|k| k == "none") {
        return Err(RenderError::Property {
            entry: format!("{property}={raw} (none is the absent mask, not a kind)"),
        });
    }
    Ok(Some(kinds))
}

struct Settings {
    kinds: Vec<String>,
    categories: Option<Vec<String>>,
    types: Types,
}

impl Settings {
    fn from(properties: &BTreeMap<String, String>) -> Result<Self, RenderError> {
        Ok(Self {
            kinds: name_list(
                "maskKinds",
                Some(properties.get("maskKinds").map_or(DEFAULT_MASK_KINDS, String::as_str)),
            )?
            .unwrap_or_default(),
            categories: name_list("maskCategories", properties.get("maskCategories").map(String::as_str))?,
            types: Types::from_property(properties.get("types")).map_err(|reason| {
                RenderError::Property {
                    entry: format!("types: {reason}"),
                }
            })?,
        })
    }
}

fn load(path: &Path, settings: &Settings) -> Result<(Family, Vec<Op>, Types), RenderError> {
    let text = std::fs::read_to_string(path).map_err(|e| RenderError::input(path, e))?;
    let mut value: serde_yaml::Value =
        serde_yaml::from_str(&text).map_err(|e| RenderError::input(path, e))?;
    go::split_ext(&mut value, &[]).map_err(|e| RenderError::input(path, e))?;
    if let Some(serde_yaml::Value::Sequence(ops)) = value.get_mut("ops") {
        for op in ops {
            go::split_ext(op, &["params", "row", "returns"]).map_err(|e| RenderError::input(path, e))?;
        }
    }
    let spec: FamilySpec = serde_yaml::from_value(value).map_err(|e| RenderError::input(path, e))?;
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
    let types = settings.types.merged(&spec.types).map_err(|e| RenderError::input(path, e))?;
    let kinds: Vec<&str> = settings.kinds.iter().map(String::as_str).collect();
    let backend = spec.backend.clone().unwrap_or_default();
    let mut ops = Vec::with_capacity(spec.ops.len());
    for op in spec.ops {
        if let Some(name) = op.name.as_ref().filter(|n| !ident_ok(n)) {
            return fail(format!("op {name:?} must match [a-z][a-z0-9_]*"));
        }
        if let Some(id) = op.id.as_ref().filter(|i| !dotted_ok(i)) {
            return fail(format!("op id {id:?} must be dot-separated [a-z][a-z0-9_]* segments"));
        }
        let Some(label) = op.id.clone().or_else(|| op.name.clone()) else {
            return fail(String::from("an op needs name or id"));
        };
        let go_name = match &op.method {
            Some(m) if exported_ident(m) => m.clone(),
            Some(m) => return fail(format!("op {label}: method {m:?} must match [A-Z][A-Za-z0-9]*")),
            None => go::pascal(op.name.as_deref().unwrap_or(&label)),
        };
        let (verb_ident, list) = match op.verb.as_str() {
            "get" => ("VerbGet", false),
            "list" => ("VerbList", true),
            other => return fail(format!("op {label}: verb {other:?} is not one of get, list")),
        };
        let row_specs = match (op.row, op.returns) {
            (Some(_), Some(_)) => return fail(format!("op {label}: row and returns are one field; declare one")),
            (Some(r), None) | (None, Some(r)) => r,
            (None, None) => Vec::new(),
        };
        if row_specs.is_empty() {
            return fail(format!("op {label}: row needs at least one field"));
        }
        let caps = match op.caps {
            None => Caps { rows: None, timeout: None, timeout_go: None },
            Some(c) => {
                if c.rows == Some(0) {
                    return fail(format!("op {label}: caps.rows must be at least 1"));
                }
                let timeout_go = match &c.timeout {
                    None => None,
                    Some(t) => match go_duration(t) {
                        Some(g) => Some(g),
                        None => {
                            return fail(format!(
                                "op {label}: caps.timeout {t:?} must be <positive integer><ns|us|ms|s|m|h>"
                            ));
                        }
                    },
                };
                Caps { rows: c.rows, timeout: c.timeout, timeout_go }
            }
        };
        let unique: BTreeSet<&String> = op.mask.iter().collect();
        if unique.len() != op.mask.len() || !op.mask.iter().all(|m| ident_ok(m)) {
            return fail(format!("op {label}: mask must list distinct [a-z][a-z0-9_]* categories"));
        }
        if let Some(allowed) = &settings.categories {
            if let Some(bad) = op.mask.iter().find(|m| !allowed.contains(m)) {
                return fail(format!(
                    "op {label}: mask category {bad:?} is not one of {}",
                    allowed.join(", ")
                ));
            }
        }
        let denied: BTreeSet<&String> = op.deny.iter().collect();
        if denied.len() != op.deny.len() || op.deny.iter().any(String::is_empty) {
            return fail(format!("op {label}: deny must list distinct non-empty entries"));
        }
        let owner = format!("op {label} params");
        let rules = Rules { reserved: PARAM_RESERVED, allow_mask: None, types: &types, default_kind: Some("string") };
        let params = go::resolve_fields(path, &owner, &op.params, &rules)?;
        let owner = format!("op {label} row");
        let rules = Rules { reserved: ROW_RESERVED, allow_mask: Some(&kinds), types: &types, default_kind: None };
        let row = go::resolve_fields(path, &owner, &row_specs, &rules)?;
        let mut built = Op {
            family: spec.family.clone(),
            backend: backend.clone(),
            id: op.id.clone().unwrap_or_default(),
            name: op.name.clone().unwrap_or_else(|| label.clone()),
            label,
            verb_ident: verb_ident.to_string(),
            result: if list { format!("[]{go_name}Row") } else { format!("{go_name}Row") },
            description: op.description.unwrap_or_default(),
            resource: op.resource.unwrap_or_default(),
            caps,
            masks: op.mask,
            credential: op.credential.unwrap_or_default(),
            deny: op.deny,
            ran: op.ran.unwrap_or_default(),
            param_columns: params.iter().map(Field::column).collect(),
            row_columns: row.iter().map(Field::column).collect(),
            params_literal: params_literal(&params),
            columns_literal: columns_literal(&row),
            spec_literal: String::new(),
            verb: op.verb,
            go_name,
            params,
            row,
            ext: op.ext,
        };
        built.spec_literal = spec_literal(&built);
        ops.push(built);
    }
    let family = Family {
        family: spec.family,
        backend,
        description: spec.description.unwrap_or_default(),
        ext: spec.ext,
    };
    Ok((family, ops, types))
}

const TOP_LEVEL: &[&str] = &[
    "Verb", "VerbGet", "VerbList", "MaskKind", "MaskNone", "Param", "Column", "Caps", "Spec",
    "Specs", "SpecFor", "Reader",
];

fn assemble(
    loaded: Vec<(PathBuf, Family, Vec<Op>, Types)>,
    settings: &Settings,
) -> Result<serde_json::Value, RenderError> {
    let mut owners: BTreeMap<String, String> = BTreeMap::new();
    let mut ids: BTreeMap<String, String> = BTreeMap::new();
    let mut families = Vec::new();
    let mut ops = Vec::new();
    let mut local_types = BTreeSet::new();
    for (file, family, family_ops, types) in loaded {
        local_types.extend(types.local_names().into_iter().map(str::to_string));
        for op in family_ops {
            if let Some(first) = owners.insert(op.go_name.clone(), family.family.clone()) {
                return Err(RenderError::input(
                    &file,
                    format!(
                        "op {} becomes Reader method {}, already declared by family {first}",
                        op.label, op.go_name
                    ),
                ));
            }
            if let Some(first) = ids.insert(op.name.clone(), family.family.clone()) {
                return Err(RenderError::input(
                    &file,
                    format!("op {} is already declared by family {first}", op.name),
                ));
            }
            for generated in [format!("{}Params", op.go_name), format!("{}Row", op.go_name)] {
                if TOP_LEVEL.contains(&generated.as_str()) || local_types.contains(&generated) {
                    return Err(RenderError::input(
                        &file,
                        format!("op {} generates type {generated}, which another declaration already names", op.label),
                    ));
                }
            }
            ops.push(op);
        }
        families.push(family);
    }
    if let Some(clash) = local_types.iter().find(|t| TOP_LEVEL.contains(&t.as_str())) {
        return Err(RenderError::Property {
            entry: format!("types: {clash} is a name the generated code reserves"),
        });
    }
    let fields: Vec<&Field> = ops.iter().flat_map(|o| o.params.iter().chain(&o.row)).collect();
    let needs_fmt = ops.iter().flat_map(|o| &o.params).any(go::validates);
    let imports = go::imports(&fields, needs_fmt, &["context", "time"]);
    let masks: Vec<Mask> = settings
        .kinds
        .iter()
        .map(|k| Mask {
            ident: format!("Mask{}", go::pascal(k)),
            kind: k.clone(),
        })
        .collect();
    Ok(serde_json::json!({ "ops": ops, "families": families, "masks": masks, "imports": imports }))
}

fn load_all(input: &Path, settings: &Settings) -> Result<Vec<(PathBuf, Family, Vec<Op>, Types)>, RenderError> {
    let files = sorted_files(input, "yaml")?;
    if files.is_empty() {
        return Err(RenderError::input(input, "no <family>.yaml files"));
    }
    files
        .into_iter()
        .map(|file| {
            let (family, ops, types) = load(&file, settings)?;
            Ok((file, family, ops, types))
        })
        .collect()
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
        let settings = Settings::from(properties)?;
        let loaded = load_all(input, &settings)?;
        let inputs = loaded.len();
        Ok(Plan {
            context: assemble(loaded, &settings)?,
            locks: Vec::new(),
            inputs,
        })
    }

    fn units(
        &self,
        input: &Path,
        properties: &BTreeMap<String, String>,
        layout: Layout,
    ) -> Result<Vec<Unit>, RenderError> {
        if layout == Layout::Single {
            return Ok(vec![Unit {
                subdir: None,
                package: None,
                plan: self.plan(input, properties)?,
            }]);
        }
        let settings = Settings::from(properties)?;
        load_all(input, &settings)?
            .into_iter()
            .map(|entry| {
                let family = entry.1.family.clone();
                if go::is_keyword(&family) {
                    return Err(RenderError::input(
                        &entry.0,
                        format!("family {family:?} is a Go keyword and cannot name a package"),
                    ));
                }
                Ok(Unit {
                    subdir: Some(family.clone()),
                    package: Some(family),
                    plan: Plan {
                        context: assemble(vec![entry], &settings)?,
                        locks: Vec::new(),
                        inputs: 1,
                    },
                })
            })
            .collect()
    }
}

#[cfg(test)]
#[path = "ops_tests.rs"]
mod tests;

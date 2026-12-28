pub mod events;
pub mod go;
pub mod migrations;
pub mod ops;
pub mod python_client;
pub mod schema;
pub mod types;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use minijinja::{Environment, UndefinedBehavior};
use serde::Serialize;
use sha2::{Digest, Sha256};

pub const LOCK_MARK: &str = "forge-gen:lock ";
pub const APPEND_PREFIX: &str = "append/";
pub const ENTRY_TEMPLATE: &str = "file.go.j2";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RenderError {
    #[error("unknown render target {name:?}; known: {known}")]
    UnknownTarget { name: String, known: String },
    #[error("{}: {reason}", path.display())]
    Input { path: PathBuf, reason: String },
    #[error("template directory {}: {reason}", path.display())]
    TemplateDir { path: PathBuf, reason: String },
    #[error("template {name}: {reason}")]
    Template { name: String, reason: String },
    #[error("property {entry:?} must be key=value")]
    Property { entry: String },
    #[error("{}: {reason}", path.display())]
    Output { path: PathBuf, reason: String },
    #[error("target {target} has no {layout} layout")]
    Layout { target: String, layout: String },
}

impl RenderError {
    pub fn input(path: &Path, reason: impl fmt::Display) -> Self {
        Self::Input {
            path: path.to_path_buf(),
            reason: reason.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LockEntry {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LockPolicy {
    pub ordered: bool,
    pub rewritable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Violation {
    Changed { key: String, was: String, now: String },
    Removed { key: String, was: String },
    Inserted { key: String, after: String },
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Changed { key, was, now } => {
                write!(f, "{key} is published and frozen: was {was}, now {now}")
            }
            Self::Removed { key, was } => write!(f, "{key} is published ({was}) and was removed"),
            Self::Inserted { key, after } => {
                write!(f, "{key} is new but sorts before published {after}; append only")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub context: serde_json::Value,
    pub locks: Vec<LockEntry>,
    pub inputs: usize,
}

pub trait Target: Sync {
    fn name(&self) -> &'static str;
    fn comment(&self) -> &'static str {
        "//"
    }
    fn entry(&self) -> &'static str {
        ENTRY_TEMPLATE
    }
    fn templates(&self) -> &'static [(&'static str, &'static str)];
    fn lock_policy(&self) -> LockPolicy {
        LockPolicy::default()
    }
    fn plan(&self, input: &Path, properties: &BTreeMap<String, String>)
    -> Result<Plan, RenderError>;
    fn units(
        &self,
        input: &Path,
        properties: &BTreeMap<String, String>,
        layout: Layout,
    ) -> Result<Vec<Unit>, RenderError> {
        match layout {
            Layout::Single => Ok(vec![Unit {
                subdir: None,
                package: None,
                plan: self.plan(input, properties)?,
            }]),
            other => Err(RenderError::Layout {
                target: self.name().to_string(),
                layout: other.as_str().to_string(),
            }),
        }
    }
}

pub static TARGETS: &[&dyn Target] = &[
    &events::GoEvents,
    &migrations::GoMigrations,
    &ops::GoOps,
    &types::GoTypes,
    &types::RustTypes,
    &types::BlueTypes,
    &python_client::PythonClient,
];

pub fn target(name: &str) -> Result<&'static dyn Target, RenderError> {
    TARGETS
        .iter()
        .copied()
        .find(|t| t.name() == name)
        .ok_or_else(|| RenderError::UnknownTarget {
            name: name.to_string(),
            known: TARGETS
                .iter()
                .map(|t| t.name())
                .collect::<Vec<_>>()
                .join(", "),
        })
}

pub fn parse_properties(entries: &[String]) -> Result<BTreeMap<String, String>, RenderError> {
    entries
        .iter()
        .map(|entry| match entry.split_once('=') {
            Some((k, v)) if !k.is_empty() => Ok((k.to_string(), v.to_string())),
            _ => Err(RenderError::Property {
                entry: entry.clone(),
            }),
        })
        .collect()
}

pub fn read_template_dir(dir: &Path) -> Result<BTreeMap<String, String>, RenderError> {
    let fail = |reason: String| RenderError::TemplateDir {
        path: dir.to_path_buf(),
        reason,
    };
    if !dir.is_dir() {
        return Err(fail(String::from("is not a directory")));
    }
    let mut found = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = std::fs::read_dir(&current).map_err(|e| fail(e.to_string()))?;
        for entry in entries {
            let path = entry.map_err(|e| fail(e.to_string()))?.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let relative = path
                .strip_prefix(dir)
                .map_err(|e| fail(e.to_string()))?
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            let source = std::fs::read_to_string(&path)
                .map_err(|e| fail(format!("{relative}: {e}")))?;
            found.insert(relative, source);
        }
    }
    Ok(found)
}

pub fn environment(
    builtin: &[(&'static str, &'static str)],
    external: &BTreeMap<String, String>,
) -> Result<(Environment<'static>, Vec<String>), RenderError> {
    let mut env = Environment::new();
    env.set_trim_blocks(true);
    env.set_lstrip_blocks(true);
    env.set_keep_trailing_newline(true);
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    go::register_filters(&mut env);
    let mut layered: BTreeMap<String, String> = builtin
        .iter()
        .map(|(n, s)| ((*n).to_string(), (*s).to_string()))
        .collect();
    layered.extend(external.iter().map(|(n, s)| (n.clone(), s.clone())));
    let appends = layered
        .keys()
        .filter(|n| n.starts_with(APPEND_PREFIX))
        .cloned()
        .collect();
    for (name, source) in layered {
        env.add_template_owned(name.clone(), source)
            .map_err(|e| RenderError::Template {
                name,
                reason: e.to_string(),
            })?;
    }
    Ok((env, appends))
}

pub fn render(
    target: &dyn Target,
    plan: &Plan,
    package: &str,
    properties: &BTreeMap<String, String>,
    external: &BTreeMap<String, String>,
) -> Result<String, RenderError> {
    let (env, appends) = environment(target.templates(), external)?;
    let mut context = match &plan.context {
        serde_json::Value::Object(map) => map.clone(),
        _ => serde_json::Map::new(),
    };
    context.insert(String::from("package"), package.into());
    context.insert(
        String::from("props"),
        serde_json::to_value(properties).unwrap_or_default(),
    );
    context.insert(String::from("target"), target.name().into());
    let value = minijinja::Value::from_serialize(&context);
    let comment = target.comment();
    let mut out = String::new();
    out.push_str(&format!(
        "{comment} Code generated by forge-gen render {}. DO NOT EDIT.\n",
        target.name()
    ));
    for lock in &plan.locks {
        out.push_str(&format!("{comment} {LOCK_MARK}{} {}\n", lock.key, lock.value));
    }
    out.push('\n');
    for name in std::iter::once(target.entry().to_string()).chain(appends) {
        let template = env.get_template(&name).map_err(|e| RenderError::Template {
            name: name.clone(),
            reason: e.to_string(),
        })?;
        let body = template.render(&value).map_err(|e| RenderError::Template {
            name: name.clone(),
            reason: format!("{e:#}"),
        })?;
        if !out.ends_with("\n\n") && !body.is_empty() {
            out.push('\n');
        }
        out.push_str(&body);
    }
    while out.ends_with("\n\n") {
        out.pop();
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

#[must_use]
pub fn read_locks(previous: &str) -> Vec<LockEntry> {
    read_locks_in(previous, "//")
}

#[must_use]
pub fn read_locks_in(previous: &str, comment: &str) -> Vec<LockEntry> {
    let prefix = format!("{comment} {LOCK_MARK}");
    previous
        .lines()
        .take_while(|l| l.starts_with(comment))
        .filter_map(|l| l.strip_prefix(prefix.as_str()))
        .filter_map(|rest| rest.split_once(' '))
        .map(|(k, v)| LockEntry {
            key: k.to_string(),
            value: v.to_string(),
        })
        .collect()
}

#[must_use]
pub fn append_only(previous: &[LockEntry], next: &[LockEntry], policy: LockPolicy) -> Vec<Violation> {
    let next_map: BTreeMap<&str, &str> = next
        .iter()
        .map(|l| (l.key.as_str(), l.value.as_str()))
        .collect();
    let mut violations: Vec<Violation> = previous
        .iter()
        .filter_map(|p| match next_map.get(p.key.as_str()) {
            None => Some(Violation::Removed {
                key: p.key.clone(),
                was: p.value.clone(),
            }),
            Some(now) if *now != p.value => Some(Violation::Changed {
                key: p.key.clone(),
                was: p.value.clone(),
                now: (*now).to_string(),
            }),
            Some(_) => None,
        })
        .collect();
    if policy.ordered {
        if let Some(last) = previous.iter().map(|p| p.key.as_str()).max() {
            let published: Vec<&str> = previous.iter().map(|p| p.key.as_str()).collect();
            violations.extend(
                next.iter()
                    .filter(|n| !published.contains(&n.key.as_str()) && n.key.as_str() < last)
                    .map(|n| Violation::Inserted {
                        key: n.key.clone(),
                        after: last.to_string(),
                    }),
            );
        }
    }
    violations
}

#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Layout {
    #[default]
    Single,
    PerFamily,
}

impl Layout {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::PerFamily => "per-family",
        }
    }
}

impl std::str::FromStr for Layout {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "single" => Ok(Self::Single),
            "per-family" => Ok(Self::PerFamily),
            other => Err(format!("layout {other:?} is not one of single, per-family")),
        }
    }
}

pub const UNIT_FILE: &str = "zz_generated.go";

#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    pub subdir: Option<String>,
    pub package: Option<String>,
    pub plan: Plan,
}

#[derive(Debug, Clone)]
pub struct Request {
    pub target: String,
    pub input: PathBuf,
    pub out: PathBuf,
    pub package: String,
    pub template_dir: Option<PathBuf>,
    pub properties: BTreeMap<String, String>,
    pub check: bool,
    pub layout: Layout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Clean,
    Written,
    Drift,
    Frozen,
    Error,
}

impl Status {
    #[must_use]
    pub const fn exit_code(self) -> u8 {
        match self {
            Self::Clean | Self::Written => 0,
            Self::Drift | Self::Frozen => 1,
            Self::Error => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Receipt {
    pub target: String,
    pub out: String,
    pub mode: &'static str,
    pub status: Status,
    pub inputs: usize,
    pub sha256: Option<String>,
    pub problems: Vec<String>,
}

fn receipt(request: &Request, out: &Path) -> Receipt {
    Receipt {
        target: request.target.clone(),
        out: out.display().to_string(),
        mode: if request.check { "check" } else { "write" },
        status: Status::Error,
        inputs: 0,
        sha256: None,
        problems: Vec::new(),
    }
}

fn failed(request: &Request, e: &RenderError) -> Vec<Receipt> {
    let mut r = receipt(request, &request.out);
    r.problems.push(e.to_string());
    vec![r]
}

fn worst(receipts: Vec<Receipt>) -> Receipt {
    let mut worst: Option<Receipt> = None;
    for r in receipts {
        if worst
            .as_ref()
            .is_none_or(|w| r.status.exit_code() > w.status.exit_code())
        {
            worst = Some(r);
        }
    }
    worst.unwrap_or(Receipt {
        target: String::new(),
        out: String::new(),
        mode: "write",
        status: Status::Error,
        inputs: 0,
        sha256: None,
        problems: vec![String::from("no output units")],
    })
}

#[must_use]
pub fn execute_all(request: &Request) -> Vec<Receipt> {
    match target(&request.target) {
        Ok(t) => execute_target(t, request),
        Err(e) => failed(request, &e),
    }
}

#[must_use]
pub fn execute(request: &Request) -> Receipt {
    worst(execute_all(request))
}

#[must_use]
pub fn execute_with(target: &dyn Target, request: &Request) -> Receipt {
    worst(execute_target(target, request))
}

#[must_use]
pub fn execute_target(target: &dyn Target, request: &Request) -> Vec<Receipt> {
    let external = match &request.template_dir {
        Some(dir) => match read_template_dir(dir) {
            Ok(t) => t,
            Err(e) => return failed(request, &e),
        },
        None => BTreeMap::new(),
    };
    let units = match target.units(&request.input, &request.properties, request.layout) {
        Ok(u) => u,
        Err(e) => return failed(request, &e),
    };
    let mut receipts: Vec<Receipt> = units
        .iter()
        .map(|unit| execute_unit(target, request, &external, unit))
        .collect();
    if request.layout != Layout::Single {
        receipts.extend(orphans(request, &units));
    }
    receipts
}

fn unit_out(request: &Request, unit: &Unit) -> PathBuf {
    match &unit.subdir {
        Some(sub) => request.out.join(sub).join(UNIT_FILE),
        None => request.out.clone(),
    }
}

fn orphans(request: &Request, units: &[Unit]) -> Vec<Receipt> {
    let declared: Vec<PathBuf> = units.iter().map(|u| unit_out(request, u)).collect();
    let Ok(entries) = std::fs::read_dir(&request.out) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path().join(UNIT_FILE))
        .filter(|p| p.is_file() && !declared.contains(p))
        .collect();
    found.sort();
    found
        .into_iter()
        .map(|path| {
            let mut r = receipt(request, &path);
            r.status = Status::Drift;
            r.problems
                .push(String::from("no family declares this generated file; remove it"));
            r
        })
        .collect()
}

fn execute_unit(
    target: &dyn Target,
    request: &Request,
    external: &BTreeMap<String, String>,
    unit: &Unit,
) -> Receipt {
    let out = unit_out(request, unit);
    let mut receipt = receipt(request, &out);
    let package = unit.package.as_deref().unwrap_or(&request.package);
    match produce(target, &unit.plan, &out, package, request, external) {
        Ok((rendered, previous, violations)) => {
            receipt.inputs = unit.plan.inputs;
            receipt.sha256 = Some(sha256_hex(rendered.as_bytes()));
            if !violations.is_empty() {
                receipt.status = Status::Frozen;
                receipt.problems = violations.iter().map(ToString::to_string).collect();
            } else if previous.as_deref() == Some(rendered.as_str()) {
                receipt.status = Status::Clean;
            } else if request.check {
                receipt.status = Status::Drift;
                receipt.problems.push(match previous {
                    Some(_) => String::from("committed output differs from a fresh render"),
                    None => String::from("output file is missing"),
                });
            } else {
                match write_output(&out, &rendered) {
                    Ok(()) => receipt.status = Status::Written,
                    Err(e) => receipt.problems.push(e.to_string()),
                }
            }
        }
        Err(e) => receipt.problems.push(e.to_string()),
    }
    receipt
}

type Produced = (String, Option<String>, Vec<Violation>);

fn produce(
    target: &dyn Target,
    plan: &Plan,
    out: &Path,
    package: &str,
    request: &Request,
    external: &BTreeMap<String, String>,
) -> Result<Produced, RenderError> {
    let rendered = render(target, plan, package, &request.properties, external)?;
    let previous = match std::fs::read_to_string(out) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(RenderError::Output {
                path: out.to_path_buf(),
                reason: e.to_string(),
            });
        }
    };
    let policy = target.lock_policy();
    let violations = previous
        .as_deref()
        .filter(|_| !policy.rewritable)
        .map(|p| append_only(&read_locks_in(p, target.comment()), &plan.locks, policy))
        .unwrap_or_default();
    Ok((rendered, previous, violations))
}

fn write_output(out: &Path, rendered: &str) -> Result<(), RenderError> {
    let fail = |e: std::io::Error| RenderError::Output {
        path: out.to_path_buf(),
        reason: e.to_string(),
    };
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(fail)?;
    }
    std::fs::write(out, rendered).map_err(fail)
}

pub fn sorted_files(dir: &Path, extension: &str) -> Result<Vec<PathBuf>, RenderError> {
    let entries = std::fs::read_dir(dir).map_err(|e| RenderError::input(dir, e))?;
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.map_err(|e| RenderError::input(dir, e))?.path();
        if path.is_file() && path.extension().is_some_and(|x| x == extension) {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests;

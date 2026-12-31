use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use clap::Args as ClapArgs;
use colored::Colorize;
use tokio::process::Command;
use tokio::task::JoinSet;

use crate::manifest::{self, GenerateConfig};
use crate::registry::{self, Category};

// ── TaskRunner trait ─────────────────────────────────────────────────────────

/// Common interface for all generator task types, allowing a single generic
/// `run_task` function to replace the five per-category runner functions.
trait TaskRunner: Send + 'static {
    /// Human-readable target name (e.g. "go", "terraform", "skim-tab").
    fn name(&self) -> &str;
    /// Category label for display (e.g. "sdk", "iac", "helm", "mcp", "completion").
    fn category(&self) -> &'static str;
    /// Directory where output is written.
    fn output_dir(&self) -> &str;
    /// Name of the binary to invoke (e.g. "openapi-generator-cli", "iac-forge").
    fn binary_name(&self) -> &'static str;
    /// Build the full argument list for the subprocess.
    fn build_args(&self) -> Vec<String>;
    /// A second command run only when the first succeeds.
    fn then(&self) -> Option<(String, Vec<String>)> {
        None
    }
}

/// Execute any task that implements [`TaskRunner`] as an async subprocess.
/// Core task execution: resolve binary, build args, spawn subprocess.
///
/// Accepts owned strings so this future is `Send` (no references held across await).
async fn execute_task(
    name: String,
    category: String,
    output_dir: String,
    binary_name: String,
    args: Vec<String>,
    then: Option<(String, Vec<String>)>,
) -> Result<TaskResult> {
    println!(
        "  {} [{category}/{name}] {binary_name} {name}",
        "->".green(),
    );

    std::fs::create_dir_all(&output_dir)?;

    let bin = which::which(&binary_name).ok();

    let success = if let Some(bin) = bin {
        let first = run_generator(&name, &binary_name, &bin, &args).await?;
        match (first, then) {
            (true, Some((next, next_args))) => match which::which(&next) {
                Ok(bin) => run_generator(&name, &next, &bin, &next_args).await?,
                Err(_) => {
                    tracing::warn!(target = name, "{next} not found in PATH");
                    false
                }
            },
            (ok, _) => ok,
        }
    } else {
        tracing::warn!(target = name, "{binary_name} not found in PATH — skipping");
        false
    };

    Ok(TaskResult {
        name,
        category,
        output_dir,
        success,
    })
}

/// How many of a failed generator's last lines are shown.
const REASON_LINES: usize = 12;

/// Run one generator to its end and say why when it fails. Both streams are read to the end:
/// a generator whose pipe is closed under it fails for that alone.
async fn run_generator(
    name: &str,
    binary: &str,
    bin: &std::path::Path,
    args: &[String],
) -> Result<bool> {
    let out = Command::new(bin)
        .args(args)
        .output()
        .await
        .with_context(|| format!("spawning {binary} for {name}"))?;
    if !out.status.success() {
        let said = [out.stdout, out.stderr].concat();
        eprintln!(
            "  {name}: {binary} ended with {}\n{}",
            out.status,
            last_lines(&said)
        );
    }
    Ok(out.status.success())
}

fn last_lines(said: &[u8]) -> String {
    let text = String::from_utf8_lossy(said);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(REASON_LINES)..].join("\n")
}

/// Execute a task from a boxed trait object (used by both parallel and sequential paths).
async fn run_task(task: Box<dyn TaskRunner>) -> Result<TaskResult> {
    execute_task(
        task.name().to_string(),
        task.category().to_string(),
        task.output_dir().to_string(),
        task.binary_name().to_string(),
        task.build_args(),
        task.then(),
    )
    .await
}

/// CLI arguments for the `generate` subcommand.
#[derive(Debug, ClapArgs)]
pub struct Args {
    /// Path to an `OpenAPI` spec (YAML or JSON)
    #[arg(long)]
    pub spec: Option<String>,

    /// Output directory (default: ./generated)
    #[arg(long)]
    pub output: Option<String>,

    /// Comma-separated SDK languages or "all"
    #[arg(long)]
    pub sdks: Option<String>,

    /// Comma-separated server stubs or "all"
    #[arg(long)]
    pub servers: Option<String>,

    /// Comma-separated `IaC` backends or "all"
    #[arg(long)]
    pub iac: Option<String>,

    /// Comma-separated schema types or "all"
    #[arg(long)]
    pub schemas: Option<String>,

    /// Comma-separated doc formats or "all"
    #[arg(long)]
    pub docs: Option<String>,

    /// Comma-separated Helm chart targets or "all" (via iac-forge --backend helm)
    #[arg(long)]
    pub helm: Option<String>,

    /// TOML resource specs directory (for Helm generation)
    #[arg(long)]
    pub helm_resources: Option<String>,

    /// Path to provider.toml (for Helm generation)
    #[arg(long)]
    pub helm_provider: Option<String>,

    /// Comma-separated MCP server targets or "all" (via mcp-forge)
    #[arg(long)]
    pub mcp: Option<String>,

    /// Project name for MCP server generation
    #[arg(long)]
    pub mcp_name: Option<String>,

    /// Comma-separated gRPC server targets or "all" (via grpc-forge)
    #[arg(long)]
    pub grpc: Option<String>,

    /// Crate name for gRPC server generation
    #[arg(long)]
    pub grpc_name: Option<String>,

    /// Proto package for gRPC server generation (e.g. `breathe.v1`)
    #[arg(long)]
    pub grpc_package: Option<String>,

    /// Comma-separated completion formats or "all" (via completion-forge)
    #[arg(long)]
    pub completions: Option<String>,

    /// CLI command name for completion generation
    #[arg(long)]
    pub completion_name: Option<String>,

    /// TOML resource specs directory (for `IaC` generation)
    #[arg(long)]
    pub resources: Option<String>,

    /// Path to `provider.toml` (for `IaC` generation)
    #[arg(long)]
    pub provider: Option<String>,

    /// Path to forge-gen.toml manifest (default: ./forge-gen.toml)
    #[arg(long)]
    pub manifest: Option<String>,

    /// Run generators in parallel
    #[arg(long, default_value = "true")]
    pub parallel: bool,

    /// Comma-separated `key=value` pairs forwarded to openapi-generator-cli's
    /// `--additional-properties` flag (e.g.
    /// `packageName=example,packageVersion=0.1.0,withGoMod=true`).
    /// Applies to SDK / server / schema / doc targets that go through
    /// `openapi-generator-cli`; ignored by `iac-forge` / `mcp-forge` /
    /// `completion-forge` task types.
    #[arg(long)]
    pub additional_properties: Option<String>,

    /// Forwarded to `openapi-generator-cli --git-user-id`. The Go generator
    /// uses this together with `--git-repo-id` to fill the `go.mod` module
    /// path. Without these flags, generated `go.mod` files contain the
    /// placeholder `github.com/GIT_USER_ID/GIT_REPO_ID`.
    #[arg(long)]
    pub git_user_id: Option<String>,

    /// Forwarded to `openapi-generator-cli --git-repo-id`. Pairs with
    /// `--git-user-id` to produce a fully-qualified module path.
    #[arg(long)]
    pub git_repo_id: Option<String>,

    /// Comma-separated twin IR targets or "all" (`teom-ir`)
    #[arg(long)]
    pub twin: Option<String>,

    /// OpenAPI Overlay applied before the spec is read (twin)
    #[arg(long)]
    pub overlay: Option<String>,

    /// Family catalog directory: resource TOMLs and provider.toml (twin)
    #[arg(long)]
    pub catalog: Option<String>,

    /// Operation extension whose value groups operations in the parts (twin)
    #[arg(long)]
    pub group_by: Option<String>,

    /// Checkout of the teom repository whose bin/ir.b assembles the IR (twin)
    #[arg(long)]
    pub teom_home: Option<String>,

    /// Pinned versions the IR's provenance records, `takumi=x.y.z,iac_forge=x.y.z` (twin)
    #[arg(long)]
    pub twin_versions: Option<String>,

    #[arg(
        long,
        help = "Render into a scratch directory and exit 1 on any difference with the committed outputs"
    )]
    pub check: bool,
}

/// Run the generate command.
///
/// # Errors
///
/// Returns an error if spec loading, tool resolution, or generation fails.
pub async fn run(args: Args) -> Result<()> {
    let check = args.check;
    let manifest_path = args
        .manifest
        .clone()
        .unwrap_or_else(|| String::from("./forge-gen.toml"));

    let loaded = if Path::new(&manifest_path).exists() {
        tracing::info!(path = %manifest_path, "loading manifest");
        Some(manifest::load(Path::new(&manifest_path))?)
    } else {
        None
    };

    let mut config = manifest::merge_with_cli(loaded.as_ref(), &args);
    if let Some(m) = loaded.as_ref() {
        let dir = Path::new(&manifest_path)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        config.openapi = manifest::resolve_openapi_options(m, dir)
            .with_context(|| format!("resolving {manifest_path}"))?;
    }

    if config.spec.is_empty() {
        bail!("no OpenAPI spec provided — use --spec or set spec.path in forge-gen.toml");
    }

    if !Path::new(&config.spec).exists() {
        bail!("spec file not found: {}", config.spec);
    }

    // openapi-generator-cli's parser chokes on YAML inputs that contain
    // datetime literals (see
    // https://github.com/OpenAPITools/openapi-generator/issues/9203).
    // We side-step the issue by transparently transcoding YAML → JSON
    // through serde_yaml + serde_json once, up front, and pointing every
    // downstream task at the converted JSON path. The original spec is
    // never mutated.
    let committed = config.output_dir.clone();
    let scratch = if check { Some(Scratch::new()?) } else { None };
    if let Some(scratch) = &scratch {
        config.output_dir = scratch.path().display().to_string();
    }

    let original_spec = config.spec.clone();
    config.spec = ensure_json_spec(&config.spec, &config.output_dir)?;

    // Resolve "all" targets into the full set of names per category.
    let sdks = resolve_targets(&config.sdks, Category::Sdk);
    let servers = resolve_targets(&config.servers, Category::Server);
    let schemas = resolve_targets(&config.schemas, Category::Schema);
    let docs = resolve_targets(&config.docs, Category::Doc);
    let iac_backends = resolve_targets(&config.iac_backends, Category::Iac);
    let helm_targets = resolve_targets(&config.helm_targets, Category::Helm);
    let mcp_targets = resolve_targets(&config.mcp_targets, Category::Mcp);
    let grpc_targets = resolve_targets(&config.grpc_targets, Category::Grpc);
    let completion_targets = resolve_targets(&config.completion_targets, Category::Completion);
    let twin_targets = resolve_targets(&config.twin_targets, Category::Twin);

    let total = sdks.len()
        + servers.len()
        + schemas.len()
        + docs.len()
        + iac_backends.len()
        + helm_targets.len()
        + mcp_targets.len()
        + grpc_targets.len()
        + completion_targets.len()
        + twin_targets.len();

    if total == 0 {
        bail!(
            "nothing to generate — specify at least one of --sdks, --servers, --iac, --helm, --schemas, --docs, --mcp, --grpc, --completions"
        );
    }

    println!(
        "\n{} forge-gen: generating {} target(s) from {}",
        "=>".blue().bold(),
        total,
        config.spec,
    );

    std::fs::create_dir_all(&config.output_dir)
        .with_context(|| format!("creating output directory {}", config.output_dir))?;

    let started = Instant::now();
    let mut results: Vec<TaskResult> = Vec::new();

    // Build all tasks once — shared between parallel and sequential paths.
    let mut tasks: Vec<Box<dyn TaskRunner>> = Vec::with_capacity(total);
    for name in &sdks {
        tasks.push(Box::new(build_openapi_task(name, "sdk", &config)));
    }
    for name in &servers {
        tasks.push(Box::new(build_openapi_task(name, "server", &config)));
    }
    for name in &schemas {
        tasks.push(Box::new(build_openapi_task(name, "schema", &config)));
    }
    for name in &docs {
        tasks.push(Box::new(build_openapi_task(name, "doc", &config)));
    }
    for name in &iac_backends {
        tasks.push(Box::new(build_iac_task(name, &config)));
    }
    for name in &helm_targets {
        tasks.push(Box::new(build_helm_task(name, &config)));
    }
    for name in &mcp_targets {
        tasks.push(Box::new(build_mcp_task(name, &config)));
    }
    for name in &grpc_targets {
        tasks.push(Box::new(build_grpc_task(name, &config)));
    }
    for name in &completion_targets {
        tasks.push(Box::new(build_completion_task(name, &config)));
    }
    for name in &twin_targets {
        tasks.push(Box::new(build_teom_ir_task(name, &original_spec, &config)?));
    }

    if config.parallel {
        let mut set = JoinSet::new();
        for task in tasks {
            set.spawn(run_task(task));
        }
        while let Some(res) = set.join_next().await {
            results.push(res.context("task panicked")??);
        }
    } else {
        for task in tasks {
            results.push(run_task(task).await?);
        }
    }

    let elapsed = started.elapsed();

    // ── Summary table ────────────────────────────────────────────────
    println!("\n{}", "  Generator Results".bold());
    println!(
        "  {:<24} {:<10} {:<8} Output",
        "Target", "Category", "Status"
    );
    println!("  {}", "-".repeat(70));

    let mut ok_count = 0usize;
    let mut fail_count = 0usize;

    for r in &results {
        let status = if r.success {
            ok_count += 1;
            "ok".green().to_string()
        } else {
            fail_count += 1;
            "FAIL".red().bold().to_string()
        };
        println!(
            "  {:<24} {:<10} {:<8} {}",
            r.name, r.category, status, r.output_dir
        );
    }

    println!("  {}", "-".repeat(70));
    println!(
        "  {} ok, {} failed — {:.1}s\n",
        ok_count,
        fail_count,
        elapsed.as_secs_f64()
    );

    if fail_count > 0 {
        bail!("{fail_count} generator(s) failed");
    }

    if let Some(scratch) = &scratch {
        let units: Vec<PathBuf> = results
            .iter()
            .filter_map(|r| Path::new(&r.output_dir).strip_prefix(scratch.path()).ok())
            .map(Path::to_path_buf)
            .collect();
        lock(Path::new(&committed), scratch.path(), &units)?;
        println!("  {} {committed} matches the rendering\n", "clean".green());
    }

    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Drift {
    Missing(PathBuf),
    Stale(PathBuf),
    Changed(PathBuf),
}

impl fmt::Display for Drift {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(p) => write!(f, "missing: {} is rendered and not committed", p.display()),
            Self::Stale(p) => write!(
                f,
                "stale: {} is committed and no longer rendered",
                p.display()
            ),
            Self::Changed(p) => write!(f, "changed: {} differs from its rendering", p.display()),
        }
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "forge-gen-check-{}-{nanos}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("creating scratch directory {}", dir.display()))?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn files_under(root: &Path, unit: &Path) -> Result<BTreeSet<PathBuf>> {
    let mut found = BTreeSet::new();
    let mut pending = vec![root.join(unit)];
    while let Some(dir) = pending.pop() {
        if !dir.is_dir() {
            continue;
        }
        for entry in
            std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))?
        {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
            } else if let Ok(rel) = path.strip_prefix(root) {
                found.insert(rel.to_path_buf());
            }
        }
    }
    Ok(found)
}

fn drift(committed: &Path, rendered: &Path, units: &[PathBuf]) -> Result<Vec<Drift>> {
    let mut found = Vec::new();
    for unit in units {
        let fresh = files_under(rendered, unit)?;
        let kept = files_under(committed, unit)?;
        for rel in fresh.union(&kept) {
            match (fresh.contains(rel), kept.contains(rel)) {
                (true, false) => found.push(Drift::Missing(rel.clone())),
                (false, true) => found.push(Drift::Stale(rel.clone())),
                _ => {
                    let a = std::fs::read(rendered.join(rel))
                        .with_context(|| format!("reading rendered {}", rel.display()))?;
                    let b = std::fs::read(committed.join(rel))
                        .with_context(|| format!("reading committed {}", rel.display()))?;
                    if a != b {
                        found.push(Drift::Changed(rel.clone()));
                    }
                }
            }
        }
    }
    Ok(found)
}

fn lock(committed: &Path, rendered: &Path, units: &[PathBuf]) -> Result<()> {
    let found = drift(committed, rendered, units)?;
    for d in &found {
        println!("  {} {d}", "drift".red().bold());
    }
    if !found.is_empty() {
        bail!(
            "{} generated file(s) drift from {}; run forge-gen generate to rewrite them",
            found.len(),
            committed.display()
        );
    }
    Ok(())
}

// ── Internal helpers ─────────────────────────────────────────────────────────

/// Resolve a list of target names: if the list contains "all", expand to every
/// name in the given category.
fn resolve_targets(targets: &[String], category: Category) -> Vec<String> {
    if targets.is_empty() {
        return Vec::new();
    }
    if targets.iter().any(|t| t.eq_ignore_ascii_case("all")) {
        return registry::names_for_category(category)
            .into_iter()
            .map(String::from)
            .collect();
    }
    targets.to_vec()
}

/// Append `--flag value` to `args` if `value` is `Some`.
fn push_optional(args: &mut Vec<String>, flag: &str, value: Option<&String>) {
    if let Some(v) = value {
        args.push(String::from(flag));
        args.push(v.clone());
    }
}

/// The `teom-ir` backend: `iac-forge teom-ir` writes the parts from the original spec, the overlay
/// and the catalog; then teom's `bin/ir.b` hashes those inputs and writes TEOM-IR.
#[derive(Debug)]
struct TeomIrTask {
    name: String,
    spec: String,
    overlay: Option<String>,
    catalog: String,
    catalog_files: Vec<String>,
    group_by: Option<String>,
    teom_home: String,
    takumi: String,
    iac_forge: String,
    output_dir: String,
}

impl TeomIrTask {
    fn parts(&self) -> String {
        format!("{}/teom-ir.parts.json", self.output_dir)
    }
}

impl TaskRunner for TeomIrTask {
    fn name(&self) -> &str {
        &self.name
    }
    fn category(&self) -> &'static str {
        "twin"
    }
    fn output_dir(&self) -> &str {
        &self.output_dir
    }
    fn binary_name(&self) -> &'static str {
        "iac-forge"
    }
    fn build_args(&self) -> Vec<String> {
        let mut args = vec![
            String::from("teom-ir"),
            String::from("--spec"),
            self.spec.clone(),
            String::from("--catalog"),
            self.catalog.clone(),
            String::from("--output"),
            self.parts(),
        ];
        push_optional(&mut args, "--overlay", self.overlay.as_ref());
        push_optional(&mut args, "--group-by", self.group_by.as_ref());
        args
    }
    fn then(&self) -> Option<(String, Vec<String>)> {
        Some((
            String::from("blue"),
            vec![
                String::from("run"),
                format!("{}/bin/ir.b", self.teom_home),
                String::from("--parts"),
                self.parts(),
                String::from("--spec"),
                self.spec.clone(),
                String::from("--overlay"),
                self.overlay.clone().unwrap_or_default(),
                String::from("--catalog"),
                self.catalog_files.join(","),
                String::from("--generator"),
                String::from(env!("CARGO_PKG_VERSION")),
                String::from("--takumi"),
                self.takumi.clone(),
                String::from("--iac-forge"),
                self.iac_forge.clone(),
                String::from("--out"),
                format!("{}/teom-ir.json", self.output_dir),
            ],
        ))
    }
}

fn twin_version(versions: Option<&String>, key: &str) -> Result<String> {
    versions
        .into_iter()
        .flat_map(|v| v.split(','))
        .find_map(|kv| kv.strip_prefix(key).and_then(|r| r.strip_prefix('=')))
        .map(String::from)
        .with_context(|| format!("--twin-versions names no {key}=x.y.z"))
}

fn build_teom_ir_task(
    name: &str,
    original_spec: &str,
    config: &GenerateConfig,
) -> Result<TeomIrTask> {
    let catalog = config
        .twin_catalog
        .clone()
        .context("the teom-ir backend needs --catalog")?;
    let teom_home = config
        .teom_home
        .clone()
        .context("the teom-ir backend needs --teom-home")?;
    let mut catalog_files: Vec<String> = std::fs::read_dir(&catalog)
        .with_context(|| format!("reading catalog {catalog}"))?
        .filter_map(std::result::Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .map(|p| p.display().to_string())
        .collect();
    catalog_files.sort();
    Ok(TeomIrTask {
        name: name.to_string(),
        spec: original_spec.to_string(),
        overlay: config.twin_overlay.clone(),
        catalog,
        catalog_files,
        group_by: config.twin_group_by.clone(),
        teom_home,
        takumi: twin_version(config.twin_versions.as_ref(), "takumi")?,
        iac_forge: twin_version(config.twin_versions.as_ref(), "iac_forge")?,
        output_dir: format!("{}/twin/{name}", config.output_dir),
    })
}

/// Return a path to a JSON spec usable by openapi-generator-cli. If the input
/// is already JSON, return it unchanged. If it's YAML (`.yaml` / `.yml`),
/// transcode to a deterministic JSON file under `output_dir` and return that
/// path. The original input is never modified.
fn ensure_json_spec(spec: &str, output_dir: &str) -> Result<String> {
    let lower = spec.to_ascii_lowercase();
    if !(lower.ends_with(".yaml") || lower.ends_with(".yml")) {
        return Ok(spec.to_string());
    }

    let yaml = std::fs::read_to_string(spec).with_context(|| format!("reading spec {spec}"))?;
    let value: serde_yaml::Value =
        serde_yaml::from_str(&yaml).with_context(|| format!("parsing YAML {spec}"))?;
    let json = serde_json::to_string_pretty(&value)
        .with_context(|| format!("encoding JSON for {spec}"))?;

    std::fs::create_dir_all(output_dir)
        .with_context(|| format!("creating output dir {output_dir}"))?;

    let stem = Path::new(spec)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("spec");
    let json_path = format!("{output_dir}/.forge-gen-{stem}.json");
    std::fs::write(&json_path, json)
        .with_context(|| format!("writing transcoded spec to {json_path}"))?;

    tracing::info!(input = spec, output = %json_path, "transcoded YAML spec to JSON");
    Ok(json_path)
}

/// Result of a single generator invocation.
struct TaskResult {
    name: String,
    category: String,
    output_dir: String,
    success: bool,
}

/// Describes an openapi-generator-cli invocation.
struct OpenApiTask {
    name: String,
    generator: String,
    category: &'static str,
    spec: String,
    output_dir: String,
    template_dir: Option<String>,
    additional_properties: Option<String>,
    global_properties: Option<String>,
    git_user_id: Option<String>,
    git_repo_id: Option<String>,
}

fn merge_additional_properties(
    base: Option<&String>,
    overlay: &BTreeMap<String, String>,
) -> Option<String> {
    if overlay.is_empty() {
        return base.cloned();
    }
    let mut merged: BTreeMap<&str, Option<&str>> = base
        .into_iter()
        .flat_map(|b| b.split(','))
        .filter(|kv| !kv.is_empty())
        .map(|kv| match kv.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (kv, None),
        })
        .collect();
    merged.extend(overlay.iter().map(|(k, v)| (k.as_str(), Some(v.as_str()))));
    Some(
        merged
            .into_iter()
            .map(|(k, v)| v.map_or_else(|| k.to_string(), |v| format!("{k}={v}")))
            .collect::<Vec<_>>()
            .join(","),
    )
}

impl TaskRunner for OpenApiTask {
    fn name(&self) -> &str {
        &self.name
    }
    fn category(&self) -> &'static str {
        self.category
    }
    fn output_dir(&self) -> &str {
        &self.output_dir
    }
    fn binary_name(&self) -> &'static str {
        "openapi-generator-cli"
    }

    fn build_args(&self) -> Vec<String> {
        let mut args = vec![
            String::from("generate"),
            String::from("-i"),
            self.spec.clone(),
            String::from("-g"),
            self.generator.clone(),
            String::from("-o"),
            self.output_dir.clone(),
        ];
        push_optional(&mut args, "-t", self.template_dir.as_ref());
        push_optional(&mut args, "--git-user-id", self.git_user_id.as_ref());
        push_optional(&mut args, "--git-repo-id", self.git_repo_id.as_ref());
        push_optional(
            &mut args,
            "--additional-properties",
            self.additional_properties.as_ref(),
        );
        push_optional(
            &mut args,
            "--global-property",
            self.global_properties.as_ref(),
        );
        args
    }
}

fn build_openapi_task(name: &str, category: &'static str, config: &GenerateConfig) -> OpenApiTask {
    let info = registry::find(name);
    let generator = info.map_or_else(|| name.to_string(), |i| i.generator.to_string());
    let out = format!("{}/{category}/{name}", config.output_dir);
    let options = config.openapi.for_target(category, name);

    OpenApiTask {
        name: name.to_string(),
        generator,
        category,
        spec: config.spec.clone(),
        output_dir: out,
        template_dir: options.template_dir,
        global_properties: merge_additional_properties(None, &options.global_properties),
        additional_properties: merge_additional_properties(
            config.openapi_additional_properties.as_ref(),
            &options.additional_properties,
        ),
        git_user_id: config.openapi_git_user_id.clone(),
        git_repo_id: config.openapi_git_repo_id.clone(),
    }
}

/// Describes an `iac-forge` invocation (used for both `IaC` and Helm categories).
struct IacForgeTask {
    name: String,
    backend: String,
    category: &'static str,
    spec: String,
    output_dir: String,
    resources: Option<String>,
    provider: Option<String>,
}

impl TaskRunner for IacForgeTask {
    fn name(&self) -> &str {
        &self.name
    }
    fn category(&self) -> &'static str {
        self.category
    }
    fn output_dir(&self) -> &str {
        &self.output_dir
    }
    fn binary_name(&self) -> &'static str {
        "iac-forge"
    }

    fn build_args(&self) -> Vec<String> {
        let mut args = vec![
            String::from("generate"),
            String::from("--backend"),
            self.backend.clone(),
            String::from("--spec"),
            self.spec.clone(),
            String::from("--output"),
            self.output_dir.clone(),
        ];
        push_optional(&mut args, "--resources", self.resources.as_ref());
        push_optional(&mut args, "--provider", self.provider.as_ref());
        args
    }
}

fn build_iac_task(name: &str, config: &GenerateConfig) -> IacForgeTask {
    let out = format!("{}/iac/{name}", config.output_dir);

    IacForgeTask {
        name: name.to_string(),
        backend: name.to_string(),
        category: "iac",
        spec: config.spec.clone(),
        output_dir: out,
        resources: config.iac_resources.clone(),
        provider: config.iac_provider.clone(),
    }
}

fn build_helm_task(name: &str, config: &GenerateConfig) -> IacForgeTask {
    let out = format!("{}/helm/{name}", config.output_dir);

    IacForgeTask {
        name: name.to_string(),
        backend: String::from("helm"),
        category: "helm",
        spec: config.spec.clone(),
        output_dir: out,
        resources: config
            .helm_resources
            .clone()
            .or_else(|| config.iac_resources.clone()),
        provider: config
            .helm_provider
            .clone()
            .or_else(|| config.iac_provider.clone()),
    }
}

/// Describes an mcp-forge invocation.
struct McpTask {
    name: String,
    spec: String,
    output_dir: String,
    project_name: Option<String>,
}

impl TaskRunner for McpTask {
    fn name(&self) -> &str {
        &self.name
    }
    fn category(&self) -> &'static str {
        "mcp"
    }
    fn output_dir(&self) -> &str {
        &self.output_dir
    }
    fn binary_name(&self) -> &'static str {
        "mcp-forge"
    }

    fn build_args(&self) -> Vec<String> {
        let mut args = vec![
            String::from("generate"),
            String::from("--spec"),
            self.spec.clone(),
            String::from("--output"),
            self.output_dir.clone(),
        ];
        push_optional(&mut args, "--name", self.project_name.as_ref());
        args
    }
}

fn build_mcp_task(name: &str, config: &GenerateConfig) -> McpTask {
    let out = format!("{}/mcp/{name}", config.output_dir);

    McpTask {
        name: name.to_string(),
        spec: config.spec.clone(),
        output_dir: out,
        project_name: config.mcp_name.clone(),
    }
}

/// Describes a grpc-forge invocation.
struct GrpcTask {
    name: String,
    spec: String,
    output_dir: String,
    project_name: Option<String>,
    package: Option<String>,
}

impl TaskRunner for GrpcTask {
    fn name(&self) -> &str {
        &self.name
    }
    fn category(&self) -> &'static str {
        "grpc"
    }
    fn output_dir(&self) -> &str {
        &self.output_dir
    }
    fn binary_name(&self) -> &'static str {
        "grpc-forge"
    }

    fn build_args(&self) -> Vec<String> {
        let mut args = vec![
            String::from("generate"),
            String::from("--spec"),
            self.spec.clone(),
            String::from("--output"),
            self.output_dir.clone(),
        ];
        push_optional(&mut args, "--name", self.project_name.as_ref());
        push_optional(&mut args, "--package", self.package.as_ref());
        args
    }
}

fn build_grpc_task(name: &str, config: &GenerateConfig) -> GrpcTask {
    let out = format!("{}/grpc/{name}", config.output_dir);

    GrpcTask {
        name: name.to_string(),
        spec: config.spec.clone(),
        output_dir: out,
        project_name: config.grpc_name.clone(),
        package: config.grpc_package.clone(),
    }
}

/// Describes a completion-forge invocation.
struct CompletionTask {
    name: String,
    format: String,
    spec: String,
    output_dir: String,
    project_name: Option<String>,
    icon: Option<String>,
    grouping: Option<String>,
    aliases: Vec<String>,
}

impl TaskRunner for CompletionTask {
    fn name(&self) -> &str {
        &self.name
    }
    fn category(&self) -> &'static str {
        "completion"
    }
    fn output_dir(&self) -> &str {
        &self.output_dir
    }
    fn binary_name(&self) -> &'static str {
        "completion-forge"
    }

    fn build_args(&self) -> Vec<String> {
        let mut args = vec![
            String::from("generate"),
            String::from("--spec"),
            self.spec.clone(),
            String::from("--output"),
            self.output_dir.clone(),
            String::from("--format"),
            self.format.clone(),
        ];
        push_optional(&mut args, "--name", self.project_name.as_ref());
        push_optional(&mut args, "--icon", self.icon.as_ref());
        push_optional(&mut args, "--grouping", self.grouping.as_ref());
        if !self.aliases.is_empty() {
            args.push(String::from("--aliases"));
            args.push(self.aliases.join(","));
        }
        args
    }
}

fn build_completion_task(name: &str, config: &GenerateConfig) -> CompletionTask {
    let out = format!("{}/completion/{name}", config.output_dir);

    CompletionTask {
        name: name.to_string(),
        format: name.to_string(),
        spec: config.spec.clone(),
        output_dir: out,
        project_name: config.completion_name.clone(),
        icon: config.completion_icon.clone(),
        grouping: config.completion_grouping.clone(),
        aliases: config.completion_aliases.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_generator_that_writes_much_to_stderr_still_succeeds() {
        let sh = which::which("sh").unwrap();
        let loud = "i=0; while [ $i -lt 4000 ]; do echo aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa >&2 || exit 9; i=$((i+1)); done";
        let args = ["-c".to_string(), loud.to_string()];
        assert!(run_generator("x", "sh", &sh, &args).await.unwrap());
        let args = ["-c".to_string(), "echo why >&2; exit 3".to_string()];
        assert!(!run_generator("x", "sh", &sh, &args).await.unwrap());
        assert_eq!(last_lines(b"a\nb\n"), "a\nb");
        assert_eq!(
            last_lines("x\n".repeat(40).as_bytes()).lines().count(),
            REASON_LINES
        );
    }

    #[test]
    fn resolve_targets_empty_returns_empty() {
        assert!(resolve_targets(&[], Category::Sdk).is_empty());
    }

    #[test]
    fn resolve_targets_all_expands() {
        let result = resolve_targets(&["all".to_string()], Category::Completion);
        assert!(result.contains(&"skim-tab".to_string()));
        assert!(result.contains(&"fish".to_string()));
    }

    #[test]
    fn resolve_targets_specific_passes_through() {
        let input = vec!["go".to_string(), "python".to_string()];
        let result = resolve_targets(&input, Category::Sdk);
        assert_eq!(result, input);
    }

    #[test]
    fn build_openapi_task_sets_correct_fields() {
        let config = GenerateConfig {
            spec: "api.yaml".to_string(),
            output_dir: "./out".to_string(),
            sdks: vec![],
            servers: vec![],
            iac_backends: vec![],
            iac_resources: None,
            iac_provider: None,
            schemas: vec![],
            docs: vec![],
            helm_targets: vec![],
            helm_resources: None,
            helm_provider: None,
            mcp_targets: vec![],
            mcp_name: None,
            grpc_targets: vec![],
            grpc_name: None,
            grpc_package: None,
            completion_targets: vec![],
            completion_name: None,
            completion_icon: None,
            completion_grouping: None,
            completion_aliases: vec![],
            parallel: true,
            openapi_additional_properties: None,
            openapi_git_user_id: None,
            openapi_git_repo_id: None,
            ..GenerateConfig::default()
        };
        let task = build_openapi_task("go", "sdk", &config);
        assert_eq!(task.name, "go");
        assert_eq!(task.category, "sdk");
        assert_eq!(task.spec, "api.yaml");
        assert!(task.output_dir.ends_with("sdk/go"));
    }

    #[test]
    fn build_completion_task_sets_correct_fields() {
        let config = GenerateConfig {
            spec: "api.yaml".to_string(),
            output_dir: "./out".to_string(),
            sdks: vec![],
            servers: vec![],
            iac_backends: vec![],
            iac_resources: None,
            iac_provider: None,
            schemas: vec![],
            docs: vec![],
            helm_targets: vec![],
            helm_resources: None,
            helm_provider: None,
            mcp_targets: vec![],
            mcp_name: None,
            grpc_targets: vec![],
            grpc_name: None,
            grpc_package: None,
            completion_targets: vec![],
            completion_name: Some("my-tool".to_string()),
            completion_icon: Some("\u{2601}".to_string()),
            completion_grouping: Some("tag".to_string()),
            completion_aliases: vec!["mt".to_string()],
            parallel: true,
            openapi_additional_properties: None,
            openapi_git_user_id: None,
            openapi_git_repo_id: None,
            ..GenerateConfig::default()
        };
        let task = build_completion_task("skim-tab", &config);
        assert_eq!(task.name, "skim-tab");
        assert_eq!(task.format, "skim-tab");
        assert_eq!(task.project_name.as_deref(), Some("my-tool"));
        assert_eq!(task.icon.as_deref(), Some("\u{2601}"));
        assert_eq!(task.aliases, vec!["mt"]);
    }

    // ── TaskRunner trait tests ─────────────────────────────────────────────

    #[test]
    fn openapi_task_runner_fields() {
        let task = OpenApiTask {
            name: "go".to_string(),
            generator: "go".to_string(),
            category: "sdk",
            spec: "api.yaml".to_string(),
            output_dir: "./out/sdk/go".to_string(),
            template_dir: None,
            global_properties: None,
            additional_properties: None,
            git_user_id: None,
            git_repo_id: None,
        };
        assert_eq!(task.name(), "go");
        assert_eq!(task.category(), "sdk");
        assert_eq!(task.output_dir(), "./out/sdk/go");
        assert_eq!(task.binary_name(), "openapi-generator-cli");
    }

    #[test]
    fn openapi_task_build_args() {
        let task = OpenApiTask {
            name: "python".to_string(),
            generator: "python".to_string(),
            category: "sdk",
            spec: "spec.yaml".to_string(),
            output_dir: "./out/sdk/python".to_string(),
            template_dir: None,
            global_properties: None,
            additional_properties: None,
            git_user_id: None,
            git_repo_id: None,
        };
        let args = task.build_args();
        assert_eq!(
            args,
            vec![
                "generate",
                "-i",
                "spec.yaml",
                "-g",
                "python",
                "-o",
                "./out/sdk/python"
            ]
        );
    }

    #[test]
    fn a_global_property_of_a_target_reaches_the_generator() {
        let config = openapi_config(
            go_target(manifest::TargetOptions {
                global_properties: BTreeMap::from([
                    (String::from("modelDocs"), String::from("false")),
                    (String::from("apiDocs"), String::from("false")),
                ]),
                ..manifest::TargetOptions::default()
            }),
            None,
        );
        let args = build_openapi_task("go", "sdk", &config).build_args();
        assert!(args.ends_with(&[
            String::from("--global-property"),
            String::from("apiDocs=false,modelDocs=false")
        ]));
        assert!(!build_openapi_task("python", "sdk", &config)
            .build_args()
            .contains(&String::from("--global-property")));
    }

    #[test]
    fn openapi_task_build_args_with_passthrough_flags() {
        let task = OpenApiTask {
            name: "go".to_string(),
            generator: "go".to_string(),
            category: "sdk",
            spec: "spec.json".to_string(),
            output_dir: "./out/sdk/go".to_string(),
            template_dir: None,
            global_properties: None,
            additional_properties: Some(
                "packageName=example,packageVersion=0.1.0,withGoMod=true".to_string(),
            ),
            git_user_id: Some("pleme-io".to_string()),
            git_repo_id: Some("example-go".to_string()),
        };
        let args = task.build_args();
        assert_eq!(
            args,
            vec![
                "generate",
                "-i",
                "spec.json",
                "-g",
                "go",
                "-o",
                "./out/sdk/go",
                "--git-user-id",
                "pleme-io",
                "--git-repo-id",
                "example-go",
                "--additional-properties",
                "packageName=example,packageVersion=0.1.0,withGoMod=true",
            ]
        );
    }

    #[test]
    fn ensure_json_spec_returns_json_path_unchanged() {
        let path = ensure_json_spec("./api/openapi.json", "./out").expect("ensure");
        assert_eq!(path, "./api/openapi.json");
    }

    #[test]
    fn ensure_json_spec_transcodes_yaml_to_json() {
        let tmp = std::env::temp_dir().join(format!("forge-gen-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).expect("mkdir tmp");
        let yaml_path = tmp.join("input.yaml");
        std::fs::write(
            &yaml_path,
            "openapi: 3.0.0\ninfo:\n  title: T\n  version: \"1\"\npaths: {}\n",
        )
        .expect("write yaml");

        let json_path = ensure_json_spec(yaml_path.to_str().unwrap(), tmp.to_str().unwrap())
            .expect("transcode");

        assert!(json_path.ends_with(".json"));
        let json = std::fs::read_to_string(&json_path).expect("read json");
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("parse json");
        assert_eq!(parsed["openapi"], "3.0.0");
        assert_eq!(parsed["info"]["title"], "T");

        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn iac_task_runner_fields() {
        let task = IacForgeTask {
            name: "terraform".to_string(),
            backend: "terraform".to_string(),
            category: "iac",
            spec: "api.yaml".to_string(),
            output_dir: "./out/iac/terraform".to_string(),
            resources: None,
            provider: None,
        };
        assert_eq!(task.name(), "terraform");
        assert_eq!(task.category(), "iac");
        assert_eq!(task.binary_name(), "iac-forge");
    }

    #[test]
    fn iac_task_build_args_minimal() {
        let task = IacForgeTask {
            name: "pulumi".to_string(),
            backend: "pulumi".to_string(),
            category: "iac",
            spec: "spec.yaml".to_string(),
            output_dir: "./out/iac/pulumi".to_string(),
            resources: None,
            provider: None,
        };
        let args = task.build_args();
        assert_eq!(
            args,
            vec![
                "generate",
                "--backend",
                "pulumi",
                "--spec",
                "spec.yaml",
                "--output",
                "./out/iac/pulumi"
            ]
        );
    }

    #[test]
    fn iac_task_build_args_with_resources_and_provider() {
        let task = IacForgeTask {
            name: "terraform".to_string(),
            backend: "terraform".to_string(),
            category: "iac",
            spec: "spec.yaml".to_string(),
            output_dir: "./out/iac/terraform".to_string(),
            resources: Some("./res".to_string()),
            provider: Some("./prov.toml".to_string()),
        };
        let args = task.build_args();
        assert_eq!(
            args,
            vec![
                "generate",
                "--backend",
                "terraform",
                "--spec",
                "spec.yaml",
                "--output",
                "./out/iac/terraform",
                "--resources",
                "./res",
                "--provider",
                "./prov.toml",
            ]
        );
    }

    #[test]
    fn helm_task_runner_fields() {
        let task = IacForgeTask {
            name: "helm".to_string(),
            backend: "helm".to_string(),
            category: "helm",
            spec: "api.yaml".to_string(),
            output_dir: "./out/helm/helm".to_string(),
            resources: None,
            provider: None,
        };
        assert_eq!(task.name(), "helm");
        assert_eq!(task.category(), "helm");
        assert_eq!(task.binary_name(), "iac-forge");
    }

    #[test]
    fn helm_task_build_args_uses_helm_backend() {
        let task = IacForgeTask {
            name: "helm".to_string(),
            backend: "helm".to_string(),
            category: "helm",
            spec: "spec.yaml".to_string(),
            output_dir: "./out/helm/helm".to_string(),
            resources: Some("./r".to_string()),
            provider: None,
        };
        let args = task.build_args();
        assert!(args.contains(&String::from("helm")));
        assert_eq!(args[2], "helm"); // --backend helm
        assert!(args.contains(&String::from("--resources")));
    }

    #[test]
    fn mcp_task_runner_fields() {
        let task = McpTask {
            name: "mcp-rust".to_string(),
            spec: "api.yaml".to_string(),
            output_dir: "./out/mcp/mcp-rust".to_string(),
            project_name: None,
        };
        assert_eq!(task.name(), "mcp-rust");
        assert_eq!(task.category(), "mcp");
        assert_eq!(task.binary_name(), "mcp-forge");
    }

    #[test]
    fn mcp_task_build_args_with_name() {
        let task = McpTask {
            name: "mcp-rust".to_string(),
            spec: "spec.yaml".to_string(),
            output_dir: "./out/mcp/mcp-rust".to_string(),
            project_name: Some("my-api".to_string()),
        };
        let args = task.build_args();
        assert_eq!(
            args,
            vec![
                "generate",
                "--spec",
                "spec.yaml",
                "--output",
                "./out/mcp/mcp-rust",
                "--name",
                "my-api"
            ]
        );
    }

    #[test]
    fn completion_task_runner_fields() {
        let task = CompletionTask {
            name: "fish".to_string(),
            format: "fish".to_string(),
            spec: "api.yaml".to_string(),
            output_dir: "./out/completion/fish".to_string(),
            project_name: None,
            icon: None,
            grouping: None,
            aliases: vec![],
        };
        assert_eq!(task.name(), "fish");
        assert_eq!(task.category(), "completion");
        assert_eq!(task.binary_name(), "completion-forge");
    }

    #[test]
    fn completion_task_build_args_full() {
        let task = CompletionTask {
            name: "skim-tab".to_string(),
            format: "skim-tab".to_string(),
            spec: "spec.yaml".to_string(),
            output_dir: "./out/completion/skim-tab".to_string(),
            project_name: Some("my-tool".to_string()),
            icon: Some("*".to_string()),
            grouping: Some("tag".to_string()),
            aliases: vec!["mt".to_string(), "tool".to_string()],
        };
        let args = task.build_args();
        assert_eq!(
            args,
            vec![
                "generate",
                "--spec",
                "spec.yaml",
                "--output",
                "./out/completion/skim-tab",
                "--format",
                "skim-tab",
                "--name",
                "my-tool",
                "--icon",
                "*",
                "--grouping",
                "tag",
                "--aliases",
                "mt,tool",
            ]
        );
    }

    #[test]
    fn completion_task_build_args_minimal() {
        let task = CompletionTask {
            name: "fish".to_string(),
            format: "fish".to_string(),
            spec: "spec.yaml".to_string(),
            output_dir: "./out/completion/fish".to_string(),
            project_name: None,
            icon: None,
            grouping: None,
            aliases: vec![],
        };
        let args = task.build_args();
        assert_eq!(
            args,
            vec![
                "generate",
                "--spec",
                "spec.yaml",
                "--output",
                "./out/completion/fish",
                "--format",
                "fish"
            ]
        );
    }

    // ── build_iac_task ──────────────────────────────────────────────────

    #[test]
    fn build_iac_task_sets_correct_fields() {
        let config = make_config();
        let task = build_iac_task("terraform", &config);
        assert_eq!(task.name, "terraform");
        assert_eq!(task.spec, "api.yaml");
        assert!(task.output_dir.ends_with("iac/terraform"));
        assert!(task.resources.is_none());
        assert!(task.provider.is_none());
    }

    #[test]
    fn build_iac_task_propagates_resources_and_provider() {
        let mut config = make_config();
        config.iac_resources = Some("./res".to_string());
        config.iac_provider = Some("./prov.toml".to_string());

        let task = build_iac_task("pulumi", &config);
        assert_eq!(task.resources.as_deref(), Some("./res"));
        assert_eq!(task.provider.as_deref(), Some("./prov.toml"));
    }

    #[test]
    fn iac_task_build_args_with_only_resources() {
        let task = IacForgeTask {
            name: "crossplane".to_string(),
            backend: "crossplane".to_string(),
            category: "iac",
            spec: "spec.yaml".to_string(),
            output_dir: "./out/iac/crossplane".to_string(),
            resources: Some("./r".to_string()),
            provider: None,
        };
        let args = task.build_args();
        assert!(args.contains(&"--resources".to_string()));
        assert!(!args.contains(&"--provider".to_string()));
    }

    #[test]
    fn iac_task_build_args_with_only_provider() {
        let task = IacForgeTask {
            name: "ansible".to_string(),
            backend: "ansible".to_string(),
            category: "iac",
            spec: "spec.yaml".to_string(),
            output_dir: "./out/iac/ansible".to_string(),
            resources: None,
            provider: Some("./p.toml".to_string()),
        };
        let args = task.build_args();
        assert!(!args.contains(&"--resources".to_string()));
        assert!(args.contains(&"--provider".to_string()));
    }

    // ── build_helm_task ─────────────────────────────────────────────────

    #[test]
    fn build_helm_task_sets_correct_fields() {
        let config = make_config();
        let task = build_helm_task("helm", &config);
        assert_eq!(task.name, "helm");
        assert_eq!(task.spec, "api.yaml");
        assert!(task.output_dir.ends_with("helm/helm"));
    }

    #[test]
    fn build_helm_task_uses_helm_resources_when_set() {
        let mut config = make_config();
        config.helm_resources = Some("./helm-res".to_string());
        config.iac_resources = Some("./iac-res".to_string());

        let task = build_helm_task("helm", &config);
        assert_eq!(
            task.resources.as_deref(),
            Some("./helm-res"),
            "helm_resources should take priority over iac_resources"
        );
    }

    #[test]
    fn build_helm_task_falls_back_to_iac_resources() {
        let mut config = make_config();
        config.helm_resources = None;
        config.iac_resources = Some("./iac-res".to_string());

        let task = build_helm_task("helm", &config);
        assert_eq!(
            task.resources.as_deref(),
            Some("./iac-res"),
            "should fall back to iac_resources when helm_resources is None"
        );
    }

    #[test]
    fn build_helm_task_uses_helm_provider_when_set() {
        let mut config = make_config();
        config.helm_provider = Some("./hp.toml".to_string());
        config.iac_provider = Some("./ip.toml".to_string());

        let task = build_helm_task("helm", &config);
        assert_eq!(task.provider.as_deref(), Some("./hp.toml"));
    }

    #[test]
    fn build_helm_task_falls_back_to_iac_provider() {
        let mut config = make_config();
        config.helm_provider = None;
        config.iac_provider = Some("./ip.toml".to_string());

        let task = build_helm_task("helm", &config);
        assert_eq!(task.provider.as_deref(), Some("./ip.toml"));
    }

    #[test]
    fn build_helm_task_no_resources_no_provider() {
        let config = make_config();
        let task = build_helm_task("helm", &config);
        assert!(task.resources.is_none());
        assert!(task.provider.is_none());
    }

    #[test]
    fn helm_task_build_args_minimal() {
        let task = IacForgeTask {
            name: "helm".to_string(),
            backend: "helm".to_string(),
            category: "helm",
            spec: "spec.yaml".to_string(),
            output_dir: "./out/helm/helm".to_string(),
            resources: None,
            provider: None,
        };
        let args = task.build_args();
        assert_eq!(
            args,
            vec![
                "generate",
                "--backend",
                "helm",
                "--spec",
                "spec.yaml",
                "--output",
                "./out/helm/helm",
            ]
        );
    }

    #[test]
    fn helm_task_build_args_with_provider() {
        let task = IacForgeTask {
            name: "helm".to_string(),
            backend: "helm".to_string(),
            category: "helm",
            spec: "spec.yaml".to_string(),
            output_dir: "./out/helm/helm".to_string(),
            resources: None,
            provider: Some("./p.toml".to_string()),
        };
        let args = task.build_args();
        assert!(args.contains(&"--provider".to_string()));
        assert!(args.contains(&"./p.toml".to_string()));
    }

    // ── build_mcp_task ──────────────────────────────────────────────────

    #[test]
    fn build_mcp_task_sets_correct_fields() {
        let config = make_config();
        let task = build_mcp_task("mcp-rust", &config);
        assert_eq!(task.name, "mcp-rust");
        assert_eq!(task.spec, "api.yaml");
        assert!(task.output_dir.ends_with("mcp/mcp-rust"));
        assert!(task.project_name.is_none());
    }

    #[test]
    fn build_mcp_task_propagates_project_name() {
        let mut config = make_config();
        config.mcp_name = Some("my-server".to_string());

        let task = build_mcp_task("mcp-rust", &config);
        assert_eq!(task.project_name.as_deref(), Some("my-server"));
    }

    #[test]
    fn mcp_task_build_args_without_name() {
        let task = McpTask {
            name: "mcp-rust".to_string(),
            spec: "spec.yaml".to_string(),
            output_dir: "./out/mcp/mcp-rust".to_string(),
            project_name: None,
        };
        let args = task.build_args();
        assert_eq!(
            args,
            vec![
                "generate",
                "--spec",
                "spec.yaml",
                "--output",
                "./out/mcp/mcp-rust"
            ]
        );
        assert!(!args.contains(&"--name".to_string()));
    }

    // ── build_grpc_task ─────────────────────────────────────────────────

    #[test]
    fn grpc_task_runner_fields() {
        let task = GrpcTask {
            name: "grpc-rust".to_string(),
            spec: "api.yaml".to_string(),
            output_dir: "./out/grpc/grpc-rust".to_string(),
            project_name: None,
            package: None,
        };
        assert_eq!(task.name(), "grpc-rust");
        assert_eq!(task.category(), "grpc");
        assert_eq!(task.binary_name(), "grpc-forge");
    }

    #[test]
    fn build_grpc_task_sets_correct_fields() {
        let config = make_config();
        let task = build_grpc_task("grpc-rust", &config);
        assert_eq!(task.name, "grpc-rust");
        assert_eq!(task.spec, "api.yaml");
        assert!(task.output_dir.ends_with("grpc/grpc-rust"));
        assert!(task.project_name.is_none());
        assert!(task.package.is_none());
    }

    #[test]
    fn build_grpc_task_propagates_name_and_package() {
        let mut config = make_config();
        config.grpc_name = Some("breathe-grpc".to_string());
        config.grpc_package = Some("breathe.v1".to_string());

        let task = build_grpc_task("grpc-rust", &config);
        assert_eq!(task.project_name.as_deref(), Some("breathe-grpc"));
        assert_eq!(task.package.as_deref(), Some("breathe.v1"));
    }

    #[test]
    fn grpc_task_build_args_with_name_and_package() {
        let task = GrpcTask {
            name: "grpc-rust".to_string(),
            spec: "spec.yaml".to_string(),
            output_dir: "./out/grpc/grpc-rust".to_string(),
            project_name: Some("breathe-grpc".to_string()),
            package: Some("breathe.v1".to_string()),
        };
        let args = task.build_args();
        assert_eq!(
            args,
            vec![
                "generate",
                "--spec",
                "spec.yaml",
                "--output",
                "./out/grpc/grpc-rust",
                "--name",
                "breathe-grpc",
                "--package",
                "breathe.v1",
            ]
        );
    }

    #[test]
    fn grpc_task_build_args_without_optionals() {
        let task = GrpcTask {
            name: "grpc-rust".to_string(),
            spec: "spec.yaml".to_string(),
            output_dir: "./out/grpc/grpc-rust".to_string(),
            project_name: None,
            package: None,
        };
        let args = task.build_args();
        assert_eq!(
            args,
            vec![
                "generate",
                "--spec",
                "spec.yaml",
                "--output",
                "./out/grpc/grpc-rust"
            ]
        );
        assert!(!args.contains(&"--name".to_string()));
        assert!(!args.contains(&"--package".to_string()));
    }

    #[test]
    fn resolve_targets_all_grpc_returns_1() {
        let result = resolve_targets(&["all".to_string()], Category::Grpc);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], "grpc-rust");
    }

    // ── resolve_targets edge cases ──────────────────────────────────────

    #[test]
    fn resolve_targets_all_case_insensitive() {
        let result = resolve_targets(&["ALL".to_string()], Category::Helm);
        assert!(result.contains(&"helm".to_string()));
    }

    #[test]
    fn resolve_targets_all_mixed_with_others_still_expands() {
        let result = resolve_targets(&["go".to_string(), "all".to_string()], Category::Completion);
        assert!(
            result.contains(&"skim-tab".to_string()),
            "presence of 'all' anywhere should expand"
        );
        assert!(result.contains(&"fish".to_string()));
    }

    #[test]
    fn resolve_targets_single_specific() {
        let result = resolve_targets(&["terraform".to_string()], Category::Iac);
        assert_eq!(result, vec!["terraform"]);
    }

    #[test]
    fn resolve_targets_all_sdk_returns_28() {
        let result = resolve_targets(&["all".to_string()], Category::Sdk);
        assert_eq!(result.len(), 28);
    }

    #[test]
    fn resolve_targets_all_iac_returns_6() {
        let result = resolve_targets(&["all".to_string()], Category::Iac);
        assert_eq!(result.len(), 6);
    }

    // ── build_openapi_task edge cases ───────────────────────────────────

    #[test]
    fn build_openapi_task_unknown_generator_uses_name_as_generator() {
        let config = make_config();
        let task = build_openapi_task("nonexistent-gen", "sdk", &config);
        assert_eq!(
            task.generator, "nonexistent-gen",
            "unknown generators should use the name as the generator string"
        );
    }

    #[test]
    fn build_openapi_task_known_generator_maps_name_to_generator() {
        let config = make_config();
        let task = build_openapi_task("typescript", "sdk", &config);
        assert_eq!(task.generator, "typescript-fetch");
    }

    #[test]
    fn build_openapi_task_server_category() {
        let config = make_config();
        let task = build_openapi_task("rust-axum", "server", &config);
        assert_eq!(task.category, "server");
        assert_eq!(task.generator, "rust-axum");
        assert!(task.output_dir.ends_with("server/rust-axum"));
    }

    #[test]
    fn build_openapi_task_schema_category() {
        let config = make_config();
        let task = build_openapi_task("graphql-schema", "schema", &config);
        assert_eq!(task.category, "schema");
        assert!(task.output_dir.ends_with("schema/graphql-schema"));
    }

    #[test]
    fn build_openapi_task_doc_category() {
        let config = make_config();
        let task = build_openapi_task("html", "doc", &config);
        assert_eq!(task.generator, "html2");
        assert!(task.output_dir.ends_with("doc/html"));
    }

    // ── completion_task partial options ─────────────────────────────────

    #[test]
    fn completion_task_build_args_with_only_name() {
        let task = CompletionTask {
            name: "skim-tab".to_string(),
            format: "skim-tab".to_string(),
            spec: "spec.yaml".to_string(),
            output_dir: "./out/completion/skim-tab".to_string(),
            project_name: Some("cli".to_string()),
            icon: None,
            grouping: None,
            aliases: vec![],
        };
        let args = task.build_args();
        assert!(args.contains(&"--name".to_string()));
        assert!(args.contains(&"cli".to_string()));
        assert!(!args.contains(&"--icon".to_string()));
        assert!(!args.contains(&"--grouping".to_string()));
        assert!(!args.contains(&"--aliases".to_string()));
    }

    #[test]
    fn completion_task_build_args_with_only_icon() {
        let task = CompletionTask {
            name: "fish".to_string(),
            format: "fish".to_string(),
            spec: "spec.yaml".to_string(),
            output_dir: "./out/completion/fish".to_string(),
            project_name: None,
            icon: Some("🐟".to_string()),
            grouping: None,
            aliases: vec![],
        };
        let args = task.build_args();
        assert!(args.contains(&"--icon".to_string()));
        assert!(args.contains(&"🐟".to_string()));
        assert!(!args.contains(&"--name".to_string()));
    }

    #[test]
    fn completion_task_build_args_with_only_grouping() {
        let task = CompletionTask {
            name: "skim-tab".to_string(),
            format: "skim-tab".to_string(),
            spec: "spec.yaml".to_string(),
            output_dir: "./out".to_string(),
            project_name: None,
            icon: None,
            grouping: Some("path".to_string()),
            aliases: vec![],
        };
        let args = task.build_args();
        assert!(args.contains(&"--grouping".to_string()));
        assert!(args.contains(&"path".to_string()));
    }

    #[test]
    fn completion_task_single_alias() {
        let task = CompletionTask {
            name: "fish".to_string(),
            format: "fish".to_string(),
            spec: "spec.yaml".to_string(),
            output_dir: "./out".to_string(),
            project_name: None,
            icon: None,
            grouping: None,
            aliases: vec!["f".to_string()],
        };
        let args = task.build_args();
        assert!(args.contains(&"--aliases".to_string()));
        assert!(args.contains(&"f".to_string()));
    }

    // ── build_completion_task edge cases ───────────────────────────────

    #[test]
    fn build_completion_task_output_dir_format() {
        let config = make_config();
        let task = build_completion_task("fish", &config);
        assert_eq!(task.output_dir, "./out/completion/fish");
    }

    #[test]
    fn build_completion_task_no_optional_fields() {
        let config = make_config();
        let task = build_completion_task("skim-tab", &config);
        assert!(task.project_name.is_none());
        assert!(task.icon.is_none());
        assert!(task.grouping.is_none());
        assert!(task.aliases.is_empty());
    }

    // ── openapi_task generator mapping ──────────────────────────────────

    #[test]
    fn build_openapi_task_swift_maps_to_swift6() {
        let config = make_config();
        let task = build_openapi_task("swift", "sdk", &config);
        assert_eq!(task.generator, "swift6");
    }

    #[test]
    fn build_openapi_task_scala_maps_to_sttp() {
        let config = make_config();
        let task = build_openapi_task("scala", "sdk", &config);
        assert_eq!(task.generator, "scala-sttp");
    }

    #[test]
    fn build_openapi_task_haskell_maps_to_http_client() {
        let config = make_config();
        let task = build_openapi_task("haskell", "sdk", &config);
        assert_eq!(task.generator, "haskell-http-client");
    }

    #[test]
    fn build_openapi_task_cpp_maps_to_restsdk() {
        let config = make_config();
        let task = build_openapi_task("cpp", "sdk", &config);
        assert_eq!(task.generator, "cpp-restsdk");
    }

    // ── resolve_targets for every category ──────────────────────────────

    #[test]
    fn resolve_targets_all_server_returns_5() {
        let result = resolve_targets(&["all".to_string()], Category::Server);
        assert_eq!(result.len(), 5);
    }

    #[test]
    fn resolve_targets_all_schema_returns_4() {
        let result = resolve_targets(&["all".to_string()], Category::Schema);
        assert_eq!(result.len(), 4);
    }

    #[test]
    fn resolve_targets_all_doc_returns_4() {
        let result = resolve_targets(&["all".to_string()], Category::Doc);
        assert_eq!(result.len(), 4);
    }

    #[test]
    fn resolve_targets_all_mcp_returns_1() {
        let result = resolve_targets(&["all".to_string()], Category::Mcp);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], "mcp-rust");
    }

    #[test]
    fn resolve_targets_all_completion_returns_2() {
        let result = resolve_targets(&["all".to_string()], Category::Completion);
        assert_eq!(result.len(), 2);
    }

    #[test]
    fn resolve_targets_all_helm_returns_1() {
        let result = resolve_targets(&["all".to_string()], Category::Helm);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0], "helm");
    }

    #[test]
    fn resolve_targets_multiple_specific() {
        let input = vec![
            "terraform".to_string(),
            "pulumi".to_string(),
            "crossplane".to_string(),
        ];
        let result = resolve_targets(&input, Category::Iac);
        assert_eq!(result, input);
    }

    // ── TaskRunner trait contract ────────────────────────────────────────

    #[test]
    fn all_task_types_implement_correct_binary_names() {
        let config = make_config();

        let openapi = build_openapi_task("go", "sdk", &config);
        assert_eq!(openapi.binary_name(), "openapi-generator-cli");

        let iac = build_iac_task("terraform", &config);
        assert_eq!(iac.binary_name(), "iac-forge");

        let helm = build_helm_task("helm", &config);
        assert_eq!(helm.binary_name(), "iac-forge");

        let mcp = build_mcp_task("mcp-rust", &config);
        assert_eq!(mcp.binary_name(), "mcp-forge");

        let grpc = build_grpc_task("grpc-rust", &config);
        assert_eq!(grpc.binary_name(), "grpc-forge");

        let comp = build_completion_task("fish", &config);
        assert_eq!(comp.binary_name(), "completion-forge");
    }

    #[test]
    fn all_task_types_implement_correct_categories() {
        let config = make_config();

        let openapi = build_openapi_task("go", "sdk", &config);
        assert_eq!(openapi.category(), "sdk");

        let iac = build_iac_task("terraform", &config);
        assert_eq!(iac.category(), "iac");

        let helm = build_helm_task("helm", &config);
        assert_eq!(helm.category(), "helm");

        let mcp = build_mcp_task("mcp-rust", &config);
        assert_eq!(mcp.category(), "mcp");

        let grpc = build_grpc_task("grpc-rust", &config);
        assert_eq!(grpc.category(), "grpc");

        let comp = build_completion_task("fish", &config);
        assert_eq!(comp.category(), "completion");
    }

    // ── Helper ──────────────────────────────────────────────────────────

    fn make_config() -> GenerateConfig {
        GenerateConfig {
            spec: "api.yaml".to_string(),
            output_dir: "./out".to_string(),
            ..GenerateConfig::default()
        }
    }

    #[test]
    fn teom_ir_task_reads_the_original_spec_and_chains_the_blue_assembly() {
        let dir = std::env::temp_dir().join(format!("forge-gen-twin-{}", std::process::id()));
        let cat = dir.join("catalog");
        std::fs::create_dir_all(&cat).unwrap();
        std::fs::write(cat.join("provider.toml"), "").unwrap();
        std::fs::write(cat.join("things.toml"), "").unwrap();
        std::fs::write(cat.join("README.md"), "").unwrap();
        let config = GenerateConfig {
            twin_targets: vec![String::from("teom-ir")],
            twin_overlay: Some(String::from("overlay.json")),
            twin_catalog: Some(cat.display().to_string()),
            twin_group_by: Some(String::from("x-docs-category")),
            teom_home: Some(String::from("/teom")),
            twin_versions: Some(String::from("takumi=0.1.7,iac_forge=0.2.3")),
            ..make_config()
        };
        let task = build_teom_ir_task("teom-ir", "api.yaml", &config).unwrap();
        assert_eq!(task.binary_name(), "iac-forge");
        assert_eq!(task.category(), "twin");
        let args = task.build_args();
        assert_eq!(&args[..3], &["teom-ir", "--spec", "api.yaml"]);
        assert!(args
            .windows(2)
            .any(|w| w == ["--group-by", "x-docs-category"]));
        let (next, next_args) = task.then().unwrap();
        assert_eq!(next, "blue");
        assert_eq!(next_args[1], "/teom/bin/ir.b");
        let catalog = &next_args[next_args.iter().position(|a| a == "--catalog").unwrap() + 1];
        assert!(catalog.ends_with("provider.toml") || catalog.contains("provider.toml,"));
        assert_eq!(catalog.split(',').count(), 2);
        assert!(next_args.windows(2).any(|w| w == ["--takumi", "0.1.7"]));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn teom_ir_task_without_versions_or_catalog_is_refused() {
        let config = GenerateConfig {
            teom_home: Some(String::from("/t")),
            ..make_config()
        };
        assert!(build_teom_ir_task("teom-ir", "api.yaml", &config).is_err());
    }

    fn openapi_config(
        options: manifest::OpenApiOptions,
        cli_props: Option<&str>,
    ) -> GenerateConfig {
        GenerateConfig {
            spec: String::from("api.json"),
            output_dir: String::from("./out"),
            openapi_additional_properties: cli_props.map(String::from),
            openapi: options,
            ..GenerateConfig::default()
        }
    }

    fn go_target(options: manifest::TargetOptions) -> manifest::OpenApiOptions {
        manifest::OpenApiOptions {
            template_dir: Some(String::from("/tpl/default")),
            targets: BTreeMap::from([((String::from("sdk"), String::from("go")), options)]),
        }
    }

    #[test]
    fn openapi_task_build_args_with_template_dir() {
        let task = OpenApiTask {
            name: "go".to_string(),
            generator: "go".to_string(),
            category: "sdk",
            spec: "spec.json".to_string(),
            output_dir: "./out/sdk/go".to_string(),
            template_dir: Some("/tpl/go".to_string()),
            global_properties: None,
            additional_properties: None,
            git_user_id: None,
            git_repo_id: None,
        };
        assert_eq!(
            task.build_args(),
            vec![
                "generate",
                "-i",
                "spec.json",
                "-g",
                "go",
                "-o",
                "./out/sdk/go",
                "-t",
                "/tpl/go"
            ]
        );
    }

    #[test]
    fn build_openapi_task_target_template_dir_wins_over_default() {
        let options = go_target(manifest::TargetOptions {
            template_dir: Some(String::from("/tpl/go")),
            ..manifest::TargetOptions::default()
        });
        let config = openapi_config(options, None);
        assert_eq!(
            build_openapi_task("go", "sdk", &config)
                .template_dir
                .as_deref(),
            Some("/tpl/go")
        );
        assert_eq!(
            build_openapi_task("python", "sdk", &config)
                .template_dir
                .as_deref(),
            Some("/tpl/default")
        );
    }

    #[test]
    fn build_openapi_task_merges_overrides_over_cli_properties_sorted() {
        let options = go_target(manifest::TargetOptions {
            additional_properties: BTreeMap::from([
                (String::from("packageName"), String::from("manifest")),
                (String::from("alpha"), String::from("2")),
            ]),
            ..manifest::TargetOptions::default()
        });
        let config = openapi_config(options, Some("zeta=1,packageName=cli"));
        assert_eq!(
            build_openapi_task("go", "sdk", &config)
                .additional_properties
                .as_deref(),
            Some("alpha=2,packageName=manifest,zeta=1")
        );
    }

    #[test]
    fn build_openapi_task_overrides_without_cli_properties() {
        let options = go_target(manifest::TargetOptions {
            additional_properties: BTreeMap::from([
                (String::from("b"), String::from("2")),
                (String::from("a"), String::from("1")),
            ]),
            ..manifest::TargetOptions::default()
        });
        let config = openapi_config(options, None);
        assert_eq!(
            build_openapi_task("go", "sdk", &config)
                .additional_properties
                .as_deref(),
            Some("a=1,b=2")
        );
    }

    #[test]
    fn build_openapi_task_without_overrides_keeps_cli_properties_verbatim() {
        let config = openapi_config(manifest::OpenApiOptions::default(), Some("zeta=1,alpha=2"));
        let task = build_openapi_task("go", "sdk", &config);
        assert_eq!(
            task.additional_properties.as_deref(),
            Some("zeta=1,alpha=2")
        );
        assert!(task.template_dir.is_none());
    }

    fn tree(files: &[(&str, &str)]) -> Scratch {
        let root = Scratch::new().unwrap();
        for (rel, body) in files {
            let path = root.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        root
    }

    fn sdk_go() -> Vec<PathBuf> {
        vec![PathBuf::from("sdk/go")]
    }

    #[test]
    fn check_passes_when_the_committed_tree_equals_the_rendering() {
        let files = [
            ("sdk/go/client.go", "package api\n"),
            ("sdk/go/docs/A.md", "# A\n"),
        ];
        let committed = tree(&files);
        let rendered = tree(&files);
        assert!(drift(committed.path(), rendered.path(), &sdk_go())
            .unwrap()
            .is_empty());
        assert!(lock(committed.path(), rendered.path(), &sdk_go()).is_ok());
    }

    #[test]
    fn check_fails_on_an_edited_generated_file() {
        let committed = tree(&[("sdk/go/client.go", "package api // edited\n")]);
        let rendered = tree(&[("sdk/go/client.go", "package api\n")]);
        assert_eq!(
            drift(committed.path(), rendered.path(), &sdk_go()).unwrap(),
            vec![Drift::Changed(PathBuf::from("sdk/go/client.go"))]
        );
        let err = lock(committed.path(), rendered.path(), &sdk_go()).unwrap_err();
        assert!(
            err.to_string().contains("1 generated file(s) drift"),
            "{err}"
        );
    }

    #[test]
    fn check_fails_on_a_missing_or_stale_file() {
        let committed = tree(&[("sdk/go/old.go", "x")]);
        let rendered = tree(&[("sdk/go/new.go", "y")]);
        assert_eq!(
            drift(committed.path(), rendered.path(), &sdk_go()).unwrap(),
            vec![
                Drift::Missing(PathBuf::from("sdk/go/new.go")),
                Drift::Stale(PathBuf::from("sdk/go/old.go")),
            ]
        );
        assert!(lock(committed.path(), rendered.path(), &sdk_go()).is_err());
    }

    #[test]
    fn check_reads_only_the_rendered_units() {
        let committed = tree(&[("sdk/go/a.go", "a"), ("README.md", "kept")]);
        let rendered = tree(&[("sdk/go/a.go", "a")]);
        assert!(lock(committed.path(), rendered.path(), &sdk_go()).is_ok());
    }

    #[test]
    fn check_fails_when_nothing_is_committed() {
        let committed = tree(&[]);
        let rendered = tree(&[("sdk/go/a.go", "a")]);
        assert!(lock(committed.path(), rendered.path(), &sdk_go()).is_err());
    }

    #[test]
    fn the_scratch_directory_is_removed_on_drop() {
        let path = {
            let scratch = Scratch::new().unwrap();
            assert!(scratch.path().is_dir());
            scratch.path().to_path_buf()
        };
        assert!(!path.exists());
    }
}

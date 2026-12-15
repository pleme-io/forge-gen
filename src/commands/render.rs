use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::render::{self, Layout, Receipt, Request, Status};

#[derive(clap::Args, Debug)]
pub struct Args {
    #[arg(long)]
    pub target: Option<String>,

    #[arg(long)]
    pub input: Option<String>,

    #[arg(long)]
    pub out: Option<String>,

    #[arg(long)]
    pub package: Option<String>,

    #[arg(long)]
    pub template_dir: Option<String>,

    #[arg(long = "property", value_name = "KEY=VALUE")]
    pub properties: Vec<String>,

    #[arg(long)]
    pub manifest: Option<String>,

    #[arg(long)]
    pub check: bool,

    #[arg(long)]
    pub per_family: bool,
}

#[derive(Debug, Deserialize)]
struct RenderManifest {
    #[serde(default)]
    render: BTreeMap<String, Entry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Entry {
    input: String,
    out: String,
    package: String,
    #[serde(default)]
    template_dir: Option<String>,
    #[serde(default)]
    properties: BTreeMap<String, String>,
    #[serde(default)]
    layout: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum RenderArgsError {
    #[error("{0}: reading manifest: {1}")]
    Read(String, String),
    #[error("{0}: {1}")]
    Parse(String, String),
    #[error("{0} has no [render.<target>] entries")]
    Empty(String),
    #[error("--{0} is required without --manifest")]
    Missing(&'static str),
    #[error("--manifest and --{0} are exclusive")]
    Exclusive(&'static str),
    #[error("{0}: render.{1}: {2}")]
    Layout(String, String, String),
    #[error(transparent)]
    Render(#[from] render::RenderError),
}

pub fn requests(args: &Args) -> Result<Vec<Request>, RenderArgsError> {
    match &args.manifest {
        Some(path) => {
            let direct = [
                ("target", args.target.is_some()),
                ("input", args.input.is_some()),
                ("out", args.out.is_some()),
                ("package", args.package.is_some()),
                ("template-dir", args.template_dir.is_some()),
                ("property", !args.properties.is_empty()),
                ("per-family", args.per_family),
            ];
            if let Some((flag, _)) = direct.iter().find(|(_, set)| *set) {
                return Err(RenderArgsError::Exclusive(flag));
            }
            from_manifest(Path::new(path), args.check)
        }
        None => Ok(vec![Request {
            target: args.target.clone().ok_or(RenderArgsError::Missing("target"))?,
            input: PathBuf::from(args.input.clone().ok_or(RenderArgsError::Missing("input"))?),
            out: PathBuf::from(args.out.clone().ok_or(RenderArgsError::Missing("out"))?),
            package: args.package.clone().ok_or(RenderArgsError::Missing("package"))?,
            template_dir: args.template_dir.as_ref().map(PathBuf::from),
            properties: render::parse_properties(&args.properties)?,
            check: args.check,
            layout: if args.per_family {
                Layout::PerFamily
            } else {
                Layout::Single
            },
        }]),
    }
}

pub fn from_manifest(path: &Path, check: bool) -> Result<Vec<Request>, RenderArgsError> {
    let shown = path.display().to_string();
    let text = std::fs::read_to_string(path)
        .map_err(|e| RenderArgsError::Read(shown.clone(), e.to_string()))?;
    let manifest: RenderManifest =
        toml::from_str(&text).map_err(|e| RenderArgsError::Parse(shown.clone(), e.to_string()))?;
    if manifest.render.is_empty() {
        return Err(RenderArgsError::Empty(shown));
    }
    let base = path.parent().unwrap_or_else(|| Path::new(""));
    manifest
        .render
        .into_iter()
        .map(|(target, entry)| {
            let layout = match entry.layout.as_deref() {
                None => Layout::Single,
                Some(raw) => raw
                    .parse()
                    .map_err(|e| RenderArgsError::Layout(shown.clone(), target.clone(), e))?,
            };
            Ok(Request {
                target,
                input: base.join(entry.input),
                out: base.join(entry.out),
                package: entry.package,
                template_dir: entry.template_dir.map(|d| base.join(d)),
                properties: entry.properties,
                check,
                layout,
            })
        })
        .collect()
}

#[must_use]
pub fn run(args: &Args) -> u8 {
    let receipts: Vec<Receipt> = match requests(args) {
        Ok(requests) => requests.iter().flat_map(render::execute_all).collect(),
        Err(e) => vec![Receipt {
            target: args.target.clone().unwrap_or_default(),
            out: args.out.clone().unwrap_or_default(),
            mode: if args.check { "check" } else { "write" },
            status: Status::Error,
            inputs: 0,
            sha256: None,
            problems: vec![e.to_string()],
        }],
    };
    for receipt in &receipts {
        println!(
            "{}",
            serde_json::to_string(receipt).unwrap_or_else(|e| e.to_string())
        );
    }
    receipts
        .iter()
        .map(|r| r.status.exit_code())
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> Args {
        Args {
            target: None,
            input: None,
            out: None,
            package: None,
            template_dir: None,
            properties: Vec::new(),
            manifest: None,
            check: false,
            per_family: false,
        }
    }

    #[test]
    fn direct_flags_build_one_request() {
        let mut a = args();
        a.target = Some(String::from("go-events"));
        a.input = Some(String::from("spec/events"));
        a.out = Some(String::from("events/events_gen.go"));
        a.package = Some(String::from("events"));
        a.template_dir = Some(String::from("tpl"));
        a.properties = vec![String::from("k=v")];
        a.check = true;
        let r = requests(&a).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].template_dir, Some(PathBuf::from("tpl")));
        assert_eq!(r[0].properties.get("k").map(String::as_str), Some("v"));
        assert!(r[0].check);
    }

    #[test]
    fn a_missing_flag_is_named() {
        let mut a = args();
        a.target = Some(String::from("go-events"));
        assert_eq!(
            requests(&a).unwrap_err().to_string(),
            "--input is required without --manifest"
        );
    }

    #[test]
    fn manifest_and_direct_flags_are_exclusive() {
        let mut a = args();
        a.manifest = Some(String::from("forge-gen.toml"));
        a.properties = vec![String::from("k=v")];
        assert_eq!(
            requests(&a).unwrap_err().to_string(),
            "--manifest and --property are exclusive"
        );
    }

    #[test]
    fn manifest_entries_resolve_against_the_manifest_dir() {
        let dir = std::env::temp_dir().join(format!("forge-gen-render-manifest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("forge-gen.toml");
        std::fs::write(
            &path,
            "[render.go-events]\ninput = \"spec/events\"\nout = \"gen/events_gen.go\"\npackage = \"events\"\ntemplateDir = \"tpl\"\n[render.go-events.properties]\ndataschemaPrefix = \"urn:example\"\n",
        )
        .unwrap();
        let r = from_manifest(&path, true).unwrap();
        assert_eq!(r[0].target, "go-events");
        assert_eq!(r[0].input, dir.join("spec/events"));
        assert_eq!(r[0].template_dir, Some(dir.join("tpl")));
        assert_eq!(
            r[0].properties.get("dataschemaPrefix").map(String::as_str),
            Some("urn:example")
        );
        assert!(r[0].check);
    }

    #[test]
    fn manifest_refuses_unknown_entry_fields() {
        let dir = std::env::temp_dir().join(format!("forge-gen-render-unknown-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("forge-gen.toml");
        std::fs::write(
            &path,
            "[render.go-events]\ninput = \"a\"\nout = \"b\"\npackage = \"c\"\ntemplateDirs = \"x\"\n",
        )
        .unwrap();
        assert!(from_manifest(&path, false)
            .unwrap_err()
            .to_string()
            .contains("templateDirs"));
    }

    #[test]
    fn layout_comes_from_the_flag_or_the_manifest() {
        let mut a = args();
        a.target = Some(String::from("go-ops"));
        a.input = Some(String::from("spec/ops"));
        a.out = Some(String::from("ops"));
        a.package = Some(String::from("ops"));
        a.per_family = true;
        assert_eq!(requests(&a).unwrap()[0].layout, Layout::PerFamily);
        let dir = std::env::temp_dir().join(format!("forge-gen-render-layout-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("forge-gen.toml");
        std::fs::write(&path, "[render.go-ops]\ninput = \"a\"\nout = \"b\"\npackage = \"c\"\nlayout = \"per-family\"\n").unwrap();
        assert_eq!(from_manifest(&path, false).unwrap()[0].layout, Layout::PerFamily);
        std::fs::write(&path, "[render.go-ops]\ninput = \"a\"\nout = \"b\"\npackage = \"c\"\nlayout = \"flat\"\n").unwrap();
        assert!(from_manifest(&path, false).unwrap_err().to_string().contains("layout \"flat\" is not one of single, per-family"));
    }

    #[test]
    fn an_argument_error_exits_two() {
        assert_eq!(run(&args()), 2);
    }
}

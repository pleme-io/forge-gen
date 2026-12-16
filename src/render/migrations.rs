use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Serialize;

use super::{LockEntry, LockPolicy, Plan, RenderError, Target, go, sha256_hex, sorted_files};

pub struct GoMigrations;

#[derive(Debug, Serialize)]
struct Migration {
    version: u64,
    digits: String,
    name: String,
    sha256: String,
    sql: String,
    ident: String,
}

fn parse_name(stem: &str) -> Option<(String, u64, String)> {
    let (digits, name) = stem.split_once('_')?;
    let name_ok = name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if digits.len() < 4 || !digits.chars().all(|c| c.is_ascii_digit()) || !name_ok {
        return None;
    }
    Some((digits.to_string(), digits.parse().ok()?, name.to_string()))
}

fn load(path: &Path) -> Result<Migration, RenderError> {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let Some((digits, version, name)) = parse_name(stem) else {
        return Err(RenderError::input(
            path,
            "file name must be NNNN_name.sql: at least four digits, then [a-z][a-z0-9_]*",
        ));
    };
    if version == 0 {
        return Err(RenderError::input(path, "versions start at 1"));
    }
    let sql = std::fs::read_to_string(path).map_err(|e| RenderError::input(path, e))?;
    if sql.trim().is_empty() {
        return Err(RenderError::input(path, "migration is empty"));
    }
    Ok(Migration {
        ident: format!("sql{digits}{}", go::pascal(&name)),
        sha256: sha256_hex(sql.as_bytes()),
        version,
        digits,
        name,
        sql,
    })
}

impl Target for GoMigrations {
    fn name(&self) -> &'static str {
        "go-migrations"
    }

    fn templates(&self) -> &'static [(&'static str, &'static str)] {
        &[(
            "file.go.j2",
            include_str!("templates/go-migrations/file.go.j2"),
        )]
    }

    fn lock_policy(&self) -> LockPolicy {
        LockPolicy {
            ordered: true,
            rewritable: false,
        }
    }

    fn plan(
        &self,
        input: &Path,
        _properties: &BTreeMap<String, String>,
    ) -> Result<Plan, RenderError> {
        let files = sorted_files(input, "sql")?;
        if files.is_empty() {
            return Err(RenderError::input(input, "no NNNN_name.sql files"));
        }
        let mut migrations = files.iter().map(|f| load(f)).collect::<Result<Vec<_>, _>>()?;
        let widths: BTreeSet<usize> = migrations.iter().map(|m| m.digits.len()).collect();
        if widths.len() > 1 {
            return Err(RenderError::input(
                input,
                "every migration's version must have the same number of digits",
            ));
        }
        migrations.sort_by_key(|m| m.version);
        if let Some(pair) = migrations.windows(2).find(|w| w[0].version == w[1].version) {
            return Err(RenderError::input(
                input,
                format!(
                    "version {} is declared twice ({} and {})",
                    pair[0].digits, pair[0].name, pair[1].name
                ),
            ));
        }
        let locks = migrations
            .iter()
            .map(|m| LockEntry {
                key: m.digits.clone(),
                value: format!("{} sha256:{}", m.name, m.sha256),
            })
            .collect();
        Ok(Plan {
            context: serde_json::json!({ "migrations": migrations }),
            locks,
            inputs: files.len(),
        })
    }
}

#[cfg(test)]
#[path = "migrations_tests.rs"]
mod tests;

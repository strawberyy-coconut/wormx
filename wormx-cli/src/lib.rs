//! Command-line tooling for wormx.
//!
//! The only command today is [`prepare`], which mirrors `sqlx prepare`: it runs
//! a capture build with `WORMX_PREPARE=1`, then installs the resulting schema
//! cache into `.wormx/`.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};
use cargo_metadata::{Metadata, MetadataCommand, Package, TargetKind};
use clap::{Args, Parser, Subcommand};
use filetime::FileTime;
use serde_json::Value;
use wormx_core::Config;
use wormx_macros_core::env::MacroEnv;

#[derive(Debug, Parser)]
#[command(
    name = "wormx",
    version,
    about = "Generate and check the schema cache used by wormx",
    long_about = None
)]
pub struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Introspect the database and write the schema cache used by builds.
    Prepare(PrepareArgs),
}

#[derive(Debug, Args)]
pub struct PrepareArgs {
    /// Check that the committed cache is up to date without writing it.
    #[arg(long)]
    check: bool,

    /// Prepare the workspace-root cache instead of the current package.
    #[arg(long)]
    workspace: bool,

    /// Path to the `Cargo.toml` to prepare.
    #[arg(long, value_name = "PATH")]
    manifest_path: Option<PathBuf>,

    /// Database URL, overriding the configured environment variable.
    #[arg(long, value_name = "URL")]
    database_url: Option<String>,

    /// Cache directory to write or check.
    #[arg(long, value_name = "PATH")]
    cache_dir: Option<PathBuf>,

    /// Show what would change without writing the cache.
    #[arg(long, conflicts_with = "check")]
    dry_run: bool,

    /// Run a full `cargo clean` before preparing.
    #[arg(long)]
    all: bool,

    /// Extra arguments forwarded to `cargo check` after `--`.
    #[arg(last = true, value_name = "CARGO_ARGS")]
    cargo_args: Vec<String>,
}

pub fn run<I, T>(args: I) -> Result<()>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = Cli::parse_from(args);
    match cli.command {
        Commands::Prepare(args) => prepare(args),
    }
}

fn prepare(args: PrepareArgs) -> Result<()> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let manifest_path = resolve_manifest_path(args.manifest_path.as_deref())?;
    let manifest_dir = manifest_path
        .parent()
        .context("Cargo.toml has no parent directory")?;

    let config = Config::load(manifest_dir).with_context(|| {
        format!(
            "failed to load wormx configuration from {}",
            manifest_dir.display()
        )
    })?;

    let metadata = read_metadata(&cargo, &manifest_path)?;
    let workspace_root = metadata.workspace_root.as_std_path().to_path_buf();
    let target_directory = metadata.target_directory.as_std_path().to_path_buf();

    let macro_env = MacroEnv::load(manifest_dir, &config).with_context(|| {
        format!(
            "failed to load the wormx environment from {}",
            manifest_dir.display()
        )
    })?;

    let database_url = args
        .database_url
        .clone()
        .or(macro_env.database_url.clone())
        .with_context(|| {
            format!(
                "`{}` is not set; pass `--database-url` or export it",
                config.database_url_var
            )
        })?;

    let cache_dir = resolve_cache_dir(
        &args,
        &config,
        macro_env.offline_dir.as_deref(),
        &workspace_root,
    );
    let capture_dir = target_directory.join(if args.check {
        "wormx-prepare-check"
    } else {
        "wormx-prepare"
    });

    if args.all {
        cargo_clean(&cargo, &manifest_path)?;
    }

    clean_capture_dir(&capture_dir)?;

    if !args.all {
        let packages = selected_packages(&metadata, &manifest_path, args.workspace)?;
        if let Err(error) = touch_packages(&packages) {
            eprintln!("warning: could not touch source files ({error}); running `cargo clean`");
            cargo_clean(&cargo, &manifest_path)?;
        }
    }

    run_cargo_check(
        &cargo,
        &manifest_path,
        &args,
        &capture_dir,
        &config,
        &database_url,
    )?;

    if args.check {
        check_cache(&capture_dir, &cache_dir)
    } else {
        install_cache(&capture_dir, &cache_dir, args.dry_run)
    }
}

fn resolve_manifest_path(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        let path = if path.is_dir() {
            path.join("Cargo.toml")
        } else {
            path.to_path_buf()
        };
        let path = absolutize(&path);
        if !path.is_file() {
            bail!("manifest path {} does not exist", path.display());
        }
        return Ok(path);
    }

    let current_dir = std::env::current_dir().context("failed to read the current directory")?;
    for dir in current_dir.ancestors() {
        let candidate = dir.join("Cargo.toml");
        if candidate.is_file() {
            return Ok(candidate);
        }
    }

    Err(anyhow!(
        "could not find Cargo.toml in {} or any parent directory",
        current_dir.display()
    ))
}

fn read_metadata(cargo: &OsStr, manifest_path: &Path) -> Result<Metadata> {
    let mut command = MetadataCommand::new();
    command.cargo_path(PathBuf::from(cargo));
    command.manifest_path(manifest_path.to_path_buf());
    command.no_deps();
    command
        .exec()
        .context("failed to read cargo metadata for the current workspace")
}

fn selected_packages<'a>(
    metadata: &'a Metadata,
    manifest_path: &Path,
    workspace: bool,
) -> Result<Vec<&'a Package>> {
    if workspace {
        return Ok(metadata.workspace_packages());
    }

    let normalized = normalize(manifest_path);
    let package = metadata
        .workspace_packages()
        .into_iter()
        .find(|package| normalize(package.manifest_path.as_std_path()) == normalized)
        .with_context(|| {
            "could not determine the current package; pass `--workspace` when preparing a virtual workspace"
        })?;

    Ok(vec![package])
}

fn normalize(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn touch_packages(packages: &[&Package]) -> Result<()> {
    let now = FileTime::now();

    for package in packages {
        for target in &package.targets {
            if target
                .kind
                .iter()
                .any(|kind| matches!(kind, TargetKind::CustomBuild))
            {
                continue;
            }

            let path = target.src_path.as_std_path();
            if path.is_file() {
                #[allow(deprecated)]
                filetime::set_file_mtime(path, now)
                    .with_context(|| format!("failed to touch source file {}", path.display()))?;
            }
        }
    }

    Ok(())
}

fn cargo_clean(cargo: &OsStr, manifest_path: &Path) -> Result<()> {
    let status = Command::new(cargo)
        .arg("clean")
        .arg("--manifest-path")
        .arg(manifest_path)
        .status()
        .context("failed to run `cargo clean`")?;

    if !status.success() {
        bail!("`cargo clean` failed with status: {status}");
    }

    Ok(())
}

fn run_cargo_check(
    cargo: &OsStr,
    manifest_path: &Path,
    args: &PrepareArgs,
    capture_dir: &Path,
    config: &Config,
    database_url: &str,
) -> Result<()> {
    let mut command = Command::new(cargo);

    command
        .arg("check")
        .arg("--manifest-path")
        .arg(manifest_path);

    if args.workspace {
        command.arg("--workspace");
    }

    command.args(&args.cargo_args);

    command
        .env("WORMX_PREPARE", "1")
        .env("WORMX_OFFLINE_DIR", capture_dir)
        .env(&config.database_url_var, database_url);

    // Cargo recompiles when RUSTFLAGS changes. Forward it when present so the
    // capture build matches the user's normal build.
    if let Ok(rustflags) = std::env::var("RUSTFLAGS") {
        command.env("RUSTFLAGS", rustflags);
    }

    let status = command.status().context("failed to run `cargo check`")?;
    if !status.success() {
        bail!("`cargo check` failed with status: {status}");
    }

    Ok(())
}

fn resolve_cache_dir(
    args: &PrepareArgs,
    config: &Config,
    offline_dir: Option<&Path>,
    workspace_root: &Path,
) -> PathBuf {
    if let Some(dir) = &args.cache_dir {
        return absolutize(dir);
    }

    if let Some(dir) = offline_dir {
        return absolutize(dir);
    }

    if args.workspace {
        return workspace_root.join(".wormx");
    }

    config.cache_dir.clone()
}

fn absolutize(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|current_dir| current_dir.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

fn clean_capture_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)
        .with_context(|| format!("failed to create capture directory {}", dir.display()))?;

    for path in table_files(dir)?.into_values() {
        fs::remove_file(&path)
            .with_context(|| format!("failed to remove captured cache file {}", path.display()))?;
    }

    Ok(())
}

fn table_files(dir: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let mut files = BTreeMap::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(files),
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read {}", dir.display()));
        }
    };

    for entry in entries {
        let entry =
            entry.with_context(|| format!("failed to read an entry in {}", dir.display()))?;
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };

        if name.starts_with("table-") && name.ends_with(".json") {
            files.insert(name.to_owned(), path);
        }
    }

    Ok(files)
}

fn install_cache(capture_dir: &Path, cache_dir: &Path, dry_run: bool) -> Result<()> {
    let captured = table_files(capture_dir)?;

    if captured.is_empty() {
        eprintln!(
            "warning: no tables were captured; leaving {} unchanged",
            cache_dir.display()
        );
        return Ok(());
    }

    let existing = table_files(cache_dir)?;
    let mut added = 0;
    let mut updated = 0;
    let mut unchanged = 0;

    if !dry_run {
        fs::create_dir_all(cache_dir)
            .with_context(|| format!("failed to create cache directory {}", cache_dir.display()))?;
    }

    for (name, source) in &captured {
        let destination = cache_dir.join(name);
        let bytes = fs::read(source)
            .with_context(|| format!("failed to read captured cache file {}", source.display()))?;

        let changed = match fs::read(&destination) {
            Ok(current) => current != bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("failed to read cache file {}", destination.display())
                });
            }
        };

        if changed {
            if destination.exists() {
                updated += 1;
            } else {
                added += 1;
            }

            if !dry_run {
                write_atomic(&destination, &bytes)?;
            }
        } else {
            unchanged += 1;
        }
    }

    let mut removed = 0;
    for (name, path) in &existing {
        if !captured.contains_key(name) {
            removed += 1;
            if !dry_run {
                fs::remove_file(path).with_context(|| {
                    format!("failed to remove stale cache file {}", path.display())
                })?;
            }
        }
    }

    if dry_run {
        println!(
            "dry run: {} table(s) for {} ({} added, {} updated, {} unchanged, {} removed)",
            captured.len(),
            cache_dir.display(),
            added,
            updated,
            unchanged,
            removed
        );
    } else {
        println!(
            "prepared {} table(s) in {} ({} added, {} updated, {} removed)",
            captured.len(),
            cache_dir.display(),
            added,
            updated,
            removed
        );
    }

    Ok(())
}

fn check_cache(capture_dir: &Path, cache_dir: &Path) -> Result<()> {
    let captured = table_files(capture_dir)?;
    let existing = table_files(cache_dir)?;

    if captured.is_empty() {
        if existing.is_empty() {
            println!("prepare check passed: no tables");
            return Ok(());
        }

        bail!(
            "prepare check failed: no tables were captured, but {} contains {} cached table(s)",
            cache_dir.display(),
            existing.len()
        );
    }

    let mut missing = Vec::new();
    let mut changed = Vec::new();

    for (name, source) in &captured {
        match existing.get(name) {
            None => missing.push(name.clone()),
            Some(destination) => {
                let source_value = read_json(source)?;
                let destination_value = read_json(destination)?;
                if source_value != destination_value {
                    changed.push(name.clone());
                }
            }
        }
    }

    let extra = existing
        .keys()
        .filter(|name| !captured.contains_key(*name))
        .cloned()
        .collect::<Vec<_>>();

    if !extra.is_empty() {
        eprintln!(
            "warning: {} potentially unused cache file(s) in {}: {}",
            extra.len(),
            cache_dir.display(),
            extra.join(", ")
        );
    }

    if !missing.is_empty() || !changed.is_empty() {
        let mut details = Vec::new();
        if !missing.is_empty() {
            details.push(format!("missing: {}", missing.join(", ")));
        }
        if !changed.is_empty() {
            details.push(format!("changed: {}", changed.join(", ")));
        }
        bail!(
            "prepare check failed: {}; run `cargo wormx prepare`",
            details.join("; ")
        );
    }

    println!("prepare check passed: {} table(s)", captured.len());
    Ok(())
}

fn read_json(path: &Path) -> Result<Value> {
    let bytes =
        fs::read(path).with_context(|| format!("failed to read cache file {}", path.display()))?;
    serde_json::from_slice(&bytes)
        .with_context(|| format!("failed to parse cache file {}", path.display()))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_file_name(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("wormx-cache"),
        std::process::id()
    ));

    fs::write(&tmp, bytes)
        .with_context(|| format!("failed to write temporary cache file {}", tmp.display()))?;

    if path.exists() {
        let _ = fs::remove_file(path);
    }

    fs::rename(&tmp, path)
        .with_context(|| format!("failed to install cache file {}", path.display()))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::SystemTime;

    #[test]
    fn installs_changed_and_new_entries_and_removes_stale_ones() {
        let root = temp_dir("install");
        let capture = root.join("capture");
        let cache = root.join("cache");
        create_dir(&capture);
        create_dir(&cache);

        write_json(&capture, "table-a.json", json!({"version": 2}));
        write_json(&capture, "table-b.json", json!({"version": 1}));
        write_json(&cache, "table-a.json", json!({"version": 1}));
        write_json(&cache, "table-c.json", json!({"version": 1}));

        install_cache(&capture, &cache, false).unwrap();

        assert_eq!(
            read_json(&cache.join("table-a.json")).unwrap(),
            json!({"version": 2})
        );
        assert!(cache.join("table-b.json").is_file());
        assert!(!cache.join("table-c.json").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dry_run_does_not_write() {
        let root = temp_dir("dry-run");
        let capture = root.join("capture");
        let cache = root.join("cache");
        create_dir(&capture);
        create_dir(&cache);

        write_json(&capture, "table-a.json", json!({"version": 2}));
        write_json(&cache, "table-a.json", json!({"version": 1}));

        install_cache(&capture, &cache, true).unwrap();

        assert_eq!(
            read_json(&cache.join("table-a.json")).unwrap(),
            json!({"version": 1})
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_capture_leaves_the_cache_alone() {
        let root = temp_dir("empty");
        let capture = root.join("capture");
        let cache = root.join("cache");
        create_dir(&capture);
        create_dir(&cache);
        write_json(&cache, "table-a.json", json!({"version": 1}));

        install_cache(&capture, &cache, false).unwrap();

        assert!(cache.join("table-a.json").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn check_detects_missing_and_changed_entries() {
        let root = temp_dir("check");
        let capture = root.join("capture");
        let cache = root.join("cache");
        create_dir(&capture);
        create_dir(&cache);

        write_json(&capture, "table-a.json", json!({"version": 2}));
        write_json(&capture, "table-b.json", json!({"version": 1}));
        write_json(&cache, "table-a.json", json!({"version": 1}));

        let error = check_cache(&capture, &cache).expect_err("check should fail");
        let message = error.to_string();
        assert!(message.contains("missing"));
        assert!(message.contains("table-b.json"));
        assert!(message.contains("changed"));
        assert!(message.contains("table-a.json"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn check_accepts_matching_entries_and_ignores_extra_ones() {
        let root = temp_dir("check-ok");
        let capture = root.join("capture");
        let cache = root.join("cache");
        create_dir(&capture);
        create_dir(&cache);

        write_json(&capture, "table-a.json", json!({"version": 1}));
        write_json(&cache, "table-a.json", json!({"version": 1}));
        write_json(&cache, "table-extra.json", json!({"version": 1}));

        check_cache(&capture, &cache).unwrap();

        let _ = fs::remove_dir_all(&root);
    }

    fn temp_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "wormx-cli-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn create_dir(path: &Path) {
        fs::create_dir_all(path).unwrap();
    }

    fn write_json(dir: &Path, name: &str, value: Value) {
        fs::write(dir.join(name), serde_json::to_vec_pretty(&value).unwrap()).unwrap();
    }
}

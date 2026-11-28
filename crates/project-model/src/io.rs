use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Deserialize;
use thiserror::Error;

use crate::id::AssetId;
use crate::model::{PROJECT_SCHEMA_VERSION, Project};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Errors returned while saving or loading a CollieCut JSON project.
#[derive(Debug, Error)]
pub enum ProjectIoError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("JSON error at {path}: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("unsupported project schema version {found} (expected {expected})")]
    UnsupportedSchemaVersion { found: u32, expected: u32 },
}

/// Outcome of loading a persisted project, including moved-media recovery diagnostics.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadResult {
    pub project: Project,
    pub relocated_assets: Vec<AssetId>,
    pub missing_assets: Vec<AssetId>,
}

#[derive(Deserialize)]
struct SchemaHeader {
    schema_version: u32,
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    if let Some(s) = path.to_str() {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path
}

fn absolute_normalized(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let resolved = if let Ok(canon) = fs::canonicalize(&abs) {
        canon
    } else if let (Some(parent), Some(name)) = (abs.parent(), abs.file_name())
        && let Ok(canon_parent) = fs::canonicalize(parent)
    {
        canon_parent.join(name)
    } else {
        lexical_normalize(&abs)
    };
    strip_windows_verbatim_prefix(resolved)
}

/// Computes a `/` normalized relative path from `base_dir` to `target_path`.
pub fn compute_relative_path(base_dir: &Path, target_path: &Path) -> Option<String> {
    let base = absolute_normalized(base_dir);
    let target = absolute_normalized(target_path);

    let base_comps: Vec<Component<'_>> = base.components().collect();
    let target_comps: Vec<Component<'_>> = target.components().collect();

    // Ensure both paths share the same root/prefix (e.g., same drive on Windows).
    if base_comps.first() != target_comps.first() {
        return None;
    }

    let mut shared = 0;
    while shared < base_comps.len()
        && shared < target_comps.len()
        && base_comps[shared] == target_comps[shared]
    {
        shared += 1;
    }

    let mut parts: Vec<String> = Vec::new();
    for _ in shared..base_comps.len() {
        parts.push("..".to_string());
    }
    for comp in &target_comps[shared..] {
        parts.push(comp.as_os_str().to_string_lossy().replace('\\', "/"));
    }

    if parts.is_empty() {
        Some(".".to_string())
    } else {
        Some(parts.join("/"))
    }
}

/// Stamps normalized `/` `relative_path` values for all assets relative to `project_dir`.
pub fn stamp_relative_paths(project: &mut Project, project_dir: &Path) {
    for asset in &mut project.assets {
        asset.relative_path = compute_relative_path(project_dir, Path::new(&asset.path));
    }
}

/// Resolves moved media files using each asset's `relative_path` relative to `project_dir`.
/// Returns `(relocated_assets, missing_assets)`.
pub fn resolve_moved_media(
    project: &mut Project,
    project_dir: &Path,
) -> (Vec<AssetId>, Vec<AssetId>) {
    let base_dir = absolute_normalized(project_dir);
    let mut relocated = Vec::new();
    let mut missing = Vec::new();

    for asset in &mut project.assets {
        if Path::new(&asset.path).exists() {
            continue;
        }
        if let Some(rel) = asset.relative_path.as_deref() {
            let mut candidate = base_dir.clone();
            for segment in rel.split('/') {
                if !segment.is_empty() {
                    candidate.push(segment);
                }
            }
            let normalized = lexical_normalize(&candidate);
            if normalized.exists() {
                asset.path = normalized.to_string_lossy().into_owned();
                relocated.push(asset.id.clone());
                continue;
            }
        }
        missing.push(asset.id.clone());
    }

    (relocated, missing)
}

/// Saves `project` to `path` as pretty-printed JSON with `schema_version == 1`, stamped relative
/// paths, and an atomic sibling `.tmp` write + rename.
pub fn save_project(project: &Project, path: &Path) -> Result<(), ProjectIoError> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent).map_err(|source| ProjectIoError::Io {
        path: parent.to_path_buf(),
        source,
    })?;

    let mut to_save = project.clone();
    to_save.schema_version = PROJECT_SCHEMA_VERSION;
    stamp_relative_paths(&mut to_save, parent);

    let payload = serde_json::to_string_pretty(&to_save).map_err(|source| ProjectIoError::Json {
        path: path.to_path_buf(),
        source,
    })?;

    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project.ccut.json".to_string());
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));

    let write_res = (|| -> Result<(), std::io::Error> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(payload.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(source) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(ProjectIoError::Io {
            path: tmp_path,
            source,
        });
    }

    if let Err(source) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(ProjectIoError::Io {
            path: path.to_path_buf(),
            source,
        });
    }

    Ok(())
}

/// Loads a persisted JSON project, validating `schema_version == 1` and resolving moved media via
/// `relative_path`.
pub fn load_project(path: &Path) -> Result<LoadResult, ProjectIoError> {
    let raw = fs::read_to_string(path).map_err(|source| ProjectIoError::Io {
        path: path.to_path_buf(),
        source,
    })?;

    let header: SchemaHeader =
        serde_json::from_str(&raw).map_err(|source| ProjectIoError::Json {
            path: path.to_path_buf(),
            source,
        })?;
    if header.schema_version != PROJECT_SCHEMA_VERSION {
        return Err(ProjectIoError::UnsupportedSchemaVersion {
            found: header.schema_version,
            expected: PROJECT_SCHEMA_VERSION,
        });
    }

    let mut project: Project =
        serde_json::from_str(&raw).map_err(|source| ProjectIoError::Json {
            path: path.to_path_buf(),
            source,
        })?;

    let project_dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let (relocated_assets, missing_assets) = resolve_moved_media(&mut project, project_dir);

    Ok(LoadResult {
        project,
        relocated_assets,
        missing_assets,
    })
}

#[cfg(test)]
mod tests {
    use super::strip_windows_verbatim_prefix;
    use std::path::PathBuf;

    #[test]
    fn strips_windows_verbatim_disk_and_unc_prefixes() {
        assert_eq!(
            strip_windows_verbatim_prefix(PathBuf::from(r"\\?\C:\Users\edit\clip.mp4")),
            PathBuf::from(r"C:\Users\edit\clip.mp4")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(PathBuf::from(r"\\?\UNC\nas\media\clip.mp4")),
            PathBuf::from(r"\\nas\media\clip.mp4")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(PathBuf::from("/tmp/clip.mp4")),
            PathBuf::from("/tmp/clip.mp4")
        );
    }
}

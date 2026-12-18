use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mcp_server::{
    AssetLibraryStore, AssetMemoryUpdate, LibrarySearchQuery, default_library_db_path,
    effective_library_dir_readonly, normalize_library_path,
};
use media_analyzer::fast_content_hash;
use media_engine::probe_media;
use project_model::io::compute_relative_path;
use project_model::time::{MICROS_PER_SEC, Micros};
use project_model::{AssetId, ClipId, ClipKind, DelogoRegion, MediaAsset, MediaKind, Project};
use tracing::warn;

use crate::i18n::{Lang, TextKey, tr};
use crate::state::EditorState;

const MISSING_ASSETS_CACHE_TTL: Duration = Duration::from_secs(1);
const MAX_RELINK_SCAN_DEPTH: usize = 10;
const MAX_RELINK_SCAN_FILES: usize = 20_000;

/// Summary returned by [`EditorState::relink_missing_assets`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RelinkReport {
    pub relinked: usize,
    pub still_missing: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MediaBinMode {
    #[default]
    Project,
    Library,
}

/// Resolves an existing on-disk file path for `asset`, checking `project_dir.join(&asset.path)`
/// (first when relative), `asset.path` directly, and `project_dir.join(&asset.relative_path)`.
pub fn resolve_existing_asset_path(
    asset: &MediaAsset,
    project_dir: Option<&Path>,
) -> Option<PathBuf> {
    let raw = asset.path.trim();
    if !raw.is_empty() {
        let p = Path::new(raw);
        if !p.is_absolute()
            && let Some(dir) = project_dir
        {
            let joined = dir.join(p);
            if joined.is_file() {
                return Some(joined);
            }
        }
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }
    if let Some(rel) = asset.relative_path.as_deref() {
        let rel = rel.trim();
        if !rel.is_empty()
            && let Some(dir) = project_dir
        {
            let mut candidate = dir.to_path_buf();
            for segment in rel.split('/') {
                if !segment.is_empty() {
                    candidate.push(segment);
                }
            }
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Returns `true` when a disk-backed `MediaAsset` cannot be located at its resolved path.
/// Virtual/empty-path assets are never flagged as missing.
pub fn is_asset_missing_on_disk(asset: &MediaAsset, project_dir: Option<&Path>) -> bool {
    let has_path = !asset.path.trim().is_empty();
    let has_rel = asset
        .relative_path
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    if !has_path && !has_rel {
        return false;
    }
    resolve_existing_asset_path(asset, project_dir).is_none()
}

fn infer_media_kind_from_extension(path: &Path) -> Option<MediaKind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "mp4" | "mov" | "mkv" | "webm" | "m4v" | "avi" | "mxf" => Some(MediaKind::Video),
        "jpg" | "jpeg" | "png" | "webp" | "svg" | "svgz" | "bmp" | "tif" | "tiff" => {
            Some(MediaKind::Image)
        }
        "wav" | "mp3" | "m4a" | "aac" | "flac" | "ogg" | "opus" => Some(MediaKind::Audio),
        _ => None,
    }
}

fn library_kind_matches(media_kind_str: &str, expected: MediaKind) -> bool {
    match expected {
        MediaKind::Video => media_kind_str.eq_ignore_ascii_case("video"),
        MediaKind::Audio => media_kind_str.eq_ignore_ascii_case("audio"),
        MediaKind::Image => media_kind_str.eq_ignore_ascii_case("image"),
    }
}

fn should_skip_relink_dir(name: &str) -> bool {
    name.starts_with('.')
        || name.eq_ignore_ascii_case("node_modules")
        || name.eq_ignore_ascii_case("target")
}

fn collect_relink_candidates(dir: &Path, depth: usize, out: &mut Vec<(PathBuf, MediaKind)>) {
    if depth > MAX_RELINK_SCAN_DEPTH || out.len() >= MAX_RELINK_SCAN_FILES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        if out.len() >= MAX_RELINK_SCAN_FILES {
            break;
        }
        let file_name = entry.file_name();
        let name_str = file_name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            if !should_skip_relink_dir(&name_str) && depth < MAX_RELINK_SCAN_DEPTH {
                subdirs.push(path);
            }
        } else if (ft.is_file() || (ft.is_symlink() && path.is_file()))
            && let Some(kind) = infer_media_kind_from_extension(&path)
        {
            out.push((path, kind));
        }
    }
    subdirs.sort();
    for sub in subdirs {
        if out.len() >= MAX_RELINK_SCAN_FILES {
            break;
        }
        collect_relink_candidates(&sub, depth + 1, out);
    }
}

struct RelinkCandidate {
    path: PathBuf,
    exact_case_name: bool,
    duration_us: Option<Micros>,
}

fn select_unambiguous_candidate(
    asset: &MediaAsset,
    candidates: Vec<RelinkCandidate>,
) -> Option<PathBuf> {
    if candidates.is_empty() {
        return None;
    }

    let check_duration = asset.kind != MediaKind::Image && asset.duration_us > 0;
    let tol = (asset.duration_us / 10).max(1_000_000);
    let hard_mismatch = (asset.duration_us / 2).max(2_000_000);

    let pick_unique = |mut pool: Vec<RelinkCandidate>| -> Option<PathBuf> {
        if pool.is_empty() {
            return None;
        }
        let exact: Vec<RelinkCandidate> = pool
            .iter()
            .filter(|c| c.exact_case_name)
            .map(|c| RelinkCandidate {
                path: c.path.clone(),
                exact_case_name: c.exact_case_name,
                duration_us: c.duration_us,
            })
            .collect();
        if !exact.is_empty() {
            pool = exact;
        }
        if pool.len() == 1 {
            return Some(pool.remove(0).path);
        }
        // Multiple candidates with identical name: accept only if all share identical content hash.
        let mut first_hash: Option<String> = None;
        for cand in &pool {
            let Ok(h) = fast_content_hash(&cand.path) else {
                return None;
            };
            match &first_hash {
                None => first_hash = Some(h),
                Some(prev) if prev != &h => return None,
                Some(_) => {}
            }
        }
        pool.sort_by(|a, b| a.path.cmp(&b.path));
        Some(pool.remove(0).path)
    };

    if check_duration {
        let mut verified = Vec::new();
        let mut unknown_dur = Vec::new();

        for mut cand in candidates {
            let dur = cand.duration_us.or_else(|| {
                probe_media(&cand.path)
                    .ok()
                    .map(|info| info.duration_us)
                    .filter(|&d| d > 0)
            });
            cand.duration_us = dur;
            match dur {
                Some(d) if (d - asset.duration_us).abs() <= tol => verified.push(cand),
                Some(d) if (d - asset.duration_us).abs() > hard_mismatch => {}
                Some(_) => unknown_dur.push(cand),
                None => unknown_dur.push(cand),
            }
        }

        if !verified.is_empty() {
            // If exact-case subset exists, narrow first; if one is strictly closest in duration, pick it.
            let exact: Vec<RelinkCandidate> = verified
                .iter()
                .filter(|c| c.exact_case_name)
                .map(|c| RelinkCandidate {
                    path: c.path.clone(),
                    exact_case_name: c.exact_case_name,
                    duration_us: c.duration_us,
                })
                .collect();
            let mut pool = if !exact.is_empty() { exact } else { verified };
            if pool.len() == 1 {
                return Some(pool.remove(0).path);
            }
            pool.sort_by_key(|c| {
                (
                    (c.duration_us.unwrap_or(0) - asset.duration_us).abs(),
                    c.path.clone(),
                )
            });
            let best_diff = (pool[0].duration_us.unwrap_or(0) - asset.duration_us).abs();
            let second_diff = (pool[1].duration_us.unwrap_or(0) - asset.duration_us).abs();
            if best_diff < second_diff {
                return Some(pool.remove(0).path);
            }
            return pick_unique(pool);
        }

        return pick_unique(unknown_dur);
    }

    pick_unique(candidates)
}

impl EditorState {
    /// Resolves the effective global asset library directory without creating an empty SQLite DB
    /// if none exists yet.
    pub fn effective_library_dir_readonly() -> PathBuf {
        effective_library_dir_readonly()
    }

    /// Reloads the cached Global Asset Library items and default directory from SQLite once.
    ///
    /// Never creates an empty SQLite file when no library DB exists yet; callers should only
    /// invoke this when `library_needs_reload` or `!library_loaded_once` is set (never on every
    /// 60fps egui frame).
    pub fn reload_library_cache(&mut self) {
        if !default_library_db_path().is_file() {
            self.library_default_dir = Self::effective_library_dir_readonly()
                .display()
                .to_string();
            self.library_items.clear();
            self.library_needs_reload = false;
            self.library_loaded_once = true;
            return;
        }

        match AssetLibraryStore::open_default() {
            Ok(store) => {
                if let Ok((dir, _)) = store.effective_default_dir() {
                    self.library_default_dir = dir.display().to_string();
                } else {
                    self.library_default_dir = Self::effective_library_dir_readonly()
                        .display()
                        .to_string();
                }
                let q = self.library_search.trim();
                let query = LibrarySearchQuery {
                    query: (!q.is_empty()).then(|| q.to_string()),
                    orientation: self.library_orientation_filter.clone(),
                    has_delogo: self.library_has_delogo_only,
                    limit: 100,
                    ..Default::default()
                };
                match store.search(&query) {
                    Ok(items) => self.library_items = items,
                    Err(err) => {
                        warn!(error = %err, "failed to search global asset library");
                        self.library_items.clear();
                    }
                }
            }
            Err(err) => {
                warn!(error = %err, "failed to open global asset library");
                self.library_default_dir = Self::effective_library_dir_readonly()
                    .display()
                    .to_string();
                self.library_items.clear();
            }
        }
        self.library_needs_reload = false;
        self.library_loaded_once = true;
    }

    /// Persists the active Delogo region(s) of `clip_id` into the global asset library's
    /// path-independent `asset_memory` table (preserving existing tags, notes, and ranges).
    pub fn save_clip_delogo_to_library(&mut self, clip_id: &ClipId) -> Result<usize, String> {
        let (asset_name, asset_path, regions) = {
            let project = self.active_project();
            let clip = project
                .clip(clip_id)
                .ok_or_else(|| "clip not found".to_string())?;
            let regions = clip
                .effects
                .map(|fx| fx.all_delogos())
                .unwrap_or_default();
            if regions.is_empty() {
                return Err("clip has no active Delogo regions".to_string());
            }
            let asset_id = clip
                .asset_id
                .as_ref()
                .ok_or_else(|| "clip is not backed by a media asset".to_string())?;
            let asset = project
                .asset(asset_id)
                .ok_or_else(|| "media asset not found".to_string())?;
            (asset.name.clone(), PathBuf::from(&asset.path), regions)
        };

        let store = AssetLibraryStore::open_default().map_err(|e| e.to_string())?;
        let count = regions.len();
        store
            .remember_asset(
                &asset_path,
                &AssetMemoryUpdate {
                    delogos: Some(regions),
                    ..Default::default()
                },
            )
            .map_err(|e| e.to_string())?;

        self.library_needs_reload = true;
        self.status_message = Some(match self.lang {
            Lang::ZhCn => format!(
                "{}：{asset_name}（{count} 处区域）",
                tr(self.lang, TextKey::DelogoSavedToLibraryStatus)
            ),
            Lang::En => format!(
                "{}: {asset_name} ({count} region(s))",
                tr(self.lang, TextKey::DelogoSavedToLibraryStatus)
            ),
        });
        Ok(count)
    }

    /// Returns the cached set of project [`AssetId`]s whose resolved media paths are currently
    /// missing on disk, refreshing whenever `live_revision` changes or every 1 second.
    pub fn missing_asset_ids(&mut self) -> &HashSet<AssetId> {
        let rev = self.live_revision();
        let stale = self.missing_assets_cache_rev != rev
            || self
                .missing_assets_checked_at
                .is_none_or(|t| t.elapsed() >= MISSING_ASSETS_CACHE_TTL);
        if stale {
            let project_dir = self.project_dir().map(Path::to_path_buf);
            let missing: HashSet<AssetId> = self
                .active_project()
                .assets
                .iter()
                .filter(|asset| is_asset_missing_on_disk(asset, project_dir.as_deref()))
                .map(|asset| asset.id.clone())
                .collect();
            self.missing_assets_cache = missing;
            self.missing_assets_cache_rev = rev;
            self.missing_assets_checked_at = Some(Instant::now());
        }
        &self.missing_assets_cache
    }

    /// Attempts to relink all missing project media assets from the Global Asset Library
    /// (`AssetLibraryStore`) and an optional user-selected directory (`extra_search_dir`).
    ///
    /// Guarantees:
    /// - Never modifies assets whose resolved paths already exist on disk.
    /// - Prioritizes exact `fast_content_hash` matches before filename + media-kind + duration fallback.
    /// - Commits all path updates in **1 single atomic Undo step**.
    /// - Invalidates and reloads runtime audio/waveform/thumbnail caches for relinked assets.
    pub fn relink_missing_assets(&mut self, extra_search_dir: Option<&Path>) -> RelinkReport {
        let project_dir = self.project_dir().map(Path::to_path_buf);
        let missing_assets: Vec<MediaAsset> = self
            .active_project()
            .assets
            .iter()
            .filter(|asset| is_asset_missing_on_disk(asset, project_dir.as_deref()))
            .cloned()
            .collect();

        if missing_assets.is_empty() {
            self.invalidate_missing_assets_cache();
            self.status_message = Some(match self.lang {
                Lang::ZhCn => "所有项目素材均在线，无需重连".to_string(),
                Lang::En => "All project media files are online".to_string(),
            });
            return RelinkReport::default();
        }

        let store = if default_library_db_path().is_file() {
            AssetLibraryStore::open_default().ok()
        } else {
            None
        };

        // Pre-scan optional user-selected directory once (bounded depth & file count).
        let mut dir_candidates: Vec<(PathBuf, MediaKind)> = Vec::new();
        let mut dir_by_lower_name: HashMap<String, Vec<(PathBuf, MediaKind)>> = HashMap::new();
        if let Some(search_dir) = extra_search_dir
            && search_dir.is_dir()
        {
            collect_relink_candidates(search_dir, 0, &mut dir_candidates);
            for (path, kind) in &dir_candidates {
                if let Some(fname) = path.file_name().and_then(|s| s.to_str()) {
                    dir_by_lower_name
                        .entry(fname.to_lowercase())
                        .or_default()
                        .push((path.clone(), *kind));
                }
            }
        }

        // Lazy hash index over `dir_candidates` (computed only if a missing asset has a known hash).
        let mut dir_hashes_computed = false;
        let mut dir_by_hash: HashMap<String, Vec<(PathBuf, MediaKind)>> = HashMap::new();

        let mut updates: Vec<(AssetId, PathBuf, Option<String>)> = Vec::new();
        let mut claimed_priority2_paths: HashSet<PathBuf> = HashSet::new();

        for asset in &missing_assets {
            let mut matched_path: Option<PathBuf> = None;

            // Priority 1: Exact `fast_content_hash` match (via previously indexed library path).
            let expected_hash = store
                .as_ref()
                .and_then(|s| {
                    let raw_path = Path::new(&asset.path);
                    let rel_asset_hash = (!raw_path.is_absolute())
                        .then(|| project_dir.as_deref().map(|dir| dir.join(raw_path)))
                        .flatten()
                        .and_then(|joined| s.lookup_content_hash_by_path(&joined).ok().flatten());
                    rel_asset_hash
                        .or_else(|| s.lookup_content_hash_by_path(raw_path).ok().flatten())
                        .or_else(|| {
                            let rel = asset.relative_path.as_deref()?;
                            let dir = project_dir.as_deref()?;
                            let mut p = dir.to_path_buf();
                            for seg in rel.split('/') {
                                if !seg.is_empty() {
                                    p.push(seg);
                                }
                            }
                            s.lookup_content_hash_by_path(&p).ok().flatten()
                        })
                })
                .filter(|h| !h.trim().is_empty());

            if let Some(ref hash) = expected_hash {
                // 1a. Live existing file in AssetLibraryStore with exact content_hash.
                if let Some(ref s) = store
                    && let Ok(items) = s.find_items_by_hash(hash)
                    && let Some(hit) = items.into_iter().find(|item| {
                        library_kind_matches(&item.media_kind, asset.kind)
                            && Path::new(&item.path).is_file()
                    })
                {
                    matched_path = Some(PathBuf::from(hit.path));
                }

                // 1b. Exact content_hash match inside `extra_search_dir`.
                if matched_path.is_none() && !dir_candidates.is_empty() {
                    if !dir_hashes_computed {
                        dir_hashes_computed = true;
                        for (cand_path, cand_kind) in &dir_candidates {
                            if let Ok(h) = fast_content_hash(cand_path) {
                                dir_by_hash
                                    .entry(h)
                                    .or_default()
                                    .push((cand_path.clone(), *cand_kind));
                            }
                        }
                    }
                    if let Some(hits) = dir_by_hash.get(hash)
                        && let Some((hit_path, _)) = hits
                            .iter()
                            .find(|(p, k)| *k == asset.kind && p.is_file())
                    {
                        matched_path = Some(hit_path.clone());
                    }
                }
            }

            // Priority 2: Filename + compatible media kind + duration match fallback.
            // Strictly gated on `expected_hash.is_none()`: when a known content hash exists in
            // AssetLibraryStore, Priority 1a + 1b already exhaustively checked all live library
            // rows and `extra_search_dir` files against it, so falling back to filename matching
            // would silently relink a different-content file that merely shares the same name.
            if matched_path.is_none() && expected_hash.is_none() {
                let mut target_names: Vec<String> = Vec::new();
                if let Some(fname) = Path::new(&asset.path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.trim().is_empty())
                {
                    target_names.push(fname.to_string());
                }
                let asset_name_trimmed = asset.name.trim();
                if !asset_name_trimmed.is_empty()
                    && !target_names
                        .iter()
                        .any(|n| n.eq_ignore_ascii_case(asset_name_trimmed))
                {
                    target_names.push(asset_name_trimmed.to_string());
                }

                // 2a. When the user explicitly selected `extra_search_dir`, evaluate its candidates
                // first so a matching file inside the chosen folder isn't invalidated by an
                // unrelated same-named file sitting in the global library.
                if extra_search_dir.is_some() {
                    let mut seen_dir_norm: HashSet<PathBuf> = HashSet::new();
                    let mut dir_pool: Vec<RelinkCandidate> = Vec::new();
                    for target_name in &target_names {
                        let target_lower = target_name.to_lowercase();
                        if let Some(entries) = dir_by_lower_name.get(&target_lower) {
                            for (cand_path, cand_kind) in entries {
                                if *cand_kind != asset.kind || !cand_path.is_file() {
                                    continue;
                                }
                                let norm = normalize_library_path(cand_path);
                                if claimed_priority2_paths.contains(&norm) {
                                    continue;
                                }
                                if seen_dir_norm.insert(norm.clone()) {
                                    let exact_case = cand_path
                                        .file_name()
                                        .and_then(|s| s.to_str())
                                        .is_some_and(|n| n == target_name);
                                    dir_pool.push(RelinkCandidate {
                                        path: norm,
                                        exact_case_name: exact_case,
                                        duration_us: None,
                                    });
                                }
                            }
                        }
                    }
                    matched_path = select_unambiguous_candidate(asset, dir_pool);
                }

                // 2b. Fall back to live candidates from `AssetLibraryStore` only if `extra_search_dir`
                // yielded no unambiguous match.
                if matched_path.is_none()
                    && let Some(ref s) = store
                {
                    let mut seen_lib_norm: HashSet<PathBuf> = HashSet::new();
                    let mut lib_pool: Vec<RelinkCandidate> = Vec::new();
                    for target_name in &target_names {
                        if let Ok(items) = s.find_items_by_name(target_name) {
                            for item in items {
                                if !library_kind_matches(&item.media_kind, asset.kind) {
                                    continue;
                                }
                                let cand_path = PathBuf::from(&item.path);
                                if !cand_path.is_file() {
                                    continue;
                                }
                                let norm = normalize_library_path(&cand_path);
                                if claimed_priority2_paths.contains(&norm) {
                                    continue;
                                }
                                if seen_lib_norm.insert(norm.clone()) {
                                    let exact_case = item.name == *target_name;
                                    let dur_us = if item.duration_sec > 0.0 {
                                        Some(
                                            (item.duration_sec * (MICROS_PER_SEC as f64)).round()
                                                as Micros,
                                        )
                                    } else {
                                        None
                                    };
                                    lib_pool.push(RelinkCandidate {
                                        path: norm,
                                        exact_case_name: exact_case,
                                        duration_us: dur_us,
                                    });
                                }
                            }
                        }
                    }
                    matched_path = select_unambiguous_candidate(asset, lib_pool);
                }

                if let Some(ref p) = matched_path {
                    claimed_priority2_paths.insert(normalize_library_path(p));
                }
            }

            if let Some(new_path) = matched_path {
                let norm = normalize_library_path(&new_path);
                let new_rel = project_dir
                    .as_deref()
                    .and_then(|dir| compute_relative_path(dir, &norm));
                updates.push((asset.id.clone(), norm, new_rel));
            }
        }

        let relinked = updates.len();
        let still_missing = missing_assets.len().saturating_sub(relinked);

        if relinked > 0 {
            let updates_for_edit = updates.clone();
            self.commit_edit("Relink Missing Media", |p| {
                for (aid, new_path, new_rel) in updates_for_edit {
                    if let Some(asset) = p.assets.iter_mut().find(|a| a.id == aid) {
                        asset.path = new_path.to_string_lossy().into_owned();
                        asset.relative_path = new_rel;
                    }
                }
            });

            // Invalidate & reload runtime caches for every relinked asset.
            let reloaded_assets: Vec<MediaAsset> = updates
                .iter()
                .filter_map(|(aid, _, _)| self.active_project().asset(aid).cloned())
                .collect();
            for asset in &reloaded_assets {
                self.evict_asset_runtime_caches(&asset.id);
                self.asset_cache.load_asset_extras(asset);
            }
            self.bump_asset_paths_revision();

            // Best-effort upsert relinked files into AssetLibraryStore if DB exists.
            if let Some(ref s) = store {
                for (_, new_path, _) in &updates {
                    let _ = s.index_single_file(new_path, true);
                }
                self.library_needs_reload = true;
            }
        }

        self.invalidate_missing_assets_cache();
        self.status_message = Some(match (self.lang, relinked, still_missing) {
            (Lang::ZhCn, r, 0) if r > 0 => format!("已重连 {r} 个离线素材"),
            (Lang::En, r, 0) if r > 0 => format!("Relinked {r} missing asset(s)"),
            (Lang::ZhCn, r, m) if r > 0 => format!("已重连 {r} 个素材，仍有 {m} 个离线"),
            (Lang::En, r, m) if r > 0 => format!("Relinked {r} asset(s); {m} still missing"),
            (Lang::ZhCn, _, m) => format!("未找到匹配文件，仍有 {m} 个素材离线"),
            (Lang::En, _, m) => format!("No matching files found; {m} asset(s) still missing"),
        });

        RelinkReport {
            relinked,
            still_missing,
        }
    }
}

/// Best-effort lookup of remembered `delogos` for a visual project asset by `fast_content_hash`.
///
/// Never creates a SQLite file when the global library DB does not exist yet, and never fails
/// timeline editing if the DB or source file is temporarily unavailable.
pub(crate) fn lookup_remembered_delogos_for_asset(
    project: &Project,
    asset_id: &AssetId,
) -> Vec<DelogoRegion> {
    let Some(asset) = project.asset(asset_id) else {
        return Vec::new();
    };
    if !matches!(asset.kind, MediaKind::Video | MediaKind::Image) {
        return Vec::new();
    }
    if !default_library_db_path().is_file() {
        return Vec::new();
    }
    let Ok(store) = AssetLibraryStore::open_default() else {
        return Vec::new();
    };
    match store.lookup_memory_by_path(Path::new(&asset.path)) {
        Ok(Some(mem)) if !mem.delogos.is_empty() => mem.delogos,
        _ => Vec::new(),
    }
}

/// Applies inherited Delogo regions to newly inserted visual clips inside the same atomic mutation.
pub(crate) fn apply_inherited_delogos_to_clips(
    project: &mut Project,
    clip_ids: &[ClipId],
    delogos: &[DelogoRegion],
) {
    if delogos.is_empty() {
        return;
    }
    for cid in clip_ids {
        if let Some(clip) = project.clip_mut(cid)
            && matches!(clip.kind, ClipKind::Video | ClipKind::Image)
        {
            let mut fx = clip.effects.unwrap_or_default();
            if fx.all_delogos().is_empty() {
                fx.set_delogos(delogos);
                clip.effects = (!fx.is_identity()).then_some(fx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use project_model::MediaAsset;
    use project_model::time::FrameRate;

    #[test]
    fn gui_append_and_insert_asset_inherit_remembered_delogos_atomically() {
        let _lock = crate::LIB_ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let prev_db = std::env::var_os(mcp_server::ENV_LIBRARY_DB);
        let prev_dir = std::env::var_os(mcp_server::ENV_LIBRARY_DIR);

        let tmp_dir = std::env::temp_dir().join(format!(
            "colliecut_gui_delogo_inherit_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let db_path = tmp_dir.join("asset_library.sqlite");
        let media_file = tmp_dir.join("zen_clip.mp4");
        std::fs::write(&media_file, b"synthetic-zen-footage-payload-for-hash-0123456789").unwrap();

        unsafe {
            std::env::set_var(mcp_server::ENV_LIBRARY_DB, &db_path);
            std::env::set_var(mcp_server::ENV_LIBRARY_DIR, &tmp_dir);
        }

        let r1 = project_model::DelogoRegion {
            x: 0.80,
            y: 0.03,
            w: 0.16,
            h: 0.08,
            mode: project_model::DelogoMode::EdgeInpaint,
            feather: 0.01,
            ..project_model::DelogoRegion::default()
        };
        let r2 = project_model::DelogoRegion {
            x: 0.02,
            y: 0.02,
            w: 0.14,
            h: 0.07,
            mode: project_model::DelogoMode::SoftBlur,
            feather: 0.015,
            ..project_model::DelogoRegion::default()
        };

        let store = mcp_server::AssetLibraryStore::open_default().unwrap();
        store
            .remember_asset(
                &media_file,
                &mcp_server::AssetMemoryUpdate {
                    tags: Some(vec!["禅意".to_string()]),
                    notes: Some("keep me".to_string()),
                    delogos: Some(vec![r1, r2]),
                    ..Default::default()
                },
            )
            .unwrap();

        let mut state = EditorState::new();
        let asset = MediaAsset {
            id: AssetId::new(),
            path: media_file.to_string_lossy().into_owned(),
            relative_path: None,
            name: "zen_clip.mp4".to_string(),
            kind: MediaKind::Video,
            duration_us: 4_000_000,
            width: 1920,
            height: 1080,
            fps: FrameRate { num: 30, den: 1 },
            has_audio: true,
        };
        let asset_id = asset.id.clone();
        state.commit_edit("Register Asset", |p| {
            p.assets.push(asset);
        });

        // 1. Append asset to timeline -> video clip inherits both delogos in 1 atomic Undo step
        let appended = state.append_asset_to_timeline(&asset_id);
        assert!(!appended.is_empty());
        let video_clip = appended
            .iter()
            .filter_map(|cid| state.active_project().clip(cid))
            .find(|c| c.kind == project_model::ClipKind::Video)
            .expect("appended video clip");
        let inherited = video_clip
            .effects
            .expect("inherited effects should be Some")
            .all_delogos();
        assert_eq!(inherited.len(), 2);
        assert!((inherited[0].x - 0.80).abs() < 1e-5);
        assert!((inherited[1].x - 0.02).abs() < 1e-5);
        assert_eq!(inherited[1].mode, project_model::DelogoMode::SoftBlur);

        // Linked audio clip must NOT get delogos
        for audio_clip in appended
            .iter()
            .filter_map(|cid| state.active_project().clip(cid))
            .filter(|c| c.kind == project_model::ClipKind::Audio)
        {
            assert!(audio_clip.effects.is_none());
        }

        // 1 single Undo cleanly removes the appended clip(s)
        assert!(state.undo());
        assert!(state.active_project().clips.is_empty());

        // 2. Insert asset on track (drag-and-drop path) -> also inherits both delogos atomically
        let v1 = state.active_project().video_tracks[0].id.clone();
        let inserted = state.insert_asset_on_track(&asset_id, Some(&v1), 1_000_000);
        let inserted_vid = inserted
            .iter()
            .filter_map(|cid| state.active_project().clip(cid))
            .find(|c| c.kind == project_model::ClipKind::Video)
            .expect("inserted video clip");
        let inherited_ins = inserted_vid
            .effects
            .expect("inserted clip should inherit delogos")
            .all_delogos();
        assert_eq!(inherited_ins.len(), 2);
        let vid_clip_id = inserted_vid.id.clone();

        // 3. Save Delogo to Library updates delogos while preserving existing tags & notes
        let updated_r = project_model::DelogoRegion {
            x: 0.72,
            y: 0.85,
            w: 0.22,
            h: 0.10,
            mode: project_model::DelogoMode::Mosaic,
            feather: 0.02,
            ..project_model::DelogoRegion::default()
        };
        state.commit_edit("Update Delogo", |p| {
            if let Some(c) = p.clip_mut(&vid_clip_id) {
                let mut fx = c.effects.unwrap_or_default();
                fx.set_delogos(&[updated_r]);
                c.effects = Some(fx);
            }
        });
        let saved_count = state
            .save_clip_delogo_to_library(&vid_clip_id)
            .expect("save_clip_delogo_to_library should succeed");
        assert_eq!(saved_count, 1);
        assert!(state.library_needs_reload);

        let mem = store
            .lookup_memory_by_path(&media_file)
            .unwrap()
            .expect("memory should persist");
        assert_eq!(mem.delogos.len(), 1);
        assert!((mem.delogos[0].x - 0.72).abs() < 1e-5);
        assert_eq!(mem.delogos[0].mode, project_model::DelogoMode::Mosaic);
        assert_eq!(mem.mood_tags, vec!["禅意".to_string()]);
        assert_eq!(mem.notes, "keep me");

        // Restore env & cleanup
        unsafe {
            match prev_db {
                Some(v) => std::env::set_var(mcp_server::ENV_LIBRARY_DB, v),
                None => std::env::remove_var(mcp_server::ENV_LIBRARY_DB),
            }
            match prev_dir {
                Some(v) => std::env::set_var(mcp_server::ENV_LIBRARY_DIR, v),
                None => std::env::remove_var(mcp_server::ENV_LIBRARY_DIR),
            }
        }
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn reload_library_cache_without_db_does_not_create_empty_sqlite_file() {
        let _lock = crate::LIB_ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let prev_db = std::env::var_os(mcp_server::ENV_LIBRARY_DB);
        let prev_dir = std::env::var_os(mcp_server::ENV_LIBRARY_DIR);

        let tmp_dir = std::env::temp_dir().join(format!(
            "colliecut_gui_lib_no_db_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let db_path = tmp_dir.join("never_created.sqlite");
        let custom_dir = tmp_dir.join("CustomLib");

        unsafe {
            std::env::set_var(mcp_server::ENV_LIBRARY_DB, &db_path);
            std::env::set_var(mcp_server::ENV_LIBRARY_DIR, &custom_dir);
        }

        let mut state = EditorState::new();
        state.reload_library_cache();

        assert!(state.library_loaded_once);
        assert!(!state.library_needs_reload);
        assert!(state.library_items.is_empty());
        assert_eq!(
            state.library_default_dir,
            mcp_server::normalize_library_path(&custom_dir)
                .display()
                .to_string()
        );
        assert!(
            !db_path.exists(),
            "reading Library tab must not prematurely create an empty SQLite file"
        );

        unsafe {
            match prev_db {
                Some(v) => std::env::set_var(mcp_server::ENV_LIBRARY_DB, v),
                None => std::env::remove_var(mcp_server::ENV_LIBRARY_DB),
            }
            match prev_dir {
                Some(v) => std::env::set_var(mcp_server::ENV_LIBRARY_DIR, v),
                None => std::env::remove_var(mcp_server::ENV_LIBRARY_DIR),
            }
        }
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    fn write_test_wav(path: &Path, sample_rate: u32, frames: usize, freq_hz: f32) {
        let num_channels: u16 = 1;
        let bits_per_sample: u16 = 16;
        let byte_rate = sample_rate * u32::from(num_channels) * u32::from(bits_per_sample / 8);
        let block_align = num_channels * (bits_per_sample / 8);
        let data_bytes = (frames * usize::from(block_align)) as u32;
        let riff_size = 36 + data_bytes;

        let mut buf = Vec::with_capacity(44 + data_bytes as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&riff_size.to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&num_channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&byte_rate.to_le_bytes());
        buf.extend_from_slice(&block_align.to_le_bytes());
        buf.extend_from_slice(&bits_per_sample.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..frames {
            let t = (i as f32) / (sample_rate as f32);
            let s = (2.0 * std::f32::consts::PI * freq_hz * t).sin();
            let q = (s * 16000.0).round() as i16;
            buf.extend_from_slice(&q.to_le_bytes());
        }
        std::fs::write(path, buf).unwrap();
    }

    #[test]
    fn relink_missing_assets_recovers_moved_file_from_folder_and_library_atomically() {
        let _lock = crate::LIB_ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let prev_db = std::env::var_os(mcp_server::ENV_LIBRARY_DB);
        let prev_dir = std::env::var_os(mcp_server::ENV_LIBRARY_DIR);

        let tmp_dir = std::env::temp_dir().join(format!(
            "colliecut_relink_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let old_dir = tmp_dir.join("old_media");
        let lib_dir = tmp_dir.join("library_root");
        let search_dir = tmp_dir.join("recovered_drive");
        let nested_dir = search_dir.join("take_02");
        let proj_dir = tmp_dir.join("project_folder");
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::create_dir_all(&lib_dir).unwrap();
        std::fs::create_dir_all(&nested_dir).unwrap();
        std::fs::create_dir_all(&proj_dir).unwrap();

        let db_path = tmp_dir.join("asset_library.sqlite");
        unsafe {
            std::env::set_var(mcp_server::ENV_LIBRARY_DB, &db_path);
            std::env::set_var(mcp_server::ENV_LIBRARY_DIR, &lib_dir);
        }

        // 1. Live untouched file (stays in place)
        let live_wav = old_dir.join("live_bgm.wav");
        write_test_wav(&live_wav, 48_000, 48_000, 220.0);

        // 2. File indexed in AssetLibraryStore at old path, then moved + renamed into library root
        let lib_old_wav = old_dir.join("voice_take1.wav");
        write_test_wav(&lib_old_wav, 48_000, 48_000, 440.0);
        let store = mcp_server::AssetLibraryStore::open_default().unwrap();
        store.index_single_file(&lib_old_wav, true).unwrap();

        let lib_new_wav = lib_dir.join("voice_take1_archived_renamed.wav");
        std::fs::rename(&lib_old_wav, &lib_new_wav).unwrap();
        store.index_single_file(&lib_new_wav, true).unwrap();

        // 3. File NEVER indexed in library, moved into nested folder under `search_dir`
        let folder_old_wav = old_dir.join("sfx_chime.wav");
        write_test_wav(&folder_old_wav, 48_000, 24_000, 880.0);
        let folder_new_wav = nested_dir.join("sfx_chime.wav");
        std::fs::rename(&folder_old_wav, &folder_new_wav).unwrap();

        // 4. Valid relative-path asset inside project_folder (must NOT be treated as missing!)
        let rel_wav = proj_dir.join("local_rel.wav");
        write_test_wav(&rel_wav, 48_000, 24_000, 330.0);

        // 5. Truly deleted file (cannot be found anywhere)
        let gone_wav = old_dir.join("deleted_forever.wav");

        let mut state = EditorState::new();
        state.project_path = Some(proj_dir.join("demo.ccut.json"));

        let live_id = AssetId::new();
        let lib_id = AssetId::new();
        let folder_id = AssetId::new();
        let rel_id = AssetId::new();
        let gone_id = AssetId::new();

        let make_audio = |id: AssetId, path: String, rel: Option<String>, name: &str, dur_us: i64| MediaAsset {
            id,
            path,
            relative_path: rel,
            name: name.to_string(),
            kind: MediaKind::Audio,
            duration_us: dur_us,
            width: 0,
            height: 0,
            fps: FrameRate { num: 30, den: 1 },
            has_audio: true,
        };

        let live_orig_path = live_wav.to_string_lossy().into_owned();
        let lib_orig_path = lib_old_wav.to_string_lossy().into_owned();
        let folder_orig_path = folder_old_wav.to_string_lossy().into_owned();
        let gone_orig_path = gone_wav.to_string_lossy().into_owned();

        state.commit_edit("Seed Assets", |p| {
            p.assets.push(make_audio(
                live_id.clone(),
                live_orig_path.clone(),
                None,
                "live_bgm.wav",
                1_000_000,
            ));
            p.assets.push(make_audio(
                lib_id.clone(),
                lib_orig_path.clone(),
                None,
                "voice_take1.wav",
                1_000_000,
            ));
            p.assets.push(make_audio(
                folder_id.clone(),
                folder_orig_path.clone(),
                None,
                "sfx_chime.wav",
                500_000,
            ));
            p.assets.push(make_audio(
                rel_id.clone(),
                "/nonexistent/old/local_rel.wav".to_string(),
                Some("local_rel.wav".to_string()),
                "local_rel.wav",
                500_000,
            ));
            p.assets.push(make_audio(
                gone_id.clone(),
                gone_orig_path.clone(),
                None,
                "deleted_forever.wav",
                500_000,
            ));
        });

        // Relative asset resolves on disk via project_dir -> only 3 assets are missing.
        assert_eq!(state.missing_asset_ids().len(), 3);
        assert!(!state.missing_asset_ids().contains(&live_id));
        assert!(!state.missing_asset_ids().contains(&rel_id));

        let norm_lib_new = mcp_server::normalize_library_path(&lib_new_wav);
        let norm_folder_new = mcp_server::normalize_library_path(&folder_new_wav);

        // Phase 1: Library-only Auto-Relink (None) recovers the renamed file via content hash,
        // while `folder_id` (not yet indexed in library) remains missing.
        let lib_only = state.relink_missing_assets(None);
        assert_eq!(
            lib_only,
            RelinkReport {
                relinked: 1,
                still_missing: 2,
            }
        );
        assert_eq!(
            mcp_server::normalize_library_path(Path::new(
                &state.active_project().asset(&lib_id).unwrap().path
            )),
            norm_lib_new,
            "content-hash match should recover renamed file from AssetLibraryStore"
        );
        assert!(state.undo());
        assert_eq!(
            state.active_project().asset(&lib_id).unwrap().path,
            lib_orig_path
        );

        // Phase 2: Relink with both library (content-hash match across rename!) + extra folder
        // recovers BOTH moved files in 1 single atomic Undo step.
        let report = state.relink_missing_assets(Some(&search_dir));
        assert_eq!(
            report,
            RelinkReport {
                relinked: 2,
                still_missing: 1,
            }
        );

        assert_eq!(
            mcp_server::normalize_library_path(Path::new(
                &state.active_project().asset(&lib_id).unwrap().path
            )),
            norm_lib_new,
            "content-hash match should recover renamed file from AssetLibraryStore"
        );
        assert_eq!(
            mcp_server::normalize_library_path(Path::new(
                &state.active_project().asset(&folder_id).unwrap().path
            )),
            norm_folder_new,
            "folder scan should recover moved file from nested directory"
        );
        assert_eq!(
            state.active_project().asset(&live_id).unwrap().path,
            live_orig_path,
            "live existing asset must never be modified"
        );
        assert_eq!(
            state.active_project().asset(&rel_id).unwrap().path,
            "/nonexistent/old/local_rel.wav",
            "valid relative asset must not be clobbered"
        );
        assert_eq!(
            state.active_project().asset(&gone_id).unwrap().path,
            gone_orig_path,
            "unmatched missing asset must remain untouched"
        );
        assert_eq!(state.missing_asset_ids().len(), 1);
        assert!(state.missing_asset_ids().contains(&gone_id));

        // 1 single Undo restores BOTH relinked assets to their original paths atomically!
        assert!(state.undo());
        assert_eq!(
            state.active_project().asset(&lib_id).unwrap().path,
            lib_orig_path
        );
        assert_eq!(
            state.active_project().asset(&folder_id).unwrap().path,
            folder_orig_path
        );
        assert_eq!(state.missing_asset_ids().len(), 3);

        // Phase 3: Because relinked paths were upserted into AssetLibraryStore, a subsequent
        // Auto-Relink (None) now recovers BOTH assets without picking a folder again.
        let lib_after_upsert = state.relink_missing_assets(None);
        assert_eq!(
            lib_after_upsert,
            RelinkReport {
                relinked: 2,
                still_missing: 1,
            }
        );

        unsafe {
            match prev_db {
                Some(v) => std::env::set_var(mcp_server::ENV_LIBRARY_DB, v),
                None => std::env::remove_var(mcp_server::ENV_LIBRARY_DB),
            }
            match prev_dir {
                Some(v) => std::env::set_var(mcp_server::ENV_LIBRARY_DIR, v),
                None => std::env::remove_var(mcp_server::ENV_LIBRARY_DIR),
            }
        }
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn relink_never_falls_back_to_filename_when_known_content_hash_mismatches() {
        let _lock = crate::LIB_ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let prev_db = std::env::var_os(mcp_server::ENV_LIBRARY_DB);
        let prev_dir = std::env::var_os(mcp_server::ENV_LIBRARY_DIR);

        let tmp_dir = std::env::temp_dir().join(format!(
            "colliecut_relink_hash_mismatch_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let old_dir = tmp_dir.join("original");
        let lib_dir = tmp_dir.join("library_root");
        let search_dir = tmp_dir.join("extra_search");
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::create_dir_all(&lib_dir).unwrap();
        std::fs::create_dir_all(&search_dir).unwrap();

        let db_path = tmp_dir.join("asset_library.sqlite");
        unsafe {
            std::env::set_var(mcp_server::ENV_LIBRARY_DB, &db_path);
            std::env::set_var(mcp_server::ENV_LIBRARY_DIR, &lib_dir);
        }

        // Index the true original file (440 Hz, 1.0s) in AssetLibraryStore, then delete it.
        let orig_wav = old_dir.join("same_name.wav");
        write_test_wav(&orig_wav, 48_000, 48_000, 440.0);
        let store = mcp_server::AssetLibraryStore::open_default().unwrap();
        store.index_single_file(&orig_wav, true).unwrap();
        std::fs::remove_file(&orig_wav).unwrap();

        // Plant TWO impostor files with the EXACT same filename, kind, and duration (1.0s),
        // but different audio content (different content_hash): one indexed in AssetLibraryStore
        // and one inside `extra_search_dir`.
        let lib_impostor = lib_dir.join("same_name.wav");
        write_test_wav(&lib_impostor, 48_000, 48_000, 880.0);
        store.index_single_file(&lib_impostor, true).unwrap();

        let folder_impostor = search_dir.join("same_name.wav");
        write_test_wav(&folder_impostor, 48_000, 48_000, 660.0);

        let orig_path_str = orig_wav.to_string_lossy().into_owned();
        let aid = AssetId::new();
        let mut state = EditorState::new();
        state.commit_edit("Seed Missing Asset", |p| {
            p.assets.push(MediaAsset {
                id: aid.clone(),
                path: orig_path_str.clone(),
                relative_path: None,
                name: "same_name.wav".to_string(),
                kind: MediaKind::Audio,
                duration_us: 1_000_000,
                width: 0,
                height: 0,
                fps: FrameRate { num: 30, den: 1 },
                has_audio: true,
            });
        });

        // Neither library-only nor folder-assisted relink may link a hash-mismatched impostor.
        let lib_report = state.relink_missing_assets(None);
        assert_eq!(
            lib_report,
            RelinkReport {
                relinked: 0,
                still_missing: 1,
            }
        );
        assert_eq!(state.active_project().asset(&aid).unwrap().path, orig_path_str);

        let folder_report = state.relink_missing_assets(Some(&search_dir));
        assert_eq!(
            folder_report,
            RelinkReport {
                relinked: 0,
                still_missing: 1,
            }
        );
        assert_eq!(state.active_project().asset(&aid).unwrap().path, orig_path_str);

        unsafe {
            match prev_db {
                Some(v) => std::env::set_var(mcp_server::ENV_LIBRARY_DB, v),
                None => std::env::remove_var(mcp_server::ENV_LIBRARY_DB),
            }
            match prev_dir {
                Some(v) => std::env::set_var(mcp_server::ENV_LIBRARY_DIR, v),
                None => std::env::remove_var(mcp_server::ENV_LIBRARY_DIR),
            }
        }
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn relink_undo_and_redo_evict_and_reload_asset_caches_and_bump_paths_revision() {
        let _lock = crate::LIB_ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let prev_db = std::env::var_os(mcp_server::ENV_LIBRARY_DB);
        let prev_dir = std::env::var_os(mcp_server::ENV_LIBRARY_DIR);

        let tmp_dir = std::env::temp_dir().join(format!(
            "colliecut_relink_undo_cache_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let old_dir = tmp_dir.join("old");
        let recovered_dir = tmp_dir.join("recovered");
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::create_dir_all(&recovered_dir).unwrap();

        let db_path = tmp_dir.join("never_created.sqlite");
        unsafe {
            std::env::set_var(mcp_server::ENV_LIBRARY_DB, &db_path);
            std::env::set_var(mcp_server::ENV_LIBRARY_DIR, &tmp_dir);
        }

        let old_wav = old_dir.join("narration.wav");
        let new_wav = recovered_dir.join("narration.wav");
        write_test_wav(&new_wav, 48_000, 24_000, 440.0);

        let aid = AssetId::new();
        let mut state = EditorState::new();
        state.commit_edit("Seed Offline Audio", |p| {
            p.assets.push(MediaAsset {
                id: aid.clone(),
                path: old_wav.to_string_lossy().into_owned(),
                relative_path: None,
                name: "narration.wav".to_string(),
                kind: MediaKind::Audio,
                duration_us: 500_000,
                width: 0,
                height: 0,
                fps: FrameRate { num: 30, den: 1 },
                has_audio: true,
            });
        });

        let rev_before = state.asset_paths_revision;
        assert!(!state.asset_cache.audio_pcm.contains_key(&aid));
        assert!(!state.asset_cache.waveforms.contains_key(&aid));

        // Relink loads runtime extras and bumps asset_paths_revision.
        let report = state.relink_missing_assets(Some(&recovered_dir));
        assert_eq!(
            report,
            RelinkReport {
                relinked: 1,
                still_missing: 0,
            }
        );
        let rev_after_relink = state.asset_paths_revision;
        assert!(rev_after_relink > rev_before);
        assert!(state.asset_cache.audio_pcm.contains_key(&aid));
        assert!(state.asset_cache.waveforms.contains_key(&aid));
        state.proxy_ready_assets.insert(aid.clone());

        // Non-asset-path edit + Undo/Redo must NOT spuriously bump asset_paths_revision.
        let v1 = state.active_project().video_tracks[0].id.clone();
        assert!(state.rename_track_atomic(&v1, Some("Main".to_string())));
        assert_eq!(state.asset_paths_revision, rev_after_relink);
        assert!(state.undo());
        assert_eq!(state.asset_paths_revision, rev_after_relink);

        // Undo of Relink evicts audio_pcm, waveforms, and proxy_ready_assets, and bumps revision.
        assert!(state.undo());
        let rev_after_undo = state.asset_paths_revision;
        assert!(rev_after_undo > rev_after_relink);
        assert!(!state.asset_cache.audio_pcm.contains_key(&aid));
        assert!(!state.asset_cache.waveforms.contains_key(&aid));
        assert!(!state.proxy_ready_assets.contains(&aid));
        assert!(state.missing_asset_ids().contains(&aid));

        // Redo of Relink reloads audio_pcm & waveforms and bumps asset_paths_revision again.
        assert!(state.redo());
        let rev_after_redo = state.asset_paths_revision;
        assert!(rev_after_redo > rev_after_undo);
        assert!(state.asset_cache.audio_pcm.contains_key(&aid));
        assert!(state.asset_cache.waveforms.contains_key(&aid));
        assert!(!state.missing_asset_ids().contains(&aid));

        unsafe {
            match prev_db {
                Some(v) => std::env::set_var(mcp_server::ENV_LIBRARY_DB, v),
                None => std::env::remove_var(mcp_server::ENV_LIBRARY_DB),
            }
            match prev_dir {
                Some(v) => std::env::set_var(mcp_server::ENV_LIBRARY_DIR, v),
                None => std::env::remove_var(mcp_server::ENV_LIBRARY_DIR),
            }
        }
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn relink_priority2_prefers_selected_folder_over_global_library_and_dedups_claimed_paths() {
        let _lock = crate::LIB_ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let prev_db = std::env::var_os(mcp_server::ENV_LIBRARY_DB);
        let prev_dir = std::env::var_os(mcp_server::ENV_LIBRARY_DIR);

        let tmp_dir = std::env::temp_dir().join(format!(
            "colliecut_relink_p2_folder_dedup_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let lib_dir = tmp_dir.join("library_root");
        let search_dir = tmp_dir.join("chosen_folder");
        std::fs::create_dir_all(&lib_dir).unwrap();
        std::fs::create_dir_all(&search_dir).unwrap();

        let db_path = tmp_dir.join("asset_library.sqlite");
        unsafe {
            std::env::set_var(mcp_server::ENV_LIBRARY_DB, &db_path);
            std::env::set_var(mcp_server::ENV_LIBRARY_DIR, &lib_dir);
        }

        // Plant a same-named different-content file (same duration = 1.0s) in BOTH global library
        // and user-selected `search_dir`.
        let lib_copy = lib_dir.join("shared_take.wav");
        write_test_wav(&lib_copy, 48_000, 48_000, 330.0);
        let store = mcp_server::AssetLibraryStore::open_default().unwrap();
        store.index_single_file(&lib_copy, true).unwrap();

        let folder_copy = search_dir.join("shared_take.wav");
        write_test_wav(&folder_copy, 48_000, 48_000, 660.0);

        // Also plant a single physical file `solo_dup.wav` ONLY in `search_dir` (not in library).
        let solo_copy = search_dir.join("solo_dup.wav");
        write_test_wav(&solo_copy, 48_000, 24_000, 520.0);

        let a_folder = AssetId::new();
        let a_dup1 = AssetId::new();
        let a_dup2 = AssetId::new();

        let make_audio = |id: AssetId, path: &str, name: &str, dur_us: i64| MediaAsset {
            id,
            path: path.to_string(),
            relative_path: None,
            name: name.to_string(),
            kind: MediaKind::Audio,
            duration_us: dur_us,
            width: 0,
            height: 0,
            fps: FrameRate { num: 30, den: 1 },
            has_audio: true,
        };

        let mut state = EditorState::new();
        state.commit_edit("Seed Unhashed Missing Assets", |p| {
            // Unhashed asset matching both `search_dir/shared_take.wav` and `lib_dir/shared_take.wav`
            p.assets.push(make_audio(
                a_folder.clone(),
                "/missing/orig/shared_take.wav",
                "shared_take.wav",
                1_000_000,
            ));
            // Two distinct unhashed missing assets sharing filename `solo_dup.wav`
            p.assets.push(make_audio(
                a_dup1.clone(),
                "/missing/take_a/solo_dup.wav",
                "solo_dup.wav",
                500_000,
            ));
            p.assets.push(make_audio(
                a_dup2.clone(),
                "/missing/take_b/solo_dup.wav",
                "solo_dup.wav",
                500_000,
            ));
        });

        let report = state.relink_missing_assets(Some(&search_dir));
        assert_eq!(
            report,
            RelinkReport {
                relinked: 2,
                still_missing: 1,
            },
            "folder-first should resolve shared_take.wav and claimed_priority2_paths must prevent binding both solo_dup.wav assets to the same file"
        );

        let norm_folder_copy = mcp_server::normalize_library_path(&folder_copy);
        let norm_solo_copy = mcp_server::normalize_library_path(&solo_copy);
        assert_eq!(
            mcp_server::normalize_library_path(Path::new(
                &state.active_project().asset(&a_folder).unwrap().path
            )),
            norm_folder_copy,
            "Priority 2 must prefer extra_search_dir over global library when both have same-named different files"
        );
        assert_eq!(
            mcp_server::normalize_library_path(Path::new(
                &state.active_project().asset(&a_dup1).unwrap().path
            )),
            norm_solo_copy,
            "first unhashed asset should claim solo_dup.wav"
        );
        assert_eq!(
            state.active_project().asset(&a_dup2).unwrap().path,
            "/missing/take_b/solo_dup.wav",
            "second distinct unhashed asset must not silently bind to an already-claimed physical file"
        );

        unsafe {
            match prev_db {
                Some(v) => std::env::set_var(mcp_server::ENV_LIBRARY_DB, v),
                None => std::env::remove_var(mcp_server::ENV_LIBRARY_DB),
            }
            match prev_dir {
                Some(v) => std::env::set_var(mcp_server::ENV_LIBRARY_DIR, v),
                None => std::env::remove_var(mcp_server::ENV_LIBRARY_DIR),
            }
        }
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}

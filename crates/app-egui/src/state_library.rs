use std::path::{Path, PathBuf};

use mcp_server::{
    AssetLibraryStore, AssetMemoryUpdate, LibrarySearchQuery, default_library_db_path,
    effective_library_dir_readonly,
};
use project_model::{AssetId, ClipId, ClipKind, DelogoRegion, MediaKind, Project};
use tracing::warn;

use crate::i18n::{Lang, TextKey, tr};
use crate::state::EditorState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MediaBinMode {
    #[default]
    Project,
    Library,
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
        };
        let r2 = project_model::DelogoRegion {
            x: 0.02,
            y: 0.02,
            w: 0.14,
            h: 0.07,
            mode: project_model::DelogoMode::SoftBlur,
            feather: 0.015,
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
}

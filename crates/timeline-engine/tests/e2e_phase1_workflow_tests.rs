use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use audio_engine::decode_audio_48k_stereo;
use gpu_compositor::LookId;
use media_engine::{DecodeBackend, ExportCodec, ExportQuality, probe_file, probe_media};
use project_model::{
    AspectPreset, AssetId, ClipKind, ClipTransform, ColorGrade, MediaAsset, MediaKind,
    PROJECT_SCHEMA_VERSION, Project, ProjectHistory, Rgba, Transition, TransitionKind,
    load_project, save_project, time::FrameRate,
};
use timeline_engine::{ProjectExportConfig, export_project};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "colliecut_e2e_p1_{}_{}_{seq}",
            prefix,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from("../../target/test-fixtures").join(name)
}

fn create_still_png(path: &Path) {
    let mut img = image::RgbaImage::new(320, 180);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = image::Rgba([
            ((x * 255) / 320) as u8,
            ((y * 255) / 180) as u8,
            210,
            255,
        ]);
    }
    img.save(path).expect("save generated still PNG");
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create destination dir");
    for entry in fs::read_dir(src).expect("read source dir") {
        let entry = entry.expect("dir entry");
        let ty = entry.file_type().expect("file type");
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&src_path, &dst_path);
        } else {
            fs::copy(&src_path, &dst_path).expect("copy file");
        }
    }
}

fn asset_from_probed_path(path: &Path) -> MediaAsset {
    let info = probe_media(path).expect("probe_media failed");
    MediaAsset {
        id: AssetId::new(),
        path: path.to_string_lossy().into_owned(),
        relative_path: None,
        name: path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("asset")
            .to_string(),
        kind: info.kind,
        duration_us: info.duration_us,
        width: info.width,
        height: info.height,
        fps: info.fps,
        has_audio: info.has_audio,
    }
}

#[test]
fn phase1_manual_nle_end_to_end_edit_relocate_and_exports() {
    // 1. Initialize ProjectHistory with a default 1920x1080 @ 30fps Project.
    let initial = Project::new("CollieCut Phase 1 E2E");
    assert_eq!((initial.width, initial.height), (1920, 1080));
    assert_eq!(initial.fps, FrameRate { num: 30, den: 1 });
    assert_eq!(initial.schema_version, PROJECT_SCHEMA_VERSION);

    let mut history = ProjectHistory::new(initial);
    assert!(!history.is_dirty());
    assert!(!history.can_undo());
    assert!(!history.can_redo());

    // 2. Stage 2 real video fixtures + 1 generated still PNG inside temp dir_a/media/.
    let dir_a_guard = TempDirGuard::new("dir_a");
    let dir_b_guard = TempDirGuard::new("dir_b");
    let export_dir_guard = TempDirGuard::new("exports");

    let media_dir_a = dir_a_guard.path().join("media");
    fs::create_dir_all(&media_dir_a).expect("create dir_a/media");

    let h264_a = media_dir_a.join("4k_h264_30.mp4");
    let hevc_a = media_dir_a.join("4k_hevc_8bit_30.mp4");
    let still_a = media_dir_a.join("still_overlay.png");

    fs::copy(fixture_path("4k_h264_30.mp4"), &h264_a).expect("copy h264 fixture");
    fs::copy(fixture_path("4k_hevc_8bit_30.mp4"), &hevc_a).expect("copy hevc fixture");
    create_still_png(&still_a);

    // Probe all 3 media assets with probe_media.
    let asset_h264 = asset_from_probed_path(&h264_a);
    let asset_hevc = asset_from_probed_path(&hevc_a);
    let asset_still = asset_from_probed_path(&still_a);

    assert_eq!(asset_h264.kind, MediaKind::Video);
    assert!(asset_h264.has_audio);
    assert_eq!(asset_hevc.kind, MediaKind::Video);
    assert!(asset_hevc.has_audio);
    assert_eq!(asset_still.kind, MediaKind::Image);
    assert_eq!((asset_still.width, asset_still.height), (320, 180));

    let v1 = history.current().video_tracks[0].id.clone();
    let v2 = history.current().video_tracks[1].id.clone();
    let a1 = history.current().audio_tracks[0].id.clone();

    // Commit 1: Add assets and insert/append across V1, V2, and A1 (linked V+A pair).
    let (id_h264, id_hevc, id_still, vid_a, aud_a, img_clip) = {
        let mut p = (**history.current()).clone();
        let id_h264 = p.add_asset(asset_h264);
        let id_hevc = p.add_asset(asset_hevc);
        let id_still = p.add_asset(asset_still);

        let inserted_a = p.append_asset(&id_h264);
        assert_eq!(inserted_a.len(), 2, "expected linked video + audio pair");
        let vid_a = inserted_a[0].clone();
        let aud_a = inserted_a[1].clone();
        assert_eq!(p.clip(&vid_a).unwrap().track_id, v1);
        assert_eq!(p.clip(&aud_a).unwrap().track_id, a1);
        assert!(p.clip(&vid_a).unwrap().link_id.is_some());
        assert_eq!(
            p.clip(&vid_a).unwrap().link_id,
            p.clip(&aud_a).unwrap().link_id
        );

        let inserted_img = p.insert_asset_at(&id_still, Some(&v2), 100_000);
        assert_eq!(inserted_img.len(), 1);
        let img_clip = inserted_img[0].clone();
        assert_eq!(p.clip(&img_clip).unwrap().track_id, v2);

        history.commit(p, "Import media & insert clips");
        (id_h264, id_hevc, id_still, vid_a, aud_a, img_clip)
    };
    assert!(history.is_dirty());
    assert_eq!(history.current().assets.len(), 3);
    assert_eq!(id_h264, history.current().assets[0].id);
    assert_eq!(id_hevc, history.current().assets[1].id);
    assert_eq!(id_still, history.current().assets[2].id);

    // Commit 2: Trim head and tail of linked V1/A1 clip, shift cleanly to t = 0, and trim V2 still.
    {
        let mut p = (**history.current()).clone();
        assert!(p.trim_clip_head(&vid_a, 200_000));
        assert!(p.trim_clip_head(&aud_a, 200_000));
        assert!(p.trim_clip_tail(&vid_a, 1_800_000));
        assert!(p.trim_clip_tail(&aud_a, 1_800_000));

        assert_eq!(p.clip(&vid_a).unwrap().source_start_us, 200_000);
        assert_eq!(p.clip(&vid_a).unwrap().duration_us, 1_600_000);

        let moved_pair = HashSet::from([vid_a.clone(), aud_a.clone()]);
        assert!(p.move_clips(&moved_pair, -200_000, &HashMap::new()));
        assert_eq!(p.clip(&vid_a).unwrap().start_us, 0);
        assert_eq!(p.clip(&vid_a).unwrap().end_us(), 1_600_000);
        assert_eq!(p.clip(&aud_a).unwrap().start_us, 0);
        assert_eq!(p.clip(&aud_a).unwrap().end_us(), 1_600_000);

        assert!(p.trim_clip_tail(&img_clip, 500_000));
        assert_eq!(p.clip(&img_clip).unwrap().duration_us, 400_000);

        history.commit(p, "Trim head & tail");
    }

    // Commit 3: Split linked clip at 0.8s via split_clips_at.
    let (right_vid, right_aud) = {
        let mut p = (**history.current()).clone();
        let linked = p.linked_clip_ids(&HashSet::from([vid_a.clone()]));
        assert_eq!(linked.len(), 2);

        let created = p.split_clips_at(&linked, 800_000);
        assert_eq!(created.len(), 2, "splitting linked V+A must yield 2 right halves");

        let right_vid = created
            .iter()
            .find(|id| p.clip(id).unwrap().kind == ClipKind::Video)
            .cloned()
            .expect("right video half");
        let right_aud = created
            .iter()
            .find(|id| p.clip(id).unwrap().kind == ClipKind::Audio)
            .cloned()
            .expect("right audio half");

        assert_eq!(p.clip(&vid_a).unwrap().duration_us, 800_000);
        assert_eq!(p.clip(&right_vid).unwrap().start_us, 800_000);
        assert_eq!(p.clip(&right_vid).unwrap().duration_us, 800_000);
        assert_eq!(p.clip(&right_vid).unwrap().source_start_us, 1_000_000);
        assert_eq!(
            p.clip(&right_vid).unwrap().link_id,
            p.clip(&right_aud).unwrap().link_id
        );
        assert_ne!(
            p.clip(&vid_a).unwrap().link_id,
            p.clip(&right_vid).unwrap().link_id
        );

        history.commit(p, "Split clip with blade");
        (right_vid, right_aud)
    };

    // Commit 4: Insert HEVC clip and move it with overwrite overlap (move_clips -> resolve_overlaps).
    let (vid_b, _aud_b) = {
        let mut p = (**history.current()).clone();
        let inserted_b = p.insert_asset_at(&id_hevc, Some(&v1), 2_000_000);
        assert_eq!(inserted_b.len(), 2);
        let vid_b = inserted_b[0].clone();
        let aud_b = inserted_b[1].clone();
        assert!(p.trim_clip_tail(&vid_b, 2_600_000));
        assert!(p.trim_clip_tail(&aud_b, 2_600_000));

        // Move [2.0s..2.6s) left by -1.2s onto [0.8s..1.4s), overwriting the head of right_vid/right_aud.
        let moving = HashSet::from([vid_b.clone(), aud_b.clone()]);
        assert!(p.move_clips(&moving, -1_200_000, &HashMap::new()));

        assert_eq!(p.clip(&vid_b).unwrap().start_us, 800_000);
        assert_eq!(p.clip(&vid_b).unwrap().end_us(), 1_400_000);
        assert_eq!(
            p.clip(&right_vid).unwrap().start_us,
            1_400_000,
            "resolve_overlaps must trim overlapped right_vid head to 1.4s"
        );
        assert_eq!(p.clip(&right_vid).unwrap().duration_us, 200_000);
        assert_eq!(
            p.clip(&right_aud).unwrap().start_us,
            1_400_000,
            "resolve_overlaps must trim overlapped right_aud head to 1.4s"
        );
        assert_eq!(p.duration_us(), 1_600_000);

        history.commit(p, "Move HEVC clip with overwrite overlap");
        (vid_b, aud_b)
    };
    let snapshot_step4 = Arc::clone(history.current());

    // Commit 5: Apply ColorGrade, ClipTransform, 0.4s Cross-Dissolve, bilingual TextStyle on V2, and In/Out.
    {
        let mut p = (**history.current()).clone();
        assert_eq!(LookId::WarmFilm.id_str(), "warm_film");

        let clip_a = p.clip_mut(&vid_a).unwrap();
        clip_a.grade = Some(ColorGrade {
            look: "warm_film".to_string(),
            exposure: 0.3,
            contrast: 1.1,
            saturation: 1.15,
        });
        clip_a.transform = Some(ClipTransform {
            scale: 1.2,
            x: 0.05,
            y: -0.05,
            zoom: None,
        });

        let clip_b = p.clip_mut(&vid_b).unwrap();
        clip_b.transition_in = Some(Transition {
            kind: TransitionKind::CrossDissolve,
            duration_us: 400_000,
        });

        let text_id = p
            .insert_text_clip("CollieCut 实拍剪辑", Some(&v2), 600_000, 900_000)
            .expect("insert bilingual text clip on V2");
        let text_clip = p.clip_mut(&text_id).unwrap();
        text_clip.text.size = 76.0;
        text_clip.text.bold = true;
        text_clip.text.color = Rgba::WHITE;
        text_clip.text.x = 0.5;
        text_clip.text.y = 0.82;

        p.in_point_us = Some(200_000);
        p.out_point_us = Some(1_200_000);

        // At t = 1.0s (midpoint of 0.4s Cross-Dissolve [0.8s..1.2s)), expect V1 outgoing + V1 incoming + V2 text.
        let layers = p.active_video_layers_at(1_000_000);
        assert_eq!(layers.len(), 3);
        assert_eq!(layers[0].clip_id, vid_a);
        assert_eq!(layers[1].clip_id, vid_b);
        assert!((layers[1].opacity - 0.5).abs() < 0.05);
        assert_eq!(layers[2].clip_id, text_id);

        history.commit(p, "Apply grade, transform, dissolve & title");
    }
    let snapshot_step5 = Arc::clone(history.current());
    assert_eq!(history.undo_len(), 5);

    // 3. Verify undo() and redo() restore exact Arc<Project> state and dirty flag.
    history.mark_saved();
    assert!(!history.is_dirty());

    let undone = history.undo().expect("undo step 5");
    assert!(
        Arc::ptr_eq(undone, &snapshot_step4),
        "undo must restore exact Arc<Project> instance from step 4"
    );
    assert_eq!(**undone, *snapshot_step4);
    assert!(undone.clip(&vid_a).unwrap().grade.is_none());
    assert!(
        history.is_dirty(),
        "undoing past saved revision must mark history dirty"
    );

    let redone = history.redo().expect("redo step 5");
    assert!(
        Arc::ptr_eq(redone, &snapshot_step5),
        "redo must restore exact Arc<Project> instance from step 5"
    );
    assert_eq!(**redone, *snapshot_step5);
    assert!(
        !history.is_dirty(),
        "redoing back to saved revision must clear dirty flag"
    );

    // 4. Save project JSON to dir_a, copy dir_a -> dir_b, DELETE dir_a, and reload from dir_b.
    let project_file_a = dir_a_guard.path().join("demo.colliecut.json");
    save_project(history.current(), &project_file_a).expect("save_project to dir_a");
    assert!(project_file_a.exists());

    copy_dir_recursive(dir_a_guard.path(), dir_b_guard.path());
    fs::remove_dir_all(dir_a_guard.path()).expect("delete dir_a");
    assert!(!dir_a_guard.path().exists());

    let project_file_b = dir_b_guard.path().join("demo.colliecut.json");
    let load_res = load_project(&project_file_b).expect("load_project from dir_b");
    assert!(
        load_res.missing_assets.is_empty(),
        "expected 0 missing assets after folder move, got {:?}",
        load_res.missing_assets
    );
    assert_eq!(
        load_res.relocated_assets.len(),
        3,
        "expected all 3 assets to self-heal via relative paths"
    );
    assert_eq!(load_res.project.schema_version, PROJECT_SCHEMA_VERSION);

    let canonical_dir_b = fs::canonicalize(dir_b_guard.path()).expect("canonicalize dir_b");
    for asset in &load_res.project.assets {
        let p = Path::new(&asset.path);
        assert!(p.exists(), "relocated asset must exist: {}", asset.path);
        let canon = fs::canonicalize(p).expect("canonicalize asset");
        assert!(
            canon.starts_with(&canonical_dir_b),
            "relocated asset should live inside dir_b: {:?}",
            canon
        );
    }

    // 5. Run 3 real LGPL exports from the reloaded project.
    let mut reloaded = load_res.project;

    // Export 1: Full timeline 16:9 H.264 MP4 at 1280x720.
    reloaded.width = 1280;
    reloaded.height = 720;
    let mp4_16x9 = export_dir_guard.path().join("e2e_16x9_720p.mp4");
    let mut progress_16x9 = Vec::new();
    let report_16x9 = export_project(
        &reloaded,
        &ProjectExportConfig {
            output_path: mp4_16x9.clone(),
            codec: ExportCodec::H264,
            quality: ExportQuality::Web,
            use_in_out: false,
            backend: DecodeBackend::Auto,
        },
        |p| progress_16x9.push(p),
    )
    .expect("16:9 H.264 export failed");

    assert_ne!(report_16x9.encoder_name, "libx264");
    assert_ne!(report_16x9.encoder_name, "libx265");
    assert_eq!(report_16x9.frames_written, 48); // 1.6s @ 30fps
    assert!(report_16x9.output_bytes > 0);
    assert!(progress_16x9.last().copied().unwrap_or(0.0) >= 0.99);

    let probe_16x9 = probe_file(&mp4_16x9).expect("probe 16:9 export");
    assert_eq!(probe_16x9.video_codec, "h264");
    assert_eq!((probe_16x9.width, probe_16x9.height), (1280, 720));
    assert!(probe_16x9.has_audio);
    assert!(
        (probe_16x9.duration_us - 1_600_000).abs() <= 200_000,
        "expected ~1.6s duration, got {}",
        probe_16x9.duration_us
    );

    // Export 2: In-Out range [0.2s..1.2s) WAV 48k export.
    let wav_out = export_dir_guard.path().join("e2e_inout_48k.wav");
    let report_wav = export_project(
        &reloaded,
        &ProjectExportConfig {
            output_path: wav_out.clone(),
            codec: ExportCodec::Wav,
            quality: ExportQuality::High,
            use_in_out: true,
            backend: DecodeBackend::Auto,
        },
        |_| {},
    )
    .expect("In-Out WAV 48k export failed");

    assert_eq!(report_wav.encoder_name, "pcm_s16le");
    assert_eq!(report_wav.output_bytes, 44 + 48_000 * 4);

    let probe_wav = probe_media(&wav_out).expect("probe WAV export");
    assert_eq!(probe_wav.kind, MediaKind::Audio);
    assert!(probe_wav.has_audio);
    assert!(
        (probe_wav.duration_us - 1_000_000).abs() <= 100_000,
        "expected ~1.0s WAV duration, got {}",
        probe_wav.duration_us
    );
    let wav_pcm = decode_audio_48k_stereo(&wav_out).expect("decode exported WAV");
    let wav_peak = wav_pcm.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
    assert!(
        wav_peak > 0.01,
        "expected non-silent exported WAV audio, peak={wav_peak}"
    );

    // Export 3: 9:16 Vertical crop H.264 MP4 (AspectPreset::Vertical9x16 -> 720x1280).
    reloaded.apply_aspect_preset(AspectPreset::Vertical9x16);
    assert_eq!((reloaded.width, reloaded.height), (1080, 1920));
    reloaded.width = 720;
    reloaded.height = 1280;

    let mp4_9x16 = export_dir_guard.path().join("e2e_9x16_vertical.mp4");
    let report_9x16 = export_project(
        &reloaded,
        &ProjectExportConfig {
            output_path: mp4_9x16.clone(),
            codec: ExportCodec::H264,
            quality: ExportQuality::Web,
            use_in_out: false,
            backend: DecodeBackend::Auto,
        },
        |_| {},
    )
    .expect("9:16 vertical H.264 export failed");

    assert_ne!(report_9x16.encoder_name, "libx264");
    assert_ne!(report_9x16.encoder_name, "libx265");
    assert_eq!(report_9x16.frames_written, 48);
    assert!(report_9x16.output_bytes > 0);

    let probe_9x16 = probe_file(&mp4_9x16).expect("probe 9:16 export");
    assert_eq!(probe_9x16.video_codec, "h264");
    assert_eq!((probe_9x16.width, probe_9x16.height), (720, 1280));
    assert!(probe_9x16.width < probe_9x16.height);
    assert!(probe_9x16.has_audio);
    assert!(
        (probe_9x16.duration_us - 1_600_000).abs() <= 200_000,
        "expected ~1.6s vertical export duration, got {}",
        probe_9x16.duration_us
    );
}

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use project_model::history::{DEFAULT_MAX_HISTORY, ProjectHistory};
use project_model::id::{AssetId, ClipId, LinkId, MarkerId, TrackId};
use project_model::io::{ProjectIoError, load_project, save_project};
use project_model::model::{
    AspectPreset, ClipKind, ColorGrade, FadeCurve, MarkerTint, MediaAsset, MediaKind,
    PROJECT_SCHEMA_VERSION, Project, Rgba, TrackKind, Transition, TransitionKind, db_to_linear,
};
use project_model::time::{FrameRate, MICROS_PER_SEC, Micros};

fn make_temp_dir(label: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("colliecut_pm_test_{label}_{pid}_{seq}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn sample_video_asset(name: &str, duration_us: Micros, has_audio: bool) -> MediaAsset {
    MediaAsset {
        id: AssetId::new(),
        path: format!("/tmp/{name}"),
        relative_path: None,
        name: name.to_string(),
        kind: MediaKind::Video,
        duration_us,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 30, den: 1 },
        has_audio,
    }
}

fn sample_audio_asset(name: &str, duration_us: Micros) -> MediaAsset {
    MediaAsset {
        id: AssetId::new(),
        path: format!("/tmp/{name}"),
        relative_path: None,
        name: name.to_string(),
        kind: MediaKind::Audio,
        duration_us,
        width: 0,
        height: 0,
        fps: FrameRate { num: 0, den: 1 },
        has_audio: true,
    }
}

fn sample_image_asset(name: &str, duration_us: Micros) -> MediaAsset {
    MediaAsset {
        id: AssetId::new(),
        path: format!("/tmp/{name}"),
        relative_path: None,
        name: name.to_string(),
        kind: MediaKind::Image,
        duration_us,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 0, den: 1 },
        has_audio: false,
    }
}

fn is_uuid_v4_str(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (i, &b) in bytes.iter().enumerate() {
        match i {
            8 | 13 | 18 | 23 => {
                if b != b'-' {
                    return false;
                }
            }
            14 => {
                if b != b'4' {
                    return false;
                }
            }
            19 => {
                if !matches!(b, b'8' | b'9' | b'a' | b'b') {
                    return false;
                }
            }
            _ => {
                if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
                    return false;
                }
            }
        }
    }
    true
}

#[test]
fn ids_are_unique_uuid_v4_formatted_and_serialize_as_strings() {
    let mut seen = HashSet::new();
    for _ in 0..100 {
        let t = TrackId::new();
        let c = ClipId::new();
        let a = AssetId::new();
        let m = MarkerId::new();
        let l = LinkId::new();
        for s in [t.as_str(), c.as_str(), a.as_str(), m.as_str(), l.as_str()] {
            assert!(is_uuid_v4_str(s), "not valid UUID v4: {s}");
            assert!(seen.insert(s.to_string()), "duplicate ID: {s}");
        }
    }

    let id = ClipId::new();
    let json = serde_json::to_string(&id).expect("serialize id");
    assert_eq!(json, format!("\"{}\"", id.as_str()));
    let roundtrip: ClipId = serde_json::from_str(&json).expect("deserialize id");
    assert_eq!(roundtrip, id);
}

#[test]
fn project_defaults_aspect_presets_and_snap_frame() {
    let mut p = Project::new("Demo");
    assert_eq!(p.schema_version, PROJECT_SCHEMA_VERSION);
    assert_eq!(p.schema_version, 1);
    assert_eq!(p.name, "Demo");
    assert_eq!(p.width, 1920);
    assert_eq!(p.height, 1080);
    assert_eq!(p.fps, FrameRate { num: 30, den: 1 });
    assert_eq!(p.video_tracks.len(), 2);
    assert_eq!(p.audio_tracks.len(), 2);
    assert_eq!(p.video_tracks[0].kind, TrackKind::Video);
    assert_eq!(p.audio_tracks[0].kind, TrackKind::Audio);

    p.apply_aspect_preset(AspectPreset::Vertical9x16);
    assert_eq!((p.width, p.height), (1080, 1920));
    p.apply_aspect_preset(AspectPreset::Square1x1);
    assert_eq!((p.width, p.height), (1080, 1080));
    p.apply_aspect_preset(AspectPreset::Portrait4x5);
    assert_eq!((p.width, p.height), (1080, 1350));
    p.apply_aspect_preset(AspectPreset::Widescreen4K);
    assert_eq!((p.width, p.height), (3840, 2160));
    p.apply_aspect_preset(AspectPreset::Widescreen16x9);
    assert_eq!((p.width, p.height), (1920, 1080));

    assert_eq!(p.snap_frame_us(1_000_000), 1_000_000);
    assert_eq!(p.snap_frame_us(33_300), 33_333);
    assert_eq!(p.snap_frame_us(-100), 0);
}

#[test]
fn track_add_remove_and_audibility() {
    let mut p = Project::default();
    let v3 = p.add_track(TrackKind::Video);
    assert_eq!(p.video_tracks.len(), 3);
    let _solid = p
        .insert_solid_clip(Rgba::BLACK, Some(&v3), 0, 2 * MICROS_PER_SEC)
        .expect("insert solid on v3");
    assert_eq!(p.clips.len(), 1);
    assert!(p.remove_track(&v3));
    assert_eq!(p.video_tracks.len(), 2);
    assert!(p.clips.is_empty(), "removing track removes its clips");

    // Cannot remove the last remaining track of a kind
    let v2 = p.video_tracks[1].id.clone();
    let v1 = p.video_tracks[0].id.clone();
    assert!(p.remove_track(&v2));
    assert!(!p.remove_track(&v1));
    assert_eq!(p.video_tracks.len(), 1);

    // Audibility with mute and solo
    let a1 = p.audio_tracks[0].id.clone();
    let a2 = p.audio_tracks[1].id.clone();
    assert!(p.is_track_audible(&a1));
    assert!(p.is_track_audible(&a2));

    p.audio_tracks[0].muted = true;
    assert!(!p.is_track_audible(&a1));
    assert!(p.is_track_audible(&a2));

    p.audio_tracks[0].muted = false;
    p.audio_tracks[1].solo = true;
    assert!(!p.is_track_audible(&a1));
    assert!(p.is_track_audible(&a2));

    // Mute overrides solo
    p.audio_tracks[1].muted = true;
    assert!(!p.is_track_audible(&a2));
}

#[test]
fn insert_and_append_asset_creates_linked_va_pair() {
    let mut p = Project::default();
    let av = sample_video_asset("interview.mp4", 4 * MICROS_PER_SEC, true);
    let av_id = p.add_asset(av);
    let silent = sample_video_asset("broll.mp4", 3 * MICROS_PER_SEC, false);
    let silent_id = p.add_asset(silent);
    let music = sample_audio_asset("bgm.wav", 10 * MICROS_PER_SEC);
    let music_id = p.add_asset(music);
    let img = sample_image_asset("logo.png", 5 * MICROS_PER_SEC);
    let img_id = p.add_asset(img);

    let first_ids = p.append_asset(&av_id);
    assert_eq!(first_ids.len(), 2, "video with audio creates V+A pair");
    let vc = p.clip(&first_ids[0]).unwrap();
    let ac = p.clip(&first_ids[1]).unwrap();
    assert_eq!(vc.kind, ClipKind::Video);
    assert_eq!(ac.kind, ClipKind::Audio);
    assert!(vc.link_id.is_some());
    assert_eq!(vc.link_id, ac.link_id);
    assert_eq!(vc.start_us, 0);
    assert_eq!(ac.start_us, 0);
    assert_eq!(vc.duration_us, 4 * MICROS_PER_SEC);
    assert_eq!(ac.duration_us, 4 * MICROS_PER_SEC);

    let expanded = p.linked_clip_ids(&HashSet::from([first_ids[0].clone()]));
    assert_eq!(expanded.len(), 2);
    assert!(expanded.contains(&first_ids[1]));

    // Silent video inserts only a single video clip after the first
    let second_ids = p.append_asset(&silent_id);
    assert_eq!(second_ids.len(), 1);
    let vc2 = p.clip(&second_ids[0]).unwrap();
    assert_eq!(vc2.start_us, 4 * MICROS_PER_SEC);
    assert!(vc2.link_id.is_none());

    // Audio asset appends on A1 after the linked audio clip
    let bgm_ids = p.append_asset(&music_id);
    assert_eq!(bgm_ids.len(), 1);
    let bgm = p.clip(&bgm_ids[0]).unwrap();
    assert_eq!(bgm.kind, ClipKind::Audio);
    assert_eq!(bgm.start_us, 4 * MICROS_PER_SEC);

    // Image asset inserts on V2 at 1s
    let v2 = p.video_tracks[1].id.clone();
    let img_ids = p.insert_asset_at(&img_id, Some(&v2), MICROS_PER_SEC);
    assert_eq!(img_ids.len(), 1);
    let ic = p.clip(&img_ids[0]).unwrap();
    assert_eq!(ic.kind, ClipKind::Image);
    assert_eq!(ic.track_id, v2);
    assert_eq!(ic.start_us, MICROS_PER_SEC);

    // Text & solid clips
    let text_id = p
        .insert_text_clip("Hello 世界", Some(&v2), 7 * MICROS_PER_SEC, 2 * MICROS_PER_SEC)
        .expect("insert text");
    assert_eq!(p.clip(&text_id).unwrap().kind, ClipKind::Text);
    assert_eq!(p.clip(&text_id).unwrap().text.text, "Hello 世界");

    // Unlocked filter skips locked tracks
    p.audio_tracks[0].locked = true;
    let unlocked = p.unlocked_clip_ids(&expanded);
    assert_eq!(unlocked, HashSet::from([first_ids[0].clone()]));
}

#[test]
fn overwrite_resolve_overlaps_splits_trims_and_removes() {
    let mut p = Project::default();
    let v1 = p.video_tracks[0].id.clone();
    let a1 = sample_video_asset("long.mp4", 10 * MICROS_PER_SEC, false);
    let a1_id = p.add_asset(a1);
    let a2 = sample_video_asset("cutaway.mp4", 2 * MICROS_PER_SEC, false);
    let a2_id = p.add_asset(a2);

    // Base clip [0s, 10s)
    let base_ids = p.insert_asset_at(&a1_id, Some(&v1), 0);
    let base_id = base_ids[0].clone();
    {
        let base = p.clip_mut(&base_id).unwrap();
        base.fade_in_us = MICROS_PER_SEC;
        base.fade_out_us = MICROS_PER_SEC;
    }

    // Overwrite middle [3s, 5s) -> splits base into [0s, 3s) and [5s, 10s)
    let mid_ids = p.insert_asset_at(&a2_id, Some(&v1), 3 * MICROS_PER_SEC);
    let mid_id = mid_ids[0].clone();

    let mut v1_clips: Vec<_> = p.clips.iter().filter(|c| c.track_id == v1).collect();
    v1_clips.sort_by_key(|c| c.start_us);
    assert_eq!(v1_clips.len(), 3);
    assert_eq!((v1_clips[0].start_us, v1_clips[0].end_us()), (0, 3 * MICROS_PER_SEC));
    assert_eq!(v1_clips[0].source_start_us, 0);
    assert_eq!(v1_clips[0].fade_out_us, 0);

    assert_eq!(v1_clips[1].id, mid_id);
    assert_eq!((v1_clips[1].start_us, v1_clips[1].end_us()), (3 * MICROS_PER_SEC, 5 * MICROS_PER_SEC));

    assert_eq!((v1_clips[2].start_us, v1_clips[2].end_us()), (5 * MICROS_PER_SEC, 10 * MICROS_PER_SEC));
    assert_eq!(v1_clips[2].source_start_us, 5 * MICROS_PER_SEC);
    assert_eq!(v1_clips[2].fade_in_us, 0);
    assert!(v1_clips[2].link_id.is_none());

    // Move mid clip to [2s, 4s) -> trims left clip tail to 2s
    let moved = p.move_clips(
        &HashSet::from([mid_id.clone()]),
        -MICROS_PER_SEC,
        &HashMap::new(),
    );
    assert!(moved);
    let mut v1_clips: Vec<_> = p.clips.iter().filter(|c| c.track_id == v1).collect();
    v1_clips.sort_by_key(|c| c.start_us);
    assert_eq!(v1_clips.len(), 3);
    assert_eq!((v1_clips[0].start_us, v1_clips[0].end_us()), (0, 2 * MICROS_PER_SEC));
    assert_eq!((v1_clips[1].start_us, v1_clips[1].end_us()), (2 * MICROS_PER_SEC, 4 * MICROS_PER_SEC));

    // Overwrite covering [1s, 6s) removes mid clip completely and trims left & right
    let solid = p
        .insert_solid_clip(Rgba::WHITE, Some(&v1), MICROS_PER_SEC, 5 * MICROS_PER_SEC)
        .unwrap();
    let mut v1_clips: Vec<_> = p.clips.iter().filter(|c| c.track_id == v1).collect();
    v1_clips.sort_by_key(|c| c.start_us);
    assert_eq!(v1_clips.len(), 3);
    assert_eq!((v1_clips[0].start_us, v1_clips[0].end_us()), (0, MICROS_PER_SEC));
    assert_eq!(v1_clips[1].id, solid);
    assert_eq!((v1_clips[2].start_us, v1_clips[2].end_us()), (6 * MICROS_PER_SEC, 10 * MICROS_PER_SEC));
    assert_eq!(v1_clips[2].source_start_us, 6 * MICROS_PER_SEC);
}

#[test]
fn trim_limits_and_head_tail_trims_respect_source_speed_and_neighbors() {
    let mut p = Project::default();
    let v1 = p.video_tracks[0].id.clone();
    let a = sample_video_asset("clip.mp4", 6 * MICROS_PER_SEC, false);
    let a_id = p.add_asset(a);

    // Put a neighbor at [0s, 1s)
    let _left_neighbor = p
        .insert_solid_clip(Rgba::BLACK, Some(&v1), 0, MICROS_PER_SEC)
        .unwrap();
    // Put target clip at [2s, 4s) with source_start = 2s, speed = 2.0 (consumes source [2s, 6s) -> at tail limit!)
    let cid = p.insert_asset_at(&a_id, Some(&v1), 2 * MICROS_PER_SEC)[0].clone();
    {
        let c = p.clip_mut(&cid).unwrap();
        c.source_start_us = 2 * MICROS_PER_SEC;
        c.duration_us = 2 * MICROS_PER_SEC;
        c.speed = 2.0;
    }

    // Left trim: neighbor ends at 1s (delta -1s); source_start is 2s at 2x speed -> 1s timeline headroom (-1s)
    let (lo, hi) = p.trim_limits(&cid, true, &HashSet::new()).unwrap();
    assert_eq!(lo, -MICROS_PER_SEC);
    assert_eq!(hi, 2 * MICROS_PER_SEC - p.min_clip_duration_us());

    // Right trim: source already reaches 2s + 2s*2.0 = 6s (asset end), so hi == 0
    let (r_lo, r_hi) = p.trim_limits(&cid, false, &HashSet::new()).unwrap();
    assert_eq!(r_hi, 0);
    assert_eq!(r_lo, p.min_clip_duration_us() - 2 * MICROS_PER_SEC);

    // Trim head forward by 0.5s (to 2.5s): at 2x speed, source_start should advance by 1.0s (to 3.0s)
    assert!(p.trim_clip_head(&cid, 2_500_000));
    let c = p.clip(&cid).unwrap();
    assert_eq!(c.start_us, 2_500_000);
    assert_eq!(c.duration_us, 1_500_000);
    assert_eq!(c.source_start_us, 3_000_000);

    // Attempt to trim tail past source limit (to 10s) -> clamped to current end (4.0s)
    assert!(p.trim_clip_tail(&cid, 10_000_000));
    assert_eq!(p.clip(&cid).unwrap().end_us(), 4_000_000);

    // Trim tail shorter to 3.5s
    assert!(p.trim_clip_tail(&cid, 3_500_000));
    assert_eq!(p.clip(&cid).unwrap().duration_us, 1_000_000);

    // Locked track prevents trimming
    p.video_tracks[0].locked = true;
    assert!(!p.trim_clip_head(&cid, 3_000_000));
    assert_eq!(p.clip(&cid).unwrap().start_us, 2_500_000);
}

#[test]
fn split_clips_at_preserves_source_speed_and_relinks_right_half() {
    let mut p = Project::default();
    let av = sample_video_asset("talk.mp4", 8 * MICROS_PER_SEC, true);
    let av_id = p.add_asset(av);
    let pair = p.append_asset(&av_id);
    let vid = pair[0].clone();
    let aud = pair[1].clone();
    let orig_link = p.clip(&vid).unwrap().link_id.clone().unwrap();

    // Set speed to 2.0 on both (duration becomes 4s)
    let all = HashSet::from([vid.clone(), aud.clone()]);
    assert!(p.set_clips_speed(&all, 2.0));
    assert_eq!(p.clip(&vid).unwrap().duration_us, 4 * MICROS_PER_SEC);
    assert_eq!(p.clip(&aud).unwrap().duration_us, 4 * MICROS_PER_SEC);

    // Split at 1.5s -> right halves start at 1.5s, duration 2.5s, source_start = 3.0s, sharing a NEW link_id
    let created = p.split_clips_at(&all, 1_500_000);
    assert_eq!(created.len(), 2);

    let left_v = p.clip(&vid).unwrap();
    let left_a = p.clip(&aud).unwrap();
    assert_eq!(left_v.duration_us, 1_500_000);
    assert_eq!(left_a.duration_us, 1_500_000);
    assert_eq!(left_v.link_id.as_ref(), Some(&orig_link));
    assert_eq!(left_a.link_id.as_ref(), Some(&orig_link));

    let right_0 = p.clip(&created[0]).unwrap();
    let right_1 = p.clip(&created[1]).unwrap();
    assert_eq!(right_0.start_us, 1_500_000);
    assert_eq!(right_0.duration_us, 2_500_000);
    assert_eq!(right_0.source_start_us, 3_000_000);
    assert_eq!(right_0.speed, 2.0);
    assert_eq!(right_1.source_start_us, 3_000_000);
    assert!(right_0.link_id.is_some());
    assert_eq!(right_0.link_id, right_1.link_id);
    assert_ne!(right_0.link_id.as_ref(), Some(&orig_link));
}

#[test]
fn delete_ripple_delete_and_close_gaps() {
    let mut p = Project::default();
    let v1 = p.video_tracks[0].id.clone();
    let a1 = p.audio_tracks[0].id.clone();
    let av = sample_video_asset("seg.mp4", 2 * MICROS_PER_SEC, true);
    let av_id = p.add_asset(av);

    let c1 = p.insert_asset_at(&av_id, Some(&v1), 0); // [0..2s)
    let c2 = p.insert_asset_at(&av_id, Some(&v1), 2 * MICROS_PER_SEC); // [2..4s)
    let c3 = p.insert_asset_at(&av_id, Some(&v1), 4 * MICROS_PER_SEC); // [4..6s)

    // Regular delete of c2 (video + audio) leaves a [2..4s) gap
    let removed = p.delete_clips(&HashSet::from([c2[0].clone(), c2[1].clone()]));
    assert_eq!(removed, 2);
    assert_eq!(p.clip(&c3[0]).unwrap().start_us, 4 * MICROS_PER_SEC);
    assert_eq!(p.clip(&c3[1]).unwrap().start_us, 4 * MICROS_PER_SEC);

    // Close gaps on V1 pulls c3 video AND its linked c3 audio left to 2s!
    assert!(p.close_gaps(&v1));
    assert_eq!(p.clip(&c3[0]).unwrap().start_us, 2 * MICROS_PER_SEC);
    assert_eq!(p.clip(&c3[1]).unwrap().start_us, 2 * MICROS_PER_SEC);
    assert_eq!(p.clip(&c1[0]).unwrap().start_us, 0);

    // Now test collision stop: put an unlinked audio clip at [2..3s) on A1? Wait, c3[1] is at [2..4s).
    // Instead insert c4 at [6..8s), and an unlinked audio blocker at [5..6s) on A1
    let c4 = p.insert_asset_at(&av_id, Some(&v1), 6 * MICROS_PER_SEC);
    let bgm = sample_audio_asset("blocker.wav", MICROS_PER_SEC);
    let bgm_id = p.add_asset(bgm);
    let _blocker = p.insert_asset_at(&bgm_id, Some(&a1), 5 * MICROS_PER_SEC);

    // c4's audio is on A1 (Wait: A1 was empty at [6..8s) so c4 audio is on A1).
    // Closing gaps on V1 wants to move c4 from 6s to 4s, but blocker is at [5..6s) on A1 -> cannot move past 6s!
    assert_eq!(p.clip(&c4[1]).unwrap().track_id, a1);
    let moved = p.close_gaps(&v1);
    assert!(!moved, "blocked by unlinked clip on linked partner's track");
    assert_eq!(p.clip(&c4[0]).unwrap().start_us, 6 * MICROS_PER_SEC);

    // Ripple delete of c1 shifts c3 and c4 left by 2s on their tracks
    let mut p2 = Project::default();
    let v1_2 = p2.video_tracks[0].id.clone();
    let s1 = p2.insert_solid_clip(Rgba::BLACK, Some(&v1_2), 0, 2 * MICROS_PER_SEC).unwrap();
    let s2 = p2.insert_solid_clip(Rgba::WHITE, Some(&v1_2), 2 * MICROS_PER_SEC, 3 * MICROS_PER_SEC).unwrap();
    let s3 = p2.insert_solid_clip(Rgba::BLACK, Some(&v1_2), 6 * MICROS_PER_SEC, MICROS_PER_SEC).unwrap();
    assert_eq!(p2.ripple_delete_clips(&HashSet::from([s1])), 1);
    assert_eq!(p2.clip(&s2).unwrap().start_us, 0);
    assert_eq!(p2.clip(&s3).unwrap().start_us, 4 * MICROS_PER_SEC);
}

#[test]
fn detach_audio_unlinks_or_creates_audio_clip() {
    let mut p = Project::default();
    let av = sample_video_asset("clip.mp4", 3 * MICROS_PER_SEC, true);
    let av_id = p.add_asset(av);
    let pair = p.append_asset(&av_id);
    let vid = pair[0].clone();
    let aud = pair[1].clone();

    // Case A: linked V+A -> breaks link and returns existing audio clip ID
    let detached = p.detach_audio(&vid).expect("detach linked audio");
    assert_eq!(detached, aud);
    assert!(p.clip(&vid).unwrap().link_id.is_none());
    assert!(p.clip(&aud).unwrap().link_id.is_none());
    assert_eq!(p.clips.len(), 2);

    // Case B: delete the audio clip, then detach_audio on video creates a new unlinked audio clip
    p.delete_clips(&HashSet::from([aud]));
    assert_eq!(p.clips.len(), 1);
    let created_aud = p.detach_audio(&vid).expect("create detached audio");
    assert_eq!(p.clips.len(), 2);
    let ac = p.clip(&created_aud).unwrap();
    assert_eq!(ac.kind, ClipKind::Audio);
    assert!(ac.link_id.is_none());
    assert_eq!(ac.asset_id, Some(av_id));
    assert_eq!(ac.start_us, 0);
    assert_eq!(ac.duration_us, 3 * MICROS_PER_SEC);

    // Case C: silent video -> None
    let silent = sample_video_asset("mute.mp4", 2 * MICROS_PER_SEC, false);
    let silent_id = p.add_asset(silent);
    let svid = p.append_asset(&silent_id)[0].clone();
    assert!(p.detach_audio(&svid).is_none());
}

#[test]
fn duplicate_clips_and_set_clip_speed() {
    let mut p = Project::default();
    let av = sample_video_asset("shot.mp4", 2 * MICROS_PER_SEC, true);
    let av_id = p.add_asset(av);
    let pair = p.append_asset(&av_id);
    let orig_set = HashSet::from([pair[0].clone(), pair[1].clone()]);

    let dupes = p.duplicate_clips(&orig_set);
    assert_eq!(dupes.len(), 2);
    let d0 = p.clip(&dupes[0]).unwrap();
    let d1 = p.clip(&dupes[1]).unwrap();
    assert_eq!(d0.start_us, 2 * MICROS_PER_SEC);
    assert_eq!(d1.start_us, 2 * MICROS_PER_SEC);
    assert!(d0.link_id.is_some());
    assert_eq!(d0.link_id, d1.link_id);
    assert_ne!(d0.link_id, p.clip(&pair[0]).unwrap().link_id);

    // Slow down first video clip to 0.5x (duration grows from 2s to 4s) -> pushes second video clip to 4s
    assert!(p.set_clip_speed(&pair[0], 0.5));
    assert_eq!(p.clip(&pair[0]).unwrap().duration_us, 4 * MICROS_PER_SEC);
    let dup_video = dupes
        .iter()
        .find(|id| p.clip(id).unwrap().kind == ClipKind::Video)
        .unwrap();
    assert_eq!(p.clip(dup_video).unwrap().start_us, 4 * MICROS_PER_SEC);

    // Speed clamping to [0.25, 4.0]
    assert!(p.set_clip_speed(&pair[0], 99.0));
    assert!((p.clip(&pair[0]).unwrap().speed - 4.0).abs() < 1e-9);
    assert!(p.set_clip_speed(&pair[0], 0.01));
    assert!((p.clip(&pair[0]).unwrap().speed - 0.25).abs() < 1e-9);
}

#[test]
fn play_range_markers_snap_targets_edit_points_and_crop() {
    let mut p = Project::default();
    let v1 = p.video_tracks[0].id.clone();
    let a = sample_video_asset("full.mp4", 10 * MICROS_PER_SEC, false);
    let a_id = p.add_asset(a);
    let cid = p.insert_asset_at(&a_id, Some(&v1), 0)[0].clone();

    let m1 = p.add_marker(3 * MICROS_PER_SEC, "Beat 1", MarkerTint::Yellow);
    let _m2 = p.add_marker(8 * MICROS_PER_SEC, "Outro", MarkerTint::Red);
    assert_eq!(p.markers.len(), 2);

    p.in_point_us = Some(2 * MICROS_PER_SEC);
    p.out_point_us = Some(6 * MICROS_PER_SEC);
    assert_eq!(p.play_range_us(), Some((2 * MICROS_PER_SEC, 6 * MICROS_PER_SEC)));

    let targets = p.snap_targets(&HashSet::from([cid]));
    assert!(targets.contains(&0));
    assert!(targets.contains(&(2 * MICROS_PER_SEC)));
    assert!(targets.contains(&(3 * MICROS_PER_SEC)));
    assert!(targets.contains(&(6 * MICROS_PER_SEC)));
    assert!(!targets.contains(&(10 * MICROS_PER_SEC)));

    let edits = p.edit_points();
    assert_eq!(edits, vec![0, 3 * MICROS_PER_SEC, 8 * MICROS_PER_SEC, 10 * MICROS_PER_SEC]);

    // Crop to [2s, 6s)
    let cropped = p.cropped_to_range(2 * MICROS_PER_SEC, 6 * MICROS_PER_SEC);
    assert_eq!(cropped.clips.len(), 1);
    assert_eq!(cropped.clips[0].start_us, 0);
    assert_eq!(cropped.clips[0].duration_us, 4 * MICROS_PER_SEC);
    assert_eq!(cropped.clips[0].source_start_us, 2 * MICROS_PER_SEC);
    assert_eq!(cropped.markers.len(), 1);
    assert_eq!(cropped.markers[0].time_us, MICROS_PER_SEC);
    assert!(cropped.in_point_us.is_none());
    assert!(cropped.out_point_us.is_none());

    assert!(p.remove_marker(&m1));
    assert_eq!(p.markers.len(), 1);
}

#[test]
fn active_video_layers_bottom_to_top_fades_and_cross_dissolve() {
    let mut p = Project::default();
    let v1 = p.video_tracks[0].id.clone();
    let v2 = p.video_tracks[1].id.clone();

    let a1 = sample_video_asset("clipA.mp4", 4 * MICROS_PER_SEC, false);
    let a1_id = p.add_asset(a1);
    let a2 = sample_video_asset("clipB.mp4", 4 * MICROS_PER_SEC, false);
    let a2_id = p.add_asset(a2);

    // Clip A on V1: [0s, 2s) using first 2s of 4s asset (2s tail handle available)
    let ca = p.insert_asset_at(&a1_id, Some(&v1), 0)[0].clone();
    p.trim_clip_tail(&ca, 2 * MICROS_PER_SEC);
    // Clip B on V1: [2s, 4s) with 1s CrossDissolve in
    let cb = p.insert_asset_at(&a2_id, Some(&v1), 2 * MICROS_PER_SEC)[0].clone();
    p.trim_clip_tail(&cb, 4 * MICROS_PER_SEC);
    p.clip_mut(&cb).unwrap().transition_in = Some(Transition {
        kind: TransitionKind::CrossDissolve,
        duration_us: MICROS_PER_SEC,
    });
    // Overlay on V2: [0s, 4s) with 1s Smooth fade-in
    let overlay = p
        .insert_text_clip("Title", Some(&v2), 0, 4 * MICROS_PER_SEC)
        .unwrap();
    {
        let oc = p.clip_mut(&overlay).unwrap();
        oc.fade_in_us = MICROS_PER_SEC;
        oc.fade_in_curve = FadeCurve::Smooth;
    }

    // At t = 0.5s: V1 has Clip A (1.0), V2 has Title (Smooth(0.5) == 0.5)
    let layers_early = p.active_video_layers_at(500_000);
    assert_eq!(layers_early.len(), 2);
    assert_eq!(layers_early[0].clip_id, ca);
    assert_eq!(layers_early[0].track_index, 0);
    assert!((layers_early[0].opacity - 1.0).abs() < 1e-4);
    assert_eq!(layers_early[0].source_time_us, 500_000);
    assert_eq!(layers_early[1].clip_id, overlay);
    assert_eq!(layers_early[1].track_index, 1);
    assert!((layers_early[1].opacity - 0.5).abs() < 1e-4);

    // Hide V2 -> only V1 returned
    p.video_tracks[1].hidden = true;

    // Cross-dissolve window is [2.0s, 3.0s):
    // 0% (t = 2.0s): outgoing A at 1.0 underneath, incoming B at 0.0 on top
    let at_0 = p.active_video_layers_at(2_000_000);
    assert_eq!(at_0.len(), 2);
    assert_eq!(at_0[0].clip_id, ca);
    assert!((at_0[0].opacity - 1.0).abs() < 1e-4);
    assert_eq!(at_0[0].source_time_us, 2_000_000);
    assert_eq!(at_0[1].clip_id, cb);
    assert!((at_0[1].opacity - 0.0).abs() < 1e-4);
    assert_eq!(at_0[1].source_time_us, 0);

    // 50% (t = 2.5s): outgoing A at 1.0 underneath (source 2.5s), incoming B at 0.5 on top (source 0.5s)
    let at_50 = p.active_video_layers_at(2_500_000);
    assert_eq!(at_50.len(), 2);
    assert_eq!(at_50[0].clip_id, ca);
    assert!((at_50[0].opacity - 1.0).abs() < 1e-4);
    assert_eq!(at_50[0].source_time_us, 2_500_000);
    assert_eq!(at_50[1].clip_id, cb);
    assert!((at_50[1].opacity - 0.5).abs() < 1e-4);
    assert_eq!(at_50[1].source_time_us, 500_000);

    // 100% (t = 3.0s): dissolve done, only B at 1.0
    let at_100 = p.active_video_layers_at(3_000_000);
    assert_eq!(at_100.len(), 1);
    assert_eq!(at_100[0].clip_id, cb);
    assert!((at_100[0].opacity - 1.0).abs() < 1e-4);
    assert_eq!(at_100[0].source_time_us, 1_000_000);

    // Verify FadeCurve formulas directly
    assert!((FadeCurve::Linear.apply(0.5) - 0.5).abs() < 1e-6);
    assert!((FadeCurve::EaseIn.apply(0.5) - 0.125).abs() < 1e-6);
    assert!((FadeCurve::EaseOut.apply(0.5) - 0.875).abs() < 1e-6);
    assert!((FadeCurve::Smooth.apply(0.5) - 0.5).abs() < 1e-6);
}

#[test]
fn audible_audio_clips_respects_mute_solo_and_gain() {
    let mut p = Project::default();
    let a1 = p.audio_tracks[0].id.clone();
    let a2 = p.audio_tracks[1].id.clone();
    let m1 = sample_audio_asset("voice.wav", 5 * MICROS_PER_SEC);
    let m1_id = p.add_asset(m1);
    let m2 = sample_audio_asset("music.wav", 5 * MICROS_PER_SEC);
    let m2_id = p.add_asset(m2);

    let c1 = p.insert_asset_at(&m1_id, Some(&a1), 0)[0].clone();
    let c2 = p.insert_asset_at(&m2_id, Some(&a2), 0)[0].clone();

    p.audio_tracks[0].gain_db = -6.0;
    p.clip_mut(&c1).unwrap().gain_db = 0.0;
    p.audio_tracks[1].gain_db = -12.0;
    p.clip_mut(&c2).unwrap().gain_db = 6.0;

    let audible = p.audible_audio_clips();
    assert_eq!(audible.len(), 2);
    assert!((audible[0].gain_linear - db_to_linear(-6.0)).abs() < 1e-5);
    assert!((audible[1].gain_linear - db_to_linear(-6.0)).abs() < 1e-5);

    p.audio_tracks[0].solo = true;
    let solo_audible = p.audible_audio_clips();
    assert_eq!(solo_audible.len(), 1);
    assert_eq!(solo_audible[0].clip_id, c1);
}

#[test]
fn project_history_cow_undo_redo_dirty_and_draft_session() {
    let initial = Project::new("Init");
    let mut hist = ProjectHistory::new(initial);
    assert_eq!(hist.max_depth(), DEFAULT_MAX_HISTORY);
    assert!(!hist.can_undo());
    assert!(!hist.can_redo());
    assert!(!hist.is_dirty());

    let p0_ptr = Arc::clone(hist.current());

    let mut p1 = (**hist.current()).clone();
    p1.name = "Edit 1".to_string();
    hist.commit(p1, "Rename 1");
    assert!(hist.can_undo());
    assert!(!hist.can_redo());
    assert!(hist.is_dirty());
    assert_eq!(hist.undo_label(), Some("Rename 1"));

    let p1_ptr = Arc::clone(hist.current());
    hist.mark_saved();
    assert!(!hist.is_dirty());

    let mut p2 = (**hist.current()).clone();
    p2.name = "Edit 2".to_string();
    hist.commit(p2, "Rename 2");
    assert!(hist.is_dirty());

    // Undo returns exact Arc<Project> for p1 and marks clean again
    let undone = hist.undo().expect("undo to p1");
    assert!(Arc::ptr_eq(undone, &p1_ptr));
    assert!(!hist.is_dirty());
    assert_eq!(hist.redo_label(), Some("Rename 2"));

    // Undo again returns exact Arc<Project> for p0 (now dirty relative to saved p1)
    let undone0 = hist.undo().expect("undo to p0");
    assert!(Arc::ptr_eq(undone0, &p0_ptr));
    assert!(hist.is_dirty());

    // Redo back to p1
    let redone1 = hist.redo().expect("redo to p1");
    assert!(Arc::ptr_eq(redone1, &p1_ptr));
    assert!(!hist.is_dirty());

    // DraftSession: discarded draft leaves history untouched
    let mut abandoned = hist.begin_draft("Abandoned");
    abandoned.project_mut().name = "Never".to_string();
    drop(abandoned);
    assert_eq!(hist.current().name, "Edit 1");
    assert!(hist.can_redo());

    // DraftSession: multiple edits commit as 1 undo step and clear redo
    let mut draft = hist.begin_draft("Magic Grade");
    draft.project_mut().name = "Graded".to_string();
    let v1 = draft.project().video_tracks[0].id.clone();
    let cid = draft
        .project_mut()
        .insert_solid_clip(Rgba::BLACK, Some(&v1), 0, MICROS_PER_SEC)
        .unwrap();
    draft.project_mut().clip_mut(&cid).unwrap().grade = Some(ColorGrade {
        look: "warm_film".to_string(),
        exposure: 0.5,
        contrast: 1.1,
        saturation: 1.05,
    });
    assert!(hist.commit_draft(draft).is_some());
    assert_eq!(hist.current().name, "Graded");
    assert_eq!(hist.undo_label(), Some("Magic Grade"));
    assert!(!hist.can_redo());

    // Max depth cap
    let mut bounded = ProjectHistory::with_max_depth(Project::new("0"), 3);
    for i in 1..=5 {
        let mut next = (**bounded.current()).clone();
        next.name = i.to_string();
        bounded.commit(next, format!("Step {i}"));
    }
    assert_eq!(bounded.undo_len(), 3);
}

#[test]
fn io_save_load_schema_validation_and_relative_path_recovery() {
    let dir_a = make_temp_dir("io_a");
    let dir_b = make_temp_dir("io_b");

    let media_dir_a = dir_a.join("media");
    fs::create_dir_all(&media_dir_a).unwrap();
    let clip_path_a = media_dir_a.join("shot01.mp4");
    fs::write(&clip_path_a, b"dummy media bytes").unwrap();

    let mut project = Project::new("Portable");
    let asset = MediaAsset {
        id: AssetId::new(),
        path: clip_path_a.to_string_lossy().into_owned(),
        relative_path: None,
        name: "shot01.mp4".to_string(),
        kind: MediaKind::Video,
        duration_us: 3 * MICROS_PER_SEC,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: true,
    };
    let asset_id = project.add_asset(asset);
    project.append_asset(&asset_id);

    let proj_path_a = dir_a.join("project.ccut.json");
    save_project(&project, &proj_path_a).expect("save project");

    // Verify serialized JSON has schema_version: 1, normalized relative_path, and integer micros
    let raw = fs::read_to_string(&proj_path_a).unwrap();
    let val: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(val["schema_version"].as_u64(), Some(1));
    assert_eq!(
        val["assets"][0]["relative_path"].as_str(),
        Some("media/shot01.mp4")
    );
    assert!(val["assets"][0]["duration_us"].is_i64());
    assert!(val["clips"][0]["start_us"].is_i64());
    assert!(val["clips"][0]["duration_us"].is_i64());

    // Copy entire folder A -> B, then delete A
    let media_dir_b = dir_b.join("media");
    fs::create_dir_all(&media_dir_b).unwrap();
    let clip_path_b = media_dir_b.join("shot01.mp4");
    fs::copy(&clip_path_a, &clip_path_b).unwrap();
    let proj_path_b = dir_b.join("project.ccut.json");
    fs::copy(&proj_path_a, &proj_path_b).unwrap();
    fs::remove_dir_all(&dir_a).unwrap();

    // Reload from B -> auto-relocates missing asset via relative_path
    let loaded = load_project(&proj_path_b).expect("load relocated project");
    assert_eq!(loaded.project.schema_version, PROJECT_SCHEMA_VERSION);
    assert_eq!(loaded.relocated_assets, vec![asset_id.clone()]);
    assert!(loaded.missing_assets.is_empty());
    assert!(Path::new(&loaded.project.assets[0].path).exists());
    assert!(loaded.project.assets[0].path.ends_with("shot01.mp4"));

    // Remove media file in B -> reports missing_assets
    fs::remove_file(&clip_path_b).unwrap();
    let missing_load = load_project(&proj_path_b).expect("load with missing media");
    assert!(missing_load.relocated_assets.is_empty());
    assert_eq!(missing_load.missing_assets, vec![asset_id]);

    // Unsupported schema_version (even with incompatible payload) returns UnsupportedSchemaVersion
    let bad_schema_path = dir_b.join("future.ccut.json");
    fs::write(
        &bad_schema_path,
        r#"{"schema_version": 99, "totally_new_field": true}"#,
    )
    .unwrap();
    let err = load_project(&bad_schema_path).expect_err("reject future schema");
    assert!(matches!(
        err,
        ProjectIoError::UnsupportedSchemaVersion {
            found: 99,
            expected: 1
        }
    ));

    let _ = fs::remove_dir_all(&dir_b);
}

#[test]
fn cross_dissolve_handles_head_handle_and_zero_handle_clips() {
    let mut p = Project::default();
    let v1 = p.video_tracks[0].id.clone();

    // Case 1: Outgoing has 0 tail room (full 2s asset), incoming has 1s head handle -> dissolves [1.5s, 2.0s)
    let a1 = sample_video_asset("a.mp4", 2 * MICROS_PER_SEC, false);
    let a1_id = p.add_asset(a1);
    let a2 = sample_video_asset("b.mp4", 4 * MICROS_PER_SEC, false);
    let a2_id = p.add_asset(a2);

    let ca = p.insert_asset_at(&a1_id, Some(&v1), 0)[0].clone();
    let cb = p.insert_asset_at(&a2_id, Some(&v1), 2 * MICROS_PER_SEC)[0].clone();
    {
        let c = p.clip_mut(&cb).unwrap();
        c.source_start_us = MICROS_PER_SEC;
        c.duration_us = 2 * MICROS_PER_SEC;
        c.transition_in = Some(Transition {
            kind: TransitionKind::CrossDissolve,
            duration_us: 500_000,
        });
    }

    // At 50% (t = 1.75s): A underneath (1.0), B on top (0.5) using head handle source_time = 0.75s
    let mid = p.active_video_layers_at(1_750_000);
    assert_eq!(mid.len(), 2);
    assert_eq!(mid[0].clip_id, ca);
    assert!((mid[0].opacity - 1.0).abs() < 1e-4);
    assert_eq!(mid[1].clip_id, cb);
    assert!((mid[1].opacity - 0.5).abs() < 1e-4);
    assert_eq!(mid[1].source_time_us, 750_000);

    // At 100% (t = 2.0s): only B at 1.0
    let done = p.active_video_layers_at(2_000_000);
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].clip_id, cb);
    assert!((done[0].opacity - 1.0).abs() < 1e-4);

    // Case 2: Both full-length with 0 handles -> fallback dissolves [2.0s, 2.5s) holding A's end frame
    p.clip_mut(&cb).unwrap().source_start_us = 0;
    let fallback_mid = p.active_video_layers_at(2_250_000);
    assert_eq!(fallback_mid.len(), 2);
    assert_eq!(fallback_mid[0].clip_id, ca);
    assert_eq!(fallback_mid[0].source_time_us, 2 * MICROS_PER_SEC);
    assert!((fallback_mid[0].opacity - 1.0).abs() < 1e-4);
    assert_eq!(fallback_mid[1].clip_id, cb);
    assert!((fallback_mid[1].opacity - 0.5).abs() < 1e-4);
}

#[test]
fn move_clips_validates_track_compatibility_and_source_time_lookup() {
    let mut p = Project::default();
    let v1 = p.video_tracks[0].id.clone();
    let v2 = p.video_tracks[1].id.clone();
    let a1 = p.audio_tracks[0].id.clone();

    let asset = sample_video_asset("clip.mp4", 10 * MICROS_PER_SEC, false);
    let asset_id = p.add_asset(asset);
    let cid = p.insert_asset_at(&asset_id, Some(&v1), 2 * MICROS_PER_SEC)[0].clone();
    {
        let c = p.clip_mut(&cid).unwrap();
        c.source_start_us = MICROS_PER_SEC;
        c.speed = 1.5;
    }

    // Source time at 4s timeline (2s into clip at 1.5x speed = 1s + 3s = 4s)
    assert_eq!(p.clip_source_time_us(&cid, 4 * MICROS_PER_SEC), Some(4 * MICROS_PER_SEC));

    // Attempt to move video clip onto audio track (ignored) + shift negative past 0 (clamped to 0)
    let mut map = HashMap::new();
    map.insert(cid.clone(), a1);
    assert!(p.move_clips(&HashSet::from([cid.clone()]), -5 * MICROS_PER_SEC, &map));
    let c = p.clip(&cid).unwrap();
    assert_eq!(c.start_us, 0);
    assert_eq!(c.track_id, v1, "video clip must not move to audio track");

    // Move video clip onto V2 succeeds
    let mut map_v2 = HashMap::new();
    map_v2.insert(cid.clone(), v2.clone());
    assert!(p.move_clips(&HashSet::from([cid.clone()]), MICROS_PER_SEC, &map_v2));
    let c = p.clip(&cid).unwrap();
    assert_eq!(c.start_us, MICROS_PER_SEC);
    assert_eq!(c.track_id, v2);
}

#[test]
fn cropped_to_range_handles_sub_half_frame_edge_boundaries() {
    let mut p = Project::default(); // 30 fps -> half frame ~16_666 us
    let v1 = p.video_tracks[0].id.clone();
    let asset = sample_video_asset("edge.mp4", 10 * MICROS_PER_SEC, false);
    let asset_id = p.add_asset(asset);

    // Clip A: [0, 2s) with fade_in/fade_out; lo = 10_000 us (< half frame from A.start)
    let ca = p.insert_asset_at(&asset_id, Some(&v1), 0)[0].clone();
    p.trim_clip_tail(&ca, 2 * MICROS_PER_SEC);
    {
        let c = p.clip_mut(&ca).unwrap();
        c.fade_in_us = 200_000;
        c.fade_out_us = 200_000;
    }

    // Clip B: [2s, 4s); hi = 2_010_000 us (< half frame past B.start)
    let cb = p.insert_asset_at(&asset_id, Some(&v1), 2 * MICROS_PER_SEC)[0].clone();
    p.trim_clip_tail(&cb, 4 * MICROS_PER_SEC);
    {
        let c = p.clip_mut(&cb).unwrap();
        c.fade_out_us = 300_000;
    }

    let lo = 10_000;
    let hi = 2_010_000;
    let cropped = p.cropped_to_range(lo, hi);

    assert_eq!(cropped.duration_us(), hi - lo);
    let mut clips = cropped.clips.clone();
    clips.sort_by_key(|c| c.start_us);
    assert_eq!(clips.len(), 2);

    // Clip A was head-trimmed at lo = 10_000: shifted to 0, source_start advanced by 10_000, fade_in cleared
    assert_eq!(clips[0].start_us, 0);
    assert_eq!(clips[0].end_us(), 2 * MICROS_PER_SEC - lo);
    assert_eq!(clips[0].source_start_us, lo);
    assert_eq!(clips[0].fade_in_us, 0);

    // Clip B was tail-trimmed at hi = 2_010_000: duration exactly 10_000, no leak past hi - lo, fade_out cleared
    assert_eq!(clips[1].start_us, 2 * MICROS_PER_SEC - lo);
    assert_eq!(clips[1].duration_us, 10_000);
    assert_eq!(clips[1].end_us(), hi - lo);
    assert_eq!(clips[1].fade_out_us, 0);
}

#[test]
fn history_dirty_stays_true_after_save_undo_then_branch_commit() {
    let mut hist = ProjectHistory::new(Project::new("p0"));
    let mut p1 = (**hist.current()).clone();
    p1.name = "p1".to_string();
    hist.commit(p1, "to p1");

    let mut p2 = (**hist.current()).clone();
    p2.name = "p2".to_string();
    hist.commit(p2, "to p2");
    hist.mark_saved();
    assert!(!hist.is_dirty());

    hist.undo().expect("undo to p1");
    assert!(hist.is_dirty());

    let mut p3 = (**hist.current()).clone();
    p3.name = "p3".to_string();
    hist.commit(p3, "to p3");
    assert!(hist.is_dirty(), "divergent commit after undo must remain dirty");
}

#[test]
fn locked_track_rejects_all_clip_mutations() {
    let mut p = Project::default();
    let v1 = p.video_tracks[0].id.clone();
    let asset = sample_video_asset("locked.mp4", 4 * MICROS_PER_SEC, false);
    let asset_id = p.add_asset(asset);

    let c1 = p.insert_asset_at(&asset_id, Some(&v1), 0)[0].clone();
    let c2 = p.insert_asset_at(&asset_id, Some(&v1), 6 * MICROS_PER_SEC)[0].clone();
    p.video_tracks[0].locked = true;

    let set1 = HashSet::from([c1.clone()]);
    assert!(!p.move_clips(&set1, MICROS_PER_SEC, &HashMap::new()));
    assert!(p.split_clips_at(&set1, 2 * MICROS_PER_SEC).is_empty());
    assert_eq!(p.delete_clips(&set1), 0);
    assert_eq!(p.ripple_delete_clips(&set1), 0);
    assert!(!p.close_gaps(&v1));
    assert!(!p.set_clip_speed(&c1, 2.0));

    // Verify clips remained completely intact
    assert_eq!(p.clips.len(), 2);
    assert_eq!(p.clip(&c1).unwrap().start_us, 0);
    assert_eq!(p.clip(&c1).unwrap().duration_us, 4 * MICROS_PER_SEC);
    assert!((p.clip(&c1).unwrap().speed - 1.0).abs() < 1e-9);
    assert_eq!(p.clip(&c2).unwrap().start_us, 6 * MICROS_PER_SEC);
}

#[test]
fn io_recovers_parent_relative_paths_and_rejects_malformed_json() {
    let root_a = make_temp_dir("io_parent_a");
    let root_b = make_temp_dir("io_parent_b");

    let shared_a = root_a.join("shared_media");
    let proj_dir_a = root_a.join("projects");
    fs::create_dir_all(&shared_a).unwrap();
    fs::create_dir_all(&proj_dir_a).unwrap();
    let media_a = shared_a.join("clip.mp4");
    fs::write(&media_a, b"parent relative media").unwrap();

    let mut project = Project::new("ParentRel");
    let asset = MediaAsset {
        id: AssetId::new(),
        path: media_a.to_string_lossy().into_owned(),
        relative_path: None,
        name: "clip.mp4".to_string(),
        kind: MediaKind::Video,
        duration_us: 2 * MICROS_PER_SEC,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: false,
    };
    let asset_id = project.add_asset(asset);

    let proj_file_a = proj_dir_a.join("edit.ccut.json");
    save_project(&project, &proj_file_a).expect("save project");

    let raw = fs::read_to_string(&proj_file_a).unwrap();
    let val: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(
        val["assets"][0]["relative_path"].as_str(),
        Some("../shared_media/clip.mp4")
    );

    // Move whole root_a -> root_b and remove root_a
    let shared_b = root_b.join("shared_media");
    let proj_dir_b = root_b.join("projects");
    fs::create_dir_all(&shared_b).unwrap();
    fs::create_dir_all(&proj_dir_b).unwrap();
    fs::copy(&media_a, shared_b.join("clip.mp4")).unwrap();
    let proj_file_b = proj_dir_b.join("edit.ccut.json");
    fs::copy(&proj_file_a, &proj_file_b).unwrap();
    fs::remove_dir_all(&root_a).unwrap();

    let loaded = load_project(&proj_file_b).expect("load with ../ relative recovery");
    assert_eq!(loaded.relocated_assets, vec![asset_id]);
    assert!(loaded.missing_assets.is_empty());
    assert!(Path::new(&loaded.project.assets[0].path).exists());

    // Malformed JSON returns ProjectIoError::Json
    let bad_json = root_b.join("corrupt.ccut.json");
    fs::write(&bad_json, "{ not valid json").unwrap();
    let err = load_project(&bad_json).expect_err("malformed json must fail");
    assert!(matches!(err, ProjectIoError::Json { .. }));

    let _ = fs::remove_dir_all(&root_b);
}

#[test]
fn image_speed_and_group_segment_speed_preserve_sync_and_ripple() {
    let mut p = Project::new("Group Speed Test");
    let v1 = p.video_tracks[0].id.clone();

    let vid_asset = p.add_asset(sample_video_asset("a.mp4", 4 * MICROS_PER_SEC, false));
    let img_asset = p.add_asset(MediaAsset {
        id: AssetId::new(),
        path: "/tmp/still.jpg".to_string(),
        relative_path: None,
        name: "still.jpg".to_string(),
        kind: MediaKind::Image,
        duration_us: 4 * MICROS_PER_SEC,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 24, den: 1 },
        has_audio: false,
    });

    // Place: [vid 0..4s] [img 4..8s] [trailing vid 8..12s]
    let c_vid = p.insert_asset_at(&vid_asset, Some(&v1), 0)[0].clone();
    let c_img = p.insert_asset_at(&img_asset, Some(&v1), 4 * MICROS_PER_SEC)[0].clone();
    let c_tail = p.insert_asset_at(&vid_asset, Some(&v1), 8 * MICROS_PER_SEC)[0].clone();

    // 1. Single Image clip speed: 2.0x halves 4s -> 2s, and 1.0x restores 4s!
    assert!(p.set_clip_speed(&c_img, 2.0));
    assert_eq!(p.clip(&c_img).unwrap().duration_us, 2 * MICROS_PER_SEC);
    assert!((p.clip(&c_img).unwrap().speed - 2.0).abs() < 1e-6);
    assert_eq!(p.clip(&c_tail).unwrap().start_us, 6 * MICROS_PER_SEC);

    assert!(p.set_clip_speed(&c_img, 1.0));
    assert_eq!(p.clip(&c_img).unwrap().duration_us, 4 * MICROS_PER_SEC);
    assert_eq!(p.clip(&c_tail).unwrap().start_us, 8 * MICROS_PER_SEC);

    // 2. Group segment speed: select [c_vid (0..4s), c_img (4..8s)] and scale by 2.0x ->
    //    c_vid becomes 0..2s (2x), c_img becomes 2..4s (2x), c_tail ripples cleanly to 4..8s!
    let group = HashSet::from([c_vid.clone(), c_img.clone()]);
    assert!(p.scale_clips_group_speed(&group, 2.0));
    assert_eq!(p.clip(&c_vid).unwrap().start_us, 0);
    assert_eq!(p.clip(&c_vid).unwrap().duration_us, 2 * MICROS_PER_SEC);
    assert!((p.clip(&c_vid).unwrap().speed - 2.0).abs() < 1e-6);

    assert_eq!(p.clip(&c_img).unwrap().start_us, 2 * MICROS_PER_SEC);
    assert_eq!(p.clip(&c_img).unwrap().duration_us, 2 * MICROS_PER_SEC);
    assert!((p.clip(&c_img).unwrap().speed - 2.0).abs() < 1e-6);

    assert_eq!(p.clip(&c_tail).unwrap().start_us, 4 * MICROS_PER_SEC);
    assert_eq!(p.clip(&c_tail).unwrap().duration_us, 4 * MICROS_PER_SEC);
}

use std::collections::{HashMap, HashSet};

use project_model::{
    AssetId, CaptionFix, CaptionStyle, CaptionTrack, ClipKind, MediaAsset, MediaKind, Project,
    Rgba, Transcript, TranscriptWord, active_caption_at, derive_caption_blocks, export_ass,
    export_srt, parse_srt, time::FrameRate,
};

fn sample_asset(name: &str, dur_us: i64) -> MediaAsset {
    MediaAsset {
        id: AssetId::new(),
        path: format!("/tmp/{name}"),
        relative_path: Some(name.to_string()),
        name: name.to_string(),
        kind: MediaKind::Video,
        duration_us: dur_us,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: true,
    }
}

fn en_transcript() -> Transcript {
    Transcript {
        language: "en".to_string(),
        words: vec![
            TranscriptWord {
                start_us: 100_000,
                end_us: 400_000,
                text: "Hello".into(),
            },
            TranscriptWord {
                start_us: 450_000,
                end_us: 900_000,
                text: "CollieCut!".into(),
            },
            TranscriptWord {
                start_us: 1_800_000,
                end_us: 2_100_000,
                text: "Smart".into(),
            },
            TranscriptWord {
                start_us: 2_150_000,
                end_us: 2_500_000,
                text: "editing".into(),
            },
            TranscriptWord {
                start_us: 2_550_000,
                end_us: 3_000_000,
                text: "rocks.".into(),
            },
        ],
    }
}

fn zh_transcript() -> Transcript {
    Transcript {
        language: "zh".to_string(),
        words: vec![
            TranscriptWord {
                start_us: 0,
                end_us: 400_000,
                text: "边牧".into(),
            },
            TranscriptWord {
                start_us: 420_000,
                end_us: 900_000,
                text: "非常".into(),
            },
            TranscriptWord {
                start_us: 920_000,
                end_us: 1_400_000,
                text: "聪明。".into(),
            },
            TranscriptWord {
                start_us: 2_100_000,
                end_us: 2_600_000,
                text: "剪辑".into(),
            },
            TranscriptWord {
                start_us: 2_650_000,
                end_us: 3_100_000,
                text: "更快。".into(),
            },
        ],
    }
}

#[test]
fn project_deserializes_legacy_json_without_caption_fields() {
    let legacy = r#"{
        "schema_version": 1,
        "name": "Legacy",
        "width": 1920,
        "height": 1080,
        "fps": {"num": 30, "den": 1},
        "video_tracks": [],
        "audio_tracks": [],
        "clips": [],
        "assets": [],
        "markers": []
    }"#;
    let project: Project = serde_json::from_str(legacy).expect("legacy json must parse");
    assert!(project.captions.is_none());
    assert!(project.caption_fixes.is_empty());
    assert!(project.asset_transcripts.is_empty());
}

#[test]
fn captions_follow_trim_split_move_and_speed_changes() {
    let mut project = Project::new("TalkingHead");
    let asset = sample_asset("talk.mp4", 4_000_000);
    let aid = project.add_asset(asset);
    project.set_asset_transcript(aid.clone(), en_transcript());

    let inserted = project.append_asset(&aid);
    let cid = inserted
        .iter()
        .find(|id| project.clip(id).is_some_and(|c| c.kind == ClipKind::Video))
        .expect("video clip inserted")
        .clone();
    project.enable_captions(Some(CaptionStyle::default()));

    // Verify linked audio clip is NOT double-captioned!
    assert_eq!(project.clips.iter().filter(|c| c.captioned).count(), 1);

    // Initial: 2 blocks split by sentence punctuation & pause
    let blocks = derive_caption_blocks(&project);
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].text(), "Hello CollieCut!");
    assert_eq!(blocks[1].text(), "Smart editing rocks.");

    // Karaoke active word advances across words inside block 0
    let active0 = active_caption_at(&project, 200_000).expect("word 0 active");
    assert_eq!(active0.lit_word, Some(0));
    let active1 = active_caption_at(&project, 500_000).expect("word 1 active");
    assert_eq!(active1.lit_word, Some(1));

    // Split clip at 1.5s -> right half retains `captioned == true` and keeps block 1 synced!
    let split_ids = project.split_clips_at(&HashSet::from([cid.clone()]), 1_500_000);
    let right_id = split_ids
        .into_iter()
        .find(|id| project.clip(id).is_some_and(|c| c.kind == ClipKind::Video))
        .expect("right video half");
    assert!(project.clip(&right_id).unwrap().captioned);

    // Move right half +1.0s later -> block 1 shifts from 1.8s to 2.8s!
    assert!(project.move_clips(&HashSet::from([right_id]), 1_000_000, &HashMap::new()));
    let moved_blocks = derive_caption_blocks(&project);
    assert_eq!(moved_blocks.len(), 2);
    assert_eq!(moved_blocks[1].start_us, 2_800_000);

    // Speed up left half to 2.0x -> block 0 times halve!
    assert!(project.set_clip_speed(&cid, 2.0));
    let fast_blocks = derive_caption_blocks(&project);
    assert_eq!(fast_blocks[0].start_us, 50_000);
    assert_eq!(fast_blocks[0].end_us, 450_000);
}

#[test]
fn caption_fixes_edit_delete_and_merge_words_across_asset_instances() {
    let mut project = Project::new("Fixes");
    let aid = project.add_asset(sample_asset("talk.mp4", 4_000_000));
    project.set_asset_transcript(aid.clone(), en_transcript());
    let inserted = project.append_asset(&aid);
    let cid = inserted
        .iter()
        .find(|id| project.clip(id).is_some_and(|c| c.kind == ClipKind::Video))
        .unwrap()
        .clone();
    project.enable_captions(None);
    for c in &mut project.clips {
        c.captioned = c.id == cid;
    }

    // Edit "CollieCut!" -> "CollieCut Pro!"
    project.set_caption_fix(
        aid.clone(),
        CaptionFix {
            source_start_us: 450_000,
            text: "CollieCut Pro!".into(),
            merged: false,
        },
    );
    // Delete "Smart"
    project.set_caption_fix(
        aid.clone(),
        CaptionFix {
            source_start_us: 1_800_000,
            text: String::new(),
            merged: false,
        },
    );
    // Merge "rocks." into "editing"
    project.set_caption_fix(
        aid.clone(),
        CaptionFix {
            source_start_us: 2_550_000,
            text: "rocks!".into(),
            merged: true,
        },
    );

    let blocks = derive_caption_blocks(&project);
    assert_eq!(blocks[0].text(), "Hello CollieCut Pro!");
    assert_eq!(blocks[1].words.len(), 1);
    assert_eq!(blocks[1].words[0].text, "editing rocks!");
    assert_eq!(blocks[1].words[0].end_us, 3_000_000);
}

#[test]
fn bilingual_transcript_search_and_srt_ass_roundtrip() {
    let zh = zh_transcript();
    assert_eq!(zh.full_text(), "边牧非常聪明。剪辑更快。");
    assert!(zh.says("非常聪明", false));
    assert!(!zh.says("猫咪", false));
    let snip = zh.snippet("聪明", true).expect("zh snippet");
    assert!(snip.matched.contains("聪明"));
    assert_eq!(zh.occurrences("剪辑").len(), 1);

    let en = en_transcript();
    assert!(en.says("hello col", true));
    assert!(!en.says("hello col", false));
    assert_eq!(en.sentences(700_000).len(), 2);
    assert_eq!(en.speech_spans(450_000).len(), 2);

    let mut project = Project::new("ExportSubs");
    let aid = project.add_asset(sample_asset("zh.mp4", 4_000_000));
    project.set_asset_transcript(aid.clone(), zh);
    let inserted = project.append_asset(&aid);
    let cid = inserted
        .iter()
        .find(|id| project.clip(id).is_some_and(|c| c.kind == ClipKind::Video))
        .unwrap()
        .clone();
    project.captions = Some(CaptionTrack {
        hidden: false,
        style: CaptionStyle {
            highlight_color: Rgba::new(1.0, 0.84, 0.25, 1.0),
            ..CaptionStyle::default()
        },
    });
    for c in &mut project.clips {
        c.captioned = c.id == cid;
    }

    let blocks = derive_caption_blocks(&project);
    assert_eq!(blocks.len(), 2);
    let srt = export_srt(&blocks);
    assert!(srt.contains("00:00:00,000 --> 00:00:01,400"));
    assert!(srt.contains("边牧非常聪明。"));

    let reparsed = parse_srt(&srt, "zh");
    assert!(!reparsed.is_empty());
    assert!(reparsed.says("边牧非常聪明", false));

    let ass = export_ass(&blocks, &CaptionStyle::default(), 1080, 1920);
    assert!(ass.contains("PlayResX: 1080"));
    assert!(ass.contains("PlayResY: 1920"));
    assert!(ass.contains("{\\kf"));
}

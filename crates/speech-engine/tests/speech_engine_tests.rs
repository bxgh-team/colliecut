use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use project_model::{
    AssetId, ClipKind, MediaAsset, MediaKind, Project, Transcript, TranscriptWord,
    derive_caption_blocks, time::FrameRate,
};
use speech_engine::{
    TalkingHeadCutOptions, TranscriptCache, VadConfig, analyze_pcm_vad, is_filler_word,
    parse_whisper_cpp_json, parse_whisperkit_json, plan_talking_head_cut, transcribe_file,
};

fn temp_dir(label: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "colliecut_speech_test_{label}_{}_{id}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn pure_rust_vad_separates_speech_bursts_and_dead_silences() {
    // 4.0 seconds @ 48 kHz stereo:
    // [0.0..0.5s] silence, [0.5..1.5s] 440Hz speech tone, [1.5..2.5s] silence,
    // [2.5..3.4s] speech tone, [3.4..4.0s] silence.
    let sr = 48_000usize;
    let total_frames = sr * 4;
    let mut pcm = vec![0.0_f32; total_frames * 2];
    for f in 0..total_frames {
        let t = f as f32 / sr as f32;
        let voiced = (0.5..1.5).contains(&t) || (2.5..3.4).contains(&t);
        let s = if voiced {
            0.25 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()
        } else {
            0.0002 * ((f % 17) as f32 / 17.0 - 0.5)
        };
        pcm[f * 2] = s;
        pcm[f * 2 + 1] = s;
    }

    let report = analyze_pcm_vad(&pcm, &VadConfig::default());
    assert_eq!(report.speech_spans.len(), 2);
    assert!(report.speech_spans[0].start_us >= 350_000 && report.speech_spans[0].start_us <= 520_000);
    assert!(report.speech_spans[0].end_us >= 1_480_000 && report.speech_spans[0].end_us <= 1_650_000);
    assert!(report.speech_spans[1].start_us >= 2_350_000 && report.speech_spans[1].start_us <= 2_520_000);
    assert!(!report.silence_spans.is_empty());
}

#[test]
fn transcript_cache_roundtrips_and_invalidates_on_file_modification() {
    let dir = temp_dir("cache");
    let media = dir.join("clip.mp4");
    fs::write(&media, b"fake-video-bytes-v1").unwrap();
    let cache = TranscriptCache::at_dir(dir.join("cache"));

    let tr = Transcript {
        language: "zh".into(),
        words: vec![TranscriptWord {
            start_us: 100_000,
            end_us: 500_000,
            text: "边牧".into(),
        }],
    };
    assert!(cache.get_for_file(&media).is_none());
    cache.put_for_file(&media, &tr).unwrap();
    assert_eq!(cache.get_for_file(&media), Some(tr));

    // Mutate file size -> cache invalidates cleanly.
    fs::write(&media, b"fake-video-bytes-v2-longer").unwrap();
    assert!(cache.get_for_file(&media).is_none());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn whisper_cpp_and_whisperkit_json_parsers_extract_word_timestamps() {
    let cpp_json = r#"{
        "result": { "language": "en" },
        "transcription": [
            {
                "offsets": { "from": 0, "to": 1200 },
                "text": " Hello CollieCut",
                "tokens": [
                    { "text": "[_BEG_]", "offsets": { "from": 0, "to": 0 } },
                    { "text": " Hello", "offsets": { "from": 100, "to": 450 } },
                    { "text": " CollieCut", "offsets": { "from": 500, "to": 1150 } }
                ]
            }
        ]
    }"#;
    let tr_cpp = parse_whisper_cpp_json(cpp_json).unwrap();
    assert_eq!(tr_cpp.language, "en");
    assert_eq!(tr_cpp.words.len(), 2);
    assert_eq!(tr_cpp.words[0].text, "Hello");
    assert_eq!(tr_cpp.words[0].start_us, 100_000);
    assert_eq!(tr_cpp.words[1].text, "CollieCut");

    let wk_json = r#"{
        "language": "zh",
        "segments": [
            {
                "start": 0.0,
                "end": 1.2,
                "text": "边牧聪明",
                "words": [
                    { "word": "边牧", "start": 0.05, "end": 0.55 },
                    { "word": "<|0.55|>", "start": 0.55, "end": 0.55 },
                    { "word": "聪明", "start": 0.60, "end": 1.15 }
                ]
            }
        ]
    }"#;
    let tr_wk = parse_whisperkit_json(wk_json).unwrap();
    assert_eq!(tr_wk.language, "zh");
    assert_eq!(tr_wk.words.len(), 2);
    assert_eq!(tr_wk.full_text(), "边牧聪明");
}

#[test]
fn transcribe_file_loads_sidecar_srt_and_populates_cache() {
    let dir = temp_dir("sidecar");
    let media = dir.join("demo.mp4");
    let srt = dir.join("demo.srt");
    fs::write(&media, b"mp4-placeholder").unwrap();
    fs::write(
        &srt,
        "1\n00:00:00,000 --> 00:00:01,500\nSmart as a Border Collie\n",
    )
    .unwrap();
    let cache = TranscriptCache::at_dir(dir.join("cache"));

    let tr = transcribe_file(&media, Some("en"), &cache, None).unwrap();
    assert!(tr.says("Border Collie", false));
    assert!(cache.get_for_file(&media).is_some());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn talking_head_cutter_removes_silences_and_fillers_while_keeping_va_and_captions_locked() {
    assert!(is_filler_word("um,"));
    assert!(is_filler_word("嗯。"));
    assert!(!is_filler_word("CollieCut"));

    let mut project = Project::new("Vlog");
    let aid = project.add_asset(MediaAsset {
        id: AssetId::new(),
        path: "/tmp/vlog.mp4".into(),
        relative_path: Some("vlog.mp4".into()),
        name: "vlog.mp4".into(),
        kind: MediaKind::Video,
        duration_us: 6_000_000,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: true,
    });
    project.set_asset_transcript(
        aid.clone(),
        Transcript {
            language: "zh".into(),
            words: vec![
                TranscriptWord {
                    start_us: 100_000,
                    end_us: 600_000,
                    text: "大家好".into(),
                },
                // 1.4s dead silence + filler "嗯"
                TranscriptWord {
                    start_us: 2_000_000,
                    end_us: 2_400_000,
                    text: "嗯".into(),
                },
                TranscriptWord {
                    start_us: 3_200_000,
                    end_us: 3_900_000,
                    text: "欢迎使用".into(),
                },
                TranscriptWord {
                    start_us: 3_950_000,
                    end_us: 4_600_000,
                    text: "CollieCut。".into(),
                },
            ],
        },
    );
    project.append_asset(&aid);
    assert_eq!(project.duration_us(), 6_000_000);

    let report = plan_talking_head_cut(
        &mut project,
        &TalkingHeadCutOptions {
            remove_silences: true,
            remove_fillers: true,
            min_silence_us: 450_000,
            pad_us: 60_000,
            enable_captions: true,
            keep_phrase: None,
        },
        None::<fn(&std::path::Path) -> Option<speech_engine::VadReport>>,
    );

    assert_eq!(report.removed_filler_count, 1);
    assert_eq!(report.kept_segments, 2);
    assert!(report.removed_silence_us > 3_000_000);
    assert!(report.captions_enabled);
    // Timeline shrank cleanly with zero gaps and linked V+A pairs!
    assert!(project.duration_us() < 2_500_000);
    let v_count = project
        .clips
        .iter()
        .filter(|c| c.kind == ClipKind::Video)
        .count();
    let a_count = project
        .clips
        .iter()
        .filter(|c| c.kind == ClipKind::Audio)
        .count();
    assert_eq!(v_count, 2);
    assert_eq!(a_count, 2);

    // Captions derived from cut timeline contain NO filler "嗯" and stay locked!
    let blocks = derive_caption_blocks(&project);
    let full: String = blocks.iter().map(|b| b.text()).collect::<Vec<_>>().join(" ");
    assert!(full.contains("大家好"));
    assert!(full.contains("欢迎使用"));
    assert!(!full.contains("嗯"));
}

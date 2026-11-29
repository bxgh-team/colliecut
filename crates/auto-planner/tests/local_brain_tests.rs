use std::time::Instant;

use auto_planner::{LocalBrainContext, LocalCommand, execute_local_brain, parse_local_commands};
use project_model::{
    AspectPreset, Clip, ClipKind, MediaAsset, MediaKind, Project, ZoomMode,
    time::{FrameRate, MICROS_PER_SEC},
};

fn sample_project() -> (Project, project_model::ClipId) {
    let mut proj = Project::new("LocalBrainTest");
    let asset_id = proj.add_asset(MediaAsset {
        id: Default::default(),
        path: "/tmp/collie.mp4".to_string(),
        relative_path: None,
        name: "collie.mp4".to_string(),
        kind: MediaKind::Video,
        duration_us: 6 * MICROS_PER_SEC,
        width: 1920,
        height: 1080,
        fps: FrameRate { num: 30, den: 1 },
        has_audio: true,
    });
    let clip_id = proj
        .append_asset(&asset_id)
        .into_iter()
        .next()
        .expect("append video+audio asset");
    (proj, clip_id)
}

#[test]
fn parses_over_50_bilingual_command_variants_under_50ms() {
    let start = Instant::now();
    type CommandCheck = fn(&[LocalCommand]) -> bool;
    let cases: &[(&str, CommandCheck)] = &[
        // Split
        ("切一刀", |c| matches!(c, [LocalCommand::SplitAtPlayhead])),
        ("这里切开", |c| matches!(c, [LocalCommand::SplitAtPlayhead])),
        ("分割片段", |c| matches!(c, [LocalCommand::SplitAtPlayhead])),
        ("split here", |c| matches!(c, [LocalCommand::SplitAtPlayhead])),
        ("cut here", |c| matches!(c, [LocalCommand::SplitAtPlayhead])),
        // Zoom
        ("放大这里", |c| matches!(c, [LocalCommand::Zoom { mode: ZoomMode::ZoomIn, .. }])),
        ("推镜", |c| matches!(c, [LocalCommand::Zoom { mode: ZoomMode::ZoomIn, .. }])),
        ("zoom in", |c| matches!(c, [LocalCommand::Zoom { mode: ZoomMode::ZoomIn, .. }])),
        ("拉远", |c| matches!(c, [LocalCommand::Zoom { mode: ZoomMode::ZoomOut, .. }])),
        ("zoom out", |c| matches!(c, [LocalCommand::Zoom { mode: ZoomMode::ZoomOut, .. }])),
        ("推进再拉回", |c| matches!(c, [LocalCommand::Zoom { mode: ZoomMode::InOut, .. }])),
        ("zoom in and out", |c| matches!(c, [LocalCommand::Zoom { mode: ZoomMode::InOut, .. }])),
        ("取消运镜", |c| matches!(c, [LocalCommand::ClearZoom])),
        ("clear zoom", |c| matches!(c, [LocalCommand::ClearZoom])),
        // Speed & SpeedRamp
        ("2倍速", |c| matches!(c, [LocalCommand::SetSpeed(s)] if (*s - 2.0).abs() < 1e-6)),
        ("double speed", |c| matches!(c, [LocalCommand::SetSpeed(s)] if (*s - 2.0).abs() < 1e-6)),
        ("慢动作", |c| matches!(c, [LocalCommand::SetSpeed(s)] if (*s - 0.5).abs() < 1e-6)),
        ("slow motion", |c| matches!(c, [LocalCommand::SetSpeed(s)] if (*s - 0.5).abs() < 1e-6)),
        ("1.5x", |c| matches!(c, [LocalCommand::SetSpeed(s)] if (*s - 1.5).abs() < 1e-6)),
        ("4倍速", |c| matches!(c, [LocalCommand::SetSpeed(s)] if (*s - 4.0).abs() < 1e-6)),
        ("曲线变速", |c| matches!(c, [LocalCommand::ApplyHeroSpeedRamp])),
        ("hero ramp", |c| matches!(c, [LocalCommand::ApplyHeroSpeedRamp])),
        ("恢复原速", |c| matches!(c, [LocalCommand::ClearSpeedRamp])),
        ("normal speed", |c| matches!(c, [LocalCommand::ClearSpeedRamp])),
        // Reverse & Freeze
        ("倒放", |c| matches!(c, [LocalCommand::ReverseClip])),
        ("reverse", |c| matches!(c, [LocalCommand::ReverseClip])),
        ("定格2秒", |c| matches!(c, [LocalCommand::FreezeFrame { hold_secs }] if (*hold_secs - 2.0).abs() < 1e-6)),
        ("freeze frame 3s", |c| matches!(c, [LocalCommand::FreezeFrame { hold_secs }] if (*hold_secs - 3.0).abs() < 1e-6)),
        // Captions & Silences
        ("加字幕", |c| matches!(c, [LocalCommand::EnableCaptions])),
        ("turn on captions", |c| matches!(c, [LocalCommand::EnableCaptions])),
        ("关闭字幕", |c| matches!(c, [LocalCommand::DisableCaptions])),
        ("hide captions", |c| matches!(c, [LocalCommand::DisableCaptions])),
        ("去气口", |c| matches!(c, [LocalCommand::CutSilences])),
        ("cut silences", |c| matches!(c, [LocalCommand::CutSilences])),
        // Loudness & Audio
        ("统一音量", |c| matches!(c, [LocalCommand::NormalizeLoudness { .. }])),
        ("normalize audio", |c| matches!(c, [LocalCommand::NormalizeLoudness { .. }])),
        ("equalize audio", |c| matches!(c, [LocalCommand::NormalizeLoudness { .. }])),
        ("背景音闪避", |c| matches!(c, [LocalCommand::AutoDuckBgm])),
        ("duck bgm", |c| matches!(c, [LocalCommand::AutoDuckBgm])),
        ("静音", |c| matches!(c, [LocalCommand::MuteAudio])),
        ("mute", |c| matches!(c, [LocalCommand::MuteAudio])),
        // Looks & Grade
        ("黑白", |c| matches!(c, [LocalCommand::SetLook(l)] if l == "Mono")),
        ("warm film", |c| matches!(c, [LocalCommand::SetLook(l)] if l == "Warm film")),
        ("电影感胶片", |c| matches!(c, [LocalCommand::SetLook(l)] if l == "Film print")),
        ("去掉滤镜", |c| matches!(c, [LocalCommand::SetLook(l)] if l == "none")),
        ("提亮一点", |c| matches!(c, [LocalCommand::AdjustGrade { exposure, .. }] if *exposure > 0.1)),
        ("darker", |c| matches!(c, [LocalCommand::AdjustGrade { exposure, .. }] if *exposure < -0.1)),
        // Aspect
        ("竖屏", |c| matches!(c, [LocalCommand::SetAspect(AspectPreset::Vertical9x16)])),
        ("16:9", |c| matches!(c, [LocalCommand::SetAspect(AspectPreset::Widescreen16x9)])),
        ("square", |c| matches!(c, [LocalCommand::SetAspect(AspectPreset::Square1x1)])),
        // Title / Dissolve / Duplicate / Detach / Marker / Delete
        ("结尾加标题「边牧聪明」", |c| matches!(c, [LocalCommand::AddTitle { text, at_end: true, .. }] if text == "边牧聪明")),
        ("add title \"Hello\" at end", |c| matches!(c, [LocalCommand::AddTitle { text, at_end: true, .. }] if text == "Hello")),
        ("加叠化转场", |c| matches!(c, [LocalCommand::AddCrossDissolve { .. }])),
        ("cross dissolve", |c| matches!(c, [LocalCommand::AddCrossDissolve { .. }])),
        ("复制片段", |c| matches!(c, [LocalCommand::DuplicateSelected])),
        ("分离音频", |c| matches!(c, [LocalCommand::DetachAudio])),
        ("打标记「高光」", |c| matches!(c, [LocalCommand::AddMarker { name }] if name == "高光")),
        ("删除选中", |c| matches!(c, [LocalCommand::DeleteSelected])),
    ];

    assert!(cases.len() >= 55);
    for (prompt, check) in cases {
        let cmds = parse_local_commands(prompt);
        assert!(check(&cmds), "prompt '{prompt}' parsed as {cmds:?}");
    }

    // Montage/creative prompts MUST escalate cleanly (empty local commands).
    assert!(parse_local_commands("做个10秒快节奏卡点混剪").is_empty());
    assert!(parse_local_commands("Inspect sunset.png and make a highlight reel").is_empty());
    assert!(parse_local_commands("为什么这段太暗？").is_empty());

    assert!(
        start.elapsed().as_millis() < 50,
        "all {} parses took {:?}",
        cases.len(),
        start.elapsed()
    );
}

#[test]
fn executes_compound_bilingual_commands_directly_on_project() {
    let (mut proj, cid) = sample_project();
    let ctx = LocalBrainContext {
        playhead_us: 2 * MICROS_PER_SEC,
        selected_clips: vec![cid.clone()],
    };

    // Compound command: zoom in + warm film + vertical + ending title + captions.
    let res = execute_local_brain(
        &mut proj,
        "放大这里 暖色 竖屏 结尾加标题「CollieCut」 加字幕",
        &ctx,
    )
    .expect("matched local brain");
    assert!(res.changed);
    assert_eq!(proj.width, 1080);
    assert_eq!(proj.height, 1920);
    assert!(proj.captions.is_some());
    assert!(proj.clip(&cid).unwrap().transform.unwrap().zoom.is_some());
    assert_eq!(
        proj.clip(&cid).unwrap().grade.as_ref().unwrap().look,
        "Warm film"
    );
    assert!(proj
        .clips
        .iter()
        .any(|c: &Clip| c.kind == ClipKind::Text && c.text.text == "CollieCut"));

    // Split + Freeze Frame at playhead.
    let res2 = execute_local_brain(&mut proj, "切一刀", &ctx).expect("split");
    assert!(res2.changed);
    assert!(proj.clips.iter().filter(|c| c.kind == ClipKind::Video).count() >= 2);

    let res3 = execute_local_brain(&mut proj, "定格2秒", &ctx).expect("freeze");
    assert!(res3.changed);
    assert!(proj.clips.iter().any(|c| c.freeze_frame_us.is_some()));
}

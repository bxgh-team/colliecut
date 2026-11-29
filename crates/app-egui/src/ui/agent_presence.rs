//! Live external MCP `AgentPresence` multi-cursor overlay & `AgentConnect` snippet generators.
//!
//! Whenever an external MCP agent (`Claude`, `Cursor`, `Codex`, `Antigravity`, etc.) invokes a
//! tool on CollieCut's local HTTP MCP server, its named colored cursor glides smoothly to the
//! edited clip / timeline / inspector / media bin anchor, bobs gently while idle, and fades out
//! cleanly after 12 seconds without activity.

use std::collections::HashMap;
use std::time::Instant;

use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Shape, Stroke, pos2, vec2};
use mcp_server::AgentPresenceEvent;

use crate::ui::magic_show::UiLayoutAnchors;

/// Seconds a parked external agent cursor lingers before fading out.
pub const PRESENCE_LINGER_SECS: f32 = 12.0;
const PRESENCE_FADE_SECS: f32 = 0.5;
const GLIDE_DURATION_SECS: f32 = 0.32;

/// Returns a distinct brand color for known external AI agents, or a deterministic palette fallback.
pub fn agent_brand_color(name: &str) -> Color32 {
    let lower = name.trim().to_ascii_lowercase();
    if lower.contains("claude") {
        Color32::from_rgb(0xD9, 0x78, 0x57) // Warm terracotta
    } else if lower.contains("codex") || lower.contains("chatgpt") || lower.contains("openai") {
        Color32::from_rgb(0x10, 0xA3, 0x7F) // Emerald
    } else if lower.contains("cursor") {
        Color32::from_rgb(0x38, 0xBD, 0xF8) // Sky blue
    } else if lower.contains("antigravity") || lower.contains("gemini") {
        Color32::from_rgb(0x8B, 0x5C, 0xF6) // CollieCut violet
    } else if lower.contains("windsurf") {
        Color32::from_rgb(0x14, 0xB8, 0xA6) // Teal
    } else {
        const FALLBACK: [Color32; 5] = [
            Color32::from_rgb(0xF5, 0x9E, 0x0B),
            Color32::from_rgb(0xEC, 0x48, 0x99),
            Color32::from_rgb(0x63, 0x66, 0xF1),
            Color32::from_rgb(0x22, 0xC5, 0x5E),
            Color32::from_rgb(0xEF, 0x44, 0x44),
        ];
        let hash = lower
            .bytes()
            .fold(0usize, |acc, b| acc.wrapping_mul(31).wrapping_add(b as usize));
        FALLBACK[hash % FALLBACK.len()]
    }
}

/// Generates ready-to-paste `AgentConnect` MCP client configuration snippets for popular clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentClientKind {
    ClaudeCode,
    Cursor,
    Codex,
    Antigravity,
}

impl AgentClientKind {
    pub const ALL: [Self; 4] = [
        Self::ClaudeCode,
        Self::Cursor,
        Self::Codex,
        Self::Antigravity,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Cursor => "Cursor",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
        }
    }

    pub fn config_snippet(self, port: u16) -> String {
        let url = format!("http://127.0.0.1:{port}/mcp");
        match self {
            Self::ClaudeCode => format!("claude mcp add --transport http colliecut {url}"),
            Self::Cursor => format!(
                "{{\n  \"mcpServers\": {{\n    \"colliecut\": {{\n      \"url\": \"{url}\"\n    }}\n  }}\n}}"
            ),
            Self::Codex => format!("codex mcp add colliecut --url {url}"),
            Self::Antigravity => format!(
                "{{\n  \"mcpServers\": {{\n    \"colliecut\": {{\n      \"serverUrl\": \"{url}\"\n    }}\n  }}\n}}"
            ),
        }
    }
}

#[derive(Debug, Clone)]
struct LiveAgentCursor {
    name: String,
    color: Color32,
    tool_label: String,
    from: Pos2,
    target: Pos2,
    moved_at: Instant,
    last_seen: Instant,
}

/// Manages live floating cursors for external MCP agents operating on CollieCut.
#[derive(Debug, Default)]
pub struct AgentPresenceOverlay {
    cursors: HashMap<String, LiveAgentCursor>,
    last_seq: u64,
}

impl AgentPresenceOverlay {
    pub fn new() -> Self {
        Self::default()
    }

    /// Last ingested MCP presence sequence number.
    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    /// Returns `true` while at least one external agent cursor is visible on screen.
    pub fn has_active(&self) -> bool {
        let now = Instant::now();
        self.cursors.values().any(|c| {
            now.saturating_duration_since(c.last_seen).as_secs_f32()
                < PRESENCE_LINGER_SECS + PRESENCE_FADE_SECS
        })
    }

    /// Ingests newly arrived [`AgentPresenceEvent`]s and updates cursor targets smoothly.
    pub fn ingest(
        &mut self,
        events: &[AgentPresenceEvent],
        anchors: &UiLayoutAnchors,
        screen: Rect,
    ) {
        let now = Instant::now();
        for ev in events {
            self.last_seq = self.last_seq.max(ev.seq);
            let target = resolve_event_anchor(ev, anchors, screen);
            let color = agent_brand_color(&ev.agent_name);
            let entry = self
                .cursors
                .entry(ev.agent_name.clone())
                .or_insert_with(|| LiveAgentCursor {
                    name: ev.agent_name.clone(),
                    color,
                    tool_label: ev.tool_name.clone(),
                    from: pos2(target.x - 42.0, target.y - 26.0),
                    target,
                    moved_at: now,
                    last_seen: now,
                });
            let cur_pos = eval_cursor_pos(entry, now);
            entry.from = cur_pos;
            entry.target = target;
            entry.tool_label = ev.tool_name.clone();
            entry.color = color;
            entry.moved_at = now;
            entry.last_seen = now;
        }
    }

    /// Paints all active external agent cursors and prunes expired ones.
    pub fn paint(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        self.cursors.retain(|_, c| {
            now.saturating_duration_since(c.last_seen).as_secs_f32()
                < PRESENCE_LINGER_SECS + PRESENCE_FADE_SECS
        });
        if self.cursors.is_empty() {
            return;
        }

        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("colliecut_agent_presence_overlay"))
            .order(egui::Order::Tooltip)
            .interactable(false)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let painter = ui.painter();
                for (idx, cursor) in self.cursors.values().enumerate() {
                    let age = now.saturating_duration_since(cursor.last_seen).as_secs_f32();
                    let alpha = if age <= PRESENCE_LINGER_SECS {
                        1.0
                    } else {
                        ((PRESENCE_LINGER_SECS + PRESENCE_FADE_SECS - age) / PRESENCE_FADE_SECS)
                            .clamp(0.0, 1.0)
                    };
                    if alpha <= 0.01 {
                        continue;
                    }
                    let base = eval_cursor_pos(cursor, now);
                    let bob = (age * 2.2 + (idx as f32) * 1.1).sin() * 2.0;
                    let tip = pos2(base.x, base.y + bob);
                    paint_agent_cursor(painter, tip, cursor, alpha);
                }
            });
    }
}

fn eval_cursor_pos(cursor: &LiveAgentCursor, now: Instant) -> Pos2 {
    let dt = now.saturating_duration_since(cursor.moved_at).as_secs_f32();
    let t = (dt / GLIDE_DURATION_SECS).clamp(0.0, 1.0);
    // Smoothstep ease-out
    let ease = t * t * (3.0 - 2.0 * t);
    pos2(
        cursor.from.x + (cursor.target.x - cursor.from.x) * ease,
        cursor.from.y + (cursor.target.y - cursor.from.y) * ease,
    )
}

fn resolve_event_anchor(
    ev: &AgentPresenceEvent,
    anchors: &UiLayoutAnchors,
    screen: Rect,
) -> Pos2 {
    if let Some(ref cid) = ev.clip_id
        && let Some(rect) = anchors.clip_rects.get(cid)
    {
        return rect.center();
    }
    match ev.tool_name.as_str() {
        "import_media" | "download_media" | "list_media" | "search_media" | "look_at_media"
        | "note_media" => {
            if let Some(r) = anchors.media_bin_rect {
                return pos2(r.center().x, r.top() + r.height().min(120.0) * 0.5);
            }
        }
        "set_grade" | "set_transform" | "set_title_style" | "set_solid_color" | "set_audio"
        | "set_speed" | "set_speed_ramp" | "reverse_clip" => {
            if let Some(r) = anchors.inspector_rect {
                return pos2(r.center().x, r.top() + r.height().min(160.0) * 0.5);
            }
        }
        _ => {}
    }
    if let Some(r) = anchors.timeline_lanes_rect {
        let frac = ev
            .time_us
            .map(|t| ((t as f32) / 30_000_000.0).clamp(0.08, 0.92))
            .unwrap_or(0.35);
        return pos2(r.left() + r.width() * frac, r.center().y);
    }
    screen.center()
}

fn paint_agent_cursor(
    painter: &egui::Painter,
    tip: Pos2,
    cursor: &LiveAgentCursor,
    alpha: f32,
) {
    let a = (alpha * 255.0).round() as u8;
    let fill = Color32::from_rgba_unmultiplied(
        cursor.color.r(),
        cursor.color.g(),
        cursor.color.b(),
        a,
    );
    let border = Color32::from_rgba_unmultiplied(255, 255, 255, a);
    let shadow = Color32::from_rgba_unmultiplied(0, 0, 0, (alpha * 110.0).round() as u8);

    // Classic sharp multiplayer pointer triangle
    let pts = vec![
        tip,
        tip + vec2(0.0, 17.0),
        tip + vec2(4.5, 13.0),
        tip + vec2(12.5, 12.5),
    ];
    let shadow_pts: Vec<Pos2> = pts.iter().map(|p| *p + vec2(1.0, 1.5)).collect();
    painter.add(Shape::convex_polygon(shadow_pts, shadow, Stroke::NONE));
    painter.add(Shape::convex_polygon(
        pts,
        fill,
        Stroke::new(1.25, border),
    ));

    // Name + tool pill tag docked to bottom-right of pointer
    let label = format!("{} · {}", cursor.name, cursor.tool_label);
    let font = FontId::proportional(10.5);
    let galley = painter.layout_no_wrap(label, font, border);
    let tag_pos = tip + vec2(12.0, 15.0);
    let tag_rect = Rect::from_min_size(tag_pos, galley.size() + vec2(12.0, 5.0));
    painter.rect_filled(tag_rect, CornerRadius::same(6), fill);
    painter.galley(tag_rect.min + vec2(6.0, 2.5), galley, border);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brand_colors_and_agent_connect_snippets_are_valid() {
        assert_ne!(agent_brand_color("Claude"), agent_brand_color("Codex"));
        assert_ne!(agent_brand_color("Cursor"), agent_brand_color("Antigravity"));
        for client in AgentClientKind::ALL {
            let s = client.config_snippet(17865);
            assert!(s.contains("17865"), "snippet for {:?}: {s}", client);
            assert!(s.contains("colliecut"));
        }
    }

    #[test]
    fn presence_overlay_ingests_and_renders_safely_on_empty_anchors() {
        let mut overlay = AgentPresenceOverlay::new();
        let events = vec![AgentPresenceEvent {
            seq: 1,
            agent_name: "Claude".to_string(),
            tool_name: "set_grade".to_string(),
            clip_id: None,
            time_us: Some(2_000_000),
            timestamp_ms: 1000,
        }];
        let anchors = UiLayoutAnchors::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0));
        overlay.ingest(&events, &anchors, screen);
        assert_eq!(overlay.last_seq(), 1);
        assert!(overlay.has_active());

        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            overlay.paint(ctx);
        });
    }
}

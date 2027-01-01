//! Pure, deterministic stage layout engine and calm active-speaker tracker
//! shared by both iOS and Android call UIs.
//!
//! Design goals (critiqued against VERA's `AdaptiveGridLayout`/`ActiveSpeakerLayout`):
//! - Every tile keeps its bare `participant.id` (or `"__local__"` for self-view)
//!   across every layout mode and participant count, so the UI can host all live
//!   video views in a single flat container and spring-animate `(x, y, w, h)`
//!   without tearing down `MetalVideoView` or Android `SurfaceView`.
//! - Grid geometry adapts to the container's natural orientation instead of
//!   forcing a hardcoded 16:9 card box on portrait phones, and centers incomplete
//!   last rows cleanly.
//! - Active speaker promotion uses a hold window (hysteresis) so crosstalk and
//!   brief noises do not ping-pong the main stage.
//! - Excess participants collapse into an overflow tile (`+N`) and return an
//!   exact `visible_remote_ids` set so off-screen streams can pause SFU forwarding
//!   and software `dav2d` decoding.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const LOCAL_TILE_ID: &str = "__local__";

/// Calm active-speaker tracker with hold-window hysteresis.
#[derive(Debug)]
pub struct ActiveSpeakerTracker {
    current_id: Option<String>,
    last_switch: Instant,
    hold_duration: Duration,
    min_level: f32,
}

impl Default for ActiveSpeakerTracker {
    fn default() -> Self {
        Self::new(Duration::from_millis(1500), 0.15)
    }
}

impl ActiveSpeakerTracker {
    pub fn new(hold_duration: Duration, min_level: f32) -> Self {
        Self {
            current_id: None,
            last_switch: Instant::now() - hold_duration,
            hold_duration,
            min_level,
        }
    }

    pub fn current(&self) -> Option<&str> {
        self.current_id.as_deref()
    }

    /// Removes the current speaker immediately if they disconnected.
    pub fn remove(&mut self, participant_id: &str) {
        if self.current_id.as_deref() == Some(participant_id) {
            self.current_id = None;
        }
    }

    /// Updates active speaker from `(participant_id, audio_level)` candidates
    /// (typically remote participants from LiveKit's `ActiveSpeakersChanged`).
    /// Returns `true` if the active speaker ID changed.
    pub fn update(&mut self, candidates: &[(&str, f32)], now: Instant) -> bool {
        let best = candidates
            .iter()
            .filter(|(_, level)| *level >= self.min_level)
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(id, _)| *id);

        let Some(best_id) = best else {
            // Keep the last speaker sticky on stage until someone else speaks
            // (so the stage does not jump during natural pauses between sentences).
            return false;
        };

        if self.current_id.as_deref() == Some(best_id) {
            return false;
        }

        if self.current_id.is_none() || now.duration_since(self.last_switch) >= self.hold_duration {
            self.current_id = Some(best_id.to_string());
            self.last_switch = now;
            return true;
        }

        false
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LayoutMode {
    #[default]
    Speaker,
    Grid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TileRole {
    Full,
    Main,
    Strip,
    Grid,
    Pip,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutParticipant {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub is_screenshare: bool,
    #[serde(default)]
    pub is_pinned: bool,
    #[serde(default)]
    pub is_active_speaker: bool,
    #[serde(default)]
    pub joined_seq: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutRequest {
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub top_inset: f32,
    #[serde(default)]
    pub bottom_inset: f32,
    #[serde(default)]
    pub mode: LayoutMode,
    /// 0 = bottom-right, 1 = bottom-left, 2 = top-left, 3 = top-right.
    #[serde(default)]
    pub pip_corner: u8,
    #[serde(default)]
    pub include_self: bool,
    #[serde(default)]
    pub participants: Vec<LayoutParticipant>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TilePlacement {
    pub id: String,
    pub is_local: bool,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub corner_radius: f32,
    pub z_index: f32,
    pub role: TileRole,
    pub compact_badge: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverflowPlacement {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub corner_radius: f32,
    pub hidden_ids: Vec<String>,
    pub hidden_names: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StageLayout {
    pub tiles: Vec<TilePlacement>,
    pub overflow: Option<OverflowPlacement>,
    pub visible_remote_ids: Vec<String>,
}

/// Deterministic display priority:
/// 1. Screenshare (content sharing always takes the stage)
/// 2. Pinned
/// 3. Active speaker
/// 4. Join order (ascending, stable across joins/leaves)
/// 5. Name, then ID
pub fn order_participants(participants: &[LayoutParticipant]) -> Vec<LayoutParticipant> {
    let mut out = participants.to_vec();
    out.sort_by(|a, b| {
        b.is_screenshare
            .cmp(&a.is_screenshare)
            .then_with(|| b.is_pinned.cmp(&a.is_pinned))
            .then_with(|| b.is_active_speaker.cmp(&a.is_active_speaker))
            .then_with(|| a.joined_seq.cmp(&b.joined_seq))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

/// Computes exact target rects for every visible tile in one flat stage.
pub fn compute_stage_layout(req: &LayoutRequest) -> StageLayout {
    let w = req.width.max(1.0);
    let h = req.height.max(1.0);
    let is_landscape = w > h;
    let ordered = order_participants(&req.participants);

    // Waiting alone in the room: keep local self-view as movable PiP if publishing.
    if ordered.is_empty() {
        let mut tiles = Vec::new();
        if req.include_self {
            tiles.push(pip_tile(
                w,
                h,
                req.top_inset,
                req.bottom_inset,
                req.pip_corner,
                is_landscape,
            ));
        }
        return StageLayout {
            tiles,
            overflow: None,
            visible_remote_ids: Vec::new(),
        };
    }

    let mut layout = match req.mode {
        LayoutMode::Speaker => compute_speaker_layout(req, &ordered, w, h, is_landscape),
        LayoutMode::Grid => compute_grid_layout(req, &ordered, w, h, is_landscape),
    };

    let mut seen = HashSet::new();
    layout.visible_remote_ids = layout
        .tiles
        .iter()
        .filter(|t| !t.is_local)
        .filter(|t| seen.insert(t.id.clone()))
        .map(|t| t.id.clone())
        .collect();
    layout
}

fn pip_tile(
    w: f32,
    h: f32,
    top_inset: f32,
    bottom_inset: f32,
    corner: u8,
    is_landscape: bool,
) -> TilePlacement {
    let (pw, ph) = if is_landscape {
        (152.0_f32.min(w * 0.28), 104.0_f32.min(h * 0.32))
    } else {
        (112.0_f32.min(w * 0.32), 152.0_f32.min(h * 0.26))
    };
    let margin_x = 12.0_f32;
    let top_y = (top_inset + 10.0).min((h - ph - 12.0).max(0.0));
    let bottom_y = (h - bottom_inset - ph - 12.0).max(top_y);
    let left_x = margin_x;
    let right_x = (w - pw - margin_x).max(margin_x);

    let (x, y) = match corner % 4 {
        1 => (left_x, bottom_y),
        2 => (left_x, top_y),
        3 => (right_x, top_y),
        _ => (right_x, bottom_y),
    };

    TilePlacement {
        id: LOCAL_TILE_ID.into(),
        is_local: true,
        x,
        y,
        width: pw.max(1.0),
        height: ph.max(1.0),
        corner_radius: 16.0,
        z_index: 10.0,
        role: TileRole::Pip,
        compact_badge: true,
    }
}

fn compute_speaker_layout(
    req: &LayoutRequest,
    ordered: &[LayoutParticipant],
    w: f32,
    h: f32,
    is_landscape: bool,
) -> StageLayout {
    // 1 remote participant -> full-bleed hero + floating self PiP.
    if ordered.len() == 1 {
        let mut tiles = vec![TilePlacement {
            id: ordered[0].id.clone(),
            is_local: false,
            x: 0.0,
            y: 0.0,
            width: w,
            height: h,
            corner_radius: 0.0,
            z_index: 0.0,
            role: TileRole::Full,
            compact_badge: false,
        }];
        if req.include_self {
            tiles.push(pip_tile(
                w,
                h,
                req.top_inset,
                req.bottom_inset,
                req.pip_corner,
                is_landscape,
            ));
        }
        return StageLayout {
            tiles,
            overflow: None,
            visible_remote_ids: Vec::new(),
        };
    }

    // 2+ remote participants -> prominent main speaker + secondary strip (portrait)
    // or right sidebar (landscape), with +N overflow when more than 3 secondary items exist.
    let pad = 8.0_f32;
    let gap = 8.0_f32;
    let safe_x = pad;
    let safe_y = req.top_inset + 6.0;
    let safe_w = (w - pad * 2.0).max(1.0);
    let safe_h = (h - safe_y - req.bottom_inset - 6.0).max(1.0);

    let main_p = &ordered[0];
    let rest = &ordered[1..];

    let mut tiles = Vec::new();
    let mut overflow = None;

    if is_landscape {
        let strip_w = (safe_w * 0.28).clamp(112.0, 220.0).min(safe_w * 0.42);
        let main_w = (safe_w - strip_w - gap).max(1.0);
        tiles.push(TilePlacement {
            id: main_p.id.clone(),
            is_local: false,
            x: safe_x,
            y: safe_y,
            width: main_w,
            height: safe_h,
            corner_radius: 14.0,
            z_index: 0.0,
            role: TileRole::Main,
            compact_badge: false,
        });

        let strip_x = safe_x + main_w + gap;
        let max_slots = ((safe_h + gap) / (76.0 + gap)).floor().clamp(2.0, 4.0) as usize;
        place_secondary_strip(
            rest,
            req.include_self,
            strip_x,
            safe_y,
            strip_w,
            safe_h,
            gap,
            max_slots,
            true,
            &mut tiles,
            &mut overflow,
        );
    } else {
        let strip_h = (safe_h * 0.22).clamp(108.0, 156.0).min(safe_h * 0.36);
        let main_h = (safe_h - strip_h - gap).max(1.0);
        tiles.push(TilePlacement {
            id: main_p.id.clone(),
            is_local: false,
            x: safe_x,
            y: safe_y,
            width: safe_w,
            height: main_h,
            corner_radius: 14.0,
            z_index: 0.0,
            role: TileRole::Main,
            compact_badge: false,
        });

        let strip_y = safe_y + main_h + gap;
        let max_slots = ((safe_w + gap) / (88.0 + gap)).floor().clamp(2.0, 4.0) as usize;
        place_secondary_strip(
            rest,
            req.include_self,
            safe_x,
            strip_y,
            safe_w,
            strip_h,
            gap,
            max_slots,
            false,
            &mut tiles,
            &mut overflow,
        );
    }

    StageLayout {
        tiles,
        overflow,
        visible_remote_ids: Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn place_secondary_strip(
    rest_remotes: &[LayoutParticipant],
    include_self: bool,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    gap: f32,
    max_slots: usize,
    vertical: bool,
    tiles: &mut Vec<TilePlacement>,
    overflow: &mut Option<OverflowPlacement>,
) {
    let self_slots = usize::from(include_self);
    let total_items = rest_remotes.len() + self_slots;
    if total_items == 0 {
        return;
    }

    let (visible_remotes, hidden_remotes): (&[LayoutParticipant], &[LayoutParticipant]) =
        if total_items <= max_slots {
            (rest_remotes, &[])
        } else {
            // Reserve 1 slot for overflow tile (and 1 for self if publishing).
            // Allow 0 secondary remotes when only self + overflow fit in the strip
            // (the main remote remains visible on the primary stage).
            let remote_cap = max_slots.saturating_sub(1 + self_slots);
            let split = remote_cap.min(rest_remotes.len());
            (&rest_remotes[..split], &rest_remotes[split..])
        };

    let slot_count = visible_remotes.len() + self_slots + usize::from(!hidden_remotes.is_empty());
    let slot_count_f = slot_count.max(1) as f32;

    let (slot_w, slot_h) = if vertical {
        (
            w,
            ((h - gap * (slot_count_f - 1.0)) / slot_count_f).max(1.0),
        )
    } else {
        (
            ((w - gap * (slot_count_f - 1.0)) / slot_count_f).max(1.0),
            h,
        )
    };

    let mut idx = 0usize;
    let slot_pos = |i: usize| -> (f32, f32) {
        if vertical {
            (x, y + i as f32 * (slot_h + gap))
        } else {
            (x + i as f32 * (slot_w + gap), y)
        }
    };

    for p in visible_remotes {
        let (sx, sy) = slot_pos(idx);
        tiles.push(TilePlacement {
            id: p.id.clone(),
            is_local: false,
            x: sx,
            y: sy,
            width: slot_w,
            height: slot_h,
            corner_radius: 12.0,
            z_index: 1.0,
            role: TileRole::Strip,
            compact_badge: slot_w < 150.0,
        });
        idx += 1;
    }

    if include_self {
        let (sx, sy) = slot_pos(idx);
        tiles.push(TilePlacement {
            id: LOCAL_TILE_ID.into(),
            is_local: true,
            x: sx,
            y: sy,
            width: slot_w,
            height: slot_h,
            corner_radius: 12.0,
            z_index: 1.0,
            role: TileRole::Strip,
            compact_badge: slot_w < 150.0,
        });
        idx += 1;
    }

    if !hidden_remotes.is_empty() {
        let (sx, sy) = slot_pos(idx);
        *overflow = Some(OverflowPlacement {
            x: sx,
            y: sy,
            width: slot_w,
            height: slot_h,
            corner_radius: 12.0,
            hidden_ids: hidden_remotes.iter().map(|p| p.id.clone()).collect(),
            hidden_names: hidden_remotes.iter().map(|p| p.name.clone()).collect(),
        });
    }
}

fn compute_grid_layout(
    req: &LayoutRequest,
    ordered: &[LayoutParticipant],
    w: f32,
    h: f32,
    is_landscape: bool,
) -> StageLayout {
    const MAX_GRID_SLOTS: usize = 6;

    let pad = 8.0_f32;
    let gap = 6.0_f32;
    let safe_x = pad;
    let safe_y = req.top_inset + 6.0;
    let safe_w = (w - pad * 2.0).max(1.0);
    let safe_h = (h - safe_y - req.bottom_inset - 6.0).max(1.0);

    let self_slots = usize::from(req.include_self);
    let total_items = ordered.len() + self_slots;

    let (visible_remotes, hidden_remotes): (&[LayoutParticipant], &[LayoutParticipant]) =
        if total_items <= MAX_GRID_SLOTS {
            (ordered, &[])
        } else {
            let remote_cap = MAX_GRID_SLOTS.saturating_sub(1 + self_slots).max(1);
            let split = remote_cap.min(ordered.len());
            (&ordered[..split], &ordered[split..])
        };

    let n = visible_remotes.len() + self_slots + usize::from(!hidden_remotes.is_empty());
    let (cols, rows) = pick_optimal_grid(n, safe_w, safe_h, is_landscape);

    let cell_w = ((safe_w - gap * (cols as f32 - 1.0)) / cols as f32).max(1.0);
    let cell_h = ((safe_h - gap * (rows as f32 - 1.0)) / rows as f32).max(1.0);

    let mut tiles = Vec::with_capacity(n);
    let mut overflow = None;

    let tile_rect = |index: usize| -> (f32, f32) {
        let row = index / cols;
        let col = index % cols;
        let items_in_row = if row == rows - 1 {
            let rem = n % cols;
            if rem == 0 {
                cols
            } else {
                rem
            }
        } else {
            cols
        };
        // Center incomplete last row horizontally for a balanced grid.
        let row_w = items_in_row as f32 * cell_w + (items_in_row.saturating_sub(1)) as f32 * gap;
        let row_x = safe_x + (safe_w - row_w) * 0.5;
        let tx = row_x + col as f32 * (cell_w + gap);
        let ty = safe_y + row as f32 * (cell_h + gap);
        (tx, ty)
    };

    let mut idx = 0usize;
    for p in visible_remotes {
        let (tx, ty) = tile_rect(idx);
        tiles.push(TilePlacement {
            id: p.id.clone(),
            is_local: false,
            x: tx,
            y: ty,
            width: cell_w,
            height: cell_h,
            corner_radius: 14.0,
            z_index: 0.0,
            role: TileRole::Grid,
            compact_badge: cell_w < 150.0,
        });
        idx += 1;
    }

    if req.include_self {
        let (tx, ty) = tile_rect(idx);
        tiles.push(TilePlacement {
            id: LOCAL_TILE_ID.into(),
            is_local: true,
            x: tx,
            y: ty,
            width: cell_w,
            height: cell_h,
            corner_radius: 14.0,
            z_index: 0.0,
            role: TileRole::Grid,
            compact_badge: cell_w < 150.0,
        });
        idx += 1;
    }

    if !hidden_remotes.is_empty() {
        let (tx, ty) = tile_rect(idx);
        overflow = Some(OverflowPlacement {
            x: tx,
            y: ty,
            width: cell_w,
            height: cell_h,
            corner_radius: 14.0,
            hidden_ids: hidden_remotes.iter().map(|p| p.id.clone()).collect(),
            hidden_names: hidden_remotes.iter().map(|p| p.name.clone()).collect(),
        });
    }

    StageLayout {
        tiles,
        overflow,
        visible_remote_ids: Vec::new(),
    }
}

/// Space-maximizing grid column/row picker adapted to the container orientation.
/// Unlike VERA's hardcoded 16:9 card box, targets a balanced cell ratio that
/// matches portrait phones (~3:4) vs landscape screens (~4:3).
fn pick_optimal_grid(n: usize, safe_w: f32, safe_h: f32, is_landscape: bool) -> (usize, usize) {
    match n {
        0 | 1 => return (1, 1),
        // Orientation-aware 2-up: stacked in portrait, side-by-side in landscape.
        2 => return if is_landscape { (2, 1) } else { (1, 2) },
        _ => {}
    }

    let target_aspect = if is_landscape {
        4.0_f32 / 3.0
    } else {
        3.0_f32 / 4.0
    };
    let max_cols = n.min(if is_landscape { 4 } else { 3 });

    let mut best = (2usize, n.div_ceil(2));
    let mut best_score = f32::NEG_INFINITY;

    for cols in 1..=max_cols {
        let rows = n.div_ceil(cols);
        let cw = safe_w / cols as f32;
        let ch = safe_h / rows as f32;
        if cw < 72.0 || ch < 72.0 {
            continue;
        }
        let cell_aspect = cw / ch;
        let aspect_err = (cell_aspect / target_aspect).ln().abs();
        let aspect_score = (1.0 - aspect_err * 0.45).max(0.0);

        let total_slots = (rows * cols) as f32;
        let fill_ratio = n as f32 / total_slots;
        let area_ratio = (cw * ch) / (safe_w * safe_h);

        let score = area_ratio * 0.45 + aspect_score * 0.40 + fill_ratio * 0.15;
        if score > best_score {
            best_score = score;
            best = (cols, rows);
        }
    }

    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(id: &str, seq: u64) -> LayoutParticipant {
        LayoutParticipant {
            id: id.into(),
            name: id.into(),
            is_screenshare: false,
            is_pinned: false,
            is_active_speaker: false,
            joined_seq: seq,
        }
    }

    #[test]
    fn active_speaker_hysteresis_prevents_flicker() {
        let t0 = Instant::now();
        let mut tracker = ActiveSpeakerTracker::new(Duration::from_millis(1500), 0.15);

        // First speaker takes floor immediately.
        assert!(tracker.update(&[("alice", 0.4)], t0));
        assert_eq!(tracker.current(), Some("alice"));

        // Louder candidate during hold window does NOT steal floor.
        assert!(!tracker.update(&[("bob", 0.9)], t0 + Duration::from_millis(600)));
        assert_eq!(tracker.current(), Some("alice"));

        // After hold window elapses, bob takes the floor.
        assert!(tracker.update(&[("bob", 0.5)], t0 + Duration::from_millis(1600)));
        assert_eq!(tracker.current(), Some("bob"));

        // Natural pause (no one loud) keeps bob sticky instead of jumping.
        assert!(!tracker.update(&[("bob", 0.02)], t0 + Duration::from_millis(3500)));
        assert_eq!(tracker.current(), Some("bob"));

        // Disconnecting clears immediately so next speaker can take over.
        tracker.remove("bob");
        assert_eq!(tracker.current(), None);
        assert!(tracker.update(&[("carol", 0.3)], t0 + Duration::from_millis(3600)));
        assert_eq!(tracker.current(), Some("carol"));
    }

    #[test]
    fn display_priority_orders_screenshare_then_pinned_then_speaker_then_join_seq() {
        let mut alice = p("alice", 1);
        let mut bob = p("bob", 2);
        let mut carol = p("carol", 3);
        let mut screen = p("alice#screen", 4);
        bob.is_active_speaker = true;
        carol.is_pinned = true;
        screen.is_screenshare = true;
        alice.name = "Alice".into();

        let ordered = order_participants(&[alice, bob, carol, screen]);
        let ids: Vec<&str> = ordered.iter().map(|x| x.id.as_str()).collect();
        assert_eq!(ids, vec!["alice#screen", "carol", "bob", "alice"]);
    }

    #[test]
    fn grid_shows_a_pinned_camera_that_short_landscape_speaker_mode_hides() {
        let mut screen = p("alice#screen", 1);
        screen.is_screenshare = true;
        let mut carol = p("carol", 3);
        carol.is_pinned = true;
        let layout = |mode| {
            compute_stage_layout(&LayoutRequest {
                width: 844.0,
                height: 320.0,
                top_inset: 54.0,
                bottom_inset: 72.0,
                mode,
                pip_corner: 0,
                include_self: true,
                participants: vec![screen.clone(), p("bob", 2), carol.clone()],
            })
        };
        let shown = |mode| {
            layout(mode)
                .visible_remote_ids
                .contains(&"carol".to_string())
        };
        assert!(!shown(LayoutMode::Speaker));
        assert!(shown(LayoutMode::Grid));
    }

    #[test]
    fn speaker_mode_single_remote_is_full_bleed_plus_pip() {
        let layout = compute_stage_layout(&LayoutRequest {
            width: 390.0,
            height: 844.0,
            top_inset: 60.0,
            bottom_inset: 84.0,
            mode: LayoutMode::Speaker,
            pip_corner: 0,
            include_self: true,
            participants: vec![p("alice", 1)],
        });
        assert_eq!(layout.tiles.len(), 2);
        assert_eq!(layout.tiles[0].id, "alice");
        assert_eq!(layout.tiles[0].role, TileRole::Full);
        assert_eq!(layout.tiles[0].corner_radius, 0.0);
        assert_eq!(layout.tiles[1].id, LOCAL_TILE_ID);
        assert_eq!(layout.tiles[1].role, TileRole::Pip);
        assert!(layout.tiles[1].compact_badge);
        assert_eq!(layout.visible_remote_ids, vec!["alice"]);
    }

    #[test]
    fn speaker_mode_multi_remote_promotes_speaker_and_overflows_cleanly() {
        let mut ps: Vec<_> = (1..=6).map(|i| p(&format!("p{i}"), i)).collect();
        ps[3].is_active_speaker = true; // p4 is speaking

        let layout = compute_stage_layout(&LayoutRequest {
            width: 390.0,
            height: 844.0,
            top_inset: 60.0,
            bottom_inset: 84.0,
            mode: LayoutMode::Speaker,
            pip_corner: 0,
            include_self: true,
            participants: ps,
        });
        // Main tile must be active speaker p4 with its bare participant ID.
        assert_eq!(layout.tiles[0].id, "p4");
        assert_eq!(layout.tiles[0].role, TileRole::Main);
        // Self tile appears in the strip.
        assert!(layout
            .tiles
            .iter()
            .any(|t| t.id == LOCAL_TILE_ID && t.role == TileRole::Strip));
        // Overflow tile holds remaining remotes so hidden streams can pause decoding.
        let ov = layout
            .overflow
            .expect("overflow tile expected with 6 remotes + self");
        assert!(!ov.hidden_ids.is_empty());
        assert_eq!(layout.visible_remote_ids.len() + ov.hidden_ids.len(), 6);
    }

    #[test]
    fn grid_mode_two_tiles_is_orientation_aware() {
        let portrait = compute_stage_layout(&LayoutRequest {
            width: 390.0,
            height: 844.0,
            top_inset: 60.0,
            bottom_inset: 84.0,
            mode: LayoutMode::Grid,
            pip_corner: 0,
            include_self: true,
            participants: vec![p("alice", 1)],
        });
        // Portrait 2-up: stacked vertically (same x, different y).
        assert_eq!(portrait.tiles.len(), 2);
        assert!((portrait.tiles[0].x - portrait.tiles[1].x).abs() < 0.01);
        assert!(portrait.tiles[1].y > portrait.tiles[0].y + portrait.tiles[0].height);

        let landscape = compute_stage_layout(&LayoutRequest {
            width: 844.0,
            height: 390.0,
            top_inset: 50.0,
            bottom_inset: 70.0,
            mode: LayoutMode::Grid,
            pip_corner: 0,
            include_self: true,
            participants: vec![p("alice", 1)],
        });
        // Landscape 2-up: side-by-side (different x, same y).
        assert_eq!(landscape.tiles.len(), 2);
        assert!((landscape.tiles[0].y - landscape.tiles[1].y).abs() < 0.01);
        assert!(landscape.tiles[1].x > landscape.tiles[0].x + landscape.tiles[0].width);
    }

    #[test]
    fn grid_mode_centers_incomplete_last_row_and_caps_at_six() {
        let ps: Vec<_> = (1..=2).map(|i| p(&format!("p{i}"), i)).collect();
        let three = compute_stage_layout(&LayoutRequest {
            width: 400.0,
            height: 800.0,
            top_inset: 60.0,
            bottom_inset: 80.0,
            mode: LayoutMode::Grid,
            pip_corner: 0,
            include_self: true,
            participants: ps,
        });
        assert_eq!(three.tiles.len(), 3);
        // 3rd tile (self) is centered horizontally on row 2.
        let t2 = &three.tiles[2];
        let center_x = t2.x + t2.width * 0.5;
        assert!(
            (center_x - 200.0).abs() < 0.5,
            "expected centered ~200, got {center_x}"
        );

        let many: Vec<_> = (1..=8).map(|i| p(&format!("p{i}"), i)).collect();
        let capped = compute_stage_layout(&LayoutRequest {
            width: 400.0,
            height: 800.0,
            top_inset: 60.0,
            bottom_inset: 80.0,
            mode: LayoutMode::Grid,
            pip_corner: 0,
            include_self: true,
            participants: many,
        });
        assert_eq!(capped.tiles.len(), 5); // 4 remotes + self + 1 overflow = 6 grid slots
        let ov = capped.overflow.expect("overflow expected for 8 remotes");
        assert_eq!(ov.hidden_ids.len(), 4);
        assert_eq!(capped.visible_remote_ids.len(), 4);
    }

    #[test]
    fn speaker_mode_compact_landscape_allows_zero_secondary_remotes() {
        let ps: Vec<_> = (1..=4).map(|i| p(&format!("p{i}"), i)).collect();
        let layout = compute_stage_layout(&LayoutRequest {
            width: 844.0,
            height: 320.0,
            top_inset: 50.0,
            bottom_inset: 70.0,
            mode: LayoutMode::Speaker,
            pip_corner: 0,
            include_self: true,
            participants: ps,
        });
        // Safe height is 200 -> 2 sidebar slots max: self + overflow, 0 secondary remotes.
        let strip_tiles: Vec<_> = layout
            .tiles
            .iter()
            .filter(|t| t.role == TileRole::Strip)
            .collect();
        assert_eq!(strip_tiles.len(), 1);
        assert_eq!(strip_tiles[0].id, LOCAL_TILE_ID);
        assert!(strip_tiles[0].height >= 76.0);
        let ov = layout
            .overflow
            .expect("overflow expected for 3 remaining remotes");
        assert_eq!(ov.hidden_ids.len(), 3);
        assert_eq!(layout.visible_remote_ids, vec!["p1"]);
    }
}

//! The central area: pipeline cards with health outlines, the chart, previews
//! and the browser invite.

use std::time::Instant;

use eframe::egui::{self, RichText};

use super::widgets::{self, big, dims, live_badge, or_dash, stage_card, Series};
use super::App;
use crate::capabilities::codec_name;
use crate::session::{FocusMode, Layering, Phase, SharedPreview};
use crate::stats::{RemoteParticipantInfo, Snapshot, HISTORY};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChartMetric {
    Bitrate,
    Resolution,
    FrameRate,
}

/// What the app's subscriber asks the SFU to forward. Every choice is sent
/// as a size, which works for simulcast and SVC alike (the SDK's quality
/// call is simulcast-only), and the SFU picks the smallest layer covering it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SubAsk {
    Top,
    FitTile,
    Half,
    Quarter,
}

impl SubAsk {
    pub fn label(self) -> &'static str {
        match self {
            SubAsk::Top => "Top layer",
            SubAsk::FitTile => "Fit the far-end tile",
            SubAsk::Half => "Half size",
            SubAsk::Quarter => "Quarter size",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PreviewLayout {
    Single,
    Grid,
    SideBySide,
    LocalOnly,
    FarOnly,
}

/// One preview: the GPU texture made from the engine's shared thumbnail.
#[derive(Default)]
pub struct PreviewPane {
    texture: Option<egui::TextureHandle>,
    seen: u64,
}

impl PreviewPane {
    /// Draw the latest frame to fit `size`. Returns the rect used.
    fn paint(
        &mut self,
        ui: &mut egui::Ui,
        slot: &SharedPreview,
        name: &str,
        size: egui::Vec2,
        placeholder: &str,
    ) -> egui::Rect {
        {
            let mut p = slot.lock();
            // Ask for frames as wide as the pixels this pane covers.
            p.want_w = (size.x * ui.ctx().pixels_per_point()).round() as u32;
            if p.seq != self.seen {
                self.seen = p.seq;
                if let Some(img) = p.image.clone() {
                    match &mut self.texture {
                        Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                        None => {
                            self.texture = Some(ui.ctx().load_texture(
                                name,
                                img,
                                egui::TextureOptions::LINEAR,
                            ))
                        }
                    }
                } else {
                    self.texture = None;
                }
            }
        }
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        ui.painter()
            .rect_filled(rect, 4.0, egui::Color32::from_gray(12));
        match &self.texture {
            Some(t) => {
                let ts = t.resolution_vec2();
                let scale = (rect.width() / ts.x).min(rect.height() / ts.y);
                let fit = egui::Rect::from_center_size(rect.center(), ts * scale);
                ui.painter().image(
                    t.id(),
                    fit,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
            None => {
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    placeholder,
                    egui::FontId::proportional(13.0),
                    egui::Color32::from_gray(140),
                );
            }
        }
        rect
    }
}

fn layering_text(l: &Layering) -> String {
    match l {
        Layering::Single => "single layer".into(),
        Layering::Simulcast => "simulcast".into(),
        Layering::Svc(m) => format!("SVC {m}"),
    }
}

fn hw(b: bool) -> &'static str {
    if b {
        "HW"
    } else {
        "SW"
    }
}

impl App {
    pub(super) fn pipeline_ui(&mut self, ui: &mut egui::Ui) {
        let (phase, snap, active, error) = {
            let s = self.session.shared.lock();
            (
                s.phase,
                s.snapshot.clone(),
                s.active_publish.clone(),
                s.error.clone(),
            )
        };

        // ---- Previews, at the top: the video is what people look at first.
        self.previews_ui(ui, &snap);
        ui.add_space(12.0);

        // ---- Header
        ui.horizontal_wrapped(|ui| {
            ui.heading("Pipeline");
            ui.add_space(8.0);
            match &active {
                Some(a) => {
                    let (w, h) = a.publish_dims();
                    let enc = snap
                        .top_layer()
                        .map(|t| t.encoder.clone())
                        .unwrap_or_default();
                    ui.label(
                        RichText::new(format!(
                            "{} · {} · {}{}×{} · cap {:.1} Mbps",
                            codec_name(a.codec),
                            layering_text(&a.layering),
                            if enc.is_empty() {
                                String::new()
                            } else {
                                format!("{enc} · ")
                            },
                            w,
                            h,
                            a.bitrate_bps as f64 / 1e6
                        ))
                        .color(widgets::weak(ui)),
                    );
                }
                None => {
                    ui.label(
                        RichText::new(match phase {
                            Phase::Connected => "Receive-only (not publishing)",
                            _ => "Not publishing",
                        })
                        .color(widgets::weak(ui)),
                    );
                }
            }
            if let Some(fid) = snap.focused_id.as_deref() {
                if let Some(p) = snap.participants.iter().find(|p| p.identity == fid) {
                    let label = if p.is_self_pub {
                        format!("Inspecting: {} (self)", p.name)
                    } else {
                        format!("Inspecting: {}", p.name)
                    };
                    widgets::badge(
                        ui,
                        &label,
                        super::theme::ACCENT_TEXT,
                        super::theme::ACCENT_BG,
                    );
                }
            }
        });
        if let Some(e) = &error {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(e).color(widgets::red(ui))).wrap());
                if ui.small_button("Dismiss").clicked() {
                    self.session.shared.lock().error = None;
                }
            });
        }
        if let (Some(a), Some(top)) = (&active, snap.top_layer()) {
            // The SDK quietly uses another encoder when the requested one cannot
            // produce the codec.
            let mismatch = match a.encoder {
                crate::capabilities::EncoderChoice::Software if top.hardware => Some("software"),
                crate::capabilities::EncoderChoice::Hardware
                    if !top.hardware && !top.encoder.is_empty() =>
                {
                    Some("hardware")
                }
                _ => None,
            };
            if let Some(wanted) = mismatch {
                ui.colored_label(
                    widgets::amber(ui),
                    format!(
                        "You asked for a {wanted} encoder; WebRTC is using {} ({}).",
                        top.encoder,
                        hw(top.hardware)
                    ),
                );
            }
        }
        if active.is_some()
            && snap.total_target_mbps > 0.0
            && snap.total_max_mbps > 0.0
            && snap.total_target_mbps < snap.total_max_mbps * 0.9
        {
            ui.label(
                RichText::new(format!(
                    "Ramping: WebRTC allows {:.1} of {:.1} Mbps. It raises its estimate over about a minute; Screen share track source starts higher.",
                    snap.total_target_mbps, snap.total_max_mbps
                ))
                .small()
                .color(widgets::weak(ui)),
            );
        }

        // Impairment relay, one line per direction.
        let impair = self.session.shared.lock().snapshot.impair.clone();
        if let (true, Some(i)) = (phase.connected(), impair) {
            for (name, l) in [("Uplink", &i.up), ("Downlink", &i.down)] {
                let s = l.settings;
                if s.is_clear() {
                    continue;
                }
                ui.label(
                    RichText::new(format!(
                        "{name} impaired: {} % loss, {} ms delay + 0–{} ms jitter, {} · passing {:.0} kbps, dropped {:.1} % random + {:.1} % queue, queue {:.0} ms",
                        s.loss_pct,
                        s.delay_ms,
                        s.jitter_ms,
                        if s.rate_kbps == 0 { "no rate cap".to_string() } else { format!("{} kbps cap", s.rate_kbps) },
                        l.kbps,
                        l.dropped_random_pct,
                        l.dropped_queue_pct,
                        l.queue_ms
                    ))
                    .small()
                    .color(widgets::amber(ui)),
                );
            }
        }

        // Audio, one line.
        let audio = self.session.shared.lock().snapshot.audio.clone();
        if phase.connected() && (!audio.source.is_empty() || audio.receiving) {
            let bad = audio.concealed_pct > 5.0 || audio.loss_ratio > 0.05;
            ui.label(
                RichText::new(format!(
                    "Audio · sent {:.0} kbps · received {:.0} kbps · loss {:.1} % · jitter buffer {:.0} ms · concealed {:.1} %",
                    audio.send_kbps,
                    audio.recv_kbps,
                    audio.loss_ratio * 100.0,
                    audio.jitter_buffer_ms,
                    audio.concealed_pct
                ))
                .small()
                .color(if bad { widgets::amber(ui) } else { widgets::weak(ui) }),
            );
        }

        // Encryption of the current connection. Relay AV2 keeps WebRTC's own
        // encryption between the two apps; the shared key does not cover it.
        if phase.connected() && self.connected_e2ee.is_some() {
            let relay_note = if active.as_ref().is_some_and(|p| {
                p.codec == livekit::options::VideoCodec::AV2
                    && p.av2.path == crate::av2::Path::Relay
            }) {
                " · relay video uses WebRTC encryption only"
            } else {
                ""
            };
            let state = self.session.shared.lock().e2ee_state.clone();
            let (text, color) = match state.as_deref() {
                Some("Ok") | Some("New") | None => (
                    format!(
                        "E2EE on (AES-GCM) · subscriber {}{relay_note}",
                        state
                            .as_deref()
                            .map(|s| if s == "Ok" { "decrypting" } else { "starting" })
                            .unwrap_or("waiting for media")
                    ),
                    widgets::green(ui),
                ),
                Some(s) => (
                    format!("E2EE on (AES-GCM) · subscriber: {s}{relay_note}"),
                    widgets::red(ui),
                ),
            };
            ui.label(RichText::new(text).small().color(color))
                .on_hover_text("Frame encryption state reported by the app's subscriber. DecryptionFailed or MissingKey usually means the keys differ.");
        }

        // Health legend.
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Card outline:")
                    .small()
                    .color(widgets::weak(ui)),
            );
            for (name, c) in [
                ("healthy", widgets::green(ui)),
                ("degraded", widgets::amber(ui)),
                ("failing", widgets::red(ui)),
            ] {
                let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 8.0), egui::Sense::hover());
                ui.painter().rect_stroke(
                    r,
                    2.0,
                    egui::Stroke::new(2.0, c),
                    egui::StrokeKind::Inside,
                );
                ui.label(RichText::new(name).small());
            }
            ui.label(
                RichText::new("· hover a card for the reason")
                    .small()
                    .color(widgets::weak(ui)),
            );
        });
        ui.add_space(4.0);

        self.cards_ui(ui, &snap, active.as_ref().map(|a| &a.layering), phase);

        // ---- Chart
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.chart, ChartMetric::Bitrate, "Bitrate");
            ui.selectable_value(&mut self.chart, ChartMetric::Resolution, "Resolution");
            ui.selectable_value(&mut self.chart, ChartMetric::FrameRate, "Frame rate");
            ui.label(RichText::new("last 2 min").small().color(widgets::weak(ui)));
        });
        let h = &snap.history;
        let s = |i| widgets::series(ui, i);
        let (series, unit): (Vec<Series>, &str) = match self.chart {
            ChartMetric::Bitrate => (
                vec![
                    Series {
                        name: "cap",
                        data: &h.cap,
                        color: s(0),
                        dashed: true,
                    },
                    Series {
                        name: "WebRTC target",
                        data: &h.target,
                        color: s(1),
                        dashed: false,
                    },
                    Series {
                        name: "sent",
                        data: &h.sent,
                        color: s(2),
                        dashed: false,
                    },
                    Series {
                        name: "received",
                        data: &h.received,
                        color: s(3),
                        dashed: false,
                    },
                ],
                "Mbps",
            ),
            ChartMetric::Resolution => (
                vec![
                    Series {
                        name: "captured",
                        data: &h.capture_h,
                        color: s(0),
                        dashed: true,
                    },
                    Series {
                        name: "encoded (top layer)",
                        data: &h.encoded_h,
                        color: s(2),
                        dashed: false,
                    },
                    Series {
                        name: "decoded",
                        data: &h.decoded_h,
                        color: s(3),
                        dashed: false,
                    },
                ],
                "px high",
            ),
            ChartMetric::FrameRate => (
                vec![
                    Series {
                        name: "captured",
                        data: &h.capture_fps,
                        color: s(0),
                        dashed: true,
                    },
                    Series {
                        name: "encoded",
                        data: &h.encode_fps,
                        color: s(1),
                        dashed: false,
                    },
                    Series {
                        name: "sent",
                        data: &h.sent_fps,
                        color: s(2),
                        dashed: false,
                    },
                    Series {
                        name: "decoded",
                        data: &h.decode_fps,
                        color: s(3),
                        dashed: false,
                    },
                ],
                "fps",
            ),
        };
        widgets::legend(ui, &series);
        widgets::line_chart(ui, 130.0, unit, &series, HISTORY);

        // ---- Invite
        ui.add_space(10.0);
        ui.separator();
        self.invite_ui(ui, &snap, phase);
    }

    fn cards_ui(
        &mut self,
        ui: &mut egui::Ui,
        snap: &Snapshot,
        layering: Option<&Layering>,
        phase: Phase,
    ) {
        let top = snap.top_layer().cloned();
        let me = snap.self_receive().cloned();
        let health = snap.health.clone();
        let weak = widgets::weak(ui);
        let layered = matches!(layering, Some(Layering::Simulcast) | Some(Layering::Svc(_)));
        let mut ask = self.sub_ask;
        ui.columns(5, |cols| {
            stage_card(&mut cols[0], "1 · Capture", &health.capture, |ui| {
                ui.label(big(dims(snap.capture.width, snap.capture.height)));
                ui.label(format!("{:.1} fps", snap.capture.fps));
                ui.label(RichText::new(or_dash(&snap.capture.note)).small().color(weak));
            });
            stage_card(&mut cols[1], "2 · Encode", &health.encode, |ui| {
                match &top {
                    Some(t) => {
                        ui.label(big(format!("{:.1} fps", t.fps)));
                        ui.label(format!("{} · {}", or_dash(&t.encoder), hw(t.hardware)));
                        let limit = if t.limit.is_empty() || t.limit == "None" { "Not limited".to_string() } else { format!("Limited by {}", t.limit.to_lowercase()) };
                        let time = if t.hardware {
                            format!("{:.0} ms latency", t.encode_ms)
                        } else {
                            format!("{:.1} ms/frame", t.encode_ms)
                        };
                        ui.label(RichText::new(format!("{limit} · {time}")).small().color(weak)).on_hover_text(
                            "WebRTC's encode time per frame. A hardware encoder pipelines several frames, so for it this is latency, not load.",
                        );
                        if t.qp > 0.0 {
                            ui.label(RichText::new(format!("QP {:.0} · {}", t.qp, dims(t.width, t.height))).small().color(weak));
                        }
                    }
                    None => {
                        ui.label(big("–"));
                    }
                }
            });
            stage_card(&mut cols[2], "3 · Send", &health.send, |ui| {
                ui.label(big(format!("{:.2} Mbps", snap.total_sent_mbps)));
                if snap.total_target_mbps > 0.0 {
                    ui.label(format!("target {:.2}", snap.total_target_mbps));
                } else if matches!(layering, Some(Layering::Svc(_))) {
                    ui.label(RichText::new("target not reported for SVC").small().color(weak));
                }
                let n = snap.layers.iter().filter(|l| l.active).count();
                let text = match layering {
                    Some(Layering::Svc(m)) => format!("{m}: all layers in 1 stream"),
                    Some(Layering::Simulcast) => format!("{n} simulcast layer{}", if n == 1 { "" } else { "s" }),
                    _ if n > 0 => "1 stream".to_string(),
                    _ => "–".to_string(),
                };
                ui.label(RichText::new(text).small().color(weak));
                if snap.retransmit_mbps > 0.005 {
                    ui.label(RichText::new(format!("retransmit {:.2} Mbps", snap.retransmit_mbps)).small().color(weak));
                }
            });
            stage_card(&mut cols[3], "4 · SFU forwards", &health.sfu, |ui| {
                match &me {
                    Some(r) => {
                        ui.label(big(dims(r.width, r.height)));
                    }
                    None => {
                        ui.label(big("–"));
                    }
                }
                if let (Some(p), Some(s)) = (&snap.server_quality_pub, &snap.server_quality_sub) {
                    ui.label(RichText::new(format!("Server rates: publisher {p} · subscriber {s}")).small().color(weak))
                        .on_hover_text("The LiveKit server's own rating of each connection (ConnectionQualityUpdate), from the loss, jitter and bitrate it sees. The only per-participant judgement the server sends to clients.");
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Subscriber asks for").small());
                    live_badge(ui);
                });
                ui.add_enabled_ui(layered && phase.connected(), |ui| {
                    egui::ComboBox::from_id_salt("sub-ask")
                        .selected_text(ask.label())
                        .width(ui.available_width().min(170.0))
                        .show_ui(ui, |ui| {
                            for a in [SubAsk::Top, SubAsk::FitTile, SubAsk::Half, SubAsk::Quarter] {
                                ui.selectable_value(&mut ask, a, a.label());
                            }
                        });
                })
                .response
                .on_hover_text("The app's subscriber tells the SFU what size it wants; the SFU forwards the smallest simulcast or SVC layer that covers it. Fit the far-end tile follows the preview's size in physical pixels, at most every 5 s and only when it changes.")
                .on_disabled_hover_text("Publish with simulcast or SVC: with a single layer the SFU has nothing to choose from.");
            });
            stage_card(&mut cols[4], "5 · Receive and decode", &health.receive, |ui| {
                match &me {
                    Some(r) => {
                        ui.label(big(format!("{:.1} fps", r.fps)));
                        let hwtext = match r.hardware {
                            Some(true) => "HW",
                            Some(false) => "SW",
                            None => "?",
                        };
                        ui.label(format!("{} · {}", or_dash(&r.decoder), hwtext));
                        ui.label(RichText::new(format!("{:.2} Mbps · {:.1} ms/frame", r.mbps, r.decode_ms)).small().color(weak));
                    }
                    None => {
                        ui.label(big("–"));
                    }
                }
            });
        });
        if ask != self.sub_ask {
            self.set_sub_ask(ask);
        }
        // What was asked and what arrives.
        let received = me.as_ref().map(|r| (r.width, r.height)).filter(|d| d.0 > 0);
        let arriving = received
            .map(|(w, h)| format!(" · receiving {w}×{h}"))
            .unwrap_or_default();
        let text = if !layered {
            "Single layer: the SFU forwards the only layer there is. Publish with simulcast or SVC to choose.".to_string()
        } else {
            match (self.sub_ask, snap.requested_size) {
                (SubAsk::Top, _) => format!("Asking for the top layer{arriving}"),
                (SubAsk::FitTile, None) => "Waiting for the far-end tile size…".to_string(),
                (SubAsk::FitTile, Some((w, h))) => {
                    let full = self
                        .session
                        .shared
                        .lock()
                        .active_publish
                        .as_ref()
                        .map(|a| a.publish_dims());
                    let note = match full {
                        Some((fw, fh)) if w >= fw && h >= fh => {
                            " (tile is at least the video size, so the top layer)"
                        }
                        _ => "",
                    };
                    let ago = snap
                        .requested_ago_s
                        .map(|s| format!(" · sent {s:.0} s ago"))
                        .unwrap_or_default();
                    format!("Asking {w}×{h} px for the far-end tile{note}{arriving}{ago}")
                }
                (_, Some((w, h))) => format!("Asking {w}×{h}{arriving}"),
                (_, None) => format!("Asking…{arriving}"),
            }
        };
        ui.label(RichText::new(text).small().color(widgets::weak(ui)));
    }

    pub(super) fn set_sub_ask(&mut self, ask: SubAsk) {
        self.sub_ask = ask;
        self.throttle.reset();
        self.ask_sent = None;
        if ask == SubAsk::Top {
            self.session.request_size(None);
        }
        // Fit tile is sent from observe_tile; Half and Quarter from keep_sub_ask.
    }

    /// Run every frame: trailing tile updates, and fixed fractions that must
    /// follow the publish size.
    pub(super) fn keep_sub_ask(&mut self) {
        if !self.session.phase().connected() {
            return;
        }
        match self.sub_ask {
            SubAsk::FitTile => {
                if let Some(size) = self.throttle.poll(Instant::now()) {
                    self.session.request_size(Some(size));
                }
            }
            SubAsk::Half | SubAsk::Quarter => {
                let div = if self.sub_ask == SubAsk::Half { 2 } else { 4 };
                let full = self
                    .session
                    .shared
                    .lock()
                    .active_publish
                    .as_ref()
                    .map(|a| a.publish_dims());
                if let Some((w, h)) = full {
                    let want = ((w / div) & !1, (h / div) & !1);
                    if self.ask_sent != Some(want) {
                        self.ask_sent = Some(want);
                        self.session.request_size(Some(want));
                    }
                }
            }
            SubAsk::Top => {}
        }
    }

    /// Called with the far-end tile size in physical pixels each frame it is shown.
    pub(super) fn observe_tile(&mut self, rect: egui::Rect, ppp: f32) {
        if self.sub_ask != SubAsk::FitTile || !self.session.phase().connected() {
            return;
        }
        let w = ((rect.width() * ppp) as u32) & !1;
        let h = ((rect.height() * ppp) as u32) & !1;
        if w < 16 || h < 16 {
            return;
        }
        if let Some(size) = self.throttle.observe((w, h), Instant::now()) {
            self.session.request_size(Some(size));
        }
    }

    fn previews_ui(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let prev_layout = self.layout;
        let prev_decode_vis = self.decode_visible_only;
        let (focus_mode, active_decoders, local_slot, remote_slot, relay_slot, remote_slots) = {
            let s = self.session.shared.lock();
            (
                s.focus_mode.clone(),
                s.active_decoders,
                s.local_preview.clone(),
                s.remote_preview.clone(),
                s.relay_preview.clone(),
                s.remote_previews.clone(),
            )
        };
        let phase = self.session.phase();

        // ---- Row 1: Stage layout switcher
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Stage").strong());
            ui.selectable_value(&mut self.layout, PreviewLayout::Single, "Single");
            ui.selectable_value(&mut self.layout, PreviewLayout::Grid, "Grid");
            ui.selectable_value(&mut self.layout, PreviewLayout::SideBySide, "Side by side");
            ui.selectable_value(&mut self.layout, PreviewLayout::LocalOnly, "Local only");
            ui.selectable_value(&mut self.layout, PreviewLayout::FarOnly, "Far end only");
            ui.checkbox(&mut self.previews, "Show").on_hover_text(
                "Previews cost some CPU at large sizes. Applies from the next connection.",
            );
            if ui
                .add(egui::Button::selectable(self.show_info, "Info").small())
                .on_hover_text("Codec, CPU, frame rate, bitrate and delay of the encoder and the decoder, in a small window that stays on top.")
                .clicked()
            {
                self.show_info = !self.show_info;
            }
            if !self.remote_undocked
                && self.layout != PreviewLayout::LocalOnly
                && ui.small_button("Undock far").clicked()
            {
                self.remote_undocked = true;
            }
            if !self.local_undocked
                && matches!(self.layout, PreviewLayout::SideBySide | PreviewLayout::LocalOnly)
                && ui.small_button("Undock local").clicked()
            {
                self.local_undocked = true;
            }
        });

        // ---- Row 2: Participant selection, voice activation & smart decode (when connected)
        if phase.connected() && !snap.participants.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Focus:").small().color(widgets::weak(ui)));
                let is_auto = focus_mode == FocusMode::AutoSpeaker;
                let auto_btn = egui::Button::new(
                    RichText::new("Auto (Voice)")
                        .small()
                        .color(if is_auto {
                            super::theme::GREEN_TEXT
                        } else {
                            super::theme::MUTED
                        }),
                )
                .fill(if is_auto {
                    super::theme::GREEN_BG
                } else {
                    super::theme::RAISED
                })
                .stroke(egui::Stroke::new(
                    1.0,
                    if is_auto {
                        super::theme::GREEN_LINE
                    } else {
                        super::theme::BORDER
                    },
                ))
                .corner_radius(6);
                if ui
                    .add(auto_btn)
                    .on_hover_text(
                        "Automatically follow the active speaker (1.5 s hold). Click to unpin.",
                    )
                    .clicked()
                {
                    self.session.set_focus(FocusMode::AutoSpeaker);
                }

                for p in &snap.participants {
                    let is_pinned =
                        matches!(&focus_mode, FocusMode::Pinned(id) if id == &p.identity);
                    let is_focused = snap.focused_id.as_deref() == Some(p.identity.as_str());
                    let label = if p.is_self_pub {
                        format!("{} (self)", p.name)
                    } else {
                        p.name.clone()
                    };
                    let dot = if p.speaking { "● " } else { "" };
                    let chip_text = format!("{dot}{label}");
                    let (fg, bg, stroke_c) = if is_pinned || (self.layout == PreviewLayout::Grid && is_focused) {
                        (
                            super::theme::ACCENT_TEXT,
                            super::theme::ACCENT_BG,
                            super::theme::ACCENT,
                        )
                    } else if p.speaking {
                        (
                            super::theme::GREEN_TEXT,
                            super::theme::GREEN_BG,
                            super::theme::GREEN_LINE,
                        )
                    } else if is_focused {
                        (
                            super::theme::TEXT,
                            super::theme::RAISED,
                            super::theme::BORDER_STRONG,
                        )
                    } else {
                        (
                            super::theme::MUTED,
                            super::theme::PANEL,
                            super::theme::BORDER,
                        )
                    };
                    let chip = egui::Button::new(RichText::new(chip_text).small().color(fg))
                        .fill(bg)
                        .stroke(egui::Stroke::new(1.0, stroke_c))
                        .corner_radius(6);
                    if ui
                        .add(chip)
                        .on_hover_text(if is_pinned {
                            "Pinned participant — click again to return to Auto (Voice)."
                        } else {
                            "Click to pin & inspect this participant."
                        })
                        .clicked()
                    {
                        if is_pinned && self.layout != PreviewLayout::Grid {
                            self.session.set_focus(FocusMode::AutoSpeaker);
                        } else {
                            self.session.set_focus(FocusMode::Pinned(p.identity.clone()));
                        }
                    }
                }

                ui.add_space(6.0);
                if self.layout != PreviewLayout::Grid {
                    ui.checkbox(&mut self.decode_visible_only, "Decode visible only")
                        .on_hover_text(
                            "In Single or Side-by-Side mode, decode only the focused participant to save CPU (especially helpful for software AV2).",
                        );
                }
                let video_count = snap.participants.iter().filter(|p| p.has_video).count();
                if video_count > 0 {
                    ui.label(
                        RichText::new(format!("{active_decoders}/{video_count} decoding"))
                            .small()
                            .monospace()
                            .color(widgets::weak(ui)),
                    );
                }
            });
        } else {
            ui.label(
                RichText::new("Undock opens a preview in its own resizable window; closing that window docks it back.")
                    .small()
                    .color(widgets::weak(ui)),
            );
        }

        if self.layout != prev_layout || self.decode_visible_only != prev_decode_vis {
            self.sync_decode_all();
        }

        // Drop stale PreviewPanes for participants who left.
        self.remote_panes
            .retain(|id, _| remote_slots.contains_key(id));

        let mut tile: Option<egui::Rect> = None;
        let focused_participant = snap
            .focused_id
            .as_deref()
            .and_then(|fid| snap.participants.iter().find(|p| p.identity == fid))
            .cloned();
        let far_is_relay = snap.far_end_is_relay(focus_mode.pinned());

        match self.layout {
            PreviewLayout::Single => {
                let avail_w = ui.available_width().max(240.0);
                let hero_h = (avail_w * 9.0 / 16.0).clamp(220.0, 380.0);
                if self.remote_undocked {
                    self.docked_placeholder(ui, avail_w, hero_h, false);
                } else if far_is_relay {
                    let rect = self.relay_pane.paint(
                        ui,
                        &relay_slot,
                        "relay",
                        egui::vec2(avail_w, hero_h),
                        "Waiting for video…",
                    );
                    if let Some(r) = snap.self_receive() {
                        paint_relay_overlay(ui, rect, r);
                    }
                    tile = Some(rect);
                } else if let Some(ref p) = focused_participant {
                    let slot = remote_slots
                        .get(&p.identity)
                        .cloned()
                        .unwrap_or_else(|| remote_slot.clone());
                    let pane = self.remote_panes.entry(p.identity.clone()).or_default();
                    let rect = pane.paint(
                        ui,
                        &slot,
                        &format!("remote-{}", p.identity),
                        egui::vec2(avail_w, hero_h),
                        if p.video_muted {
                            "Camera muted"
                        } else {
                            "Waiting for video…"
                        },
                    );
                    let is_pinned =
                        matches!(&focus_mode, FocusMode::Pinned(id) if id == &p.identity);
                    let status_tag = if is_pinned {
                        Some(("PINNED", super::theme::ACCENT_TEXT, super::theme::ACCENT_BG))
                    } else if focus_mode == FocusMode::AutoSpeaker {
                        Some((
                            "VOICE FOCUS",
                            super::theme::TEXT,
                            egui::Color32::from_rgba_unmultiplied(15, 20, 28, 200),
                        ))
                    } else {
                        None
                    };
                    paint_participant_overlay(ui, rect, p, is_pinned, status_tag, false);
                    tile = Some(rect);
                } else {
                    let rect = self.remote_pane.paint(
                        ui,
                        &remote_slot,
                        "remote",
                        egui::vec2(avail_w, hero_h),
                        if phase.connected() {
                            "Waiting for participants to publish video…"
                        } else {
                            "Connect to a room to view participants"
                        },
                    );
                    if let Some(r) = snap.self_receive() {
                        paint_relay_overlay(ui, rect, r);
                    }
                    tile = Some(rect);
                }

                // Compact filmstrip for other participants in Single mode
                let others: Vec<&RemoteParticipantInfo> = snap
                    .participants
                    .iter()
                    .filter(|p| snap.focused_id.as_deref() != Some(p.identity.as_str()))
                    .collect();
                if !others.is_empty() {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Other participants (click to pin)")
                                .small()
                                .color(widgets::weak(ui)),
                        );
                    });
                    let gap = 8.0;
                    let cols = others.len().clamp(2, 4);
                    let thumb_w = ((avail_w - gap * (cols as f32 - 1.0)) / cols as f32).max(120.0);
                    let thumb_h = (thumb_w * 9.0 / 16.0).clamp(76.0, 118.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                        for p in others {
                            let slot = remote_slots
                                .get(&p.identity)
                                .cloned()
                                .unwrap_or_else(|| remote_slot.clone());
                            let pane = self.remote_panes.entry(p.identity.clone()).or_default();
                            let placeholder = if !p.has_video {
                                "Audio only"
                            } else if !p.decoding {
                                "Paused (click to pin)"
                            } else {
                                "Waiting…"
                            };
                            let rect = pane.paint(
                                ui,
                                &slot,
                                &format!("remote-{}", p.identity),
                                egui::vec2(thumb_w, thumb_h),
                                placeholder,
                            );
                            let resp = ui.interact(
                                rect,
                                ui.scope_id().with(("filmstrip", &p.identity)),
                                egui::Sense::click(),
                            );
                            if resp.clicked() {
                                self.session
                                    .set_focus(FocusMode::Pinned(p.identity.clone()));
                            }
                            let tag = if !p.decoding && p.has_video {
                                Some((
                                    "PAUSED",
                                    super::theme::MUTED,
                                    egui::Color32::from_rgba_unmultiplied(15, 20, 28, 210),
                                ))
                            } else {
                                None
                            };
                            paint_participant_overlay(ui, rect, p, false, tag, true);
                        }
                    });
                }
            }

            PreviewLayout::Grid => {
                enum GridItem<'a> {
                    Participant(&'a RemoteParticipantInfo),
                    Relay,
                    Local,
                }
                let avail_w = ui.available_width().max(240.0);
                let gap = 8.0;
                let has_local_tile = phase == Phase::Publishing
                    && !self.local_undocked
                    && !snap.participants.iter().any(|p| p.is_self_pub);
                let mut items: Vec<GridItem<'_>> = snap
                    .participants
                    .iter()
                    .map(GridItem::Participant)
                    .collect();
                if snap.relay_receiving {
                    items.push(GridItem::Relay);
                }
                if has_local_tile {
                    items.push(GridItem::Local);
                }
                let total_tiles = items.len();
                if total_tiles == 0 {
                    let h = (avail_w * 9.0 / 16.0).clamp(200.0, 320.0);
                    let rect = self.remote_pane.paint(
                        ui,
                        &remote_slot,
                        "remote",
                        egui::vec2(avail_w, h),
                        if phase.connected() {
                            "Waiting for participants…"
                        } else {
                            "Connect to a room to view participants in Grid mode"
                        },
                    );
                    if let Some(r) = snap.self_receive() {
                        paint_relay_overlay(ui, rect, r);
                    }
                    tile = Some(rect);
                } else {
                    let cols = match total_tiles {
                        1 => 1,
                        2..=4 => 2,
                        _ => 3,
                    };
                    let tile_w = ((avail_w - gap * (cols as f32 - 1.0)) / cols as f32).max(160.0);
                    let tile_h = (tile_w * 9.0 / 16.0).clamp(140.0, 280.0);

                    let mut idx = 0usize;
                    while idx < total_tiles {
                        let end = (idx + cols).min(total_tiles);
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for item in &items[idx..end] {
                                match item {
                                    GridItem::Participant(p) => {
                                        let slot = remote_slots
                                            .get(&p.identity)
                                            .cloned()
                                            .unwrap_or_else(|| remote_slot.clone());
                                        let pane = self
                                            .remote_panes
                                            .entry(p.identity.clone())
                                            .or_default();
                                        let rect = pane.paint(
                                            ui,
                                            &slot,
                                            &format!("remote-{}", p.identity),
                                            egui::vec2(tile_w, tile_h),
                                            if !p.has_video {
                                                "Audio only"
                                            } else if p.video_muted {
                                                "Camera muted"
                                            } else {
                                                "Waiting for video…"
                                            },
                                        );
                                        let resp = ui.interact(
                                            rect,
                                            ui.scope_id().with(("grid-tile", &p.identity)),
                                            egui::Sense::click(),
                                        );
                                        if resp.double_clicked() {
                                            self.session
                                                .set_focus(FocusMode::Pinned(p.identity.clone()));
                                            self.layout = PreviewLayout::Single;
                                            self.sync_decode_all();
                                        } else if resp.clicked() {
                                            self.session
                                                .set_focus(FocusMode::Pinned(p.identity.clone()));
                                        }
                                        let is_selected =
                                            snap.focused_id.as_deref() == Some(p.identity.as_str());
                                        let tag = if is_selected {
                                            Some((
                                                "INSPECTING",
                                                super::theme::ACCENT_TEXT,
                                                super::theme::ACCENT_BG,
                                            ))
                                        } else {
                                            None
                                        };
                                        paint_participant_overlay(
                                            ui,
                                            rect,
                                            p,
                                            is_selected,
                                            tag,
                                            false,
                                        );
                                        if is_selected {
                                            tile = Some(rect);
                                        }
                                    }
                                    GridItem::Relay => {
                                        let rect = self.relay_pane.paint(
                                            ui,
                                            &relay_slot,
                                            "relay",
                                            egui::vec2(tile_w, tile_h),
                                            "Relay video",
                                        );
                                        if let Some(r) = snap.self_receive() {
                                            paint_relay_overlay(ui, rect, r);
                                        }
                                        tile = Some(rect);
                                    }
                                    GridItem::Local => {
                                        let rect = self.local_pane.paint(
                                            ui,
                                            &local_slot,
                                            "local-grid",
                                            egui::vec2(tile_w, tile_h),
                                            "Local preview",
                                        );
                                        paint_local_grid_overlay(ui, rect, snap);
                                    }
                                }
                            }
                        });
                        if end < total_tiles {
                            ui.add_space(gap);
                        }
                        idx = end;
                    }
                }
            }

            PreviewLayout::SideBySide | PreviewLayout::LocalOnly | PreviewLayout::FarOnly => {
                let show_local = self.layout != PreviewLayout::FarOnly;
                let show_far = self.layout != PreviewLayout::LocalOnly;
                let count = show_local as usize + show_far as usize;
                let local_caption = format!(
                    "{} · {:.0} fps",
                    dims(snap.capture.width, snap.capture.height),
                    snap.capture.fps
                );
                let far_title = match &focused_participant {
                    Some(p) if !p.is_self_pub && !far_is_relay => {
                        format!("Far end · {}", p.name)
                    }
                    _ => "Far end · decoded".into(),
                };
                let far_row = match &focused_participant {
                    Some(p) if !far_is_relay => Some(&p.stats),
                    _ => snap.self_receive(),
                };
                let far_caption = match far_row {
                    Some(r) => format!("{} · {:.1} fps", dims(r.width, r.height), r.fps),
                    None => "–".into(),
                };
                let gap = 8.0;
                let width =
                    ((ui.available_width() - gap * (count as f32 - 1.0)) / count as f32).max(120.0);
                let height = (width * 9.0 / 16.0).min(360.0);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    if show_local {
                        ui.vertical(|ui| {
                            ui.set_width(width);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Local · into the encoder").strong());
                                ui.label(
                                    RichText::new(&local_caption)
                                        .small()
                                        .color(widgets::weak(ui)),
                                );
                            });
                            let preview_error = self.session.shared.lock().preview_error.clone();
                            if let Some(e) = preview_error {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("Preview: {e}"))
                                            .small()
                                            .color(widgets::red(ui)),
                                    )
                                    .wrap(),
                                );
                            }
                            let empty = if self.form.source == crate::capture::SourceKind::Screen
                                && phase != Phase::Publishing
                            {
                                "Screen: shown once you publish (macOS asks which screen or window)"
                            } else if phase == Phase::Connected {
                                "Not publishing — receive-only active"
                            } else {
                                "No local video"
                            };
                            if self.local_undocked {
                                self.docked_placeholder(ui, width, height, true);
                            } else {
                                let by_os = local_slot.lock().by_os;
                                let rect = self.local_pane.paint(
                                    ui,
                                    &local_slot,
                                    "local",
                                    egui::vec2(width, height),
                                    if by_os.is_some() { "" } else { empty },
                                );
                                #[cfg(target_os = "macos")]
                                if let Some((w, h)) = by_os {
                                    let size = egui::vec2(w as f32, h as f32);
                                    let scale = (rect.width() / size.x).min(rect.height() / size.y);
                                    let picture =
                                        egui::Rect::from_center_size(rect.center(), size * scale);
                                    self.camera_place = Some((picture, ui.clip_rect()));
                                }
                                #[cfg(not(target_os = "macos"))]
                                let _ = rect;
                            }
                        });
                    }
                    if show_far {
                        ui.vertical(|ui| {
                            ui.set_width(width);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&far_title).strong());
                                ui.label(
                                    RichText::new(&far_caption)
                                        .small()
                                        .color(widgets::weak(ui)),
                                );
                                if self.sub_ask == SubAsk::FitTile {
                                    widgets::badge(
                                        ui,
                                        "FITS TILE",
                                        super::theme::ACCENT_TEXT,
                                        super::theme::ACCENT_BG,
                                    )
                                    .on_hover_text(
                                        "The SFU is asked for the layer that fits this preview, docked or undocked.",
                                    );
                                }
                            });
                            if self.remote_undocked {
                                self.docked_placeholder(ui, width, height, false);
                            } else {
                                let (pane, slot, name) = if far_is_relay {
                                    (&mut self.relay_pane, &relay_slot, "relay")
                                } else {
                                    (&mut self.remote_pane, &remote_slot, "remote")
                                };
                                let rect = pane.paint(
                                    ui,
                                    slot,
                                    name,
                                    egui::vec2(width, height),
                                    "No decoded video",
                                );
                                if far_is_relay {
                                    if let Some(r) = snap.self_receive() {
                                        paint_relay_overlay(ui, rect, r);
                                    }
                                } else if let Some(ref p) = focused_participant {
                                    let is_pinned = matches!(&focus_mode, FocusMode::Pinned(id) if id == &p.identity);
                                    let tag = if is_pinned {
                                        Some(("PINNED", super::theme::ACCENT_TEXT, super::theme::ACCENT_BG))
                                    } else if focus_mode == FocusMode::AutoSpeaker && !p.is_self_pub {
                                        Some(("VOICE FOCUS", super::theme::TEXT, egui::Color32::from_rgba_unmultiplied(15, 20, 28, 200)))
                                    } else {
                                        None
                                    };
                                    paint_participant_overlay(ui, rect, p, is_pinned, tag, false);
                                } else if let Some(r) = snap.self_receive() {
                                    paint_relay_overlay(ui, rect, r);
                                }
                                tile = Some(rect);
                            }
                        });
                    }
                });
            }
        }

        if let Some(r) = tile {
            let ppp = ui.ctx().pixels_per_point();
            self.observe_tile(r, ppp);
        }
    }

    fn docked_placeholder(&mut self, ui: &mut egui::Ui, w: f32, h: f32, local: bool) {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h.min(80.0)), egui::Sense::hover());
        ui.painter()
            .rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            if super::main_is_fullscreen(ui.ctx()) {
                "Shown in a floating panel"
            } else {
                "Shown in its own window"
            },
            egui::FontId::proportional(13.0),
            widgets::weak(ui),
        );
        if ui.small_button("Dock back").clicked() {
            if local {
                self.local_undocked = false;
            } else {
                self.remote_undocked = false;
            }
        }
    }

    /// Undocked previews, each in its own native window.
    /// Undocked previews. Each opens in its own native window, or, while the
    /// main window is full screen, as a floating panel inside it: macOS puts
    /// full-screen apps in their own Space, where extra windows misbehave.
    pub(super) fn preview_windows(&mut self, ctx: &egui::Context) {
        let (local_slot, far_slot, far_pane) = {
            let s = self.session.shared.lock();
            let (slot, pane) = if s.snapshot.far_end_is_relay(s.focus_mode.pinned()) {
                (&s.relay_preview, &mut self.relay_pane)
            } else {
                (&s.remote_preview, &mut self.remote_pane)
            };
            (s.local_preview.clone(), slot.clone(), pane)
        };
        let embedded = super::main_is_fullscreen(ctx);
        if self.local_undocked {
            let (close, _) = show_preview_window(
                ctx,
                embedded,
                "local-preview",
                "Local · into the encoder",
                &mut self.local_pane,
                &local_slot,
                "No local video",
            );
            if close {
                self.local_undocked = false;
            }
        }
        if self.remote_undocked {
            let (close, tile) = show_preview_window(
                ctx,
                embedded,
                "far-preview",
                "Far end · decoded",
                far_pane,
                &far_slot,
                "No decoded video",
            );
            if let Some((r, ppp)) = tile {
                self.observe_tile(r, ppp);
            }
            if close {
                self.remote_undocked = false;
            }
        }
    }

    fn invite_ui(&mut self, ui: &mut egui::Ui, snap: &Snapshot, phase: Phase) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Invite a browser viewer").strong());
            match &self.viewer {
                Some(v) => {
                    ui.colored_label(
                        widgets::green(ui),
                        format!("● Local HTTP server on port {}", v.port()),
                    );
                    if ui.small_button("Stop server").clicked() {
                        self.viewer = None;
                        self.invite_note.clear();
                    }
                }
                None => {
                    ui.label(RichText::new("○ Local HTTP server stopped").color(widgets::weak(ui)));
                    if ui.small_button("Start server").clicked() {
                        self.start_viewer_server();
                    }
                }
            }
        });
        let can = self.viewer.is_some() && phase.connected();
        ui.checkbox(&mut self.browser_adaptive, "Browser asks optimal resolution").on_hover_text(
            "Applies to the next viewer you open. The page uses the LiveKit JS SDK's adaptive stream: it tells the SFU the size of its video element, and the SFU forwards the smallest layer that fills it. Needs simulcast or SVC to have a choice of layers.",
        );
        ui.horizontal_wrapped(|ui| {
            let reason = if self.viewer.is_none() { "Start the local HTTP server first." } else { "Connect first: the link joins the current room." };
            if ui.add_enabled(can, egui::Button::new("Open in Chrome")).on_disabled_hover_text(reason).clicked() {
                self.invite(Some(crate::viewer::chrome_name()));
            }
            if ui.add_enabled(can, egui::Button::new("Default browser")).on_disabled_hover_text(reason).clicked() {
                self.invite(None);
            }
            if ui.add_enabled(can, egui::Button::new("Copy link")).on_disabled_hover_text(reason).clicked() {
                if let Some(link) = self.invite_link() {
                    ui.ctx().copy_text(link);
                    self.invite_note = "Link copied. It opens on this computer only (the page is served on 127.0.0.1).".into();
                }
            }
        });
        if !self.invite_note.is_empty() {
            ui.label(
                RichText::new(&self.invite_note)
                    .small()
                    .color(widgets::weak(ui)),
            );
        }
        let viewers: Vec<String> = snap
            .receive
            .iter()
            .filter(|r| r.is_browser)
            .map(|r| {
                if r.user_agent.is_empty() {
                    r.who.clone()
                } else {
                    format!("{} ({})", r.who, r.user_agent)
                }
            })
            .collect();
        if !viewers.is_empty() {
            ui.label(
                RichText::new(format!(
                    "Browser viewers reporting stats: {}",
                    viewers.join(", ")
                ))
                .small(),
            );
        }
        ui.add_space(8.0);
        self.phone_ui(ui, phase);
        ui.add_space(8.0);
        self.chrome_publisher_ui(ui, snap, phase);
    }

    /// A Chrome publisher with WebRTC's FlexFEC field trials, to test the
    /// server's upstream FlexFEC: this SDK's publisher cannot offer it.
    fn chrome_publisher_ui(&mut self, ui: &mut egui::Ui, snap: &Snapshot, phase: Phase) {
        ui.label(RichText::new("Publish from Chrome with FlexFEC").strong());
        ui.label(
            RichText::new("Starts a separate Chrome with WebRTC's FlexFEC-03 field trials and publishes a synthetic video with this panel's codec, size, frame rate, bitrate cap and layers. The app receives it in place of its own publisher, so unpublish first.")
                .small()
                .color(widgets::weak(ui)),
        );
        let profile = self.current_profile();
        let accepts = profile.is_local() && profile.local.flexfec_upstream;
        if profile.is_local() && !profile.local.flexfec_upstream {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(widgets::amber(ui), "The local server does not accept FlexFEC upstream yet.");
                if ui
                    .small_button("Turn it on")
                    .on_hover_text("Sets rtc.flexfec.upstream_enabled in the Local dev profile and restarts the server (disconnects).")
                    .clicked()
                {
                    if let Some(p) = self.store.profiles.iter_mut().find(|p| p.id == self.profile_id) {
                        p.local.flexfec_upstream = true;
                    }
                    self.save_store();
                    self.restart_server();
                }
            });
        } else if !profile.is_local() {
            ui.label(
                RichText::new("On a remote server, FlexFEC upstream depends on that server's configuration (LiveKit 1.13.11 or later with rtc.flexfec.upstream_enabled).")
                    .small()
                    .color(widgets::weak(ui)),
            );
        }
        let chrome = crate::viewer::chrome_path().is_some();
        let can = chrome && self.viewer.is_some() && phase == Phase::Connected;
        let why = if !chrome {
            "Google Chrome was not found."
        } else if self.viewer.is_none() {
            "Start the local HTTP server first."
        } else if phase == Phase::Publishing {
            "Unpublish first: the app then receives the Chrome stream."
        } else {
            "Connect first."
        };
        if ui
            .add_enabled(can, widgets::accent_button("Publish from Chrome"))
            .on_disabled_hover_text(why)
            .clicked()
        {
            self.launch_chrome_publisher();
        }
        if let Some(b) = &snap.browser_pub {
            let overhead = if b.media_mbps > 0.05 {
                format!(
                    " (+{:.0}% on the wire)",
                    (b.wire_mbps / b.media_mbps - 1.0) * 100.0
                )
            } else {
                String::new()
            };
            let fec = if b.flexfec {
                "FlexFEC negotiated"
            } else {
                "FlexFEC not negotiated"
            };
            let color = if b.flexfec {
                widgets::green(ui)
            } else {
                widgets::amber(ui)
            };
            ui.colored_label(
                color,
                format!(
                    "{} ({}): {} · {}×{} @ {:.0} fps · media {:.2} Mbps, wire {:.2}{overhead} · RTX {:.2} Mbps",
                    b.who,
                    b.user_agent,
                    fec,
                    b.width,
                    b.height,
                    b.fps,
                    b.media_mbps,
                    b.wire_mbps,
                    b.rtx_mbps
                ),
            );
            if accepts {
                let st = self.server.stats();
                if let (Some(rx), Some(rec)) = (st.fec_received, st.fec_recovered) {
                    ui.label(
                        RichText::new(format!(
                            "Server FlexFEC since start: {rx} FEC packets received, {rec} media packets recovered, {} discarded",
                            st.fec_discarded.unwrap_or(0)
                        ))
                        .small(),
                    );
                }
            }
        }
    }
}

/// One undocked preview. Returns (dock back, tile rect and pixels per point).
fn show_preview_window(
    ctx: &egui::Context,
    embedded: bool,
    key: &str,
    title: &str,
    pane: &mut PreviewPane,
    slot: &SharedPreview,
    placeholder: &str,
) -> (bool, Option<(egui::Rect, f32)>) {
    let mut tile = None;
    if embedded {
        let mut open = true;
        egui::Window::new(title)
            .id(egui::Id::unique((key, "embedded")))
            .open(&mut open)
            .resizable(true)
            .collapsible(false)
            .default_size([800.0, 450.0])
            .min_size([240.0, 135.0])
            .show(ctx, |ui| {
                let size = ui.available_size().max(egui::vec2(240.0, 135.0));
                let r = pane.paint(ui, slot, &format!("{key}-panel"), size, placeholder);
                tile = Some((r, ui.ctx().pixels_per_point()));
            });
        return (!open, tile);
    }
    let builder = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size([800.0, 450.0])
        .with_min_inner_size([240.0, 135.0]);
    let mut close = false;
    ctx.show_viewport_immediate(egui::ViewportId::from_hash_of(key), builder, |ui, _| {
        // A child window repaints only when asked: keep it moving with the video.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let size = ui.available_size();
            let r = pane.paint(ui, slot, &format!("{key}-window"), size, placeholder);
            tile = Some((r, ui.ctx().pixels_per_point()));
        });
        // Do not let the window be torn down from under the frame: cancel the
        // close and dock back, which removes the window on the next frame.
        if ui.ctx().input(|i| i.viewport().close_requested()) {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            close = true;
        }
    });
    (close, tile)
}

/// Overlay painted over a remote participant tile: speaking/selected border,
/// runtime codec badge (top-left), optional status pill (top-right), and bottom
/// name + audio meter + resolution/fps/Mbps bar.
fn paint_participant_overlay(
    ui: &egui::Ui,
    rect: egui::Rect,
    p: &RemoteParticipantInfo,
    selected: bool,
    status_tag: Option<(&str, egui::Color32, egui::Color32)>,
    compact: bool,
) {
    let painter = ui.painter_at(rect);

    // 1. Border: green glow when speaking, accent blue when pinned/inspected, subtle otherwise.
    let (stroke_w, stroke_c) = if p.speaking {
        (2.5, super::theme::GREEN)
    } else if selected {
        (2.0, super::theme::ACCENT)
    } else {
        (1.0, super::theme::BORDER)
    };
    painter.rect_stroke(
        rect,
        6.0,
        egui::Stroke::new(stroke_w, stroke_c),
        egui::StrokeKind::Inside,
    );

    let pad = if compact { 6.0 } else { 8.0 };

    // 2. Top-left: runtime codec / decoder badge (strictly from live decoded stats).
    paint_codec_plates(
        &painter,
        rect.left_top() + egui::vec2(pad, pad),
        &p.stats.codec,
        &p.stats.decoder,
        p.stats.hardware,
        if compact { "" } else { &p.remote_encoder_attr },
        compact,
    );

    // 3. Top-right: optional status pill (PINNED / VOICE FOCUS / INSPECTING / PAUSED).
    if let Some((text, fg, bg)) = status_tag {
        paint_pill(
            &painter,
            rect.right_top() + egui::vec2(-pad, pad),
            true,
            text,
            fg,
            bg,
            if compact { 9.0 } else { 9.5 },
        );
    }

    // 4. Bottom translucent bar: audio meter, name, and live resolution/fps/Mbps.
    let bar_h = if compact { 22.0 } else { 28.0 };
    let bar_rect = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 1.0, rect.bottom() - bar_h - 1.0),
        egui::pos2(rect.right() - 1.0, rect.bottom() - 1.0),
    );
    painter.rect_filled(
        bar_rect,
        egui::CornerRadius {
            nw: 0,
            ne: 0,
            sw: 5,
            se: 5,
        },
        egui::Color32::from_rgba_unmultiplied(8, 11, 16, 200),
    );

    let mut left_x = bar_rect.left() + pad;
    let cy = bar_rect.center().y;
    if !p.audio_muted {
        let meter_w = paint_audio_bars(
            &painter,
            egui::pos2(left_x, cy),
            p.speaking,
            p.audio_level,
            compact,
        );
        left_x += meter_w + 6.0;
    }

    let name_text = if p.is_self_pub {
        format!("{} (self)", p.name)
    } else {
        p.name.clone()
    };
    let name_font = egui::FontId::proportional(if compact { 10.5 } else { 12.0 });
    let name_galley = painter.layout_no_wrap(name_text, name_font, super::theme::TEXT);

    let stats_text = if p.stats.width > 0 {
        if compact {
            format!("{}×{} {:.0}f", p.stats.width, p.stats.height, p.stats.fps)
        } else {
            format!(
                "{}×{} · {:.1} fps · {:.2} Mbps",
                p.stats.width, p.stats.height, p.stats.fps, p.stats.mbps
            )
        }
    } else if !p.has_video {
        "audio only".to_string()
    } else if p.video_muted {
        "muted".to_string()
    } else if !p.decoding {
        "paused".to_string()
    } else {
        String::new()
    };

    let mut right_limit = bar_rect.right() - pad;
    if !stats_text.is_empty() {
        let stats_font = egui::FontId::monospace(if compact { 9.5 } else { 11.0 });
        let stats_galley = painter.layout_no_wrap(stats_text, stats_font, super::theme::MUTED);
        let stats_pos = egui::pos2(
            bar_rect.right() - pad - stats_galley.size().x,
            cy - stats_galley.size().y * 0.5,
        );
        if stats_pos.x > left_x + 40.0 {
            right_limit = stats_pos.x - 8.0;
            painter.galley(stats_pos, stats_galley, super::theme::MUTED);
        }
    }

    // Clip name so it never collides with right-aligned stats.
    let name_clip = egui::Rect::from_min_max(
        egui::pos2(left_x, bar_rect.top()),
        egui::pos2(right_limit.max(left_x), bar_rect.bottom()),
    );
    ui.painter_at(name_clip).galley(
        egui::pos2(left_x, cy - name_galley.size().y * 0.5),
        name_galley,
        super::theme::TEXT,
    );
}

/// Overlay for direct relay mode (when receiving AV2 outside the SFU participant roster).
fn paint_relay_overlay(ui: &egui::Ui, rect: egui::Rect, r: &crate::stats::ReceiveRow) {
    let painter = ui.painter_at(rect);
    paint_codec_plates(
        &painter,
        rect.left_top() + egui::vec2(8.0, 8.0),
        &r.codec,
        &r.decoder,
        r.hardware,
        "",
        false,
    );
}

/// Overlay for the local preview tile when shown inside Grid mode.
fn paint_local_grid_overlay(ui: &egui::Ui, rect: egui::Rect, snap: &Snapshot) {
    let painter = ui.painter_at(rect);
    painter.rect_stroke(
        rect,
        6.0,
        egui::Stroke::new(1.0, super::theme::BORDER),
        egui::StrokeKind::Inside,
    );
    if !snap.send_codec.is_empty() {
        let enc = snap.top_layer().map(|l| l.encoder.as_str()).unwrap_or("");
        paint_codec_plates(
            &painter,
            rect.left_top() + egui::vec2(8.0, 8.0),
            &snap.send_codec,
            enc,
            snap.top_layer().map(|l| l.hardware),
            "",
            false,
        );
    }
    paint_pill(
        &painter,
        rect.right_top() + egui::vec2(-8.0, 8.0),
        true,
        "LOCAL",
        super::theme::TEXT,
        egui::Color32::from_rgba_unmultiplied(15, 20, 28, 200),
        9.5,
    );
    let bar_h = 28.0;
    let bar_rect = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 1.0, rect.bottom() - bar_h - 1.0),
        egui::pos2(rect.right() - 1.0, rect.bottom() - 1.0),
    );
    painter.rect_filled(
        bar_rect,
        egui::CornerRadius {
            nw: 0,
            ne: 0,
            sw: 5,
            se: 5,
        },
        egui::Color32::from_rgba_unmultiplied(8, 11, 16, 200),
    );
    let cy = bar_rect.center().y;
    let left_galley = painter.layout_no_wrap(
        "Workbench (local)".into(),
        egui::FontId::proportional(12.0),
        super::theme::TEXT,
    );
    painter.galley(
        egui::pos2(bar_rect.left() + 8.0, cy - left_galley.size().y * 0.5),
        left_galley,
        super::theme::TEXT,
    );
    let stats_text = format!(
        "{} · {:.0} fps · {:.2} Mbps",
        dims(snap.capture.width, snap.capture.height),
        snap.capture.fps,
        snap.total_sent_mbps
    );
    let right_galley = painter.layout_no_wrap(
        stats_text,
        egui::FontId::monospace(11.0),
        super::theme::MUTED,
    );
    painter.galley(
        egui::pos2(
            bar_rect.right() - 8.0 - right_galley.size().x,
            cy - right_galley.size().y * 0.5,
        ),
        right_galley,
        super::theme::MUTED,
    );
}

/// Paints runtime codec/decoder plates matching the AV2 Call visual language:
/// - AV2 / AV2X: white `AV2` plate + dark `dav2d` plate (+ optional `SVT-AV2` plate)
/// - AV1 + dav1d: white `dav1d` plate + dark `AV1` plate
/// - Other codecs (H264, H265, VP8, VP9, AV1 HW): dark codec + implementation/HW plate
fn paint_codec_plates(
    painter: &egui::Painter,
    origin: egui::Pos2,
    codec_raw: &str,
    impl_raw: &str,
    hardware: Option<bool>,
    remote_encoder: &str,
    compact: bool,
) {
    let codec_clean = codec_raw
        .trim()
        .strip_prefix("video/")
        .unwrap_or(codec_raw.trim());
    if codec_clean.is_empty() && impl_raw.trim().is_empty() {
        return;
    }
    let upper = codec_clean.to_ascii_uppercase();
    let impl_lower = impl_raw.to_ascii_lowercase();
    let font_size = if compact { 9.5 } else { 10.5 };
    let white = egui::Color32::from_rgb(0xfa, 0xfb, 0xfc);
    let ink = egui::Color32::from_rgb(0x0b, 0x0d, 0x12);
    let dark_bg = egui::Color32::from_rgba_unmultiplied(14, 18, 25, 220);

    let mut x = origin.x;
    let y = origin.y;

    let is_av2 = upper.contains("AV2")
        || impl_lower.contains("dav2d")
        || impl_lower.contains("svt-av2")
        || impl_lower.contains("svtav2");
    if is_av2 {
        x += paint_pill(
            painter,
            egui::pos2(x, y),
            false,
            "AV2",
            ink,
            white,
            font_size,
        ) + 4.0;
        let sub = if impl_lower.contains("dav2d") {
            "dav2d"
        } else if impl_lower.contains("svt") {
            "SVT-AV2"
        } else if !impl_raw.is_empty() {
            impl_raw
        } else {
            "dav2d"
        };
        x += paint_pill(
            painter,
            egui::pos2(x, y),
            false,
            sub,
            super::theme::TEXT,
            dark_bg,
            font_size,
        ) + 4.0;
        if !remote_encoder.is_empty() && !sub.eq_ignore_ascii_case(remote_encoder) {
            paint_pill(
                painter,
                egui::pos2(x, y),
                false,
                remote_encoder,
                super::theme::MUTED,
                dark_bg,
                font_size,
            );
        }
        return;
    }

    if upper == "AV1" && impl_lower.contains("dav1d") {
        x += paint_pill(
            painter,
            egui::pos2(x, y),
            false,
            "dav1d",
            ink,
            white,
            font_size,
        ) + 4.0;
        paint_pill(
            painter,
            egui::pos2(x, y),
            false,
            "AV1",
            super::theme::TEXT,
            dark_bg,
            font_size,
        );
        return;
    }

    let label = if !upper.is_empty() {
        upper
    } else {
        impl_raw.to_string()
    };
    x += paint_pill(
        painter,
        egui::pos2(x, y),
        false,
        &label,
        super::theme::TEXT,
        dark_bg,
        font_size,
    ) + 4.0;
    if !compact {
        let tag = match (impl_raw.is_empty(), hardware) {
            (false, Some(true)) => Some(format!("{impl_raw} · HW")),
            (false, Some(false)) => Some(format!("{impl_raw} · SW")),
            (false, None) => Some(impl_raw.to_string()),
            (true, Some(true)) => Some("HW".into()),
            (true, Some(false)) => Some("SW".into()),
            (true, None) => None,
        };
        if let Some(t) = tag {
            paint_pill(
                painter,
                egui::pos2(x, y),
                false,
                &t,
                super::theme::MUTED,
                dark_bg,
                font_size,
            );
        }
    }
}

/// Paints a small rounded pill and returns its width.
fn paint_pill(
    painter: &egui::Painter,
    anchor: egui::Pos2,
    align_right: bool,
    text: &str,
    fg: egui::Color32,
    bg: egui::Color32,
    font_size: f32,
) -> f32 {
    let galley = painter.layout_no_wrap(text.to_string(), egui::FontId::monospace(font_size), fg);
    let pad = egui::vec2(6.0, 2.5);
    let size = galley.size() + pad * 2.0;
    let min = if align_right {
        egui::pos2(anchor.x - size.x, anchor.y)
    } else {
        anchor
    };
    let rect = egui::Rect::from_min_size(min, size);
    painter.rect_filled(rect, 4.0, bg);
    painter.rect_stroke(
        rect,
        4.0,
        egui::Stroke::new(
            0.75,
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 32),
        ),
        egui::StrokeKind::Inside,
    );
    painter.galley(rect.min + pad, galley, fg);
    size.x
}

/// Paints a compact 3-bar audio activity indicator, returning its width.
fn paint_audio_bars(
    painter: &egui::Painter,
    left_center: egui::Pos2,
    speaking: bool,
    level: f32,
    compact: bool,
) -> f32 {
    let bar_w = if compact { 2.0 } else { 2.5 };
    let gap = 2.0;
    let max_h = if compact { 10.0 } else { 12.0 };
    let heights = if speaking {
        let l = level.clamp(0.25, 1.0);
        [0.45 * l, 1.0 * l, 0.7 * l]
    } else {
        [0.25, 0.25, 0.25]
    };
    let color = if speaking {
        super::theme::GREEN
    } else {
        super::theme::BORDER_STRONG
    };
    for (i, frac) in heights.iter().enumerate() {
        let h = (max_h * frac).max(2.5);
        let x = left_center.x + i as f32 * (bar_w + gap);
        let r = egui::Rect::from_min_size(
            egui::pos2(x, left_center.y + max_h * 0.5 - h),
            egui::vec2(bar_w, h),
        );
        painter.rect_filled(r, 1.0, color);
    }
    3.0 * bar_w + 2.0 * gap
}

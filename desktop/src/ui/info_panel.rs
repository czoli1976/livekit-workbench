//! A small floating window with what the encoder and the decoder are doing,
//! to keep open next to the video. The full numbers are in "Stats & Telemetry".

use eframe::egui::{self, RichText};
use livekit::options::VideoCodec;

use super::widgets::{self, dims, kv, or_dash};
use super::App;
use crate::stats::Snapshot;

fn number(v: f64, decimals: usize, unit: &str) -> String {
    if v > 0.0 {
        format!("{v:.decimals$}{unit}")
    } else {
        "–".into()
    }
}

/// CPU is only measured for AV2: the other codecs run inside WebRTC's threads.
fn cpu(share: Option<f64>) -> String {
    match share {
        Some(p) => format!("{p:.0}% of a core"),
        None => "not measured".into(),
    }
}

fn is_av2(codec: &str) -> bool {
    codec.eq_ignore_ascii_case("av2") || codec.eq_ignore_ascii_case(crate::av2::SDP_NAME)
}

impl App {
    pub(super) fn info_panel(&mut self, ctx: &egui::Context) {
        if !self.show_info {
            return;
        }
        let connected = self.session.phase().connected();
        let (snap, active) = {
            let s = self.session.shared.lock();
            (s.snapshot.clone(), s.active_publish.clone())
        };
        let publishing = active.is_some();
        let av2 = active.filter(|p| p.codec == VideoCodec::AV2).map(|p| p.av2);
        let body = |ui: &mut egui::Ui| {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| encode(ui, &snap, av2, publishing));
                ui.separator();
                ui.vertical(|ui| decode(ui, &snap, connected));
            });
        };
        const TITLE: &str = "Encode and decode";
        if super::main_is_fullscreen(ctx) {
            // Full screen: a panel inside the main window (see previews).
            let mut open = true;
            egui::Window::new(TITLE)
                .id(egui::Id::unique("info-embedded"))
                .open(&mut open)
                .resizable(false)
                .show(ctx, body);
            self.show_info = open;
            return;
        }
        let builder = egui::ViewportBuilder::default()
            .with_title(TITLE)
            .with_inner_size([600.0, 410.0])
            .with_min_inner_size([420.0, 260.0])
            .with_always_on_top();
        let mut close = false;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("info-window"),
            builder,
            |ui, _| {
                // A child window repaints only when asked: refresh with each sample.
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(500));
                egui::CentralPanel::default_margins()
                    .frame(super::theme::central_frame())
                    .show(ui, |ui| {
                        egui::ScrollArea::both().auto_shrink(false).show(ui, body);
                    });
                // Cancel the OS close and stop showing the window instead (see previews).
                if ui.ctx().input(|i| i.viewport().close_requested()) {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    close = true;
                }
            },
        );
        if close {
            self.show_info = false;
        }
    }
}

fn encode(ui: &mut egui::Ui, snap: &Snapshot, av2: Option<crate::av2::Options>, publishing: bool) {
    ui.label(RichText::new("ENCODE").strong());
    let Some(l) = (if publishing { snap.top_layer() } else { None }) else {
        ui.set_min_width(250.0);
        ui.label(RichText::new("Not publishing.").color(widgets::weak(ui)));
        return;
    };
    egui::Grid::new("info-encode")
        .num_columns(2)
        .min_col_width(105.0)
        .show(ui, |ui| {
            kv(ui, "Codec", or_dash(&l.codec));
            kv(ui, "Encoder", or_dash(&l.encoder));
            if let Some(o) = av2 {
                let used = crate::av2::encoder_info();
                let text = |chosen: u32, used: i32| match (chosen, used) {
                    (_, 0) => "–".to_string(),
                    (0, n) => format!("{n} (automatic)"),
                    (_, n) => n.to_string(),
                };
                kv(ui, "RTC profile", o.profile.label());
                kv(ui, "Preset", text(o.preset, used.preset));
                kv(ui, "Threads", text(o.threads, used.threads));
                kv(ui, "Tiles", used.tiles());
                kv(ui, "Path", o.path.label());
            }
            kv(
                ui,
                "CPU",
                cpu(if is_av2(&l.codec) {
                    snap.av2_cpu.map(|c| c.0)
                } else {
                    None
                }),
            );
            kv(ui, "Size", dims(l.width, l.height));
            kv(ui, "Frame rate", number(l.fps, 0, " fps"));
            kv(ui, "Bitrate", number(l.sent_mbps * 1000.0, 0, " kbps"));
            kv(ui, "Target", number(l.target_mbps * 1000.0, 0, " kbps"));
            kv(ui, "Time per frame", number(l.encode_ms, 1, " ms"));
            kv(ui, "Quantizer", number(l.qp, 0, ""));
            kv(ui, "Key frames", l.keyframes.to_string());
            kv(ui, "Limited by", or_dash(&l.limit));
        });
}

fn decode(ui: &mut egui::Ui, snap: &Snapshot, connected: bool) {
    ui.label(RichText::new("DECODE").strong());
    let Some(r) = (if connected { snap.self_receive() } else { None }) else {
        ui.set_min_width(250.0);
        ui.label(RichText::new("No video received yet.").color(widgets::weak(ui)));
        return;
    };
    egui::Grid::new("info-decode")
        .num_columns(2)
        .min_col_width(105.0)
        .show(ui, |ui| {
            kv(ui, "Codec", or_dash(&r.codec));
            kv(ui, "Decoder", or_dash(&r.decoder));
            kv(
                ui,
                "CPU",
                cpu(if is_av2(&r.codec) {
                    snap.av2_cpu.map(|c| c.1)
                } else {
                    None
                }),
            );
            kv(ui, "Size", dims(r.width, r.height));
            kv(ui, "Frame rate", number(r.fps, 0, " fps"));
            kv(ui, "Bitrate", number(r.mbps * 1000.0, 0, " kbps"));
            kv(ui, "Time per frame", number(r.decode_ms, 1, " ms"));
            kv(ui, "Receive buffer", number(r.jitter_buffer_ms, 0, " ms"));
            kv(ui, "Round trip", number(snap.transport.rtt_ms, 1, " ms"));
            kv(ui, "Lost packets", r.lost.to_string());
            kv(ui, "Freezes", r.freezes.to_string());
        });
}

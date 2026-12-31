//! The publish settings in the left panel, and how edits reach a live track.

use eframe::egui::{self, RichText};
use livekit::options::{DegradationPreference, VideoCodec};

use super::widgets::{self, live_badge, republish_badge, section};
use super::App;
use crate::av2::{Path, Profile, PRESETS, THREADS};
use crate::capabilities::{codec_name, codec_supports_svc, EncoderChoice, ALL_CODECS, SVC_MODES};
use crate::capture::{CameraFormat, SourceKind};
use crate::session::{AudioConfig, AudioInput, Layering, Phase, PublishConfig};

/// What the content hint does, read from WebRTC m150 and LiveKit's fork.
/// The SDK has no public contentHint setter, so the app sets the source's
/// screencast flag: WebRTC's sender maps contentHint "detail" and "text" to
/// that same flag ("motion" clears it), and nothing else reads the hint once
/// an explicit degradation preference is set, which the SDK always does.
const CONTENT_HINT_HELP: &str = "Equivalent to the W3C contentHint. The LiveKit Rust SDK has no contentHint setter, so the app sets the video source's screencast flag, which is exactly what WebRTC turns contentHint \"detail\" and \"text\" into (\"motion\" clears it). Detail and text therefore behave the same.\n\n\
With Detail / text:\n\
• When constrained = Balanced becomes Keep resolution: WebRTC drops frames instead of lowering the size.\n\
• VideoToolbox (H.264, H.265): QP capped at 39, and H.264 uses the Baseline profile at an automatic level.\n\
• OpenH264: switches to its screen-content mode.\n\
• All encoders: frames are labelled as screen content for receivers, and the bitrate cap is raised to at least 1.2 Mbps.\n\
NVENC, VAAPI and Jetson encoders do nothing extra with it.";

pub const SIZES: &[(&str, u32, u32)] = &[
    ("360p", 640, 360),
    ("540p", 960, 540),
    ("720p", 1280, 720),
    ("1080p", 1920, 1080),
    ("1440p", 2560, 1440),
    ("4K", 3840, 2160),
    ("5K", 5120, 2880),
    ("8K", 7680, 4320),
];
const RATES: [u32; 5] = [15, 24, 30, 50, 60];
const BITRATE_PRESETS: [f32; 6] = [1.0, 2.5, 5.0, 10.0, 20.0, 50.0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerKind {
    Single,
    Simulcast,
    Svc,
}

/// What the user wants to publish. The engine gets a `PublishConfig` built from it.
#[derive(Clone, Debug, PartialEq)]
pub struct PublishForm {
    pub source: SourceKind,
    pub capture: (u32, u32),
    pub fps: u32,
    pub publish_size: Option<(u32, u32)>,
    pub codec: VideoCodec,
    pub encoder: EncoderChoice,
    pub layers: LayerKind,
    pub svc_mode: String,
    pub av2: crate::av2::Options,
    pub bitrate_mbps: f32,
    pub max_fps: u32,
    pub degradation: DegradationPreference,
    pub screen_share: bool,
    pub detail_hint: bool,
    pub audio: AudioConfig,
    pub video_fx: crate::fx::VideoFxConfig,
    pub audio_fx: crate::fx::AudioFxConfig,
}

/// Opus's bitrate range.
const OPUS_MIN_KBPS: u32 = 6;
const OPUS_MAX_KBPS: u32 = 510;

impl Default for PublishForm {
    fn default() -> Self {
        Self {
            source: SourceKind::Detail,
            capture: (1920, 1080),
            fps: 30,
            publish_size: None,
            codec: VideoCodec::H264,
            encoder: EncoderChoice::Auto,
            layers: LayerKind::Single,
            svc_mode: "L3T3_KEY".into(),
            av2: Default::default(),
            bitrate_mbps: 5.0,
            max_fps: 30,
            degradation: DegradationPreference::Balanced,
            screen_share: false,
            detail_hint: false,
            audio: AudioConfig::default(),
            video_fx: crate::fx::VideoFxConfig::default(),
            audio_fx: crate::fx::AudioFxConfig::default(),
        }
    }
}

impl PublishForm {
    pub fn to_config(&self) -> PublishConfig {
        PublishConfig {
            source: self.source.clone(),
            capture_w: self.capture.0,
            capture_h: self.capture.1,
            fps: self.fps,
            max_fps: self.max_fps,
            publish_size: self.publish_size,
            codec: self.codec,
            encoder: self.encoder,
            bitrate_bps: (self.bitrate_mbps as f64 * 1e6).round() as u64,
            degradation: self.degradation,
            layering: match self.layers {
                LayerKind::Single => Layering::Single,
                LayerKind::Simulcast => Layering::Simulcast,
                LayerKind::Svc => Layering::Svc(self.svc_mode.clone()),
            },
            av2: self.av2,
            screen_share: self.screen_share,
            detail_hint: self.detail_hint,
            audio: self.audio.clone(),
            video_fx: self.video_fx.clone(),
            audio_fx: self.audio_fx.clone(),
        }
    }
}

/// How the wanted settings differ from what is published.
#[derive(Debug, Default, PartialEq)]
pub struct Pending {
    /// Input or capture format changed and can be switched live.
    pub live: bool,
    /// Names of settings that need a republish.
    pub republish: Vec<&'static str>,
}

pub fn diff(active: &PublishConfig, want: &PublishConfig) -> Pending {
    let mut p = Pending::default();
    let mut r = |cond: bool, name: &'static str| {
        if cond {
            p.republish.push(name);
        }
    };
    r(active.publish_dims() != want.publish_dims(), "publish size");
    r(active.codec != want.codec, "codec");
    r(active.encoder != want.encoder, "encoder");
    r(active.layering != want.layering, "layers");
    // The AV2 options mean nothing for the other codecs
    if active.codec == VideoCodec::AV2 && want.codec == VideoCodec::AV2 {
        r(active.av2.path != want.av2.path, "path");
        r(active.av2.threads != want.av2.threads, "encoder threads");
        r(active.av2.profile != want.av2.profile, "RTC profile");
        r(active.av2.preset != want.av2.preset, "preset");
    }
    r(active.bitrate_bps != want.bitrate_bps, "bitrate cap");
    r(active.max_fps != want.max_fps, "max frame rate");
    r(active.degradation != want.degradation, "when constrained");
    r(active.screen_share != want.screen_share, "track source");
    r(active.detail_hint != want.detail_hint, "content hint");
    r(active.audio != want.audio, "audio");
    p.live = (active.source != want.source
        || (active.capture_w, active.capture_h) != (want.capture_w, want.capture_h)
        || active.fps != want.fps)
        && active.publish_dims() == want.publish_dims();
    p
}

pub fn size_name(p: (u32, u32)) -> String {
    match SIZES.iter().find(|s| (s.1, s.2) == p) {
        Some(s) => format!("{}  {}×{}", s.0, s.1, s.2),
        None => format!("{}×{}", p.0, p.1),
    }
}

pub fn degradation_name(d: DegradationPreference) -> &'static str {
    match d {
        DegradationPreference::MaintainResolution => "Keep resolution, drop frames",
        DegradationPreference::MaintainFramerate => "Keep frame rate, lower resolution",
        DegradationPreference::Balanced => "Balanced",
        DegradationPreference::MaintainFramerateAndResolution => "Keep both (may stall)",
        #[allow(unreachable_patterns)]
        _ => "Default",
    }
}

pub fn svc_mode_text(mode: &str) -> String {
    let b = mode.as_bytes();
    if b.len() < 4 {
        return String::new();
    }
    let s = (b[1] - b'0') as u32;
    let t = (b[3] - b'0') as u32;
    let key = if mode.ends_with("_KEY") {
        " Keyframes only on the base layer."
    } else {
        ""
    };
    match (s, t) {
        (1, t) => format!("1 spatial × {t} temporal layers: frame rate can drop for a subscriber, size cannot.{key}"),
        (s, t) => format!("{s} spatial × {t} temporal layers in one stream.{key}"),
    }
}

impl App {
    pub(super) fn source_label(&self, s: &SourceKind) -> String {
        match s {
            SourceKind::Camera(i) => self
                .cameras
                .iter()
                .find(|c| c.index == *i)
                .map(|c| c.name.clone())
                .unwrap_or_else(|| format!("Camera {i}")),
            SourceKind::Pattern => "Synthetic: moving pattern".into(),
            SourceKind::Detail => "Synthetic: detailed motion".into(),
            SourceKind::Screen => "Screen".into(),
        }
    }

    /// Keep the form consistent with what this machine can do.
    pub(super) fn sanitize_form(&mut self) {
        let f = &mut self.form;
        if self.caps.encoder_allowed(f.codec, f.encoder).is_err() {
            f.encoder = EncoderChoice::Auto;
        }
        if f.layers == LayerKind::Simulcast
            && !crate::capabilities::codec_supports_simulcast(f.codec)
        {
            // Switching to VP9 or AV1 with simulcast on: SVC is what those codecs use.
            let svc_ok = self
                .caps
                .get(f.codec)
                .map(|c| c.svc_with(f.encoder))
                .unwrap_or(false);
            f.layers = if svc_ok {
                LayerKind::Svc
            } else {
                LayerKind::Single
            };
        }
        if f.codec == VideoCodec::AV2 {
            f.layers = LayerKind::Single;
            f.av2.path = Path::Relay;
        }
        if f.layers == LayerKind::Svc {
            let ok = self
                .caps
                .get(f.codec)
                .map(|c| c.svc_with(f.encoder))
                .unwrap_or(false);
            if !ok {
                f.layers = LayerKind::Single;
            }
        }
    }

    pub(super) fn settings_ui(&mut self, ui: &mut egui::Ui) {
        let phase = self.session.phase();
        let publishing = phase == Phase::Publishing;
        let active = self.session.shared.lock().active_publish.clone();
        let before = self.form.clone();

        // ---- Sources: camera and microphone together
        section(ui, "Sources");
        self.video_card(ui);
        ui.add_space(6.0);
        self.audio_card(ui);
        ui.add_space(6.0);
        self.pulsefx_section(ui);

        ui.separator();
        // ---- Encode
        section(ui, "Encode");
        self.encode_and_rest(ui, phase, publishing, active, before);
    }

    /// The video source: icon, input picker, summary, and options that fold out.
    fn video_card(&mut self, ui: &mut egui::Ui) {
        widgets::source_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                widgets::source_icon(
                    ui,
                    widgets::SourceIcon::Camera,
                    super::theme::ACCENT_TEXT,
                    super::theme::ACCENT_BG,
                );
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Video").small().color(widgets::weak(ui)));
                        live_badge(ui);
                    });
                    ui.horizontal(|ui| {
                        let label = self.source_label(&self.form.source);
                        egui::ComboBox::from_id_salt("source")
                            .selected_text(label)
                            .width(220.0)
                            .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.form.source, SourceKind::Detail, "Synthetic: detailed motion")
                            .on_hover_text("A moving pattern plus fresh grain every frame: needs a realistic bitrate, like a camera.");
                        ui.selectable_value(&mut self.form.source, SourceKind::Pattern, "Synthetic: moving pattern")
                            .on_hover_text("A scrolling texture: cheap to encode, needs little bitrate.");
// Screen sharing is hidden for now (it confused more than it helped);
                        // the engine still supports it, headless: --source screen.
                        for c in self.cameras.clone() {
                            ui.selectable_value(&mut self.form.source, SourceKind::Camera(c.index), c.name);
                        }
                    });
                        if ui.small_button("⟳").on_hover_text("Rescan cameras").clicked() {
                            self.refresh_cameras();
                        }
                    });
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                let screen = self.form.source == SourceKind::Screen;
                let summary = format!(
                    "{}{}×{} · {} fps · {} · {}",
                    if screen { "max " } else { "" },
                    self.form.capture.0,
                    self.form.capture.1,
                    self.form.fps,
                    if self.form.screen_share { "Screen share" } else { "Camera" },
                    if self.form.detail_hint { "Detail" } else { "Motion" },
                );
                ui.label(RichText::new(summary).monospace().small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let text = if self.video_opts_open { "Options ▴" } else { "Options ▾" };
                    if ui.small_button(text).clicked() {
                        self.video_opts_open = !self.video_opts_open;
                    }
                });
            });
            // What is really captured, which differs from the setting for a
            // screen (scaled to fit, keeping its shape) or a capped camera.
            let cap = self.session.shared.lock().snapshot.capture.clone();
            if cap.width > 0 && (cap.width, cap.height) != self.form.capture {
                ui.label(
                    RichText::new(format!("Capturing {}×{}: {}", cap.width, cap.height, cap.note))
                        .small()
                        .color(super::theme::ACCENT_TEXT),
                );
            }
            // Camera formats are kept current even while Options is folded.
            if let SourceKind::Camera(index) = self.form.source {
                self.load_formats(index);
            }
            if self.video_opts_open {
                self.video_options(ui);
            }
            if let Some(e) = &self.camera_error {
                ui.colored_label(widgets::red(ui), format!("Camera: {e}"));
            }
        });
    }

    fn video_options(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("source-grid").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            ui.horizontal(|ui| {
                if self.form.source == SourceKind::Screen {
                    ui.label("Max size").on_hover_text(
                        "The screen is scaled down to fit inside this size, keeping its shape. A Retina screen is larger than 1080p: pick 4K or 5K to send it sharp.",
                    );
                } else {
                    ui.label("Capture");
                }
                live_badge(ui);
            });
            match self.form.source.clone() {
                SourceKind::Camera(_) => {
                    let now = CameraFormat {
                        width: self.form.capture.0,
                        height: self.form.capture.1,
                        fps: self.form.fps,
                    };
                    if let Some(f) = camera_format_list(ui, &self.camera_formats, now) {
                        self.form.capture = (f.width, f.height);
                        self.form.fps = f.fps;
                    }
                }
                SourceKind::Pattern | SourceKind::Detail | SourceKind::Screen => {
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("syn-size")
                            .selected_text(size_name(self.form.capture))
                            .width(124.0)
                            .show_ui(ui, |ui| {
                                for &(name, w, h) in SIZES {
                                    ui.selectable_value(&mut self.form.capture, (w, h), format!("{name}  {w}×{h}"));
                                }
                            });
                        egui::ComboBox::from_id_salt("syn-fps")
                            .selected_text(format!("{} fps", self.form.fps))
                            .width(60.0)
                            .show_ui(ui, |ui| {
                                for r in RATES {
                                    ui.selectable_value(&mut self.form.fps, r, format!("{r} fps"));
                                }
                            });
                    });
                }
            }
            ui.end_row();

            ui.horizontal(|ui| {
                ui.label("Publish size");
                republish_badge(ui);
            });
            let label = match self.form.publish_size {
                None => "Same as capture".to_string(),
                Some(p) => size_name(p),
            };
            egui::ComboBox::from_id_salt("pub-size").selected_text(label).width(190.0).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.form.publish_size, None, "Same as capture");
                for &(name, w, h) in SIZES {
                    ui.selectable_value(&mut self.form.publish_size, Some((w, h)), format!("{name}  {w}×{h}"));
                }
            })
            .response
            .on_hover_text("Frames are scaled to this size before the encoder. Pick a fixed size to switch inputs live.");
            ui.end_row();

            ui.horizontal(|ui| {
                ui.label("Track source");
                republish_badge(ui);
            });
            egui::ComboBox::from_id_salt("track-source")
                .selected_text(if self.form.screen_share { "Screen share (fast start)" } else { "Camera" })
                .width(190.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.form.screen_share, false, "Camera");
                    ui.selectable_value(&mut self.form.screen_share, true, "Screen share (fast start)").on_hover_text(
                        "The SDK seeds WebRTC's start bitrate at 90% of the cap for screen share, against at most 1 Mbps for camera, so the ramp-up is much shorter. The track is labelled a screen share in the room.",
                    );
                });
            ui.end_row();

            ui.horizontal(|ui| {
                ui.label("Content hint");
                republish_badge(ui);
            });
            egui::ComboBox::from_id_salt("hint")
                .selected_text(if self.form.detail_hint { "Detail / text" } else { "Motion" })
                .width(190.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.form.detail_hint, false, "Motion");
                    ui.selectable_value(&mut self.form.detail_hint, true, "Detail / text")
                        .on_hover_text(CONTENT_HINT_HELP);
                });
            ui.end_row();
        });
    }

    fn encode_and_rest(
        &mut self,
        ui: &mut egui::Ui,
        phase: Phase,
        publishing: bool,
        active: Option<PublishConfig>,
        before: PublishForm,
    ) {
        egui::Grid::new("encode-grid")
            .num_columns(2)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Codec");
                    republish_badge(ui);
                });
                egui::ComboBox::from_id_salt("codec")
                    .selected_text(codec_name(self.form.codec))
                    .width(190.0)
                    .show_ui(ui, |ui| {
                        for codec in ALL_CODECS {
                            let caps = self.caps.get(codec).cloned();
                            let can = caps.as_ref().map(|c| c.can_encode()).unwrap_or(false);
                            let text = match &caps {
                                Some(c) => {
                                    let mut parts = Vec::new();
                                    if let Some(b) = c.hardware.first() {
                                        parts.push(format!(
                                            "HW · {}",
                                            crate::capabilities::backend_name(*b)
                                        ));
                                    }
                                    if c.software {
                                        parts.push("SW".into());
                                    }
                                    if codec_supports_svc(codec) && c.software {
                                        parts.push("SVC".into());
                                    }
                                    format!("{}   {}", codec_name(codec), parts.join(" · "))
                                }
                                None => codec_name(codec).to_string(),
                            };
                            let resp = ui.add_enabled(
                                can,
                                egui::Button::selectable(self.form.codec == codec, text),
                            );
                            if resp.clicked() {
                                self.form.codec = codec;
                            }
                            resp.on_disabled_hover_text(format!(
                                "No {} encoder in this SDK build on this machine.",
                                codec_name(codec)
                            ));
                        }
                    });
                ui.end_row();

                ui.horizontal(|ui| {
                    ui.label("Encoder");
                    republish_badge(ui);
                });
                ui.horizontal(|ui| {
                    for choice in [
                        EncoderChoice::Auto,
                        EncoderChoice::Hardware,
                        EncoderChoice::Software,
                    ] {
                        let allowed = self.caps.encoder_allowed(self.form.codec, choice);
                        let resp = ui.add_enabled(
                            allowed.is_ok(),
                            egui::Button::selectable(self.form.encoder == choice, choice.label()),
                        );
                        if resp.clicked() {
                            self.form.encoder = choice;
                        }
                        if let Err(why) = allowed {
                            resp.on_disabled_hover_text(why);
                        }
                    }
                });
                ui.end_row();
            });
        if self.form.codec == VideoCodec::AV2 {
            self.av2_options(ui);
        }
        if self.form.encoder == EncoderChoice::Auto {
            ui.label(
                RichText::new(format!(
                    "Auto resolves to {}.",
                    self.caps.auto_resolves_to(self.form.codec)
                ))
                .small()
                .color(widgets::weak(ui)),
            );
        }
        // Desktop SDK builds decode H.264 and H.265 only through a platform
        // decoder (VideoToolbox, NVDEC); without one the app's own subscriber
        // cannot receive that codec, though browsers can.
        if !self
            .caps
            .get(self.form.codec)
            .map(|c| c.decode)
            .unwrap_or(true)
        {
            ui.label(
                RichText::new(format!(
                    "This machine can encode {} but the SDK cannot decode it here, so the far-end preview stays empty. Open a browser viewer to receive it.",
                    codec_name(self.form.codec)
                ))
                .small()
                .color(widgets::amber(ui)),
            );
        }

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("Layers");
            republish_badge(ui);
        });
        let svc_ok = self
            .caps
            .get(self.form.codec)
            .map(|c| c.svc_with(self.form.encoder))
            .unwrap_or(false);
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.form.layers, LayerKind::Single, "Single");
            let sim_ok = crate::capabilities::codec_supports_simulcast(self.form.codec);
            let resp = ui
                .add_enabled(
                    sim_ok,
                    egui::Button::selectable(self.form.layers == LayerKind::Simulcast, "Simulcast"),
                )
                .on_hover_text("Up to three separate encodings (f, h, q) at full, half and quarter size.");
            if resp.clicked() {
                self.form.layers = LayerKind::Simulcast;
            }
            resp.on_disabled_hover_text(if self.form.codec == VideoCodec::AV2 {
                "AV2 is sent as a single layer for now.".to_string()
            } else { format!(
                "Not for {}: with this SDK, WebRTC sends VP9 as one stream with spatial layers and AV1 as a single layer when simulcast is requested. LiveKit uses SVC for VP9 and AV1; choose SVC.",
                codec_name(self.form.codec)
            )});
            let resp = ui.add_enabled(
                svc_ok,
                egui::Button::selectable(self.form.layers == LayerKind::Svc, "SVC"),
            );
            if resp.clicked() {
                self.form.layers = LayerKind::Svc;
            }
            let why = if !codec_supports_svc(self.form.codec) {
                format!(
                    "The SDK applies a scalability mode only for VP9 and AV1, not {}.",
                    codec_name(self.form.codec)
                )
            } else if self.form.encoder == EncoderChoice::Hardware {
                "Hardware encoders in this SDK advertise L1T1 only (no SVC). Choose Software."
                    .to_string()
            } else {
                "Auto would pick a hardware encoder here, which has no SVC. Choose Software."
                    .to_string()
            };
            resp.on_disabled_hover_text(why);
        });
        if self.form.layers == LayerKind::Svc {
            ui.horizontal(|ui| {
                ui.label("Scalability mode");
                egui::ComboBox::from_id_salt("svc-mode")
                    .selected_text(self.form.svc_mode.clone())
                    .show_ui(ui, |ui| {
                        for m in SVC_MODES {
                            ui.selectable_value(&mut self.form.svc_mode, m.to_string(), m);
                        }
                    });
            });
            ui.label(
                RichText::new(svc_mode_text(&self.form.svc_mode))
                    .small()
                    .color(widgets::weak(ui)),
            );
        }

        ui.separator();
        // ---- Rate control
        section(ui, "Rate control");
        egui::Grid::new("rate-grid").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Bitrate cap");
                republish_badge(ui);
            });
            ui.add(
                egui::DragValue::new(&mut self.form.bitrate_mbps)
                    .range(0.1..=200.0)
                    .speed(0.1)
                    .max_decimals(1)
                    .suffix(" Mbps"),
            )
            .on_hover_text("The track's max_bitrate. With simulcast it is the top layer's cap; the SDK picks the lower layers' caps.");
            ui.end_row();
            ui.label("");
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;

                for b in BITRATE_PRESETS {
                    if ui.small_button(format!("{b}")).clicked() {
                        self.form.bitrate_mbps = b;
                    }
                }
            });
            ui.end_row();

            ui.horizontal(|ui| {
                ui.label("Max frame rate");
                republish_badge(ui);
            });
            egui::ComboBox::from_id_salt("max-fps").selected_text(format!("{} fps", self.form.max_fps)).show_ui(ui, |ui| {
                for r in RATES {
                    ui.selectable_value(&mut self.form.max_fps, r, format!("{r} fps"));
                }
            });
            ui.end_row();

            ui.horizontal(|ui| {
                ui.label("When constrained");
                republish_badge(ui);
            });
            egui::ComboBox::from_id_salt("degrade")
                .selected_text(degradation_name(self.form.degradation))
                .width(190.0)
                .show_ui(ui, |ui| {
                    for d in [
                        DegradationPreference::MaintainResolution,
                        DegradationPreference::MaintainFramerate,
                        DegradationPreference::Balanced,
                        DegradationPreference::MaintainFramerateAndResolution,
                    ] {
                        ui.selectable_value(&mut self.form.degradation, d, degradation_name(d));
                    }
                });
            ui.end_row();
        });

        ui.separator();
        // ---- Resilience
        section(ui, "Resilience");
        let fec_list = self.session.shared.lock().snapshot.fec.clone();
        let fec = !fec_list.is_empty();
        egui::Grid::new("res-grid")
            .num_columns(2)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                widgets::kv(ui, "NACK and RTX", "Always on");
                let fec_text = if !phase.connected() {
                    RichText::new("Shown once publishing")
                } else if fec {
                    RichText::new(format!("{} negotiated", fec_list.join(", ")))
                        .color(widgets::green(ui))
                } else {
                    RichText::new("Not negotiated")
                };
                widgets::kv(ui, "Video FEC", fec_text);
            });
        ui.label(
            RichText::new(
                "Not available from this app's publisher. LiveKit 1.13.11 can accept FlexFEC-03 from publishers (rtc.flexfec.upstream_enabled), but WebRTC only offers it with the WebRTC-FlexFEC-03 field trials, and the Rust SDK compiles in a fixed set without them. WebRTC also offers ULPFEC with RED, and the LiveKit server's answer leaves them out. Recovery here is NACK and RTX.",
            )
            .small()
            .color(widgets::weak(ui)),
        );

        ui.separator();
        // ---- Network
        self.network_section(ui, phase);

        ui.separator();
        // ---- Security
        section(ui, "Security");
        let connected = phase != Phase::Disconnected;
        ui.add_enabled_ui(!connected, |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.e2ee_on, "End-to-end encryption")
                    .on_hover_text(
                        "AES-GCM frame encryption with a shared passphrase. The server forwards media it cannot read. Both of the app's connections and browser viewers it opens use the same key.",
                    );
                widgets::badge(ui, "RECONNECT", super::theme::ACCENT_TEXT, super::theme::ACCENT_BG)
                    .on_hover_text("Set before connecting: it applies to the whole connection.");
            });
            if self.e2ee_on {
                ui.horizontal(|ui| {
                    ui.label("Passphrase");
                    ui.add(egui::TextEdit::singleline(&mut self.e2ee_key).desired_width(170.0));
                });
                ui.label(
                    RichText::new("A test passphrase, saved in plain text with the app's settings.")
                        .small()
                        .color(widgets::weak(ui)),
                );
            }
        })
        .response
        .on_disabled_hover_text("Disconnect to change encryption.");

        self.sanitize_form();

        // ---- Input changes apply to a live track at once; the rest wait in
        // the banner pinned above this panel (pending_banner).
        if publishing {
            if let Some(active) = &active {
                let want = self.form.to_config();
                // Switching to the screen republishes instead: it also changes
                // the track source and content hint, and the picker opens once.
                let to_screen =
                    want.source == SourceKind::Screen && active.source != SourceKind::Screen;
                if diff(active, &want).live && self.form != before && !to_screen {
                    self.session.switch_source(want);
                }
            }
        }
    }

    fn network_section(&mut self, ui: &mut egui::Ui, phase: Phase) {
        section(ui, "Network impairment");
        let connected = phase != Phase::Disconnected;
        ui.add_enabled_ui(!connected, |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.impair_on, "Route through impairment relay")
                    .on_hover_text("Both connections go through a TURN relay inside the app, which drops, delays and rate-limits packets. No admin rights or system changes. Works with any server.");
                widgets::badge(ui, "RECONNECT", super::theme::ACCENT_TEXT, super::theme::ACCENT_BG)
                    .on_hover_text("Set before connecting. Impairment starts once both connections are up, and the settings below then change live.");
            });
        })
        .response
        .on_disabled_hover_text("Disconnect to turn the relay on or off.");
        if !self.impair_on {
            return;
        }
        let links = self.session.shared.lock().links.clone();
        for (name, help, link) in [
            (
                "Publisher uplink",
                "Packets from this app's publisher to the server.",
                &links.up,
            ),
            (
                "Subscriber downlink",
                "Packets from the server to this app's subscriber.",
                &links.down,
            ),
        ] {
            let mut v = *link.settings.lock();
            ui.label(RichText::new(name).strong()).on_hover_text(help);
            egui::Grid::new(("impair", name))
                .num_columns(2)
                .spacing([8.0, 2.0])
                .show(ui, |ui| {
                    ui.label("Loss");
                    ui.add(egui::Slider::new(&mut v.loss_pct, 0.0..=30.0).suffix(" %").step_by(0.5));
                    ui.end_row();
                    ui.label("Delay");
                    ui.add(egui::Slider::new(&mut v.delay_ms, 0..=500).suffix(" ms"));
                    ui.end_row();
                    ui.label("Jitter");
                    ui.add(egui::Slider::new(&mut v.jitter_ms, 0..=200).suffix(" ms"))
                        .on_hover_text("Extra random delay up to this much. Packets stay in order.");
                    ui.end_row();
                    ui.label("Rate");
                    ui.add(
                        egui::Slider::new(&mut v.rate_kbps, 0..=20_000)
                            .logarithmic(true)
                            .suffix(" kbps")
                            .custom_formatter(|x, _| {
                                if x < 1.0 { "unlimited".into() } else { format!("{x:.0}") }
                            }),
                    )
                    .on_hover_text("Bottleneck rate. Packets queue behind it; past 300 ms of queue they are dropped. 0 = unlimited.");
                    ui.end_row();
                });
            *link.settings.lock() = v;
        }
        if !connected || !self.connected_impair {
            ui.label(
                RichText::new("Applies to the next connection.")
                    .small()
                    .color(widgets::weak(ui)),
            );
        }
    }

    /// The audio source: icon, input picker, level, summary, and options that fold out.
    fn audio_card(&mut self, ui: &mut egui::Ui) {
        // Only while publishing: the last sample stays in the snapshot after.
        let level = {
            let sh = self.session.shared.lock();
            (sh.phase == Phase::Publishing && !sh.snapshot.audio.source.is_empty())
                .then_some(sh.snapshot.audio.send_level)
        };
        widgets::source_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                widgets::source_icon(
                    ui,
                    widgets::SourceIcon::Microphone,
                    super::theme::VIOLET,
                    super::theme::VIOLET_BG,
                );
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Audio").small().color(widgets::weak(ui)));
                        republish_badge(ui);
                    });
                    let a = &mut self.form.audio;
                    let mics = &mut self.microphones;
                    let mic_error = &mut self.mic_error;
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("audio-input")
                            .selected_text(a.input.label())
                            .width(220.0)
                            .show_ui(ui, |ui| {
                                // Listing opens the platform audio device, so only
                                // on demand; only a successful list is kept.
                                if mics.is_none() {
                                    match crate::session::microphones() {
                                        Ok(l) => {
                                            *mics = Some(l);
                                            *mic_error = None;
                                        }
                                        Err(e) => *mic_error = Some(e),
                                    }
                                }
                                for name in mics.clone().unwrap_or_default() {
                                    ui.selectable_value(&mut a.input, AudioInput::Microphone(name.clone()), name);
                                }
                                ui.selectable_value(&mut a.input, AudioInput::Tone, "Synthetic tone")
                                    .on_hover_text("A 440 Hz beep, 0.6 s on and 0.4 s off. Needs no microphone and plays nothing here.");
                                if let Some(wav) = crate::fx::default_noisy_wav() {
                                    ui.selectable_value(
                                        &mut a.input,
                                        AudioInput::WavFile(wav),
                                        "Noisy speech WAV (48 kHz)",
                                    )
                                    .on_hover_text("Loops the PulseFX 48 kHz noisy speech sample for deterministic DeepFilterNet3 A/B testing.");
                                }
                                ui.selectable_value(&mut a.input, AudioInput::Off, "Off");
                            });
                        if ui.small_button("⟳").on_hover_text("List the microphones again").clicked() {
                            *mics = None;
                            *mic_error = None;
                        }
                    });
                });
            });
            if let Some(e) = &self.mic_error {
                ui.label(RichText::new(e).small().color(widgets::red(ui)));
            }
            if let Some(level) = level {
                ui.add_space(4.0);
                widgets::level_meter(ui, level, 8.0);
            }
            if self.form.audio.input == AudioInput::Off {
                return;
            }
            ui.separator();
            ui.horizontal(|ui| {
                let a = &self.form.audio;
                let mut parts = vec![format!("Opus {} kbps", a.bitrate_bps / 1000)];
                if a.dtx {
                    parts.push("DTX".into());
                }
                if a.red {
                    parts.push("RED".into());
                }
                {
                    for (on, name) in [
                        (a.echo_cancellation, "AEC"),
                        (a.noise_suppression, "NS"),
                        (a.auto_gain, "AGC"),
                    ] {
                        if on {
                            parts.push(name.into());
                        }
                    }
                }
                ui.label(RichText::new(parts.join(" · ")).monospace().small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let text = if self.audio_opts_open { "Options ▴" } else { "Options ▾" };
                    if ui.small_button(text).clicked() {
                        self.audio_opts_open = !self.audio_opts_open;
                    }
                });
            });
            if self.audio_opts_open {
                self.audio_options(ui);
            }
        });
        if matches!(self.form.audio.input, AudioInput::Microphone(_)) {
            ui.label(
                RichText::new("The app also receives its own audio and plays it, about a round trip late. Use headphones, or keep echo cancellation on.")
                    .small()
                    .color(widgets::amber(ui)),
            );
        }
    }

    fn audio_options(&mut self, ui: &mut egui::Ui) {
        let a = &mut self.form.audio;
        egui::Grid::new("audio-grid")
            .num_columns(2)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                ui.label("Opus bitrate");
                let mut kbps = (a.bitrate_bps / 1000) as u32;
                ui.add(
                    egui::Slider::new(&mut kbps, OPUS_MIN_KBPS..=OPUS_MAX_KBPS)
                        .logarithmic(true)
                        .suffix(" kbps"),
                )
                .on_hover_text("Opus runs from 6 to 510 kbps. LiveKit's presets: 12 telephone, 24 speech, 48 music, 64 stereo music, 96 and 128 high quality. In mono WebRTC's Opus stops rising at about 200 kbps.");
                a.bitrate_bps = kbps as u64 * 1000;
                ui.end_row();
                ui.label("Resilience");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut a.dtx, "DTX").on_hover_text(
                        "Discontinuous transmission: Opus sends almost nothing during silence.",
                    );
                    ui.checkbox(&mut a.red, "RED").on_hover_text(
                        "Redundant audio (RFC 2198): each packet also carries the previous frame, so one lost packet costs no audio. Roughly doubles the bitrate.",
                    );
                });
                ui.end_row();
                ui.label("WebRTC processing");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut a.echo_cancellation, "AEC").on_hover_text(
                        "WebRTC's acoustic echo canceller (software, not the device's). It removes what the speakers play from what the microphone hears; with the tone there is no echo to remove.",
                    );
                    ui.checkbox(&mut a.noise_suppression, "NS").on_hover_text(
                        "WebRTC's noise suppression (software, not the device's). On the tone it treats the steady beep partly as noise.",
                    );
                    ui.checkbox(&mut a.auto_gain, "AGC")
                        .on_hover_text("WebRTC's automatic gain control (software, not the device's).");
                });
                ui.end_row();
            });
    }

    fn pulsefx_section(&mut self, ui: &mut egui::Ui) {
        let vfx_before = self.form.video_fx.clone();
        let afx_before = self.form.audio_fx.clone();

        ui.separator();
        ui.horizontal(|ui| {
            section(ui, "PulseFX (Native · Tract)");
            live_badge(ui);
        });

        let has_video_weights = self.form.video_fx.weights_dir.is_some();
        let vision_ok = pulsefx_livekit::apple_vision_supported();
        let video_fx_available = has_video_weights || vision_ok;
        let has_audio_weights = self.form.audio_fx.has_dfn3_weights();

        if !video_fx_available && !has_audio_weights {
            ui.label(
                RichText::new("Weights not found. Set PULSEFX_WEIGHTS_DIR to enable native FX.")
                    .small()
                    .color(widgets::weak(ui)),
            );
            return;
        }

        egui::Grid::new("pulsefx-grid")
            .num_columns(2)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                ui.label("Video FX");
                ui.add_enabled(
                    video_fx_available,
                    egui::Checkbox::new(&mut self.form.video_fx.enabled, "Enable"),
                );
                ui.end_row();

                if self.form.video_fx.enabled {
                    use pulsefx_livekit::{AppleVisionQuality, SegmentationEngine};

                    if vision_ok {
                        ui.label("Engine");
                        let eng_label = match self.form.video_fx.engine {
                            SegmentationEngine::TractWgpu => "Tract (wgpu)",
                            SegmentationEngine::AppleVision {
                                quality: AppleVisionQuality::Fast,
                            } => "Apple Vision (Fast)",
                            SegmentationEngine::AppleVision {
                                quality: AppleVisionQuality::Balanced,
                            } => "Apple Vision (Balanced)",
                            SegmentationEngine::AppleVision {
                                quality: AppleVisionQuality::Accurate,
                            } => "Apple Vision (Accurate · photo/slow)",
                        };
                        egui::ComboBox::from_id_salt("pfx-engine")
                            .selected_text(eng_label)
                            .width(200.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.form.video_fx.engine,
                                    SegmentationEngine::TractWgpu,
                                    "Tract (wgpu)",
                                );
                                ui.selectable_value(
                                    &mut self.form.video_fx.engine,
                                    SegmentationEngine::AppleVision {
                                        quality: AppleVisionQuality::Fast,
                                    },
                                    "Apple Vision (Fast)",
                                );
                                ui.selectable_value(
                                    &mut self.form.video_fx.engine,
                                    SegmentationEngine::AppleVision {
                                        quality: AppleVisionQuality::Balanced,
                                    },
                                    "Apple Vision (Balanced)",
                                );
                                ui.selectable_value(
                                    &mut self.form.video_fx.engine,
                                    SegmentationEngine::AppleVision {
                                        quality: AppleVisionQuality::Accurate,
                                    },
                                    "Apple Vision (Accurate · photo/slow)",
                                );
                            });
                        ui.end_row();
                    }

                    if matches!(self.form.video_fx.engine, SegmentationEngine::TractWgpu) {
                        ui.label("Model");
                        let current_label = crate::fx::VIDEO_MODELS
                            .iter()
                            .find(|(id, _)| *id == self.form.video_fx.model_id)
                            .map(|(_, l)| *l)
                            .unwrap_or(&self.form.video_fx.model_id);
                        egui::ComboBox::from_id_salt("pfx-model")
                            .selected_text(current_label)
                            .width(200.0)
                            .show_ui(ui, |ui| {
                                for (id, label) in crate::fx::VIDEO_MODELS {
                                    let available = self.form.video_fx.has_model_weights(id);
                                    let resp = ui.add_enabled(
                                        available,
                                        egui::Button::selectable(
                                            self.form.video_fx.model_id == *id,
                                            if available {
                                                (*label).to_string()
                                            } else {
                                                format!("{label} (weights missing)")
                                            },
                                        ),
                                    );
                                    if resp.clicked() {
                                        self.form.video_fx.model_id = (*id).to_string();
                                    }
                                    if !available {
                                        resp.on_disabled_hover_text(
                                            "Model weight file is not present in the weights directory.",
                                        );
                                    } else if *id == "rvm" {
                                        resp.on_hover_text(
                                            "Recurrent matting (RVM). Note: RVM weights are GPL-3.0 and loaded from disk, never embedded.",
                                        );
                                    }
                                }
                            });
                        ui.end_row();
                    }

                    if matches!(self.form.video_fx.engine, SegmentationEngine::TractWgpu)
                        && self.form.video_fx.model_id.starts_with("rvm")
                    {
                        let auto_r = pulsefx_livekit::auto_rvm_ratio(
                            self.form.capture.0,
                            self.form.capture.1,
                        );
                        let auto_label = format!("Auto (R={})", pulsefx_livekit::format_r(auto_r));
                        let r_label = match self.form.video_fx.rvm_ratio {
                            None => auto_label.clone(),
                            Some(r) => pulsefx_livekit::format_r(r),
                        };
                        ui.label("R scale");
                        egui::ComboBox::from_id_salt("pfx-rvm-ratio")
                            .selected_text(r_label)
                            .width(160.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.form.video_fx.rvm_ratio,
                                    None,
                                    auto_label,
                                );
                                for (val, label) in [
                                    (Some(0.25_f32), "0.25 (faster)"),
                                    (Some(0.4_f32), "0.4"),
                                    (Some(0.5_f32), "0.5"),
                                    (Some(0.6_f32), "0.6"),
                                    (Some(1.0_f32), "1.0 (full)"),
                                ] {
                                    ui.selectable_value(
                                        &mut self.form.video_fx.rvm_ratio,
                                        val,
                                        label,
                                    );
                                }
                            });
                        ui.end_row();
                    }

                    ui.label("Background");
                    let bg_label = self.form.video_fx.bg.label();
                    let sample_bg = crate::fx::default_bg_image();
                    egui::ComboBox::from_id_salt("pfx-bg")
                        .selected_text(bg_label)
                        .width(160.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.form.video_fx.bg,
                                crate::fx::VideoFxBg::Off,
                                "Off",
                            );
                            ui.selectable_value(
                                &mut self.form.video_fx.bg,
                                crate::fx::VideoFxBg::BlurLow,
                                "Blur (low)",
                            );
                            ui.selectable_value(
                                &mut self.form.video_fx.bg,
                                crate::fx::VideoFxBg::BlurHigh,
                                "Blur (high)",
                            );
                            ui.selectable_value(
                                &mut self.form.video_fx.bg,
                                crate::fx::VideoFxBg::Color([0.08, 0.35, 0.22]),
                                "Solid colour (green)",
                            );
                            if let Some(p) = sample_bg {
                                ui.selectable_value(
                                    &mut self.form.video_fx.bg,
                                    crate::fx::VideoFxBg::Image(p),
                                    "Image (library)",
                                );
                            }
                        });
                    ui.end_row();

                    ui.label("Edges");
                    ui.checkbox(&mut self.form.video_fx.refine, "Bilateral refine");
                    ui.end_row();

                    ui.label("Harmonisation");
                    ui.add(egui::Slider::new(
                        &mut self.form.video_fx.harmonize,
                        0.0..=1.0,
                    ));
                    ui.end_row();
                }

                ui.label("Audio NS");
                ui.add_enabled(
                    has_audio_weights,
                    egui::Checkbox::new(&mut self.form.audio_fx.dfn3_enabled, "DeepFilterNet3"),
                )
                .on_hover_text(
                    "Runs PulseFX DFN3 (48 kHz, 10 ms hop). Automatically disables WebRTC built-in NS when enabled.",
                );
                ui.end_row();

                if self.form.audio_fx.dfn3_enabled {
                    ui.label("Atten. limit");
                    ui.add(
                        egui::Slider::new(&mut self.form.audio_fx.atten_lim_db, 0.0..=100.0)
                            .suffix(" dB"),
                    );
                    ui.end_row();

                    ui.label("Post-filter");
                    ui.add(egui::Slider::new(
                        &mut self.form.audio_fx.post_filter_beta,
                        0.0..=0.3,
                    ));
                    ui.end_row();
                }
            });

        if self.form.video_fx.engine != vfx_before.engine
            || self.form.video_fx.model_id != vfx_before.model_id
        {
            self.form.video_fx.refine = crate::fx::default_refine_for(
                self.form.video_fx.engine,
                &self.form.video_fx.model_id,
            );
        }
        if self.form.video_fx != vfx_before {
            self.session.set_video_fx(self.form.video_fx.clone());
        }
        if self.form.audio_fx != afx_before {
            self.session.set_audio_fx(self.form.audio_fx.clone());
        }
    }

    /// Pending republish changes, pinned above the scrolling settings so it is
    /// always in view.
    pub(super) fn pending_banner(&mut self, ui: &mut egui::Ui) {
        if self.session.phase() != Phase::Publishing {
            return;
        }
        let Some(active) = self.session.shared.lock().active_publish.clone() else {
            return;
        };
        let pending = diff(&active, &self.form.to_config());
        if pending.republish.is_empty() {
            return;
        }
        egui::Frame::new()
            .fill(super::theme::AMBER_BG)
            .stroke(egui::Stroke::new(1.0, widgets::amber(ui)))
            .corner_radius(8)
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let n = pending.republish.len();
                ui.label(
                    RichText::new(format!(
                        "{n} pending change{}: {}",
                        if n == 1 { "" } else { "s" },
                        pending.republish.join(", ")
                    ))
                    .strong()
                    .color(super::theme::AMBER_TEXT),
                );
                ui.label(
                    RichText::new("Applying republishes the track, about 1 s without video.")
                        .small()
                        .color(super::theme::AMBER_TEXT),
                );
                ui.horizontal(|ui| {
                    if ui.add(widgets::accent_button("Apply")).clicked() {
                        self.publish_or_republish(true);
                    }
                    if ui.button("Revert").clicked() {
                        self.revert_form(&active);
                    }
                });
            });
        ui.add_space(8.0);
    }

    fn av2_options(&mut self, ui: &mut egui::Ui) {
        let o = &mut self.form.av2;
        let auto = |n: u32| match n {
            0 => "Automatic".to_string(),
            n => n.to_string(),
        };
        egui::Grid::new("av2-grid")
            .num_columns(2)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Path");
                    republish_badge(ui);
                });
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut o.path, Path::Relay, Path::Relay.label())
                        .on_hover_text("The video goes straight from the publisher to each subscriber. The LiveKit server only introduces them to each other. Both must be on the same network.");
                    ui.add_enabled(
                        false,
                        egui::Button::selectable(o.path == Path::Routed, Path::Routed.label()),
                    )
                    .on_disabled_hover_text(
                        "Through the LiveKit server. Not available yet: the server does not accept AV2.",
                    );
                });
                ui.end_row();

                ui.horizontal(|ui| {
                    ui.label("Encoder threads");
                    republish_badge(ui);
                });
                egui::ComboBox::from_id_salt("av2-threads")
                    .selected_text(auto(o.threads))
                    .show_ui(ui, |ui| {
                        for t in THREADS {
                            ui.selectable_value(&mut o.threads, t, auto(t));
                        }
                    })
                    .response
                    .on_hover_text("Main encoding threads. Automatic follows WebRTC with AV1: 4 from 360p, 8 over 720p with 8 cores or more. One tile per thread. Smaller helper threads run besides.");
                ui.end_row();

                ui.horizontal(|ui| {
                    ui.label("RTC profile");
                    republish_badge(ui);
                });
                egui::ComboBox::from_id_salt("av2-profile")
                    .selected_text(o.profile.label())
                    .show_ui(ui, |ui| {
                        for p in Profile::ALL {
                            ui.selectable_value(&mut o.profile, p, p.label())
                                .on_hover_text(p.help());
                        }
                    });
                ui.end_row();

                ui.horizontal(|ui| {
                    ui.label("Preset");
                    republish_badge(ui);
                });
                egui::ComboBox::from_id_salt("av2-preset")
                    .selected_text(auto(o.preset))
                    .show_ui(ui, |ui| {
                        for p in PRESETS {
                            ui.selectable_value(&mut o.preset, p, auto(p));
                        }
                    })
                    .response
                    .on_hover_text("7 is the slowest and compresses best, 12 is the fastest. Automatic is 9 up to 640×360 and 12 above.");
                ui.end_row();
            });
        ui.label(
            RichText::new(o.profile.help())
                .small()
                .color(widgets::weak(ui)),
        );
    }

    fn revert_form(&mut self, a: &PublishConfig) {
        let f = &mut self.form;
        f.codec = a.codec;
        f.encoder = a.encoder;
        f.av2 = a.av2;
        f.bitrate_mbps = a.bitrate_bps as f32 / 1e6;
        f.max_fps = a.max_fps;
        f.degradation = a.degradation;
        f.screen_share = a.screen_share;
        f.detail_hint = a.detail_hint;
        f.audio = a.audio.clone();
        f.publish_size = a.publish_size;
        match &a.layering {
            Layering::Single => f.layers = LayerKind::Single,
            Layering::Simulcast => f.layers = LayerKind::Simulcast,
            Layering::Svc(m) => {
                f.layers = LayerKind::Svc;
                f.svc_mode = m.clone();
            }
        }
        if f.publish_size.is_none() {
            f.capture = (a.capture_w, a.capture_h);
        }
    }

    /// Check the form against this machine, returning a reason it cannot publish.
    pub(super) fn validate_form(&self) -> Result<PublishConfig, String> {
        let cfg = self.form.to_config();
        if matches!(cfg.source, SourceKind::Camera(_)) {
            crate::capture::camera_access().map_err(|e| format!("{e:#}"))?;
        }
        if cfg.source == SourceKind::Screen {
            crate::capture::screen_access().map_err(|e| format!("{e:#}"))?;
        }
        self.caps.encoder_allowed(cfg.codec, cfg.encoder)?;
        if cfg.layering == Layering::Simulcast
            && !crate::capabilities::codec_supports_simulcast(cfg.codec)
        {
            return Err(format!(
                "Simulcast is not available for {}; use SVC.",
                codec_name(cfg.codec)
            ));
        }
        if let Layering::Svc(_) = cfg.layering {
            if !self
                .caps
                .get(cfg.codec)
                .map(|c| c.svc_with(cfg.encoder))
                .unwrap_or(false)
            {
                return Err("SVC is not available for this codec and encoder.".into());
            }
        }
        if cfg.bitrate_bps < 50_000 {
            return Err("The bitrate cap is too low.".into());
        }
        Ok(cfg)
    }

    pub(super) fn publish_or_republish(&mut self, republish: bool) {
        match self.validate_form() {
            Ok(cfg) => {
                if republish {
                    self.session.republish(cfg);
                } else {
                    self.session.publish(cfg);
                }
            }
            Err(e) => self.notify(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_splits_live_and_republish() {
        let mut f = PublishForm {
            publish_size: Some((1280, 720)),
            ..Default::default()
        };
        let a = f.to_config();
        f.source = SourceKind::Pattern;
        f.capture = (3840, 2160);
        let d = diff(&a, &f.to_config());
        assert!(d.live);
        assert!(d.republish.is_empty());

        f.codec = VideoCodec::VP9;
        f.bitrate_mbps = 8.0;
        let d = diff(&a, &f.to_config());
        assert_eq!(d.republish, vec!["codec", "bitrate cap"]);
    }

    #[test]
    fn capture_change_without_fixed_size_needs_republish() {
        let mut f = PublishForm::default();
        let a = f.to_config();
        f.capture = (1280, 720);
        let d = diff(&a, &f.to_config());
        assert!(!d.live);
        assert_eq!(d.republish, vec!["publish size"]);
    }

    #[test]
    fn svc_text() {
        assert!(svc_mode_text("L3T3_KEY").contains("3 spatial × 3 temporal"));
        assert!(svc_mode_text("L3T3_KEY").contains("base layer"));
        assert!(svc_mode_text("L1T2").starts_with("1 spatial × 2"));
    }
}

fn camera_format_name(f: CameraFormat) -> String {
    let shape = match f.width.cmp(&f.height) {
        std::cmp::Ordering::Less => " · portrait",
        std::cmp::Ordering::Equal => " · square",
        std::cmp::Ordering::Greater => " · landscape",
    };
    format!("{}×{} · {} fps{shape}", f.width, f.height, f.fps)
}

/// Returns the format the user picks.
fn camera_format_list(
    ui: &mut egui::Ui,
    formats: &[CameraFormat],
    now: CameraFormat,
) -> Option<CameraFormat> {
    let mut picked = None;
    egui::ComboBox::from_id_salt("cam-format")
        .selected_text(camera_format_name(now))
        .width(220.0)
        // The default height cuts off a list of seven without a visible scroll bar
        .height(LIST_HEIGHT)
        .show_ui(ui, |ui| {
            for &f in formats {
                if ui
                    .selectable_label(f == now, camera_format_name(f))
                    .clicked()
                {
                    picked = Some(f);
                }
            }
        });
    picked
}

const LIST_HEIGHT: f32 = 420.0;

#[cfg(test)]
mod camera_list_tests {
    use super::*;

    #[test]
    fn every_size_shows() {
        let formats: Vec<CameraFormat> = [
            (1920, 1080),
            (1280, 720),
            (1760, 1328),
            (640, 480),
            (1552, 1552),
            (1328, 1760),
            (1080, 1920),
        ]
        .map(|(width, height)| CameraFormat {
            width,
            height,
            fps: 30,
        })
        .into();
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
        let at = egui::pos2(60.0, 20.0);
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let mut shapes = Vec::new();
        let frames = [
            vec![],
            vec![egui::Event::PointerMoved(at), button(true)],
            vec![button(false)],
        ];
        for (n, events) in frames.into_iter().chain(vec![vec![]; 8]).enumerate() {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(n as f64 * 0.1),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                camera_format_list(ui, &formats, formats[6]);
            });
            // This test has no painter. Dropping the font update asserts in debug.
            output.textures_delta.clear();
            shapes = output.shapes;
        }
        let shown: Vec<String> = shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if s.clip_rect.contains_rect(t.visual_bounding_rect()) => {
                    Some(t.galley.text().to_string())
                }
                _ => None,
            })
            .collect();
        for f in formats {
            let name = camera_format_name(f);
            let times = shown.iter().filter(|s| **s == name).count();
            // The chosen one also shows in the closed list
            let expected = 1 + usize::from((f.width, f.height) == (1080, 1920));
            assert_eq!(times, expected, "{name} in {shown:?}");
        }
    }
}

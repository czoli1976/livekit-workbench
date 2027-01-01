//! The session engine: one task that owns both room connections, the published
//! track, the capture thread and the stats sampler, driven by commands from the UI.
//!
//! Two connections are used because a participant cannot subscribe to its own
//! tracks: a publisher, and a subscriber that receives the publisher's video
//! back from the server ("subscribe to self").

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use futures::StreamExt;
use livekit::options::{
    compute_video_encodings, AudioEncoding, DegradationPreference, TrackPublishOptions, VideoCodec,
    VideoEncoding,
};
use livekit::prelude::*;
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::native::yuv_helper;
use livekit::webrtc::video_frame::{I420Buffer, VideoBuffer, VideoFrame, VideoRotation};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_source::{RtcVideoSource, VideoResolution};
use livekit::webrtc::video_stream::native::NativeVideoStream;
use livekit_api::access_token;
use parking_lot::Mutex;
use tokio::sync::mpsc;

use crate::av2;
use crate::capabilities::EncoderChoice;
use crate::capture::{self, CaptureInfo, SourceKind};
use crate::direct;
use crate::health::{self, HealthInput};
use crate::stats::{
    self, push, LayerRow, RawAudioIn, RawAudioOut, RawIn, RawOut, ReceiveRow,
    RemoteParticipantInfo, Snapshot,
};

pub const VIEWER_STATS_TOPIC: &str = "workbench.viewer-stats";
pub const PUBLISHER_STATS_TOPIC: &str = "workbench.publisher-stats";
/// Identity prefix of a Chrome publisher started from the app.
pub const BROWSER_PUB_PREFIX: &str = "chrome-pub-";
const ATTR_CODEC: &str = "av2call.codec";
const ATTR_ENCODER: &str = "av2call.encoder";
/// Hold active speaker focus for 1.5 s before switching on voice activity.
const SPEAKER_HOLD: Duration = Duration::from_millis(1500);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// A connect through the impairment relay normally takes under a second.
/// About one in twenty never connects (no packet passes the relay for one
/// connection), so the first try gives up early and a fresh relay is tried.
const RELAY_FIRST_TRY_TIMEOUT: Duration = Duration::from_secs(5);
const PREVIEW_MAX_W: u32 = 640;
const PREVIEW_INTERVAL: Duration = Duration::from_millis(30);
const HEALTH_WINDOW: usize = 5;

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Publishing,
    Unpublishing,
    Disconnecting,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Phase::Disconnected => "Disconnected",
            Phase::Connecting => "Connecting…",
            Phase::Connected => "Connected",
            Phase::Publishing => "Publishing",
            Phase::Unpublishing => "Unpublishing…",
            Phase::Disconnecting => "Disconnecting…",
        }
    }
    pub fn connected(self) -> bool {
        matches!(
            self,
            Phase::Connected | Phase::Publishing | Phase::Unpublishing
        )
    }
}

#[derive(Clone, Debug)]
pub struct ConnectConfig {
    pub url: String,
    pub api_key: String,
    pub api_secret: String,
    pub room: String,
    pub decode: bool,
    pub preview: bool,
    /// End-to-end encryption with this shared passphrase (AES-GCM frame
    /// encryption); both connections use it, so the subscriber can decrypt.
    pub e2ee_key: Option<String>,
    /// Route both connections through the in-app relay that applies the
    /// impairment settings in `Shared::links`.
    pub impair: bool,
    /// Relay: also receive the app's own video. That takes one more encoder.
    pub own_relay_video: bool,
    /// When true (headless loopback tests), ignore external participants and
    /// follow only our own `workbench-pub-*` / `chrome-pub-*` tracks.
    pub follow_self_only: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FocusMode {
    #[default]
    AutoSpeaker,
    Pinned(String),
}

impl FocusMode {
    pub fn pinned(&self) -> Option<&str> {
        match self {
            FocusMode::AutoSpeaker => None,
            FocusMode::Pinned(id) => Some(id),
        }
    }
}

fn encryption(cfg: &ConnectConfig) -> Option<livekit::e2ee::E2eeOptions> {
    use livekit::e2ee::key_provider::{KeyProvider, KeyProviderOptions};
    let key = cfg.e2ee_key.as_ref()?;
    Some(livekit::e2ee::E2eeOptions {
        encryption_type: livekit::e2ee::EncryptionType::Gcm,
        key_provider: KeyProvider::with_shared_key(
            KeyProviderOptions::default(),
            key.as_bytes().to_vec(),
        ),
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum Layering {
    Single,
    Simulcast,
    Svc(String),
}

/// Where the published audio comes from.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum AudioInput {
    #[default]
    Off,
    /// A generated beep: needs no microphone and plays nothing locally.
    Tone,
    /// A microphone by device name, through the SDK's platform audio. Received
    /// audio then plays through the speakers too.
    Microphone(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioConfig {
    pub input: AudioInput,
    /// Opus maximum bitrate.
    pub bitrate_bps: u64,
    /// Opus discontinuous transmission: send almost nothing during silence.
    pub dtx: bool,
    /// Redundant audio: each packet also carries the previous frames.
    pub red: bool,
    /// Microphone processing (WebRTC's audio processing module).
    pub echo_cancellation: bool,
    pub auto_gain: bool,
    pub noise_suppression: bool,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            input: AudioInput::Off,
            bitrate_bps: 32_000,
            dtx: true,
            red: true,
            echo_cancellation: true,
            auto_gain: true,
            noise_suppression: true,
        }
    }
}

impl AudioInput {
    pub fn label(&self) -> String {
        match self {
            AudioInput::Off => "Off".into(),
            AudioInput::Tone => "Synthetic tone".into(),
            AudioInput::Microphone(name) => name.clone(),
        }
    }
}

/// The microphones the SDK's platform audio can open.
pub fn microphones() -> Result<Vec<String>, String> {
    PlatformAudio::new()
        .map(|a| a.recording_devices().map(|d| d.name).collect())
        .map_err(|e| format!("could not list microphones: {e}"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct PublishConfig {
    pub source: SourceKind,
    pub capture_w: u32,
    pub capture_h: u32,
    pub fps: u32,
    /// Encoder frame-rate ceiling (the track's max_framerate).
    pub max_fps: u32,
    /// Publish resolution; None = the capture size.
    pub publish_size: Option<(u32, u32)>,
    pub codec: VideoCodec,
    pub encoder: EncoderChoice,
    pub bitrate_bps: u64,
    pub degradation: DegradationPreference,
    pub layering: Layering,
    /// Used with AV2 only.
    pub av2: av2::Options,
    /// Publish as a screen-share track (the SDK then seeds a higher start bitrate).
    pub screen_share: bool,
    /// Tell WebRTC the content is detail (screencast) rather than motion.
    pub detail_hint: bool,
    pub audio: AudioConfig,
}

impl PublishConfig {
    pub fn publish_dims(&self) -> (u32, u32) {
        self.publish_size
            .unwrap_or((self.capture_w, self.capture_h))
    }
}

/// A small RGBA thumbnail for the UI. `seq` changes whenever the pixels do.
#[derive(Default)]
pub struct Preview {
    /// Shared with the UI, which uploads it without a copy.
    pub image: Option<Arc<egui::ColorImage>>,
    /// macOS draws the camera here, with this size, and there are no images.
    pub by_os: Option<(u32, u32)>,
    pub seq: u64,
    pub on_update: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Width in pixels the UI draws this preview at (0: not drawn yet).
    /// Frames are scaled to it, up to the frame's own width, so an undocked
    /// preview is as sharp as the frame itself.
    pub want_w: u32,
}

pub type SharedPreview = Arc<Mutex<Preview>>;

#[derive(Default)]
pub struct Shared {
    pub phase: Phase,
    pub error: Option<String>,
    pub room: String,
    pub snapshot: Snapshot,
    pub active_publish: Option<PublishConfig>,
    pub local_preview: SharedPreview,
    pub remote_preview: SharedPreview,
    /// Video received over the relay. Apart from `remote_preview`, because both
    /// can run at once: our own video over the relay and a caller's by the server.
    pub relay_preview: SharedPreview,
    /// Per-participant decoded previews (for Grid & Filmstrip views).
    pub remote_previews: HashMap<String, SharedPreview>,
    pub focus_mode: FocusMode,
    pub focused_id: Option<String>,
    pub decode_all: bool,
    pub active_decoders: usize,
    /// Pictures received over the relay.
    pub relay_frames: Arc<AtomicU64>,
    /// Connections still closing in the background after a disconnect.
    pub closing: Arc<std::sync::atomic::AtomicUsize>,
    /// Why the preview-only capture failed, cleared by its first frame.
    pub preview_error: Option<String>,
    /// The subscriber's frame decryption state when E2EE is on: "Ok",
    /// "DecryptionFailed", "MissingKey"…
    pub e2ee_state: Option<String>,
    /// Impairment settings and counters, live while connected through the relay.
    pub links: crate::impair::Links,
}

enum Command {
    Connect(ConnectConfig, Option<PublishConfig>),
    Publish(PublishConfig),
    Republish(PublishConfig),
    Unpublish,
    Disconnect,
    RequestSize(Option<(u32, u32)>),
    SetFocus(FocusMode),
    SetDecodeAll(bool),
    #[cfg(feature = "rtc-stress")]
    StressRate(u64),
    #[cfg(feature = "rtc-stress")]
    StressSubscribe(bool),
    SwitchSource(PublishConfig),
    /// The source to show in the local preview while not publishing (None: off).
    /// With true, macOS may draw a camera itself (`mac_camera`).
    SetPreview(Option<PublishConfig>, bool),
}

/// The UI's handle to the engine.
#[derive(Clone)]
pub struct Session {
    tx: mpsc::UnboundedSender<Command>,
    pub shared: Arc<Mutex<Shared>>,
}

impl Session {
    pub fn start(rt: &tokio::runtime::Handle, repaint: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Mutex::new(Shared::default()));
        {
            let s = shared.lock();
            s.local_preview.lock().on_update = Some(repaint.clone());
            s.remote_preview.lock().on_update = Some(repaint.clone());
            s.relay_preview.lock().on_update = Some(repaint.clone());
        }
        rt.spawn(Engine::new(shared.clone(), repaint).run(rx));
        Self { tx, shared }
    }

    pub fn connect(&self, cfg: ConnectConfig, publish: Option<PublishConfig>) {
        let _ = self.tx.send(Command::Connect(cfg, publish));
    }
    pub fn publish(&self, cfg: PublishConfig) {
        let _ = self.tx.send(Command::Publish(cfg));
    }
    pub fn republish(&self, cfg: PublishConfig) {
        let _ = self.tx.send(Command::Republish(cfg));
    }
    pub fn unpublish(&self) {
        let _ = self.tx.send(Command::Unpublish);
    }
    pub fn disconnect(&self) {
        let _ = self.tx.send(Command::Disconnect);
    }
    pub fn request_size(&self, size: Option<(u32, u32)>) {
        let _ = self.tx.send(Command::RequestSize(size));
    }
    pub fn set_focus(&self, mode: FocusMode) {
        let _ = self.tx.send(Command::SetFocus(mode));
    }
    pub fn set_decode_all(&self, all: bool) {
        let _ = self.tx.send(Command::SetDecodeAll(all));
    }
    /// Test-only: change sender limits without republishing or reopening capture.
    #[cfg(feature = "rtc-stress")]
    pub fn stress_rate(&self, bps: u64) {
        let _ = self.tx.send(Command::StressRate(bps));
    }
    /// Test-only: reacquire the Mac subscriber to request a key while Android stays subscribed.
    #[cfg(feature = "rtc-stress")]
    pub fn stress_subscribe(&self, subscribed: bool) {
        let _ = self.tx.send(Command::StressSubscribe(subscribed));
    }
    /// Change the input or capture format without republishing. Frames are
    /// scaled to the size the track was published with.
    /// Show this source in the local preview whenever nothing is being
    /// published. The engine hands the source over to the publisher.
    pub fn set_preview(&self, cfg: Option<PublishConfig>, by_os: bool) {
        let _ = self.tx.send(Command::SetPreview(cfg, by_os));
    }
    pub fn switch_source(&self, cfg: PublishConfig) {
        let _ = self.tx.send(Command::SwitchSource(cfg));
    }
    pub fn phase(&self) -> Phase {
        self.shared.lock().phase
    }
}

/// Subscribe-only token for an extra viewer, such as a browser. It may send
/// data so the viewer page can report its own stats back to the app.
/// Lets a viewer join within `ttl`; it can receive and send its statistics.
pub fn viewer_token(
    api_key: &str,
    api_secret: &str,
    room: &str,
    identity: &str,
    ttl: Duration,
) -> Result<String> {
    access_token::AccessToken::with_api_key(api_key, api_secret)
        .with_identity(identity)
        .with_name(identity)
        .with_ttl(ttl)
        .with_grants(access_token::VideoGrants {
            room_join: true,
            room: room.to_string(),
            can_publish: Some(false),
            can_subscribe: Some(true),
            can_publish_data: Some(true),
            ..Default::default()
        })
        .to_jwt()
        .context("creating viewer token")
}

fn token(cfg: &ConnectConfig, identity: &str, publish: bool) -> Result<String> {
    access_token::AccessToken::with_api_key(&cfg.api_key, &cfg.api_secret)
        .with_identity(identity)
        .with_name(identity)
        .with_grants(access_token::VideoGrants {
            room_join: true,
            room: cfg.room.clone(),
            can_publish: Some(publish),
            can_subscribe: Some(!publish),
            can_publish_data: Some(true),
            ..Default::default()
        })
        .to_jwt()
        .context("creating access token")
}

// ---------------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------------

struct Remote {
    track: RemoteVideoTrack,
    publication: RemoteTrackPublication,
    original: TrackDimension,
    consumer: Option<tokio::task::JoinHandle<()>>,
}

struct RemoteParticipantEntry {
    identity: String,
    name: String,
    is_self_pub: bool,
    video: Option<Remote>,
    audio: Option<(RemoteAudioTrack, TrackSid)>,
    preview: SharedPreview,
    is_focused_flag: Arc<AtomicBool>,
    prev_in: Option<RawIn>,
    last_receive: ReceiveRow,
    video_muted: bool,
    audio_muted: bool,
    speaking: bool,
    audio_level: f32,
    last_spoke_at: Option<Instant>,
    remote_codec_attr: String,
    remote_encoder_attr: String,
}

struct PublishedAudio {
    track: LocalAudioTrack,
    sid: TrackSid,
    /// The tone generator, when the input is the tone.
    task: Option<ToneTask>,
    /// Holds the microphone (and speaker playout) open while published.
    platform: Option<PlatformAudio>,
    label: String,
}

/// The published video, as a track of the room or sent past the server.
enum VideoOut {
    Room(LocalVideoTrack, TrackSid),
    Relay(direct::Publisher),
}

impl VideoOut {
    async fn stats(&self) -> Option<Vec<livekit::webrtc::stats::RtcStats>> {
        match self {
            VideoOut::Room(track, _) => track.get_stats().await.ok(),
            VideoOut::Relay(p) => p.stats().await,
        }
    }

    async fn stop(self, room: &Room) {
        match self {
            VideoOut::Room(_, sid) => {
                let _ = room.local_participant().unpublish_track(&sid).await;
            }
            VideoOut::Relay(p) => p.stop().await,
        }
    }
}

struct Published {
    audio: Option<PublishedAudio>,
    video: VideoOut,
    video_source: NativeVideoSource,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    captured: Arc<AtomicU64>,
    last_frame: Arc<Mutex<Instant>>,
    info: Arc<Mutex<CaptureInfo>>,
    error: Arc<Mutex<Option<String>>>,
    /// rid -> (target width, height, max bitrate bps, max fps)
    targets: HashMap<String, (u32, u32, u64, f64)>,
    cfg: PublishConfig,
}

#[derive(Default)]
struct Prev {
    at: Option<Instant>,
    outs: HashMap<String, RawOut>,
    inn: Option<RawIn>,
    captured: u64,
    audio_out: Option<RawAudioOut>,
    audio_in: Option<RawAudioIn>,
    links: Option<(crate::impair::LinkCounters, crate::impair::LinkCounters)>,
    av2_cpu: (u64, u64),
}

struct Connection {
    cfg: ConnectConfig,
    /// Full speed in the background too, for as long as we are connected.
    #[cfg(target_os = "macos")]
    _activity: crate::mac_activity::Activity,
    sub_room: Room,
    sub_events: mpsc::UnboundedReceiver<RoomEvent>,
    pub_room: Room,
    pub_drain: tokio::task::JoinHandle<()>,
    /// Where the publisher's relay messages go while it publishes.
    pub_inbox: Arc<Mutex<Option<direct::Inbox>>>,
    relay_in: direct::Subscriber,
    remotes: HashMap<String, RemoteParticipantEntry>,
    focus_mode: FocusMode,
    focused_id: Option<String>,
    focused_video_sid: Option<TrackSid>,
    active_speaker_id: Option<String>,
    active_speaker_at: Option<Instant>,
    decode_all: bool,
    published: Option<Published>,
    sink_frames: Arc<AtomicU64>,
    viewers: HashMap<String, (ReceiveRow, Instant)>,
    browser_pub: Option<(crate::stats::BrowserPublisher, Instant)>,
    prev: Prev,
    health_window: VecDeque<HealthInput>,
    requested: Option<((u32, u32), Instant)>,
    /// The server's own rating of each connection (ConnectionQualityUpdate).
    quality_pub: Option<ConnectionQuality>,
    quality_sub: Option<ConnectionQuality>,
    relay: Option<crate::impair::Relay>,
}

struct Engine {
    shared: Arc<Mutex<Shared>>,
    repaint: Arc<dyn Fn() + Send + Sync>,
    conn: Option<Connection>,
    /// Preview-only capture while not publishing.
    standby_cfg: Option<PublishConfig>,
    standby_by_os: bool,
    standby: Option<(Arc<AtomicBool>, std::thread::JoinHandle<()>)>,
}

impl Engine {
    fn new(shared: Arc<Mutex<Shared>>, repaint: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            shared,
            repaint,
            conn: None,
            standby_cfg: None,
            standby_by_os: false,
            standby: None,
        }
    }

    fn set_phase(&self, phase: Phase) {
        self.shared.lock().phase = phase;
        (self.repaint)();
    }

    fn set_error(&self, e: Option<String>) {
        self.shared.lock().error = e;
        (self.repaint)();
    }

    fn event(&self, text: impl Into<String>) {
        self.shared.lock().snapshot.event(text);
    }

    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Command>) {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let sub_event = async {
                match self.conn.as_mut() {
                    Some(c) => c.sub_events.recv().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                cmd = rx.recv() => {
                    let Some(cmd) = cmd else { break };
                    self.handle(cmd).await;
                }
                ev = sub_event => {
                    match ev {
                        Some(ev) => self.on_sub_event(ev),
                        None => self.on_connection_lost("Subscriber connection closed").await,
                    }
                }
                _ = tick.tick() => {
                    if self.conn.is_some() {
                        self.sample().await;
                    }
                }
            }
        }
        self.disconnect().await;
    }

    async fn handle(&mut self, cmd: Command) {
        match cmd {
            Command::Connect(cfg, publish) => {
                if self.conn.is_some() {
                    return;
                }
                self.set_error(None);
                self.set_phase(Phase::Connecting);
                match self.connect(cfg).await {
                    Ok(()) => {
                        self.set_phase(Phase::Connected);
                        if let Some(p) = publish {
                            self.publish(p).await;
                        }
                    }
                    Err(e) => {
                        self.set_error(Some(format!("{e:#}")));
                        self.set_phase(Phase::Disconnected);
                    }
                }
            }
            Command::Publish(p) => self.publish(p).await,
            Command::Republish(p) => {
                self.unpublish().await;
                self.publish(p).await;
            }
            Command::Unpublish => self.unpublish().await,
            Command::Disconnect => self.disconnect().await,
            Command::RequestSize(size) => self.request_size(size),
            Command::SetFocus(mode) => {
                if let Some(conn) = self.conn.as_mut() {
                    conn.focus_mode = mode;
                    self.reconcile_consumers();
                } else {
                    self.shared.lock().focus_mode = mode;
                }
            }
            Command::SetDecodeAll(all) => {
                if let Some(conn) = self.conn.as_mut() {
                    conn.decode_all = all;
                    self.reconcile_consumers();
                } else {
                    self.shared.lock().decode_all = all;
                }
            }
            #[cfg(feature = "rtc-stress")]
            Command::StressRate(bps) => self.stress_rate(bps),
            #[cfg(feature = "rtc-stress")]
            Command::StressSubscribe(subscribed) => {
                if let Some(conn) = self.conn.as_ref() {
                    for participant in conn.sub_room.remote_participants().values() {
                        for publication in participant.track_publications().values() {
                            if publication.kind() == TrackKind::Video {
                                publication.set_subscribed(subscribed);
                            }
                        }
                    }
                    println!("RTC_STRESS subscribe={subscribed}");
                }
            }
            Command::SwitchSource(p) => self.switch_source(p).await,
            Command::SetPreview(cfg, by_os) => {
                let running = self.standby.as_ref().is_some_and(|(_, t)| !t.is_finished());
                // The preview uses only the capture settings: a change to codec,
                // bitrate or layers must not reopen the source.
                let same_capture = match (&cfg, &self.standby_cfg) {
                    (Some(a), Some(b)) => {
                        a.source == b.source
                            && (a.capture_w, a.capture_h, a.fps)
                                == (b.capture_w, b.capture_h, b.fps)
                    }
                    (None, None) => true,
                    _ => false,
                };
                let same_way = by_os == self.standby_by_os;
                self.standby_by_os = by_os;
                if same_capture && (cfg.is_none() || running && same_way) {
                    self.standby_cfg = cfg;
                    return;
                }
                self.stop_standby().await;
                self.standby_cfg = cfg;
                self.start_standby();
            }
        }
    }

    fn publishing(&self) -> bool {
        self.conn.as_ref().is_some_and(|c| c.published.is_some())
    }

    /// Start the preview-only capture if a source is set and nothing is published.
    fn start_standby(&mut self) {
        if self.standby.is_some() || self.publishing() {
            return;
        }
        let Some(cfg) = self.standby_cfg.clone() else {
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        let shared = self.shared.clone();
        let repaint = self.repaint.clone();
        let preview = shared.lock().local_preview.clone();
        let flag = stop.clone();
        #[cfg(target_os = "macos")]
        let by_os = self.standby_by_os;
        let spawned = std::thread::Builder::new()
            .name("preview".into())
            .spawn(move || {
                #[cfg(target_os = "macos")]
                if let (true, crate::capture::SourceKind::Camera(index)) = (by_os, &cfg.source) {
                    let result = show_camera(*index, &cfg, &flag, &shared, &preview, &*repaint);
                    if let Err(e) = result {
                        log::info!("preview: {e:#}");
                        shared.lock().preview_error = Some(format!("{e:#}"));
                    }
                    preview.lock().by_os = None;
                    (repaint)();
                    return;
                }
                let mut last = Instant::now() - PREVIEW_INTERVAL;
                let result = capture::run(
                    &cfg.source,
                    cfg.capture_w,
                    cfg.capture_h,
                    cfg.fps,
                    &flag,
                    |i| {
                        let mut s = shared.lock();
                        s.snapshot.capture.width = i.width;
                        s.snapshot.capture.height = i.height;
                        s.snapshot.capture.note = i.note;
                    },
                    |mut buf| {
                        if last.elapsed() >= PREVIEW_INTERVAL {
                            last = Instant::now();
                            write_preview(&preview, &mut buf);
                            let mut s = shared.lock();
                            if s.preview_error.is_some() {
                                s.preview_error = None;
                            }
                        }
                    },
                );
                if let Err(e) = result {
                    log::info!("preview capture: {e:#}");
                    shared.lock().preview_error = Some(format!("{e:#}"));
                    (repaint)();
                }
            });
        match spawned {
            Ok(t) => self.standby = Some((stop, t)),
            Err(e) => log::warn!("preview capture: {e}"),
        }
    }

    /// Stop the preview-only capture (before publishing opens the source).
    async fn stop_standby(&mut self) {
        if let Some((stop, t)) = self.standby.take() {
            stop.store(true, Ordering::SeqCst);
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                tokio::task::spawn_blocking(move || t.join()),
            )
            .await;
            clear_preview(&self.shared.lock().local_preview);
        }
    }

    async fn connect(&mut self, cfg: ConnectConfig) -> Result<()> {
        if !cfg.impair {
            let conn = self.connect_rooms(cfg, None, CONNECT_TIMEOUT).await?;
            self.conn = Some(conn);
            return Ok(());
        }
        let links = self.shared.lock().links.clone();
        let mut last_err = None;
        // WB_RELAY_FIRST_TRY_MS shortens the first try, to exercise the retry in tests.
        let first = std::env::var("WB_RELAY_FIRST_TRY_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .map(Duration::from_millis)
            .unwrap_or(RELAY_FIRST_TRY_TIMEOUT);
        for (attempt, timeout) in [first, CONNECT_TIMEOUT].into_iter().enumerate() {
            if attempt > 0 {
                self.event("Connecting through the relay timed out; trying again with a new relay");
            }
            let relay = crate::impair::Relay::start(&cfg.url, &links).await?;
            match self.connect_rooms(cfg.clone(), Some(&relay), timeout).await {
                Ok(mut conn) => {
                    links.up.armed.store(true, Ordering::Relaxed);
                    links.down.armed.store(true, Ordering::Relaxed);
                    conn.relay = Some(relay);
                    self.conn = Some(conn);
                    return Ok(());
                }
                Err(e) => {
                    relay.close().await;
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.expect("at least one attempt"))
    }

    async fn connect_rooms(
        &mut self,
        cfg: ConnectConfig,
        relay: Option<&crate::impair::Relay>,
        timeout: Duration,
    ) -> Result<Connection> {
        // One deadline for the whole attempt: both rooms share the time budget.
        let deadline = tokio::time::Instant::now() + timeout;
        let suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() % 100_000)
            .unwrap_or(0);

        let mut sub_opts = RoomOptions::default();
        if let Some(r) = relay {
            sub_opts.rtc_config = r.rtc_config(false);
        }
        sub_opts.auto_subscribe = true;
        sub_opts.adaptive_stream = false;
        sub_opts.encryption = encryption(&cfg);
        let sub_token = token(&cfg, &format!("workbench-sub-{suffix}"), false)?;
        let (sub_room, sub_events) =
            tokio::time::timeout_at(deadline, Room::connect(&cfg.url, &sub_token, sub_opts))
                .await
                .map_err(|_| anyhow!("Timed out connecting to {}", cfg.url))?
                .with_context(|| format!("Could not connect to {}", cfg.url))?;

        let pub_token = token(&cfg, &format!("workbench-pub-{suffix}"), true)?;
        let pub_result = tokio::time::timeout_at(
            deadline,
            Room::connect(&cfg.url, &pub_token, {
                let mut o = RoomOptions::default();
                o.encryption = encryption(&cfg);
                if let Some(r) = relay {
                    o.rtc_config = r.rtc_config(true);
                }
                o
            }),
        )
        .await;
        let (pub_room, mut pub_events) = match pub_result {
            Ok(Ok(x)) => x,
            Ok(Err(e)) => {
                let _ = sub_room.close().await;
                return Err(anyhow!(e)).context("Publisher could not connect");
            }
            Err(_) => {
                let _ = sub_room.close().await;
                return Err(anyhow!("Timed out connecting the publisher"));
            }
        };
        // Keep draining the publisher's events for the whole session: closing a
        // room whose event receiver is gone stalls for seconds.
        let pub_inbox: Arc<Mutex<Option<direct::Inbox>>> = Arc::default();
        let inbox = pub_inbox.clone();
        let pub_drain = tokio::spawn(async move {
            while let Some(ev) = pub_events.recv().await {
                if let Some(inbox) = inbox.lock().as_ref() {
                    inbox.event(&ev);
                }
            }
        });

        {
            let mut s = self.shared.lock();
            s.room = cfg.room.clone();
            s.snapshot = Snapshot::default();
        }
        self.event(format!("Connected to room \"{}\"", cfg.room));
        let relay_in = self.relay_subscriber(
            &cfg,
            &sub_room,
            &pub_room,
            direct::Ways {
                publisher: false,
                impaired: relay.map(|_| self.shared.lock().links.clone()),
            },
        );
        if relay.is_some() {
            self.event("Both connections go through the in-app impairment relay");
        }
        let (init_focus, init_decode_all) = {
            let s = self.shared.lock();
            (s.focus_mode.clone(), s.decode_all)
        };
        Ok(Connection {
            cfg,
            #[cfg(target_os = "macos")]
            _activity: crate::mac_activity::Activity::begin(),
            sub_room,
            sub_events,
            pub_room,
            pub_drain,
            pub_inbox,
            relay_in,
            remotes: HashMap::new(),
            focus_mode: init_focus,
            focused_id: None,
            focused_video_sid: None,
            active_speaker_id: None,
            active_speaker_at: None,
            decode_all: init_decode_all,
            published: None,
            sink_frames: Arc::new(AtomicU64::new(0)),
            viewers: HashMap::new(),
            browser_pub: None,
            prev: Prev::default(),
            health_window: VecDeque::new(),
            requested: None,
            quality_pub: None,
            quality_sub: None,
            relay: None,
        })
    }

    fn notify(&self) -> direct::Notify {
        let (shared, repaint) = (self.shared.clone(), self.repaint.clone());
        Arc::new(move |text| {
            log::info!("{text}");
            shared.lock().snapshot.event(text);
            repaint();
        })
    }

    /// Receives video that other publishers, or our own, send past the server.
    fn relay_subscriber(
        &self,
        cfg: &ConnectConfig,
        sub_room: &Room,
        pub_room: &Room,
        ways: direct::Ways,
    ) -> direct::Subscriber {
        let shared = self.shared.lock();
        let (sink_frames, slot) = (shared.relay_frames.clone(), shared.relay_preview.clone());
        drop(shared);
        let (preview_on, ended_slot) = (cfg.preview, slot.clone());
        let last = Mutex::new(Instant::now() - PREVIEW_INTERVAL);
        direct::Subscriber::start(
            sub_room.local_participant(),
            pub_room.local_participant().identity().to_string(),
            ways,
            direct::Sink {
                decode: cfg.decode,
                own_video: cfg.own_relay_video,
                frame: Arc::new(move |buffer| {
                    sink_frames.fetch_add(1, Ordering::Relaxed);
                    if !preview_on {
                        return;
                    }
                    let mut last = last.lock();
                    if last.elapsed() >= PREVIEW_INTERVAL {
                        *last = Instant::now();
                        write_preview(&slot, &mut buffer.to_i420());
                    }
                }),
                ended: Arc::new(move || clear_preview(&ended_slot)),
            },
            self.notify(),
        )
    }

    /// Start sending the video past the server.
    fn publish_relay(
        &self,
        conn: &Connection,
        cfg: &PublishConfig,
        source: NativeVideoSource,
    ) -> VideoOut {
        if conn.cfg.e2ee_key.is_some() {
            self.event("Relay: the end-to-end encryption key does not apply to this video, which has WebRTC's own encryption from app to app");
        }
        let publisher = direct::Publisher::start(
            conn.pub_room.local_participant(),
            conn.sub_room.local_participant().identity().to_string(),
            direct::Ways {
                publisher: true,
                impaired: conn
                    .relay
                    .as_ref()
                    .map(|_| self.shared.lock().links.clone()),
            },
            direct::Video {
                source,
                codec: av2::SDP_NAME,
                bitrate_bps: cfg.bitrate_bps,
                max_fps: cfg.max_fps as f64,
                degradation: cfg.degradation,
            },
            self.notify(),
        );
        *conn.pub_inbox.lock() = Some(publisher.inbox());
        VideoOut::Relay(publisher)
    }

    async fn publish(&mut self, cfg: PublishConfig) {
        if cfg.codec == VideoCodec::AV2 {
            if let Err(e) = cfg.av2.validate() {
                self.set_error(Some(e.into()));
                return;
            }
            if cfg.layering != Layering::Single {
                self.set_error(Some("AV2X currently requires a single video layer".into()));
                return;
            }
            av2::apply(&cfg.av2);
        }
        let Some(conn) = self.conn.as_mut() else {
            return;
        };
        if conn.published.is_some() {
            return;
        }
        // The preview-only capture holds the source (a camera opens once).
        self.stop_standby().await;
        let Some(conn) = self.conn.as_ref() else {
            return;
        };
        let (pub_w, pub_h) = cfg.publish_dims();
        let source = NativeVideoSource::new(
            VideoResolution {
                width: pub_w,
                height: pub_h,
            },
            cfg.detail_hint,
        );
        let opts = TrackPublishOptions {
            source: if cfg.screen_share {
                TrackSource::Screenshare
            } else {
                TrackSource::Camera
            },
            simulcast: cfg.layering == Layering::Simulcast,
            scalability_mode: match &cfg.layering {
                Layering::Svc(mode) => Some(mode.clone()),
                _ => None,
            },
            video_codec: cfg.codec,
            video_encoder: cfg.encoder.backend(),
            video_encoding: Some(VideoEncoding {
                max_bitrate: cfg.bitrate_bps,
                max_framerate: cfg.max_fps as f64,
            }),
            degradation_preference: Some(cfg.degradation),
            ..Default::default()
        };
        let targets: HashMap<String, (u32, u32, u64, f64)> =
            compute_video_encodings(pub_w, pub_h, &opts)
                .into_iter()
                .map(|e| {
                    let scale = e.scale_resolution_down_by.unwrap_or(1.0).max(1.0);
                    (
                        e.rid.clone(),
                        (
                            (pub_w as f64 / scale).round() as u32,
                            (pub_h as f64 / scale).round() as u32,
                            e.max_bitrate.unwrap_or(cfg.bitrate_bps),
                            e.max_framerate.unwrap_or(cfg.max_fps as f64),
                        ),
                    )
                })
                .collect();

        let relay = cfg.codec == VideoCodec::AV2 && cfg.av2.path == av2::Path::Relay;
        let video = if relay {
            self.publish_relay(conn, &cfg, source.clone())
        } else {
            let track = LocalVideoTrack::create_video_track(
                "workbench",
                RtcVideoSource::Native(source.clone()),
            );
            match conn
                .pub_room
                .local_participant()
                .publish_track(LocalTrack::Video(track.clone()), opts)
                .await
            {
                Ok(p) => VideoOut::Room(track, p.sid()),
                Err(e) => {
                    self.set_error(Some(format!(
                        "Could not publish: {e}. The codec, size or encoder may not be supported here."
                    )));
                    return;
                }
            }
        };

        let counters = CaptureCounters::default();
        let preview = self.shared.lock().local_preview.clone();
        let thread = match spawn_capture(&cfg, (pub_w, pub_h), source.clone(), &counters, preview) {
            Ok(t) => Some(t),
            Err(e) => {
                self.set_error(Some(format!("Could not start capture: {e}")));
                None
            }
        };

        let audio = match self.conn.as_ref() {
            Some(c) if cfg.audio.input != AudioInput::Off => {
                Some(publish_audio(&c.pub_room, &cfg.audio).await)
            }
            _ => None,
        };
        let audio = match audio {
            Some(Ok(a)) => Some(a),
            Some(Err(e)) => {
                self.event(format!("Audio not published: {e}"));
                None
            }
            None => None,
        };

        let label = format!(
            "Published {}{} {}×{} @ {} fps, {}, cap {:.1} Mbps",
            crate::capabilities::codec_name(cfg.codec),
            if relay { " over the relay" } else { "" },
            pub_w,
            pub_h,
            cfg.fps.min(cfg.max_fps),
            match &cfg.layering {
                Layering::Single => "single layer".to_string(),
                Layering::Simulcast => "simulcast".to_string(),
                Layering::Svc(m) => format!("SVC {m}"),
            },
            cfg.bitrate_bps as f64 / 1e6
        );
        if let Some(conn) = self.conn.as_mut() {
            conn.prev = Prev::default();
            conn.health_window.clear();
            conn.published = Some(Published {
                audio,
                video,
                video_source: source,
                stop: counters.stop,
                thread,
                captured: counters.captured,
                last_frame: counters.last_frame,
                info: counters.info,
                error: counters.error,
                targets,
                cfg: cfg.clone(),
            });
        }
        let audio_label = self
            .conn
            .as_ref()
            .and_then(|c| c.published.as_ref())
            .and_then(|p| p.audio.as_ref())
            .map(|a| a.label.clone());
        self.shared.lock().active_publish = Some(cfg);
        self.event(label);
        if let Some(l) = audio_label {
            self.event(l);
        }
        self.set_phase(Phase::Publishing);
    }

    /// Apply a test rate directly to the existing publisher's RTP sender.
    #[cfg(feature = "rtc-stress")]
    fn stress_rate(&mut self, bps: u64) {
        let Some(conn) = self.conn.as_mut() else {
            return;
        };
        let mut applied = false;
        for sender in conn.pub_room.publisher_senders() {
            if !matches!(
                sender.track(),
                Some(livekit::webrtc::media_stream_track::MediaStreamTrack::Video(_))
            ) {
                continue;
            }
            let mut parameters = sender.parameters();
            for encoding in &mut parameters.encodings {
                encoding.max_bitrate = Some(bps);
            }
            if let Err(error) = sender.set_parameters(parameters) {
                self.set_error(Some(format!("RTC rate change failed: {error}")));
                return;
            }
            applied = true;
        }
        if applied {
            if let Some(published) = conn.published.as_mut() {
                published.cfg.bitrate_bps = bps;
                for target in published.targets.values_mut() {
                    target.2 = bps;
                }
            }
            println!("RTC_STRESS rate_applied_bps={bps}");
        } else {
            self.set_error(Some("RTC rate test found no video sender".into()));
        }
    }

    async fn switch_source(&mut self, cfg: PublishConfig) {
        let Some(conn) = self.conn.as_mut() else {
            return;
        };
        let Some(p) = conn.published.as_mut() else {
            return;
        };
        p.stop.store(true, Ordering::SeqCst);
        if let Some(t) = p.thread.take() {
            // Capture threads check their stop flag often; never wait forever.
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                tokio::task::spawn_blocking(move || t.join()),
            )
            .await;
        }
        let dims = p.cfg.publish_dims();
        let counters = CaptureCounters::default();
        let preview = self.shared.lock().local_preview.clone();
        let spawned = spawn_capture(&cfg, dims, p.video_source.clone(), &counters, preview);
        p.stop = counters.stop;
        p.captured = counters.captured;
        p.last_frame = counters.last_frame;
        p.info = counters.info;
        p.error = counters.error;
        p.cfg.source = cfg.source.clone();
        p.cfg.capture_w = cfg.capture_w;
        p.cfg.capture_h = cfg.capture_h;
        p.cfg.fps = cfg.fps;
        conn.prev.captured = 0;
        let msg = match spawned {
            Ok(t) => {
                p.thread = Some(t);
                format!(
                    "Input switched to {} {}×{}",
                    cfg.source.label(),
                    cfg.capture_w,
                    cfg.capture_h
                )
            }
            Err(e) => format!("Could not restart capture: {e}"),
        };
        let active = p.cfg.clone();
        let restarted = p.thread.is_some();
        {
            let mut sh = self.shared.lock();
            sh.active_publish = Some(active);
            // A new input clears the previous input's failure.
            if restarted
                && sh
                    .error
                    .as_deref()
                    .is_some_and(|e| e.starts_with("Input stopped"))
            {
                sh.error = None;
            }
        }
        self.event(msg);
    }

    async fn unpublish(&mut self) {
        let Some(conn) = self.conn.as_mut() else {
            return;
        };
        let Some(mut p) = conn.published.take() else {
            return;
        };
        self.shared.lock().phase = Phase::Unpublishing;
        (self.repaint)();
        p.stop.store(true, Ordering::SeqCst);
        if let Some(t) = p.thread.take() {
            // Capture threads check their stop flag often; never wait forever.
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                tokio::task::spawn_blocking(move || t.join()),
            )
            .await;
        }
        *conn.pub_inbox.lock() = None;
        p.video.stop(&conn.pub_room).await;
        if let Some(a) = p.audio.take() {
            stop_audio(&conn.pub_room, a).await;
        }
        {
            let mut s = self.shared.lock();
            s.active_publish = None;
            clear_preview(&s.local_preview);
        }
        self.event("Unpublished");
        self.set_phase(Phase::Connected);
        self.start_standby();
    }

    async fn disconnect(&mut self) {
        let Some(mut conn) = self.conn.take() else {
            self.set_phase(Phase::Disconnected);
            return;
        };
        self.set_phase(Phase::Disconnecting);
        let mut published_sid = None;
        let mut audio_sid = None;
        if let Some(mut p) = conn.published.take() {
            p.stop.store(true, Ordering::SeqCst);
            if let Some(t) = p.thread.take() {
                // Capture threads check their stop flag often; never wait forever.
                let _ = tokio::time::timeout(
                    Duration::from_secs(3),
                    tokio::task::spawn_blocking(move || t.join()),
                )
                .await;
            }
            match p.video {
                VideoOut::Room(_, sid) => published_sid = Some(sid),
                VideoOut::Relay(r) => r.stop().await,
            }
            if let Some(a) = p.audio.take() {
                if let Some(t) = &a.task {
                    t.abort();
                }
                audio_sid = Some(a.sid.clone());
                drop(a.platform);
            }
        }
        conn.relay_in.stop();
        for (_, mut entry) in conn.remotes.drain() {
            if let Some(r) = entry.video.take() {
                if let Some(c) = r.consumer {
                    c.abort();
                }
            }
        }
        // Unpublish first: it is quick, and viewers see the track end at once.
        for sid in [published_sid, audio_sid].into_iter().flatten() {
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                conn.pub_room.local_participant().unpublish_track(&sid),
            )
            .await;
        }
        // Closing the peer connections can take seconds on machines whose network
        // filters slow down socket close, so it finishes in the background.
        // Both rooms keep their event receivers drained meanwhile (see connect).
        let (pub_room, sub_room, pub_drain) = (conn.pub_room, conn.sub_room, conn.pub_drain);
        let relay = conn.relay.take();
        {
            let links = self.shared.lock().links.clone();
            links.up.armed.store(false, Ordering::Relaxed);
            links.down.armed.store(false, Ordering::Relaxed);
        }
        let mut sub_events = conn.sub_events;
        let closing = self.shared.lock().closing.clone();
        closing.fetch_add(1, Ordering::SeqCst);
        tokio::spawn(async move {
            let sub_drain = tokio::spawn(async move { while sub_events.recv().await.is_some() {} });
            let t0 = Instant::now();
            tokio::join!(
                async {
                    let _ = pub_room.close().await;
                },
                async {
                    let _ = sub_room.close().await;
                }
            );
            log::info!("rooms closed in {} ms", t0.elapsed().as_millis());
            if let Some(r) = relay {
                r.close().await;
            }
            pub_drain.abort();
            sub_drain.abort();
            closing.fetch_sub(1, Ordering::SeqCst);
        });
        {
            let mut s = self.shared.lock();
            s.active_publish = None;
            s.e2ee_state = None;
            s.focused_id = None;
            s.active_decoders = 0;
            s.remote_previews.clear();
            s.snapshot.participants.clear();
            s.snapshot.focused_id = None;
            s.snapshot.relay_receiving = false;
            clear_preview(&s.local_preview);
            clear_preview(&s.remote_preview);
            clear_preview(&s.relay_preview);
        }
        self.event("Disconnected");
        self.set_phase(Phase::Disconnected);
        self.start_standby();
    }

    async fn on_connection_lost(&mut self, why: &str) {
        self.set_error(Some(why.to_string()));
        self.disconnect().await;
    }

    /// Remember what the subscriber asks the SFU for and send it now if the
    /// focused track is subscribed; it is sent again whenever focus changes or
    /// the track is re-subscribed.
    fn request_size(&mut self, size: Option<(u32, u32)>) {
        let Some(conn) = self.conn.as_mut() else {
            return;
        };
        conn.requested = size.map(|s| (s, Instant::now()));
        if let Some(fid) = conn.focused_id.as_deref() {
            if let Some(remote) = conn.remotes.get(fid).and_then(|e| e.video.as_ref()) {
                apply_request(remote, size);
            }
        }
    }

    fn select_focus_id(conn: &Connection) -> Option<String> {
        if conn.cfg.follow_self_only {
            // Headless loopback mode: keep tests deterministic on our own publisher.
            let mut ids: Vec<&String> = conn
                .remotes
                .iter()
                .filter(|(_, e)| e.video.is_some())
                .map(|(id, _)| id)
                .collect();
            ids.sort();
            if let Some(id) = ids.iter().find(|id| id.starts_with("workbench-pub-")) {
                return Some((*id).clone());
            }
            if let Some(id) = ids.iter().find(|id| id.starts_with(BROWSER_PUB_PREFIX)) {
                return Some((*id).clone());
            }
            return None;
        }

        // Manual pin takes priority while the pinned participant is in the room with video.
        if let FocusMode::Pinned(ref id) = conn.focus_mode {
            if conn.remotes.get(id).is_some_and(|e| e.video.is_some()) {
                return Some(id.clone());
            }
        }

        // Voice-activated speaker focus (if currently valid and has video).
        if let Some(ref spk) = conn.active_speaker_id {
            if conn.remotes.get(spk).is_some_and(|e| e.video.is_some()) {
                return Some(spk.clone());
            }
        }

        // Otherwise prefer external callers (iPhone, Android, Chrome) over self-loopback.
        let mut external_video: Vec<&String> = conn
            .remotes
            .iter()
            .filter(|(_, e)| !e.is_self_pub && e.video.is_some())
            .map(|(id, _)| id)
            .collect();
        external_video.sort();
        if let Some(first) = external_video.first() {
            return Some((*first).clone());
        }

        // Fall back to self-loopback video when alone in the room.
        let mut self_video: Vec<&String> = conn
            .remotes
            .iter()
            .filter(|(_, e)| e.is_self_pub && e.video.is_some())
            .map(|(id, _)| id)
            .collect();
        self_video.sort();
        if let Some(first) = self_video.first() {
            return Some((*first).clone());
        }

        // Audio-only fallback so stats/roster still track the participant.
        let mut any: Vec<&String> = conn.remotes.keys().collect();
        any.sort();
        any.first().map(|id| (*id).clone())
    }

    fn ensure_remote_entry<'a>(
        conn: &'a mut Connection,
        shared: &Arc<Mutex<Shared>>,
        participant: &RemoteParticipant,
    ) -> &'a mut RemoteParticipantEntry {
        let id = participant.identity().to_string();
        let name = {
            let n = participant.name();
            if n.is_empty() {
                id.clone()
            } else {
                n
            }
        };
        let attrs = participant.attributes();
        let codec_attr = attrs.get(ATTR_CODEC).cloned().unwrap_or_default();
        let encoder_attr = attrs.get(ATTR_ENCODER).cloned().unwrap_or_default();

        let entry = conn.remotes.entry(id.clone()).or_insert_with(|| {
            let on_update = shared.lock().remote_preview.lock().on_update.clone();
            let preview: SharedPreview = Arc::new(Mutex::new(Preview {
                on_update,
                ..Default::default()
            }));
            shared
                .lock()
                .remote_previews
                .insert(id.clone(), preview.clone());
            let is_self_pub = id == conn.pub_room.local_participant().identity().as_str();
            RemoteParticipantEntry {
                identity: id.clone(),
                name: name.clone(),
                is_self_pub,
                video: None,
                audio: None,
                preview,
                is_focused_flag: Arc::new(AtomicBool::new(false)),
                prev_in: None,
                last_receive: ReceiveRow::default(),
                video_muted: false,
                audio_muted: false,
                speaking: participant.is_speaking(),
                audio_level: participant.audio_level(),
                last_spoke_at: None,
                remote_codec_attr: codec_attr.clone(),
                remote_encoder_attr: encoder_attr.clone(),
            }
        });
        entry.name = name;
        if !codec_attr.is_empty() {
            entry.remote_codec_attr = codec_attr;
        }
        if !encoder_attr.is_empty() {
            entry.remote_encoder_attr = encoder_attr;
        }
        entry
    }

    fn reconcile_consumers(&mut self) {
        let Some(conn) = self.conn.as_mut() else {
            return;
        };
        let new_focus = Self::select_focus_id(conn);
        let focus_changed = new_focus != conn.focused_id;
        conn.focused_id = new_focus.clone();

        let new_video_sid = conn
            .focused_id
            .as_deref()
            .and_then(|fid| conn.remotes.get(fid))
            .and_then(|e| e.video.as_ref())
            .map(|r| r.publication.sid());
        let video_changed = new_video_sid != conn.focused_video_sid;
        conn.focused_video_sid = new_video_sid;

        if focus_changed {
            conn.prev.audio_in = None;
        }
        if focus_changed || video_changed {
            if let Some(fid) = conn.focused_id.as_deref() {
                if let Some(remote) = conn.remotes.get(fid).and_then(|e| e.video.as_ref()) {
                    if let Some((size, _)) = conn.requested {
                        apply_request(remote, Some(size));
                        conn.requested = Some((size, Instant::now()));
                    }
                }
            }
        }

        let decode = conn.cfg.decode;
        let preview_on = conn.cfg.preview;
        let decode_all = conn.decode_all;
        let main_preview = self.shared.lock().remote_preview.clone();
        let mut active_decoders = 0usize;

        for (id, entry) in conn.remotes.iter_mut() {
            let is_focused = conn.focused_id.as_deref() == Some(id.as_str());
            entry.is_focused_flag.store(is_focused, Ordering::Relaxed);
            let should_decode = decode && (decode_all || is_focused);

            if let Some(ref mut remote) = entry.video {
                if should_decode {
                    if remote.consumer.is_none() {
                        let frames = conn.sink_frames.clone();
                        let tile_slot = preview_on.then(|| entry.preview.clone());
                        let mirror_slot = preview_on.then(|| main_preview.clone());
                        let focused_flag = entry.is_focused_flag.clone();
                        let mut stream = NativeVideoStream::new(remote.track.rtc_track());
                        remote.consumer = Some(tokio::spawn(async move {
                            let mut last = Instant::now() - PREVIEW_INTERVAL;
                            while let Some(frame) = stream.next().await {
                                frames.fetch_add(1, Ordering::Relaxed);
                                if let Some(slot) = &tile_slot {
                                    if last.elapsed() >= PREVIEW_INTERVAL {
                                        last = Instant::now();
                                        let mut i420 = frame.buffer.to_i420();
                                        let mirror = if focused_flag.load(Ordering::Relaxed) {
                                            mirror_slot.as_ref()
                                        } else {
                                            None
                                        };
                                        write_preview_mirrored(slot, mirror, &mut i420);
                                    }
                                }
                            }
                        }));
                    }
                    active_decoders += 1;
                } else if let Some(c) = remote.consumer.take() {
                    c.abort();
                }
            }
        }

        // If focus changed or the focused video publication changed/disappeared,
        // refresh or clear `remote_preview` immediately.
        if focus_changed || video_changed {
            if let Some(fid) = conn.focused_id.as_deref() {
                if let Some(entry) = conn.remotes.get(fid) {
                    if entry.video.is_some() {
                        let cached = entry.preview.lock().image.clone();
                        let notify = {
                            let mut p = main_preview.lock();
                            p.image = cached;
                            p.seq += 1;
                            p.on_update.clone()
                        };
                        if let Some(f) = notify {
                            f();
                        }
                    } else {
                        clear_preview(&main_preview);
                    }
                } else {
                    clear_preview(&main_preview);
                }
            } else {
                clear_preview(&main_preview);
            }
        }

        {
            let mut s = self.shared.lock();
            s.focus_mode = conn.focus_mode.clone();
            s.focused_id = conn.focused_id.clone();
            s.decode_all = conn.decode_all;
            s.active_decoders = active_decoders;
            s.snapshot.focused_id = conn.focused_id.clone();
        }
        (self.repaint)();
    }

    fn on_sub_event(&mut self, ev: RoomEvent) {
        if let Some(c) = self.conn.as_ref() {
            c.relay_in.inbox().event(&ev);
        }
        match ev {
            RoomEvent::TrackSubscribed {
                track: RemoteTrack::Video(v),
                publication,
                participant,
            } => {
                let id = participant.identity().to_string();
                let should_skip = self.conn.as_ref().is_none_or(|conn| {
                    let my_pub = conn.pub_room.local_participant().identity();
                    conn.cfg.follow_self_only
                        && id != my_pub.as_str()
                        && !id.starts_with(BROWSER_PUB_PREFIX)
                });
                if should_skip {
                    return;
                }
                let (display_name, is_self) = {
                    let Some(conn) = self.conn.as_mut() else {
                        return;
                    };
                    let entry = Self::ensure_remote_entry(conn, &self.shared, &participant);
                    let original = publication.dimension();
                    if let Some(old) = entry.video.take() {
                        if let Some(c) = old.consumer {
                            c.abort();
                        }
                    }
                    entry.video_muted = publication.is_muted();
                    entry.video = Some(Remote {
                        track: v,
                        publication,
                        original,
                        consumer: None,
                    });
                    (entry.name.clone(), entry.is_self_pub)
                };
                self.reconcile_consumers();
                if is_self {
                    self.event("Subscriber receiving the published video");
                } else {
                    self.event(format!("Subscribed to video from {display_name}"));
                }
            }
            RoomEvent::TrackSubscribed {
                track: RemoteTrack::Audio(a),
                publication,
                participant,
            } => {
                let id = participant.identity().to_string();
                let should_skip = self.conn.as_ref().is_none_or(|conn| {
                    let my_pub = conn.pub_room.local_participant().identity();
                    conn.cfg.follow_self_only && id != my_pub.as_str()
                });
                if should_skip {
                    return;
                }
                let (display_name, is_self) = {
                    let Some(conn) = self.conn.as_mut() else {
                        return;
                    };
                    let entry = Self::ensure_remote_entry(conn, &self.shared, &participant);
                    entry.audio_muted = publication.is_muted();
                    entry.audio = Some((a, publication.sid()));
                    let name = entry.name.clone();
                    let is_self = entry.is_self_pub;
                    if conn.focused_id.as_deref() == Some(id.as_str()) {
                        conn.prev.audio_in = None;
                    }
                    (name, is_self)
                };
                if is_self {
                    self.event("Subscriber receiving the published audio");
                } else {
                    self.event(format!("Subscribed to audio from {display_name}"));
                }
            }
            RoomEvent::TrackUnsubscribed {
                track: RemoteTrack::Audio(_),
                publication,
                participant,
            } => {
                let id = participant.identity().to_string();
                if let Some(conn) = self.conn.as_mut() {
                    if let Some(entry) = conn.remotes.get_mut(&id) {
                        if entry.audio.as_ref().map(|(_, sid)| sid) == Some(&publication.sid()) {
                            entry.audio = None;
                        }
                    }
                }
            }
            RoomEvent::TrackUnsubscribed {
                track: RemoteTrack::Video(_),
                publication,
                participant,
            } => {
                // On a republish the new track can be subscribed before the old
                // one is reported gone: only drop the track this event is about.
                let id = participant.identity().to_string();
                let dropped = {
                    let Some(conn) = self.conn.as_mut() else {
                        return;
                    };
                    if let Some(entry) = conn.remotes.get_mut(&id) {
                        if entry.video.as_ref().map(|r| r.publication.sid())
                            == Some(publication.sid())
                        {
                            if let Some(r) = entry.video.take() {
                                if let Some(c) = r.consumer {
                                    c.abort();
                                }
                            }
                            clear_preview(&entry.preview);
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                };
                if dropped {
                    self.reconcile_consumers();
                }
            }
            RoomEvent::ActiveSpeakersChanged { speakers } => {
                let now = Instant::now();
                let mut changed = false;
                if let Some(conn) = self.conn.as_mut() {
                    for e in conn.remotes.values_mut() {
                        e.speaking = false;
                        e.audio_level = 0.0;
                    }
                    let mut best_ext: Option<(String, f32)> = None;
                    let mut best_any: Option<(String, f32)> = None;
                    for p in &speakers {
                        if matches!(p, Participant::Local(_)) {
                            continue;
                        }
                        let id = p.identity().to_string();
                        let lvl = p.audio_level().max(0.2);
                        if let Some(e) = conn.remotes.get_mut(&id) {
                            e.speaking = true;
                            e.audio_level = lvl;
                            e.last_spoke_at = Some(now);
                            if e.video.is_some() {
                                if !e.is_self_pub && best_ext.as_ref().is_none_or(|(_, b)| lvl > *b)
                                {
                                    best_ext = Some((id.clone(), lvl));
                                }
                                if best_any.as_ref().is_none_or(|(_, b)| lvl > *b) {
                                    best_any = Some((id, lvl));
                                }
                            }
                        }
                    }
                    if let Some((cand, _)) = best_ext.or(best_any) {
                        let keep_current = conn.active_speaker_id.as_ref().is_some_and(|cur| {
                            if cur == &cand {
                                return true;
                            }
                            let cur_valid =
                                conn.remotes.get(cur).is_some_and(|e| e.video.is_some());
                            let cur_speaking = conn.remotes.get(cur).is_some_and(|e| e.speaking);
                            let held = conn
                                .active_speaker_at
                                .is_some_and(|t| t.elapsed() < SPEAKER_HOLD);
                            cur_valid && (cur_speaking || held)
                        });
                        if !keep_current {
                            conn.active_speaker_id = Some(cand);
                            conn.active_speaker_at = Some(now);
                            changed = true;
                        } else if conn.active_speaker_id.as_deref() == Some(cand.as_str()) {
                            conn.active_speaker_at = Some(now);
                        }
                    }
                }
                if changed {
                    self.reconcile_consumers();
                } else {
                    (self.repaint)();
                }
            }
            RoomEvent::ParticipantAttributesChanged {
                participant,
                changed_attributes,
            } => {
                let id = participant.identity().to_string();
                if let Some(conn) = self.conn.as_mut() {
                    if let Some(entry) = conn.remotes.get_mut(&id) {
                        if let Some(c) = changed_attributes.get(ATTR_CODEC) {
                            entry.remote_codec_attr = c.clone();
                        }
                        if let Some(e) = changed_attributes.get(ATTR_ENCODER) {
                            entry.remote_encoder_attr = e.clone();
                        }
                    }
                }
            }
            RoomEvent::TrackMuted {
                publication,
                participant,
            } => {
                let id = participant.identity().to_string();
                if let Some(conn) = self.conn.as_mut() {
                    if let Some(entry) = conn.remotes.get_mut(&id) {
                        if entry.video.as_ref().map(|v| v.publication.sid())
                            == Some(publication.sid())
                        {
                            entry.video_muted = true;
                        } else if entry.audio.as_ref().map(|(_, s)| s) == Some(&publication.sid()) {
                            entry.audio_muted = true;
                        }
                    }
                }
            }
            RoomEvent::TrackUnmuted {
                publication,
                participant,
            } => {
                let id = participant.identity().to_string();
                if let Some(conn) = self.conn.as_mut() {
                    if let Some(entry) = conn.remotes.get_mut(&id) {
                        if entry.video.as_ref().map(|v| v.publication.sid())
                            == Some(publication.sid())
                        {
                            entry.video_muted = false;
                        } else if entry.audio.as_ref().map(|(_, s)| s) == Some(&publication.sid()) {
                            entry.audio_muted = false;
                        }
                    }
                }
            }
            RoomEvent::ParticipantConnected(p) => {
                let id = p.identity().to_string();
                if !id.starts_with("workbench-") {
                    self.event(format!("{id} joined"));
                }
            }
            RoomEvent::ParticipantDisconnected(p) => {
                let id = p.identity().to_string();
                let mut removed = false;
                if let Some(conn) = self.conn.as_mut() {
                    conn.viewers.remove(&id);
                    if let Some(mut old) = conn.remotes.remove(&id) {
                        if let Some(r) = old.video.take() {
                            if let Some(c) = r.consumer {
                                c.abort();
                            }
                        }
                        removed = true;
                    }
                    if conn.active_speaker_id.as_deref() == Some(id.as_str()) {
                        conn.active_speaker_id = None;
                        conn.active_speaker_at = None;
                    }
                    if matches!(&conn.focus_mode, FocusMode::Pinned(pid) if pid == &id) {
                        conn.focus_mode = FocusMode::AutoSpeaker;
                    }
                }
                self.shared.lock().remote_previews.remove(&id);
                if removed {
                    self.reconcile_consumers();
                }
                if !id.starts_with("workbench-") {
                    self.event(format!("{id} left"));
                }
            }
            RoomEvent::ConnectionQualityChanged {
                participant,
                quality,
            } => {
                let Some(conn) = self.conn.as_mut() else {
                    return;
                };
                let id = participant.identity().to_string();
                let (slot, who) = if matches!(participant, Participant::Local(_)) {
                    (&mut conn.quality_sub, "subscriber")
                } else if id.starts_with("workbench-pub-") {
                    (&mut conn.quality_pub, "publisher")
                } else {
                    return;
                };
                if *slot != Some(quality) {
                    if slot.is_some() {
                        let text = format!(
                            "Server rates the {who} connection {}",
                            quality_label(quality).to_lowercase()
                        );
                        *slot = Some(quality);
                        self.event(text);
                    } else {
                        *slot = Some(quality);
                    }
                }
            }
            RoomEvent::E2eeStateChanged { state, .. } => {
                let text = format!("{state:?}");
                let changed = {
                    let mut s = self.shared.lock();
                    let changed = s.e2ee_state.as_deref() != Some(text.as_str());
                    s.e2ee_state = Some(text.clone());
                    changed
                };
                if changed {
                    self.event(format!("E2EE: subscriber {text}"));
                }
            }
            RoomEvent::DataReceived {
                payload,
                topic,
                participant,
                ..
            } => {
                let who = participant
                    .map(|p| p.identity().to_string())
                    .unwrap_or_else(|| "browser".into());
                if topic.as_deref() == Some(PUBLISHER_STATS_TOPIC) {
                    if let (Some(row), Some(conn)) =
                        (parse_publisher_stats(&who, &payload), self.conn.as_mut())
                    {
                        conn.browser_pub = Some((row, Instant::now()));
                    }
                    return;
                }
                if topic.as_deref() != Some(VIEWER_STATS_TOPIC) {
                    return;
                }
                if let Some(row) = parse_viewer_stats(&who, &payload) {
                    if let Some(conn) = self.conn.as_mut() {
                        conn.viewers.insert(who, (row, Instant::now()));
                    }
                }
            }
            RoomEvent::Disconnected { reason } => {
                self.shared.lock().error =
                    Some(format!("Server closed the connection ({reason:?})"));
            }
            _ => {}
        }
    }

    async fn sample(&mut self) {
        // If voice activation is holding a now-silent speaker and the 1.5 s hold
        // has expired while another video participant is speaking, switch now.
        let speaker_expired = self.conn.as_mut().is_some_and(|conn| {
            if conn.focus_mode != FocusMode::AutoSpeaker {
                return false;
            }
            let cur_held = conn.active_speaker_id.as_ref().is_some_and(|cur| {
                let cur_speaking = conn.remotes.get(cur).is_some_and(|e| e.speaking);
                let held = conn
                    .active_speaker_at
                    .is_some_and(|t| t.elapsed() < SPEAKER_HOLD);
                cur_speaking || held
            });
            if cur_held {
                return false;
            }
            let next = conn
                .remotes
                .values()
                .filter(|e| e.speaking && e.video.is_some())
                .max_by(|a, b| {
                    (!a.is_self_pub)
                        .cmp(&!b.is_self_pub)
                        .then_with(|| a.audio_level.total_cmp(&b.audio_level))
                })
                .map(|e| e.identity.clone());
            if let Some(cand) = next {
                if conn.active_speaker_id.as_deref() != Some(cand.as_str()) {
                    conn.active_speaker_id = Some(cand);
                    conn.active_speaker_at = Some(Instant::now());
                    return true;
                }
            }
            false
        });
        if speaker_expired {
            self.reconcile_consumers();
        }

        let Some(conn) = self.conn.as_mut() else {
            return;
        };
        let now = Instant::now();
        let dt = conn
            .prev
            .at
            .map(|t| now.duration_since(t).as_secs_f64())
            .unwrap_or(1.0)
            .max(0.2);

        // Gather raw stats.
        let (out_stats, transport) = match &conn.published {
            Some(p) => match p.video.stats().await {
                Some(s) => (
                    {
                        if std::env::var_os("WB_CODECS").is_some() {
                            let mut m: Vec<String> = s
                                .iter()
                                .filter_map(|x| match x {
                                    livekit::webrtc::stats::RtcStats::Codec(c) => {
                                        Some(c.codec.mime_type.clone())
                                    }
                                    _ => None,
                                })
                                .collect();
                            m.sort();
                            m.dedup();
                            println!("      publisher codec stats: {m:?}");
                        }
                        stats::outbound(&s)
                    },
                    Some((stats::transport(&s), stats::fec_codecs(&s))),
                ),
                None => (Vec::new(), None),
            },
            None => (Vec::new(), None),
        };
        // The SDK may negotiate a normal codec when a stock SFU excludes AV2X.
        // Treat that as an unsupported Routed session, never a successful AV2 test.
        let routed_av2x = conn
            .published
            .as_ref()
            .is_some_and(|p| p.cfg.codec == VideoCodec::AV2 && p.cfg.av2.path == av2::Path::Routed);
        if routed_av2x {
            if let Some(other) = out_stats
                .iter()
                .find(|o| !o.codec.is_empty() && !o.codec.eq_ignore_ascii_case(av2::SDP_NAME))
            {
                let message = format!(
                    "Routed AV2X is unavailable: the server negotiated {}. Use our modified SFU and enable video/AV2X in its room codecs.",
                    other.codec
                );
                self.unpublish().await;
                self.set_error(Some(message));
                return;
            }
        }
        let av2_cpu = av2::cpu_ns();
        let relay_in_stats = if conn.relay_in.receiving() {
            conn.relay_in.stats().await.and_then(|s| stats::inbound(&s))
        } else {
            None
        };

        // Sample inbound video stats for every subscribed remote participant.
        let remote_ids: Vec<String> = conn.remotes.keys().cloned().collect();
        let mut remote_raw_in: HashMap<String, RawIn> = HashMap::new();
        for pid in &remote_ids {
            let track = conn
                .remotes
                .get(pid)
                .and_then(|e| e.video.as_ref())
                .map(|v| v.track.clone());
            if let Some(t) = track {
                if let Some(raw) = t.get_stats().await.ok().and_then(|s| stats::inbound(&s)) {
                    remote_raw_in.insert(pid.clone(), raw);
                }
            }
        }

        let focused_id = conn.focused_id.clone();
        let in_stats = if let Some(r) = relay_in_stats {
            Some(r)
        } else {
            focused_id
                .as_ref()
                .and_then(|fid| remote_raw_in.get(fid).cloned())
        };

        let (audio_out, audio_label) = match conn.published.as_ref().and_then(|p| p.audio.as_ref())
        {
            Some(a) => (
                a.track
                    .get_stats()
                    .await
                    .ok()
                    .and_then(|s| stats::audio_outbound(&s)),
                a.label.clone(),
            ),
            None => (None, String::new()),
        };
        let audio_track = focused_id
            .as_ref()
            .and_then(|fid| conn.remotes.get(fid))
            .and_then(|e| e.audio.as_ref().map(|(t, _)| t.clone()))
            .or_else(|| {
                conn.remotes
                    .values()
                    .find_map(|e| e.audio.as_ref().map(|(t, _)| t.clone()))
            });
        let audio_in = match audio_track {
            Some(t) => t
                .get_stats()
                .await
                .ok()
                .and_then(|s| stats::audio_inbound(&s)),
            None => None,
        };
        let captured = conn
            .published
            .as_ref()
            .map(|p| p.captured.load(Ordering::Relaxed))
            .unwrap_or(0);

        // Capture thread failure ends the publish.
        let capture_error = conn.published.as_ref().and_then(|p| p.error.lock().take());

        let mut links_now = None;
        {
            let s_links = self.shared.lock().links.clone();
            let mut s = self.shared.lock();
            let snap = &mut s.snapshot;
            let first = conn.prev.at.is_none();

            // Capture.
            if let Some(p) = &conn.published {
                let info = p.info.lock().clone();
                snap.capture.width = info.width;
                snap.capture.height = info.height;
                snap.capture.note = info.note;
                snap.capture.fps = if first {
                    0.0
                } else {
                    (captured.saturating_sub(conn.prev.captured)) as f64 / dt
                };
            } else {
                snap.capture = Default::default();
            }

            // Send side, one row per RTP stream.
            let mut layers = Vec::new();
            let (mut total_sent, mut total_target, mut total_max, mut retrans) =
                (0.0, 0.0, 0.0, 0.0);
            let spatial = conn
                .published
                .as_ref()
                .map(|p| spatial_layers(&p.cfg.layering))
                .unwrap_or(1);
            for o in &out_stats {
                let prev = conn.prev.outs.get(&o.rid);
                let target = conn.published.as_ref().and_then(|p| {
                    p.targets
                        .get(&o.rid)
                        .copied()
                        .or_else(|| p.targets.get("").copied())
                        .or_else(|| p.targets.values().next().copied())
                });
                let layer_frames = prev
                    .map(|p| o.frames_encoded.saturating_sub(p.frames_encoded))
                    .unwrap_or(0);
                // With SVC WebRTC counts one encoded frame per spatial layer.
                let frames = layer_frames / spatial;
                let sent_mbps = prev
                    .map(|p| stats::rate_mbps(o.bytes, p.bytes, dt))
                    .unwrap_or(0.0);
                let retrans_mbps = prev
                    .map(|p| stats::rate_mbps(o.retrans_bytes, p.retrans_bytes, dt))
                    .unwrap_or(0.0);
                let total_limit = o.limit_durations.0 + o.limit_durations.1 + o.limit_durations.2;
                let elapsed = conn.published.as_ref().map(|_| 1.0).unwrap_or(1.0);
                let _ = elapsed;
                let row = LayerRow {
                    rid: o.rid.clone(),
                    active: o.active,
                    target_w: target.map(|t| t.0).unwrap_or(0),
                    target_h: target.map(|t| t.1).unwrap_or(0),
                    width: o.width,
                    height: o.height,
                    target_fps: target.map(|t| t.3).unwrap_or(0.0),
                    fps: if prev.is_some() {
                        frames as f64 / dt
                    } else {
                        0.0
                    },
                    max_mbps: target.map(|t| t.2 as f64 / 1e6).unwrap_or(0.0),
                    // For an SVC stream WebRTC's targetBitrate does not cover all
                    // layers, so it is not shown rather than shown wrong.
                    target_mbps: if spatial > 1 { 0.0 } else { o.target_bps / 1e6 },
                    sent_mbps,
                    encoder: o.encoder.clone(),
                    hardware: o.hardware,
                    encode_ms: match prev {
                        Some(p) if frames > 0 => {
                            (o.encode_time - p.encode_time) * 1000.0 / frames as f64
                        }
                        _ => 0.0,
                    },
                    qp: match prev {
                        Some(p) if layer_frames > 0 => {
                            o.qp_sum.saturating_sub(p.qp_sum) as f64 / layer_frames as f64
                        }
                        _ => 0.0,
                    },
                    limit: o.limit.clone(),
                    limit_share_bandwidth: if total_limit > 0.0 {
                        o.limit_durations.0 / total_limit
                    } else {
                        0.0
                    },
                    limit_share_cpu: if total_limit > 0.0 {
                        o.limit_durations.1 / total_limit
                    } else {
                        0.0
                    },
                    limit_share_other: if total_limit > 0.0 {
                        o.limit_durations.2 / total_limit
                    } else {
                        0.0
                    },
                    resolution_changes: o.resolution_changes,
                    keyframes: o.keyframes,
                    pli: o.pli,
                    nack: o.nack,
                    scalability_mode: o.scalability_mode.clone(),
                    codec: o.codec.clone(),
                };
                if let Some(p) = prev {
                    if p.width != 0 && (p.width, p.height) != (o.width, o.height) && o.width != 0 {
                        let name = if o.rid.is_empty() {
                            "stream".to_string()
                        } else {
                            format!("layer {}", o.rid)
                        };
                        let why = if o.limit != "None" {
                            format!(" ({})", o.limit.to_lowercase())
                        } else {
                            String::new()
                        };
                        let msg = format!(
                            "{name}: {}×{} → {}×{}{why}",
                            p.width, p.height, o.width, o.height
                        );
                        snap.events.push_front((events_time(), msg));
                    }
                    if o.pli > p.pli {
                        let msg = format!("Keyframe requested by the server (PLI {})", o.pli);
                        snap.events.push_front((events_time(), msg));
                    }
                }
                total_sent += row.sent_mbps;
                total_target += row.target_mbps;
                if row.active {
                    total_max += row.max_mbps;
                }
                retrans += retrans_mbps;
                push(
                    snap.history.layer_sent.entry(o.rid.clone()).or_default(),
                    row.sent_mbps,
                );
                layers.push(row);
            }
            layers.sort_by_key(|l| std::cmp::Reverse(l.width * l.height));
            snap.layers = layers;
            snap.total_sent_mbps = total_sent;
            snap.total_target_mbps = total_target;
            snap.total_max_mbps = total_max;
            snap.retransmit_mbps = retrans;
            snap.send_codec = out_stats
                .first()
                .map(|o| o.codec.clone())
                .unwrap_or_default();
            if let Some((t, fec)) = transport {
                snap.transport = t;
                snap.fec_negotiated = !fec.is_empty();
                snap.fec = fec;
            }

            // Compute per-participant inbound ReceiveRow and build participants list.
            let compute_receive =
                |who: String, i: &RawIn, prev: Option<&RawIn>, req: Option<(u32, u32)>| {
                    let frames = prev
                        .map(|p| i.frames_decoded.saturating_sub(p.frames_decoded))
                        .unwrap_or(0);
                    let packets = prev
                        .map(|p| i.packets.saturating_sub(p.packets))
                        .unwrap_or(0);
                    let lost = prev.map(|p| (i.lost - p.lost).max(0)).unwrap_or(0) as f64;
                    ReceiveRow {
                        who,
                        is_browser: false,
                        width: i.width,
                        height: i.height,
                        fps: if prev.is_some() {
                            frames as f64 / dt
                        } else {
                            0.0
                        },
                        mbps: prev
                            .map(|p| stats::rate_mbps(i.bytes, p.bytes, dt))
                            .unwrap_or(0.0),
                        codec: i.codec.clone(),
                        decoder: i.decoder.clone(),
                        hardware: Some(i.hardware),
                        decode_ms: match prev {
                            Some(p) if frames > 0 => {
                                (i.decode_time - p.decode_time) * 1000.0 / frames as f64
                            }
                            _ => 0.0,
                        },
                        jitter_buffer_ms: match prev {
                            Some(p) if i.jitter_emitted > p.jitter_emitted => {
                                (i.jitter_delay - p.jitter_delay) * 1000.0
                                    / (i.jitter_emitted - p.jitter_emitted) as f64
                            }
                            _ => 0.0,
                        },
                        freezes: i.freezes,
                        freeze_s: i.freeze_s,
                        lost: i.lost,
                        loss_ratio: if packets as f64 + lost > 0.0 {
                            lost / (packets as f64 + lost)
                        } else {
                            0.0
                        },
                        nack: i.nack,
                        pli: i.pli,
                        fec_recovered: i.fec,
                        user_agent: String::new(),
                        requested: req,
                    }
                };

            let mut participants_out = Vec::new();
            for (pid, entry) in conn.remotes.iter_mut() {
                let is_focused = focused_id.as_deref() == Some(pid.as_str());
                let req = if is_focused {
                    conn.requested.map(|(s, _)| s)
                } else {
                    None
                };
                if let Some(raw) = remote_raw_in.get(pid) {
                    entry.last_receive =
                        compute_receive(entry.name.clone(), raw, entry.prev_in.as_ref(), req);
                    entry.prev_in = Some(raw.clone());
                } else {
                    entry.last_receive = ReceiveRow::default();
                    entry.prev_in = None;
                }
                participants_out.push(RemoteParticipantInfo {
                    identity: entry.identity.clone(),
                    name: entry.name.clone(),
                    is_self_pub: entry.is_self_pub,
                    has_video: entry.video.is_some(),
                    video_muted: entry.video_muted,
                    audio_muted: entry.audio_muted,
                    speaking: entry.speaking,
                    audio_level: entry.audio_level,
                    decoding: entry.video.as_ref().is_some_and(|v| v.consumer.is_some()),
                    remote_codec_attr: entry.remote_codec_attr.clone(),
                    remote_encoder_attr: entry.remote_encoder_attr.clone(),
                    stats: entry.last_receive.clone(),
                });
            }
            participants_out.sort_by(|a, b| {
                a.is_self_pub
                    .cmp(&b.is_self_pub)
                    .then_with(|| a.name.cmp(&b.name))
                    .then_with(|| a.identity.cmp(&b.identity))
            });
            snap.participants = participants_out;
            snap.focused_id = focused_id.clone();
            snap.relay_receiving = conn.relay_in.receiving();

            // Receive side: focused remote (or relay), then browser viewers.
            let mut receive = Vec::new();
            if conn.relay_in.receiving() {
                if let Some(i) = &in_stats {
                    receive.push(compute_receive(
                        "this app".into(),
                        i,
                        conn.prev.inn.as_ref(),
                        conn.requested.map(|(s, _)| s),
                    ));
                }
            } else if let Some(fid) = focused_id.as_deref() {
                if let Some(entry) = conn.remotes.get(fid) {
                    if entry.prev_in.is_some() {
                        let mut row = entry.last_receive.clone();
                        row.who = if entry.is_self_pub {
                            "this app".into()
                        } else {
                            entry.name.clone()
                        };
                        receive.push(row);
                    }
                }
            }
            conn.viewers
                .retain(|_, (_, at)| at.elapsed() < Duration::from_secs(10));
            let mut viewers: Vec<ReceiveRow> =
                conn.viewers.values().map(|(r, _)| r.clone()).collect();
            viewers.sort_by(|a, b| a.who.cmp(&b.who));
            receive.extend(viewers);
            snap.receive = receive;

            // Audio, both directions.
            snap.audio = stats::audio_rates(
                audio_out
                    .as_ref()
                    .map(|o| (o, conn.prev.audio_out.as_ref())),
                audio_in.as_ref().map(|i| (i, conn.prev.audio_in.as_ref())),
                dt,
            );
            snap.audio.source = audio_label;

            // Impairment relay, both directions.
            snap.impair = conn.relay.as_ref().map(|_| {
                let up = s_links.up.counters.lock().clone();
                let down = s_links.down.counters.lock().clone();
                let prev = conn.prev.links.as_ref();
                let row = |c: &crate::impair::LinkCounters,
                           p: Option<&crate::impair::LinkCounters>,
                           set: crate::impair::Impairment| {
                    let (passed, lost, full) = match p {
                        Some(p) => (
                            c.passed.saturating_sub(p.passed),
                            c.lost.saturating_sub(p.lost),
                            c.queue_dropped.saturating_sub(p.queue_dropped),
                        ),
                        None => (0, 0, 0),
                    };
                    let total = (passed + lost + full) as f64;
                    stats::LinkStats {
                        settings: set,
                        kbps: p
                            .map(|p| stats::rate_mbps(c.bytes, p.bytes, dt) * 1000.0)
                            .unwrap_or(0.0),
                        dropped_random_pct: if total > 0.0 {
                            lost as f64 * 100.0 / total
                        } else {
                            0.0
                        },
                        dropped_queue_pct: if total > 0.0 {
                            full as f64 * 100.0 / total
                        } else {
                            0.0
                        },
                        queue_ms: c.queue_ms,
                    }
                };
                let r = stats::ImpairStats {
                    up: row(&up, prev.map(|p| &p.0), *s_links.up.settings.lock()),
                    down: row(&down, prev.map(|p| &p.1), *s_links.down.settings.lock()),
                };
                links_now = Some((up, down));
                r
            });

            let is_av2 = conn
                .published
                .as_ref()
                .is_some_and(|p| p.cfg.codec == VideoCodec::AV2)
                || conn.relay_in.receiving()
                || conn.remotes.values().any(|e| {
                    e.last_receive.codec.to_ascii_uppercase().contains("AV2")
                        || e.last_receive.decoder.eq_ignore_ascii_case("dav2d")
                });
            snap.av2_cpu = (is_av2 && !first).then(|| {
                let share = |now: u64, old: u64| now.saturating_sub(old) as f64 / 1e7 / dt;
                (
                    share(av2_cpu.0, conn.prev.av2_cpu.0),
                    share(av2_cpu.1, conn.prev.av2_cpu.1),
                )
            });

            // Requested tile size.
            snap.requested_size = conn.requested.map(|(s, _)| s);
            snap.server_quality_pub = conn.quality_pub.map(|q| quality_label(q).to_string());
            snap.server_quality_sub = conn.quality_sub.map(|q| quality_label(q).to_string());
            if conn
                .browser_pub
                .as_ref()
                .is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(10))
            {
                conn.browser_pub = None;
            }
            snap.browser_pub = conn.browser_pub.as_ref().map(|(b, _)| b.clone());
            snap.requested_ago_s = conn.requested.map(|(_, at)| at.elapsed().as_secs_f64());

            // Histories.
            let top = snap.top_layer().cloned();
            let me = snap.self_receive().cloned();
            let cap_mbps = conn
                .published
                .as_ref()
                .map(|p| p.cfg.bitrate_bps as f64 / 1e6)
                .unwrap_or(0.0);
            let h = &mut snap.history;
            push(
                &mut h.cap,
                if snap.total_max_mbps > 0.0 {
                    snap.total_max_mbps
                } else {
                    cap_mbps
                },
            );
            push(&mut h.target, total_target);
            push(&mut h.sent, total_sent);
            push(&mut h.received, me.as_ref().map(|r| r.mbps).unwrap_or(0.0));
            push(&mut h.capture_h, snap.capture.height as f64);
            push(
                &mut h.encoded_h,
                top.as_ref().map(|t| t.height as f64).unwrap_or(0.0),
            );
            push(
                &mut h.decoded_h,
                me.as_ref().map(|r| r.height as f64).unwrap_or(0.0),
            );
            push(&mut h.capture_fps, snap.capture.fps);
            push(
                &mut h.encode_fps,
                top.as_ref().map(|t| t.fps).unwrap_or(0.0),
            );
            push(&mut h.sent_fps, top.as_ref().map(|t| t.fps).unwrap_or(0.0));
            push(&mut h.decode_fps, me.as_ref().map(|r| r.fps).unwrap_or(0.0));

            // Health over a short window.
            if let Some(p) = &conn.published {
                // A tile larger than the video asks for more than exists: cap it.
                let requested_h = conn
                    .requested
                    .map(|((_, h), _)| h.min(p.cfg.publish_dims().1))
                    .unwrap_or(0);
                let fallback = match (p.cfg.encoder, top.as_ref()) {
                    (EncoderChoice::Hardware, Some(t)) if !t.encoder.is_empty() => !t.hardware,
                    (EncoderChoice::Software, Some(t)) if !t.encoder.is_empty() => t.hardware,
                    _ => false,
                };
                let input = HealthInput {
                    publishing: true,
                    subscribed: me.is_some(),
                    target_fps: p.cfg.fps.min(p.cfg.max_fps) as f64,
                    capture_fps: snap.capture.fps,
                    screen: p.cfg.source == SourceKind::Screen,
                    seconds_since_capture_frame: p.last_frame.lock().elapsed().as_secs_f64(),
                    encode_fps: top.as_ref().map(|t| t.fps).unwrap_or(0.0),
                    encode_ms_per_frame: top.as_ref().map(|t| t.encode_ms).unwrap_or(0.0),
                    encoder_hardware: top.as_ref().map(|t| t.hardware).unwrap_or(false),
                    encoded_height: top.as_ref().map(|t| t.height).unwrap_or(0),
                    target_height: top.as_ref().map(|t| t.target_h).unwrap_or(0),
                    quality_limit: top.as_ref().map(|t| t.limit.clone()).unwrap_or_default(),
                    encoder_fallback: fallback,
                    send_mbps: total_sent,
                    send_target_mbps: total_target,
                    bitrate_cap_mbps: snap.total_max_mbps,
                    retransmit_ratio: if total_sent > 0.0 {
                        retrans / total_sent
                    } else {
                        0.0
                    },
                    seconds_since_send: if total_sent > 0.0 || first { 0.0 } else { dt },
                    requested_height: requested_h,
                    received_height: me.as_ref().map(|r| r.height).unwrap_or(0),
                    server_quality_sub: conn
                        .quality_sub
                        .map(|q| quality_label(q).to_string())
                        .unwrap_or_default(),
                    sent_fps: top.as_ref().map(|t| t.fps).unwrap_or(0.0),
                    decode_fps: me.as_ref().map(|r| r.fps).unwrap_or(0.0),
                    loss_ratio: me.as_ref().map(|r| r.loss_ratio).unwrap_or(0.0),
                    freezes_in_window: 0,
                    longest_freeze_s: 0.0,
                };
                // Rates need two samples of every stream; until then they read 0.
                let rates_ready = !first
                    && out_stats
                        .iter()
                        .all(|o| conn.prev.outs.contains_key(&o.rid))
                    && (in_stats.is_none() || conn.prev.inn.is_some());
                if rates_ready {
                    conn.health_window.push_back(input);
                }
                while conn.health_window.len() > HEALTH_WINDOW {
                    conn.health_window.pop_front();
                }
                // Skip the first samples: rates are not meaningful until two exist.
                if conn.health_window.len() >= 2 {
                    let mut avg = average(&conn.health_window);
                    if let (Some(i), Some(p)) = (&in_stats, conn.prev.inn.as_ref()) {
                        avg.freezes_in_window = i.freezes.saturating_sub(p.freezes);
                        avg.longest_freeze_s = if avg.freezes_in_window > 0 {
                            i.freeze_s - p.freeze_s
                        } else {
                            0.0
                        };
                    }
                    snap.health = health::evaluate(&avg);
                }
            } else {
                snap.health = Default::default();
                conn.health_window.clear();
            }
            snap.seq += 1;
            while snap.events.len() > 200 {
                snap.events.pop_back();
            }
        }

        conn.prev = Prev {
            at: Some(now),
            outs: out_stats.into_iter().map(|o| (o.rid.clone(), o)).collect(),
            inn: in_stats,
            captured,
            audio_out,
            audio_in,
            links: links_now,
            av2_cpu,
        };
        (self.repaint)();

        // An input that fails leaves the track published, so another input
        // can be switched in live; ending the publish here made later input
        // changes silently do nothing.
        if let Some(e) = capture_error {
            self.set_error(Some(format!(
                "Input stopped: {e}. The track is still published: choose another input."
            )));
            self.event(format!("Input stopped: {e}"));
        }
    }
}

#[derive(Clone)]
struct CaptureCounters {
    stop: Arc<AtomicBool>,
    captured: Arc<AtomicU64>,
    last_frame: Arc<Mutex<Instant>>,
    info: Arc<Mutex<CaptureInfo>>,
    error: Arc<Mutex<Option<String>>>,
}

impl Default for CaptureCounters {
    fn default() -> Self {
        Self {
            stop: Arc::new(AtomicBool::new(false)),
            captured: Arc::new(AtomicU64::new(0)),
            last_frame: Arc::new(Mutex::new(Instant::now())),
            info: Arc::new(Mutex::new(CaptureInfo::default())),
            error: Arc::new(Mutex::new(None)),
        }
    }
}

/// Run the source on its own thread, scaling every frame to the publish size.
/// Publish the audio track: a tone from a NativeAudioSource, or a microphone
/// through the SDK's platform audio.
async fn publish_audio(room: &Room, cfg: &AudioConfig) -> Result<PublishedAudio, String> {
    const RATE: u32 = 48_000;
    let (source, task, platform, what) = match &cfg.input {
        AudioInput::Off => return Err("audio is off".into()),
        AudioInput::Tone => {
            let src = NativeAudioSource::new(AudioSourceOptions::default(), RATE, 1, 100);
            let feed = src.clone();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_flag = stop.clone();
            let (aec, agc, ns) = (cfg.echo_cancellation, cfg.auto_gain, cfg.noise_suppression);
            // WebRTC's processing only runs by itself on audio the device
            // captures, so the tone goes through the same module (APM) here.
            // The module is not Send: it lives on this thread.
            std::thread::Builder::new()
                .name("audio-tone".into())
                .spawn(move || {
                    let mut apm = (aec || agc || ns).then(|| {
                        livekit::webrtc::native::apm::AudioProcessingModule::new(
                            aec, agc, false, ns,
                        )
                    });
                    let mut n: u64 = 0;
                    while !stop_flag.load(Ordering::Relaxed) {
                        let mut data = tone_frame(n, RATE);
                        if let Some(apm) = apm.as_mut() {
                            let _ = apm.process_stream(&mut data, RATE as i32, 1);
                        }
                        let frame = AudioFrame {
                            data: data.into(),
                            sample_rate: RATE,
                            num_channels: 1,
                            samples_per_channel: RATE / 100,
                        };
                        // Waits while the source's queue is full, so this runs in real time.
                        if futures::executor::block_on(feed.capture_frame(&frame)).is_err() {
                            break;
                        }
                        n += 1;
                    }
                })
                .map_err(|e| format!("starting the tone: {e}"))?;
            (
                RtcAudioSource::Native(src),
                Some(ToneTask(stop)),
                None,
                "synthetic tone".to_string(),
            )
        }
        AudioInput::Microphone(name) => {
            let audio = PlatformAudio::new().map_err(|e| format!("microphone: {e}"))?;
            let index = audio
                .recording_devices()
                .find(|d| &d.name == name)
                .map(|d| d.index)
                .ok_or_else(|| format!("microphone \"{name}\" is not connected"))?;
            audio
                .set_recording_device_by_index(index)
                .map_err(|e| format!("selecting the microphone: {e}"))?;
            for (what, r) in [
                (
                    "echo cancellation",
                    audio.set_echo_cancellation(cfg.echo_cancellation, false),
                ),
                (
                    "gain control",
                    audio.set_auto_gain_control(cfg.auto_gain, false),
                ),
                (
                    "noise suppression",
                    audio.set_noise_suppression(cfg.noise_suppression, false),
                ),
            ] {
                if let Err(e) = r {
                    log::warn!("microphone {what}: {e}");
                }
            }
            (audio.rtc_source(), None, Some(audio), name.clone())
        }
    };
    let track = LocalAudioTrack::create_audio_track("workbench-audio", source);
    let opts = TrackPublishOptions {
        source: TrackSource::Microphone,
        audio_encoding: Some(AudioEncoding {
            max_bitrate: cfg.bitrate_bps,
        }),
        dtx: cfg.dtx,
        red: cfg.red,
        ..Default::default()
    };
    match room
        .local_participant()
        .publish_track(LocalTrack::Audio(track.clone()), opts)
        .await
    {
        Ok(publication) => Ok(PublishedAudio {
            track,
            sid: publication.sid(),
            task,
            platform,
            label: format!(
                "Published audio from {what}, Opus up to {} kbps{}{}, WebRTC processing: {}",
                cfg.bitrate_bps / 1000,
                if cfg.dtx { ", DTX" } else { "" },
                if cfg.red { ", RED" } else { "" },
                processing_label(cfg)
            ),
        }),
        Err(e) => {
            if let Some(t) = task {
                t.abort();
            }
            Err(e.to_string())
        }
    }
}

/// Stops the tone thread.
struct ToneTask(Arc<AtomicBool>);
impl ToneTask {
    fn abort(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn processing_label(cfg: &AudioConfig) -> String {
    let on: Vec<&str> = [
        (cfg.echo_cancellation, "AEC"),
        (cfg.noise_suppression, "NS"),
        (cfg.auto_gain, "AGC"),
    ]
    .into_iter()
    .filter_map(|(on, n)| on.then_some(n))
    .collect();
    if on.is_empty() {
        "off".into()
    } else {
        on.join(", ")
    }
}

async fn stop_audio(room: &Room, a: PublishedAudio) {
    if let Some(t) = &a.task {
        t.abort();
    }
    let _ = tokio::time::timeout(
        Duration::from_secs(2),
        room.local_participant().unpublish_track(&a.sid),
    )
    .await;
    drop(a.platform);
}

/// 10 ms of a 440 Hz beep: 600 ms on, 400 ms off, so DTX has silence to skip.
fn tone_frame(n: u64, rate: u32) -> Vec<i16> {
    let per = (rate / 100) as u64;
    let on = (n % 100) < 60;
    (0..per)
        .map(|i| {
            if !on {
                return 0;
            }
            let t = (n * per + i) as f64 / rate as f64;
            (f64::sin(2.0 * std::f64::consts::PI * 440.0 * t) * 8000.0) as i16
        })
        .collect()
}

fn spawn_capture(
    cfg: &PublishConfig,
    (pub_w, pub_h): (u32, u32),
    source: NativeVideoSource,
    c: &CaptureCounters,
    preview: SharedPreview,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    let c = c.clone();
    let cfg = cfg.clone();
    std::thread::Builder::new()
        .name("capture".into())
        .spawn(move || {
            let mut last_preview = Instant::now() - PREVIEW_INTERVAL;
            let result = capture::run(
                &cfg.source,
                cfg.capture_w,
                cfg.capture_h,
                cfg.fps,
                &c.stop,
                |i| *c.info.lock() = i,
                |mut buf| {
                    // Fit within the publish size keeping the frame's shape: a
                    // screen is rarely 16:9, and stretching it distorts text.
                    let (fw, fh) = capture::fit_within(buf.width(), buf.height(), pub_w, pub_h);
                    if (buf.width(), buf.height()) != (fw, fh) {
                        buf = buf.scale(fw as i32, fh as i32);
                    }
                    if last_preview.elapsed() >= PREVIEW_INTERVAL {
                        last_preview = Instant::now();
                        write_preview(&preview, &mut buf);
                    }
                    source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, buf));
                    c.captured.fetch_add(1, Ordering::Relaxed);
                    *c.last_frame.lock() = Instant::now();
                },
            );
            if let Err(e) = result {
                *c.error.lock() = Some(format!("{e:#}"));
            }
        })
}

/// Spatial layers in one stream: 3 for "L3T3_KEY", 1 without SVC.
fn spatial_layers(l: &Layering) -> u32 {
    match l {
        Layering::Svc(mode) => mode
            .chars()
            .nth(1)
            .and_then(|c| c.to_digit(10))
            .filter(|n| *n >= 1)
            .unwrap_or(1),
        _ => 1,
    }
}

/// Every request is an explicit size: the SFU forwards the smallest layer
/// that covers it. "Top layer" asks for the published size.
fn apply_request(remote: &Remote, size: Option<(u32, u32)>) {
    let dim = match size {
        Some((w, h)) => TrackDimension(w, h),
        None => remote.original,
    };
    remote.publication.update_video_dimensions(dim);
}

pub fn quality_label(q: ConnectionQuality) -> &'static str {
    match q {
        ConnectionQuality::Excellent => "Excellent",
        ConnectionQuality::Good => "Good",
        ConnectionQuality::Poor => "Poor",
        ConnectionQuality::Lost => "Lost",
    }
}

fn events_time() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

/// Average the numeric inputs; keep the most recent flags and strings.
fn average(w: &VecDeque<HealthInput>) -> HealthInput {
    let n = w.len().max(1) as f64;
    let last = w.back().cloned().unwrap_or_default();
    let avg = |f: fn(&HealthInput) -> f64| w.iter().map(f).sum::<f64>() / n;
    // A quality limit counts if it held for most of the window.
    let limited = w
        .iter()
        .filter(|i| i.quality_limit != "None" && !i.quality_limit.is_empty())
        .count();
    HealthInput {
        capture_fps: avg(|i| i.capture_fps),
        encode_fps: avg(|i| i.encode_fps),
        encode_ms_per_frame: avg(|i| i.encode_ms_per_frame),
        send_mbps: avg(|i| i.send_mbps),
        send_target_mbps: avg(|i| i.send_target_mbps),
        retransmit_ratio: avg(|i| i.retransmit_ratio),
        sent_fps: avg(|i| i.sent_fps),
        decode_fps: avg(|i| i.decode_fps),
        loss_ratio: avg(|i| i.loss_ratio),
        quality_limit: if limited * 2 > w.len() {
            last.quality_limit.clone()
        } else {
            "None".into()
        },
        ..last
    }
}

fn parse_publisher_stats(who: &str, payload: &[u8]) -> Option<crate::stats::BrowserPublisher> {
    let v: serde_json::Value = serde_json::from_slice(payload).ok()?;
    let f = |k: &str| v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    Some(crate::stats::BrowserPublisher {
        who: who.to_string(),
        user_agent: s("userAgent"),
        codecs: v
            .get("codecs")
            .and_then(|c| c.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        flexfec: v.get("flexfec").and_then(|x| x.as_bool()).unwrap_or(false),
        encoder: s("encoder"),
        width: f("width") as u32,
        height: f("height") as u32,
        fps: f("fps"),
        media_mbps: f("mediaMbps"),
        wire_mbps: f("wireMbps"),
        rtx_mbps: f("rtxMbps"),
        nack: f("nack") as u64,
        pli: f("pli") as u64,
        limit: s("limit"),
    })
}

/// A token for a Chrome publisher started from the app.
pub fn publisher_token(
    api_key: &str,
    api_secret: &str,
    room: &str,
    identity: &str,
) -> Result<String> {
    access_token::AccessToken::with_api_key(api_key, api_secret)
        .with_identity(identity)
        .with_name(identity)
        .with_ttl(Duration::from_secs(6 * 3600))
        .with_grants(access_token::VideoGrants {
            room_join: true,
            room: room.to_string(),
            can_publish: Some(true),
            can_subscribe: Some(false),
            can_publish_data: Some(true),
            ..Default::default()
        })
        .to_jwt()
        .context("creating publisher token")
}

fn parse_viewer_stats(who: &str, payload: &[u8]) -> Option<ReceiveRow> {
    let v: serde_json::Value = serde_json::from_slice(payload).ok()?;
    let f = |k: &str| v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    Some(ReceiveRow {
        who: who.to_string(),
        is_browser: true,
        width: f("width") as u32,
        height: f("height") as u32,
        fps: f("fps"),
        mbps: f("mbps"),
        codec: s("codec"),
        decoder: s("decoder"),
        hardware: v.get("powerEfficient").and_then(|x| x.as_bool()),
        decode_ms: f("decodeMs"),
        jitter_buffer_ms: f("jitterBufferMs"),
        freezes: f("freezes") as u32,
        freeze_s: f("freezeSeconds"),
        lost: f("lost") as i64,
        loss_ratio: f("lossRatio"),
        nack: f("nack") as u32,
        pli: f("pli") as u32,
        fec_recovered: f("fecPackets") as u64,
        user_agent: s("userAgent"),
        requested: match (f("requestedWidth") as u32, f("requestedHeight") as u32) {
            (0, _) | (_, 0) => None,
            (w, h) => Some((w, h)),
        },
    })
}

/// A preview that macOS draws: only say that it is there.
#[cfg(target_os = "macos")]
fn show_camera(
    index: u32,
    cfg: &PublishConfig,
    stop: &AtomicBool,
    shared: &Mutex<Shared>,
    preview: &SharedPreview,
    repaint: &(dyn Fn() + Send + Sync),
) -> Result<()> {
    let want = capture::CameraFormat {
        width: cfg.capture_w,
        height: cfg.capture_h,
        fps: cfg.fps,
    };
    let started = |i: capture::CaptureInfo| {
        preview.lock().by_os = Some((i.width, i.height));
        let mut s = shared.lock();
        s.snapshot.capture.width = i.width;
        s.snapshot.capture.height = i.height;
        s.snapshot.capture.note = i.note;
        s.preview_error = None;
        drop(s);
        repaint();
    };
    capture::show_camera(index, want, stop, started, || preview.lock().seq += 1)
}

/// The smallest size at least `target` wide that libyuv scales to quickly: other
/// ratios cost several times the CPU. The graphics card does the rest.
fn preview_size(w: u32, h: u32, target: u32) -> (u32, u32) {
    [(1, 4), (1, 2), (3, 4)]
        .into_iter()
        .filter(|(n, d)| w * n % (d * 2) == 0 && h * n % (d * 2) == 0)
        .map(|(n, d)| (w * n / d, h * n / d))
        .find(|&(pw, _)| pw >= target)
        .unwrap_or((w & !1, h & !1))
}

/// Downscale a frame to thumbnail size and store it as RGBA for the UI.
fn write_preview(slot: &SharedPreview, buf: &mut I420Buffer) {
    write_preview_mirrored(slot, None, buf);
}

/// Same as `write_preview`, optionally mirroring the `Arc<ColorImage>` into a
/// second preview slot (e.g. the main focused far-end preview) without copying.
fn write_preview_mirrored(
    slot: &SharedPreview,
    mirror: Option<&SharedPreview>,
    buf: &mut I420Buffer,
) {
    let (w, h) = (buf.width(), buf.height());
    if w < 2 || h < 2 {
        return;
    }
    let want_a = slot.lock().want_w;
    let want_b = mirror.map(|m| m.lock().want_w).unwrap_or(0);
    let want = want_a.max(want_b);
    let target = if want == 0 {
        PREVIEW_MAX_W
    } else {
        want.max(160)
    };
    let (pw, ph) = preview_size(w, h, target);
    let scaled = ((pw, ph) != (w, h)).then(|| buf.scale(pw as i32, ph as i32));
    let small = scaled.as_ref().unwrap_or(buf);
    let (sy, su, sv) = small.strides();
    let (y, u, v) = small.data();
    let mut pixels = vec![egui::Color32::BLACK; (pw * ph) as usize];
    let rgba = bytemuck::cast_slice_mut(&mut pixels);
    // libyuv "ABGR" is R,G,B,A in memory, which is what egui wants.
    yuv_helper::i420_to_abgr(y, sy, u, su, v, sv, rgba, pw * 4, pw as i32, ph as i32);
    let img = Arc::new(egui::ColorImage::new([pw as usize, ph as usize], pixels));
    let notify_a = {
        let mut p = slot.lock();
        p.image = Some(img.clone());
        p.seq += 1;
        p.on_update.clone()
    };
    let notify_b = mirror.and_then(|m| {
        let mut p = m.lock();
        p.image = Some(img);
        p.seq += 1;
        p.on_update.clone()
    });
    if let Some(f) = notify_a.or(notify_b) {
        f();
    }
}

fn clear_preview(slot: &SharedPreview) {
    let mut p = slot.lock();
    p.image = None;
    p.seq += 1;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_stats_parse() {
        let json = br#"{"width":1280,"height":720,"fps":29.5,"mbps":1.6,"codec":"H264","decoder":"ExternalDecoder","powerEfficient":true,"freezes":1,"lost":3}"#;
        let r = parse_viewer_stats("browser-1", json).unwrap();
        assert_eq!((r.width, r.height), (1280, 720));
        assert_eq!(r.hardware, Some(true));
        assert_eq!(r.freezes, 1);
        assert!(parse_viewer_stats("x", b"not json").is_none());
    }

    #[test]
    fn preview_sizes() {
        assert_eq!(preview_size(1920, 1080, 900), (960, 540));
        assert_eq!(preview_size(1920, 1080, 961), (1440, 810));
        assert_eq!(preview_size(1920, 1080, 4000), (1920, 1080));
        assert_eq!(preview_size(1280, 720, 300), (320, 180));
        assert_eq!(preview_size(1080, 1920, 286), (540, 960));
        assert_eq!(preview_size(641, 481, 160), (640, 480));
    }

    #[test]
    fn health_average_uses_majority_for_limits() {
        let mut w = VecDeque::new();
        for limit in ["Cpu", "None", "None"] {
            w.push_back(HealthInput {
                quality_limit: limit.into(),
                capture_fps: 30.0,
                ..Default::default()
            });
        }
        let a = average(&w);
        assert_eq!(a.quality_limit, "None");
        assert_eq!(a.capture_fps, 30.0);
        w.push_back(HealthInput {
            quality_limit: "Cpu".into(),
            ..Default::default()
        });
        w.push_back(HealthInput {
            quality_limit: "Cpu".into(),
            ..Default::default()
        });
        assert_eq!(average(&w).quality_limit, "Cpu");
    }

    #[test]
    fn spatial_layer_count() {
        assert_eq!(spatial_layers(&Layering::Svc("L3T3_KEY".into())), 3);
        assert_eq!(spatial_layers(&Layering::Svc("L1T2".into())), 1);
        assert_eq!(spatial_layers(&Layering::Simulcast), 1);
    }

    #[test]
    fn phases() {
        assert!(Phase::Publishing.connected());
        assert!(!Phase::Disconnected.connected());
    }
}

#[cfg(test)]
mod relay_and_caller_tests {
    use super::*;
    use crate::capture::SourceKind;

    fn publish(codec: VideoCodec, w: u32, h: u32) -> PublishConfig {
        PublishConfig {
            source: SourceKind::Pattern,
            capture_w: w,
            capture_h: h,
            fps: 15,
            max_fps: 15,
            publish_size: None,
            codec,
            encoder: EncoderChoice::Auto,
            bitrate_bps: 300_000,
            degradation: DegradationPreference::MaintainFramerateAndResolution,
            layering: Layering::Single,
            av2: av2::Options::default(),
            screen_share: false,
            detail_hint: false,
            audio: AudioConfig::default(),
        }
    }

    /// Live: our own video over the relay (landscape) and a caller's through the
    /// server (portrait) at the same time. Each preview must keep to one of them.
    /// Needs an AV2 build and `livekit-server --dev`, at WB_TEST_URL if not local.
    #[test]
    #[ignore]
    fn relay_and_caller_do_not_share_a_preview() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let url = std::env::var("WB_TEST_URL").unwrap_or("ws://127.0.0.1:7880".into());
        let start = |publish| {
            let session = Session::start(rt.handle(), Arc::new(|| {}));
            session.connect(
                ConnectConfig {
                    url: url.clone(),
                    api_key: "devkey".into(),
                    api_secret: "secret".into(),
                    room: format!("relay-and-caller-{}", std::process::id()),
                    decode: true,
                    preview: true,
                    e2ee_key: None,
                    impair: false,
                    own_relay_video: true,
                    follow_self_only: false,
                },
                Some(publish),
            );
            session
        };
        let app = start(publish(VideoCodec::AV2, 320, 180));
        // The names in the call come from the clock, in milliseconds.
        std::thread::sleep(Duration::from_millis(50));
        let caller = start(publish(VideoCodec::VP8, 180, 320));
        let slots = {
            let s = app.shared.lock();
            [s.relay_preview.clone(), s.remote_preview.clone()]
        };
        // Pictures seen in each preview: (landscape, portrait)
        let mut seen = [(0, 0); 2];
        let mut seqs = [0; 2];
        let deadline = Instant::now() + Duration::from_secs(40);
        while Instant::now() < deadline && !(seen[0].0 >= 40 && seen[1].1 >= 40) {
            for (n, slot) in slots.iter().enumerate() {
                let p = slot.lock();
                if p.seq != seqs[n] {
                    seqs[n] = p.seq;
                    if let Some(image) = &p.image {
                        if image.width() > image.height() {
                            seen[n].0 += 1;
                        } else {
                            seen[n].1 += 1;
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let error = app.shared.lock().error.clone();
        app.disconnect();
        caller.disconnect();
        std::thread::sleep(Duration::from_secs(2));
        println!(
            "relay {:?}, far end {:?}, error {error:?}",
            seen[0], seen[1]
        );
        assert!(seen[0].0 >= 40 && seen[1].1 >= 40, "both videos arrive");
        assert_eq!(
            (seen[0].1, seen[1].0),
            (0, 0),
            "pictures in the wrong preview"
        );
    }
}

#[cfg(test)]
mod apm_tests {
    use super::*;

    /// Root mean square of 2 s of tone after WebRTC's processing.
    fn processed_rms(aec: bool, agc: bool, ns: bool) -> f64 {
        let mut apm = livekit::webrtc::native::apm::AudioProcessingModule::new(aec, agc, false, ns);
        let (mut sum, mut count) = (0.0, 0.0);
        for n in 0..300u64 {
            let mut d = tone_frame(n, 48_000);
            apm.process_stream(&mut d, 48_000, 1).unwrap();
            // Skip the first second while the modules adapt; only the beeps count.
            if n >= 100 && (n % 100) < 60 {
                for s in d {
                    sum += (s as f64).powi(2);
                    count += 1.0;
                }
            }
        }
        (sum / count).sqrt()
    }

    #[test]
    fn processing_switches_change_the_tone() {
        let raw = 8000.0 / 2f64.sqrt();
        let off = processed_rms(false, false, false);
        let ns = processed_rms(false, false, true);
        let agc = processed_rms(false, true, false);
        println!("rms raw {raw:.0} off {off:.0} ns {ns:.0} agc {agc:.0}");
        assert!(
            (off - raw).abs() / raw < 0.05,
            "all off leaves the tone alone"
        );
        assert!(
            (ns - off).abs() / off > 0.03,
            "noise suppression changes the tone"
        );
        assert!(
            (agc - off).abs() / off > 0.05,
            "gain control changes the tone"
        );
    }
}

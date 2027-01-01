//! Two-way calling engine: joins a LiveKit room, publishes local camera &
//! microphone (when permitted), subscribes to multiple remote participants,
//! renders frames per participant, measures outbound/inbound WebRTC stats,
//! announces the active encoder via participant attributes, and keeps sending
//! `workbench.viewer-stats` packets so Workbench Stats & Telemetry still works.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub mod layout;

use futures::{future::BoxFuture, StreamExt};
use livekit::options::{
    AudioEncoding, DegradationPreference, TrackPublishOptions, VideoCodec, VideoEncoderBackend,
    VideoEncoding,
};
use livekit::prelude::*;
use livekit::rtc_engine::lk_runtime::LkRuntime;
use livekit::track::{
    LocalAudioTrack, LocalTrack, LocalVideoTrack, RemoteTrack, TrackKind, TrackSource,
};
use livekit::webrtc::native::yuv_helper;
use livekit::webrtc::prelude::{MediaType, RtcVideoSource};
use livekit::webrtc::stats::RtcStats;
use livekit::webrtc::video_codec::VideoCodec as RtcCodec;
use livekit::webrtc::video_frame::{
    I420Buffer, NV12Buffer, VideoBuffer, VideoFrame, VideoRotation,
};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_source::VideoResolution;
use livekit::webrtc::video_stream::native::NativeVideoStream;
use livekit::PlatformAudio;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};
use wb_relay::{Direct, OpenWay, Sink, Subscriber, Way};

/// Workbench Stats & Telemetry topic (kept compatible with AV2 Receiver).
const STATS_TOPIC: &str = "workbench.viewer-stats";
/// Participant attribute keys so remote viewers can display the sender's real encoder.
const ATTR_CODEC: &str = "av2call.codec";
const ATTR_ENCODER: &str = "av2call.encoder";
/// Emulator loopback alias for Relay video.
const EMULATOR_HOST: &str = "10.0.2.2";

/// Draws a participant's picture, turned clockwise by the given degrees.
pub type DrawParticipant = Arc<dyn Fn(&str, &dyn VideoBuffer, i32) + Send + Sync>;

#[cfg(have_av2_encode)]
mod av2_ffi {
    extern "C" {
        pub fn lk_av2_set_encoder_options(preset: i32, threads: i32, levels: i32);
    }
}

fn apply_av2_options(preset: u32, threads: u32, profile: u32) {
    #[cfg(have_av2_encode)]
    unsafe {
        av2_ffi::lk_av2_set_encoder_options(preset as i32, threads as i32, profile as i32);
    }
    #[cfg(not(have_av2_encode))]
    {
        let _ = (preset, threads, profile);
    }
}

/// On heterogeneous Android SoCs (big.LITTLE / DynamIQ), Android's scheduler
/// often places SVT-AV2's multi-threaded pipeline onto power-efficient little
/// cores (e.g. Cortex-A55), stalling the entire encoder behind the slowest
/// thread (~3× slower). Pinning WebRTC's `VideoEncoderQueue` thread and all
/// SVT-AV2 worker threads spawned from it (which inherit `comm = "VideoEncoderQue"`)
/// onto the faster performance/prime cores fixes this automatically without
/// hardcoding device-specific core indices.
#[cfg(target_os = "android")]
mod cpu_affinity {
    use std::fs;
    use std::mem;
    use std::sync::OnceLock;

    struct CpuTopology {
        all_cores: Vec<usize>,
        perf_cores: Vec<usize>,
    }

    fn topology() -> &'static CpuTopology {
        static TOPO: OnceLock<CpuTopology> = OnceLock::new();
        TOPO.get_or_init(|| {
            let mut freqs: Vec<(usize, u64)> = Vec::new();
            if let Ok(entries) = fs::read_dir("/sys/devices/system/cpu") {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    let Some(s) = name.to_str() else { continue };
                    let Some(idx_str) = s.strip_prefix("cpu") else {
                        continue;
                    };
                    let Ok(idx) = idx_str.parse::<usize>() else {
                        continue;
                    };
                    let freq_path = entry.path().join("cpufreq/cpuinfo_max_freq");
                    let alt_path = entry.path().join("cpufreq/scaling_max_freq");
                    let raw = fs::read_to_string(&freq_path)
                        .or_else(|_| fs::read_to_string(&alt_path))
                        .ok();
                    if let Some(freq) = raw.and_then(|v| v.trim().parse::<u64>().ok()) {
                        freqs.push((idx, freq));
                    }
                }
            }
            freqs.sort_by_key(|(idx, _)| *idx);
            let all_cores: Vec<usize> = freqs.iter().map(|(idx, _)| *idx).collect();
            let min_freq = freqs.iter().map(|(_, f)| *f).min().unwrap_or(0);
            let max_freq = freqs.iter().map(|(_, f)| *f).max().unwrap_or(0);
            let perf_cores: Vec<usize> = if max_freq > min_freq {
                freqs
                    .iter()
                    .filter(|(_, f)| *f > min_freq)
                    .map(|(idx, _)| *idx)
                    .collect()
            } else {
                Vec::new()
            };
            if !perf_cores.is_empty() {
                log::info!(
                    "Detected heterogeneous CPU: perf cores {:?} (all {:?}, skipping <= {} kHz)",
                    perf_cores,
                    all_cores,
                    min_freq
                );
            }
            CpuTopology {
                all_cores,
                perf_cores,
            }
        })
    }

    fn build_cpuset(cores: &[usize]) -> libc::cpu_set_t {
        unsafe {
            let mut set: libc::cpu_set_t = mem::zeroed();
            libc::CPU_ZERO(&mut set);
            for &cpu in cores {
                if cpu < libc::CPU_SETSIZE as usize {
                    libc::CPU_SET(cpu, &mut set);
                }
            }
            set
        }
    }

    fn set_encoder_threads_affinity(cores: &[usize], label: &str) {
        if cores.is_empty() {
            return;
        }
        let desired = build_cpuset(cores);
        let size = mem::size_of::<libc::cpu_set_t>();
        let mut updated = 0usize;

        let Ok(tasks) = fs::read_dir("/proc/self/task") else {
            return;
        };
        for entry in tasks.flatten() {
            let tid_name = entry.file_name();
            let Some(tid_str) = tid_name.to_str() else {
                continue;
            };
            let Ok(tid) = tid_str.parse::<libc::pid_t>() else {
                continue;
            };
            let Ok(comm) = fs::read_to_string(entry.path().join("comm")) else {
                continue;
            };
            if comm.trim() != "VideoEncoderQue" {
                continue;
            }
            unsafe {
                let mut current: libc::cpu_set_t = mem::zeroed();
                if libc::sched_getaffinity(tid, size, &mut current) == 0
                    && libc::CPU_EQUAL(&current, &desired)
                {
                    continue;
                }
                if libc::sched_setaffinity(tid, size, &desired) == 0 {
                    updated += 1;
                }
            }
        }
        if updated > 0 {
            log::info!(
                "Updated CPU affinity ({}) for {} VideoEncoderQue thread(s) -> {:?}",
                label,
                updated,
                cores
            );
        }
    }

    pub fn pin_encoder_to_perf_cores() {
        let topo = topology();
        set_encoder_threads_affinity(&topo.perf_cores, "perf");
    }

    pub fn unpin_encoder_threads() {
        let topo = topology();
        if !topo.perf_cores.is_empty() {
            set_encoder_threads_affinity(&topo.all_cores, "all");
        }
    }
}

#[cfg(not(target_os = "android"))]
mod cpu_affinity {
    pub fn pin_encoder_to_perf_cores() {}
    pub fn unpin_encoder_threads() {}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Path {
    Relay,
    #[default]
    Routed,
}

struct FromEmulator;

impl OpenWay for FromEmulator {
    fn open(&self) -> BoxFuture<'_, anyhow::Result<Way>> {
        Direct.open()
    }

    fn loopback_alias(&self) -> Option<&str> {
        Some(EMULATOR_HOST)
    }
}

/// Call settings sent from Kotlin, mirroring Workbench `PublishConfig`,
/// `AudioConfig`, and `av2::Options`.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallConfig {
    pub url: String,
    pub token: String,
    pub device: String,
    #[serde(default)]
    pub path: Path,
    #[serde(default = "default_true")]
    pub publish_video: bool,
    #[serde(default = "default_true")]
    pub publish_audio: bool,
    #[serde(default)]
    pub initial_mic_muted: bool,
    #[serde(default)]
    pub initial_cam_muted: bool,
    #[serde(default = "default_codec")]
    pub codec: String,
    #[serde(default = "default_encoder")]
    pub encoder: String,
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    #[serde(default = "default_fps")]
    pub fps: u32,
    #[serde(default = "default_fps")]
    pub max_fps: u32,
    #[serde(default = "default_bitrate")]
    pub bitrate_bps: u64,
    #[serde(default = "default_degradation")]
    pub degradation: String,
    #[serde(default = "default_layering")]
    pub layering: String,
    #[serde(default)]
    pub svc_mode: Option<String>,
    /// 0 = automatic, 7..=13 (13 is fastest)
    #[serde(default = "default_av2_preset")]
    pub av2_preset: u32,
    /// 0 = automatic, 3, 4, 6, 8
    #[serde(default)]
    pub av2_threads: u32,
    /// 0 = Flat (L1T1), 1 = Groups of 2, 2 = Groups of 4
    #[serde(default)]
    pub av2_profile: u32,
    /// Optional log2 tile columns/rows override (-1 for both: the encoder chooses)
    #[serde(default = "default_neg_one")]
    pub av2_tile_cols: i32,
    #[serde(default = "default_neg_one")]
    pub av2_tile_rows: i32,
    #[serde(default = "default_audio_bitrate")]
    pub audio_bitrate_bps: u64,
    #[serde(default = "default_true")]
    pub audio_dtx: bool,
    #[serde(default = "default_true")]
    pub audio_red: bool,
    #[serde(default = "default_true")]
    pub audio_echo_cancellation: bool,
    #[serde(default = "default_true")]
    pub audio_noise_suppression: bool,
    #[serde(default = "default_true")]
    pub audio_auto_gain: bool,
}

fn default_true() -> bool {
    true
}
fn default_codec() -> String {
    "av1".into()
}
fn default_encoder() -> String {
    "auto".into()
}
fn default_width() -> u32 {
    640
}
fn default_height() -> u32 {
    360
}
fn default_fps() -> u32 {
    30
}
fn default_bitrate() -> u64 {
    1_000_000
}
fn default_degradation() -> String {
    "balanced".into()
}
fn default_layering() -> String {
    "single".into()
}
fn default_av2_preset() -> u32 {
    13
}
fn default_neg_one() -> i32 {
    -1
}
fn default_audio_bitrate() -> u64 {
    32_000
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodecCapability {
    pub id: String,
    pub name: String,
    pub hardware_encode: bool,
    pub software_encode: bool,
    pub decode: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    pub codecs: Vec<CodecCapability>,
    pub has_av2_encode: bool,
    pub has_av2_decode: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboundStats {
    pub codec: String,
    pub encoder: String,
    pub hardware: bool,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub mbps: f64,
    pub encode_ms: f64,
    pub quality_limit: String,
    pub keyframes: u32,
    pub pli: u32,
    pub nack: u32,
    pub scalability_mode: String,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InboundStats {
    pub codec: String,
    pub decoder: String,
    pub hardware: bool,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub mbps: f64,
    pub decode_ms: f64,
    pub jitter_buffer_ms: f64,
    pub freezes: u32,
    pub freeze_seconds: f64,
    pub lost: i64,
    pub loss_ratio: f64,
    pub nack: u32,
    pub pli: u32,
    pub power_efficient: bool,
    pub user_agent: String,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParticipantStatus {
    pub id: String,
    pub name: String,
    pub has_video: bool,
    pub video_muted: bool,
    pub audio_muted: bool,
    pub is_speaking: bool,
    pub is_screenshare: bool,
    pub joined_seq: u64,
    pub remote_codec_attr: String,
    pub remote_encoder_attr: String,
    pub stats: InboundStats,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenShareFailure {
    /// Which `StartScreenShare` of this call it was, counted from 1.
    pub attempt: u32,
    pub reason: String,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallStatus {
    pub active: bool,
    /// "idle" | "connecting" | "connected" | "reconnecting" | "ended"
    pub state: String,
    pub text: String,
    pub room_name: String,
    pub path: String,
    pub can_publish: bool,
    pub mic_muted: bool,
    pub cam_muted: bool,
    pub screen_sharing: bool,
    /// The last screen share that could not be published. Kept apart from `text`, which
    /// other events replace.
    pub screen_share_failure: Option<ScreenShareFailure>,
    pub active_speaker_id: Option<String>,
    pub local_stats: OutboundStats,
    pub participants: Vec<ParticipantStatus>,
    /// Legacy single-stats copy for quick consumers / debugging.
    pub stats: InboundStats,
}

pub enum Command {
    SetMicMuted(bool),
    SetCamMuted(bool),
    ApplyConfig(Box<CallConfig>),
    /// Starts publishing an in-process content/screen share track on the active room.
    StartScreenShare {
        width: u32,
        height: u32,
        fps: u32,
    },
    /// Stops and unpublishes the active content/screen share track.
    StopScreenShare,
    /// Sets which remote participant IDs are currently visible on screen so
    /// hidden overflow participants pause SFU video forwarding and dav2d decode.
    SetVisibleParticipants(Vec<String>),
    Stop,
}

type VideoInputSlot = Option<(NativeVideoSource, bool, usize, usize)>;

/// Shared holder for the active `NativeVideoSource` so CameraX frames bypass
/// the async command channel and drop cleanly without queueing.
#[derive(Clone, Default)]
pub struct LocalVideoInput {
    inner: Arc<Mutex<VideoInputSlot>>, // (source, muted, target_w, target_h)
    frames_pushed: Arc<AtomicU64>,
}

impl LocalVideoInput {
    fn set_source(&self, source: Option<(NativeVideoSource, usize, usize)>, muted: bool) {
        *self.inner.lock() = source.map(|(s, w, h)| (s, muted, w, h));
        self.frames_pushed.store(0, Ordering::Relaxed);
    }

    fn frames_pushed(&self) -> u64 {
        self.frames_pushed.load(Ordering::Relaxed)
    }

    fn set_muted(&self, muted: bool) {
        if let Some((_, m, _, _)) = self.inner.lock().as_mut() {
            *m = muted;
        }
    }

    /// Converts packed 32-bit screen-share pixels directly into I420 using
    /// libyuv NEON/SIMD and feeds `NativeVideoSource::capture_frame`, keeping
    /// the source's exact even aspect ratio.
    ///
    /// - `is_bgra == true`: iOS `kCVPixelFormatType_32BGRA` (`[B,G,R,A]` = libyuv `ARGB`).
    /// - `is_bgra == false`: Android `PixelFormat.RGBA_8888` (`[R,G,B,A]` = libyuv `ABGR`).
    #[allow(clippy::too_many_arguments)]
    pub fn push_packed_rgb(
        &self,
        width: usize,
        height: usize,
        bytes: &[u8],
        row_stride: usize,
        is_bgra: bool,
        rotation_deg: i32,
        timestamp_us: i64,
    ) -> bool {
        let source = {
            let guard = self.inner.lock();
            match guard.as_ref() {
                Some((src, false, _, _)) => src.clone(),
                _ => return false,
            }
        };
        let Some(buf) = packed_rgb_to_i420(width, height, bytes, row_stride, is_bgra) else {
            return false;
        };
        let rotation = match rotation_deg.rem_euclid(360) {
            90 => VideoRotation::VideoRotation90,
            180 => VideoRotation::VideoRotation180,
            270 => VideoRotation::VideoRotation270,
            _ => VideoRotation::VideoRotation0,
        };
        let frame = VideoFrame {
            rotation,
            timestamp_us,
            buffer: buf,
            frame_metadata: None,
        };
        let ok = source.capture_frame(&frame);
        if ok {
            self.frames_pushed.fetch_add(1, Ordering::Relaxed);
        }
        ok
    }

    /// Feeds an upright NV12 screen-share frame while preserving its exact even
    /// aspect ratio (for iOS 27 `ScreenCaptureKit` NV12 buffers).
    #[allow(clippy::too_many_arguments)]
    pub fn push_screen_nv12(
        &self,
        width: usize,
        height: usize,
        y: &[u8],
        y_row_stride: usize,
        uv: &[u8],
        uv_row_stride: usize,
        rotation_deg: i32,
        timestamp_us: i64,
    ) -> bool {
        let source = {
            let guard = self.inner.lock();
            match guard.as_ref() {
                Some((src, false, _, _)) => src.clone(),
                _ => return false,
            }
        };
        let w = width & !1;
        let h = height & !1;
        if w < 2 || h < 2 || y_row_stride < w || uv_row_stride < w {
            return false;
        }
        let uv_h = h / 2;
        if y.len() < y_row_stride * (h - 1) + w || uv.len() < uv_row_stride * (uv_h - 1) + w {
            return false;
        }
        let mut nv12 = NV12Buffer::new(w as u32, h as u32);
        let (sy, suv) = nv12.strides();
        let (dy, duv) = nv12.data_mut();
        for row in 0..h {
            let s0 = row * y_row_stride;
            let d0 = row * sy as usize;
            dy[d0..d0 + w].copy_from_slice(&y[s0..s0 + w]);
        }
        for row in 0..uv_h {
            let s0 = row * uv_row_stride;
            let d0 = row * suv as usize;
            duv[d0..d0 + w].copy_from_slice(&uv[s0..s0 + w]);
        }
        let rotation = match rotation_deg.rem_euclid(360) {
            90 => VideoRotation::VideoRotation90,
            180 => VideoRotation::VideoRotation180,
            270 => VideoRotation::VideoRotation270,
            _ => VideoRotation::VideoRotation0,
        };
        let frame = VideoFrame {
            rotation,
            timestamp_us,
            buffer: nv12,
            frame_metadata: None,
        };
        let ok = source.capture_frame(&frame);
        if ok {
            self.frames_pushed.fetch_add(1, Ordering::Relaxed);
        }
        ok
    }

    /// Converts CameraX `YUV_420_888` planes directly into an `I420Buffer`
    /// scaled to the configured publish size and feeds `NativeVideoSource::capture_frame`.
    #[allow(clippy::too_many_arguments)]
    pub fn push_yuv420(
        &self,
        width: usize,
        height: usize,
        y: &[u8],
        y_row_stride: usize,
        u: &[u8],
        u_row_stride: usize,
        u_pixel_stride: usize,
        v: &[u8],
        v_row_stride: usize,
        v_pixel_stride: usize,
        rotation_deg: i32,
        mirror: bool,
        timestamp_us: i64,
    ) -> bool {
        let (source, target_w, target_h) = {
            let guard = self.inner.lock();
            match guard.as_ref() {
                Some((src, false, tw, th)) => (src.clone(), *tw, *th),
                _ => return false,
            }
        };
        if width < 2 || height < 2 {
            return false;
        }
        let rot = rotation_deg.rem_euclid(360);
        let (eff_tw, eff_th) = if (rot == 0 || rot == 180) && height > width && target_w > target_h
        {
            (target_h, target_w)
        } else {
            (target_w, target_h)
        };
        let dst_w = if eff_tw >= 160 && width > eff_tw {
            eff_tw
        } else {
            width
        };
        let dst_h = if eff_th >= 120 && height > eff_th {
            eff_th
        } else {
            height
        };

        // Direct NV12 path: keep upright NV12 camera frames in NV12 end-to-end
        // into libwebrtc (1:1 row copy or single-pass libyuv NV12Scale), skipping
        // UV deinterleaving completely for VideoToolbox/MediaCodec H.264/H.265
        // and SVT-AV2 with per-frame NV12 input support. Planar-only encoders
        // receive automatic NEON ToI420() inside WebRTC.
        if let Some(nv12) = try_nv12_direct(
            width,
            height,
            dst_w,
            dst_h,
            y,
            y_row_stride,
            u,
            u_row_stride,
            u_pixel_stride,
            v,
            v_row_stride,
            v_pixel_stride,
            rot,
            mirror,
        ) {
            let frame = VideoFrame {
                rotation: VideoRotation::VideoRotation0,
                timestamp_us,
                buffer: nv12,
                frame_metadata: None,
            };
            let ok = source.capture_frame(&frame);
            if ok {
                self.frames_pushed.fetch_add(1, Ordering::Relaxed);
            }
            return ok;
        }

        let Some(buffer) = yuv_to_i420_transformed(
            width,
            height,
            dst_w,
            dst_h,
            y,
            y_row_stride,
            u,
            u_row_stride,
            u_pixel_stride,
            v,
            v_row_stride,
            v_pixel_stride,
            rotation_deg,
            mirror,
        ) else {
            return false;
        };
        let frame = VideoFrame {
            rotation: VideoRotation::VideoRotation0,
            timestamp_us,
            buffer,
            frame_metadata: None,
        };
        let ok = source.capture_frame(&frame);
        if ok {
            self.frames_pushed.fetch_add(1, Ordering::Relaxed);
        }
        ok
    }
}

/// Fast path for upright native NV12 camera frames (1:1 or downscaled).
/// Returns an `NV12Buffer` directly without UV deinterleaving or scratch planes;
/// returns `None` when rotation, mirroring, or non-NV12 chroma layout requires
/// the general `yuv_to_i420_transformed` path.
#[allow(clippy::too_many_arguments)]
pub fn try_nv12_direct(
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    y: &[u8],
    y_row_stride: usize,
    u: &[u8],
    u_row_stride: usize,
    u_pixel_stride: usize,
    v: &[u8],
    v_row_stride: usize,
    v_pixel_stride: usize,
    rotation_deg: i32,
    mirror: bool,
) -> Option<NV12Buffer> {
    if rotation_deg.rem_euclid(360) != 0
        || mirror
        || u_pixel_stride != 2
        || v_pixel_stride != 2
        || u_row_stride != v_row_stride
        || v.as_ptr() != u.as_ptr().wrapping_add(1)
    {
        return None;
    }
    let sw = src_w & !1;
    let sh = src_h & !1;
    let dw = dst_w & !1;
    let dh = dst_h & !1;
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || y_row_stride < sw || u_row_stride < sw {
        return None;
    }
    let ch = sh / 2;
    if y.len() < (sh - 1) * y_row_stride + sw || u.len() < (ch - 1) * u_row_stride + sw {
        return None;
    }

    let mut out = NV12Buffer::new(dw as u32, dh as u32);
    let (dy_stride, duv_stride) = out.strides();
    let (dy, duv) = out.data_mut();
    let dy_s = dy_stride as usize;
    let duv_s = duv_stride as usize;

    if sw == dw && sh == dh {
        for r in 0..sh {
            let src_off = r * y_row_stride;
            let dst_off = r * dy_s;
            dy[dst_off..dst_off + sw].copy_from_slice(&y[src_off..src_off + sw]);
        }
        for r in 0..ch {
            let src_off = r * u_row_stride;
            let dst_off = r * duv_s;
            duv[dst_off..dst_off + sw].copy_from_slice(&u[src_off..src_off + sw]);
        }
        return Some(out);
    }

    // SAFETY: source planes were bounds-checked against `sw x sh` with strides
    // `y_row_stride`/`u_row_stride`, and `out` holds `dw x dh` with `dy_stride`/`duv_stride`.
    let rc = unsafe {
        yuv_sys::rs_NV12Scale(
            y.as_ptr(),
            y_row_stride as i32,
            u.as_ptr(),
            u_row_stride as i32,
            sw as i32,
            sh as i32,
            dy.as_mut_ptr(),
            dy_stride as i32,
            duv.as_mut_ptr(),
            duv_stride as i32,
            dw as i32,
            dh as i32,
            yuv_sys::FilterMode_kFilterBox,
        )
    };
    if rc == 0 {
        Some(out)
    } else {
        None
    }
}

/// Converts arbitrary-stride `YUV_420_888` planes (I420, NV12, NV21) into a
/// packed, upright `I420Buffer` scaled to `dst_w × dst_h` (swapped when
/// `rotation_deg` is 90 or 270) with optional horizontal mirroring.
#[allow(clippy::too_many_arguments)]
pub fn yuv_to_i420_transformed(
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    y: &[u8],
    y_row_stride: usize,
    u: &[u8],
    u_row_stride: usize,
    u_pixel_stride: usize,
    v: &[u8],
    v_row_stride: usize,
    v_pixel_stride: usize,
    rotation_deg: i32,
    mirror: bool,
) -> Option<I420Buffer> {
    let sw = src_w & !1;
    let sh = src_h & !1;
    let dw = dst_w & !1;
    let dh = dst_h & !1;
    if sw == 0
        || sh == 0
        || dw == 0
        || dh == 0
        || y_row_stride < sw
        || u_pixel_stride == 0
        || v_pixel_stride == 0
    {
        return None;
    }
    let rot = rotation_deg.rem_euclid(360);
    let scw = sw / 2;
    let sch = sh / 2;
    if y.len() < (sh - 1) * y_row_stride + sw {
        return None;
    }
    if u.len() < (sch - 1) * u_row_stride + (scw - 1) * u_pixel_stride + 1 {
        return None;
    }
    if v.len() < (sch - 1) * v_row_stride + (scw - 1) * v_pixel_stride + 1 {
        return None;
    }

    let (out_w, out_h) = match rot {
        90 | 270 => (dh, dw),
        _ => (dw, dh),
    };

    // Camera frames with equal U/V pixel stride go through libyuv SIMD.
    if u_pixel_stride == v_pixel_stride {
        return convert_with_libyuv(
            sw,
            sh,
            out_w,
            out_h,
            y,
            y_row_stride,
            u,
            u_row_stride,
            v,
            v_row_stride,
            u_pixel_stride,
            rot,
            mirror,
        );
    }

    // Any other layout: one pixel at a time.
    let mut out = I420Buffer::new(out_w as u32, out_h as u32);
    let (sy_stride, su_stride, sv_stride) = out.strides();
    let (dy, du, dv) = out.data_mut();
    let (sy_stride, su_stride, sv_stride) =
        (sy_stride as usize, su_stride as usize, sv_stride as usize);

    // Fast path for unrotated 1:1 non-mirrored frames
    if rot == 0 && sw == dw && sh == dh && !mirror {
        for row in 0..dh {
            dy[row * sy_stride..row * sy_stride + dw]
                .copy_from_slice(&y[row * y_row_stride..row * y_row_stride + dw]);
        }
        let dcw = dw / 2;
        let dch = dh / 2;
        for row in 0..dch {
            let u_base = row * u_row_stride;
            let v_base = row * v_row_stride;
            let du_row = &mut du[row * su_stride..row * su_stride + dcw];
            let dv_row = &mut dv[row * sv_stride..row * sv_stride + dcw];
            if u_pixel_stride == 1 && v_pixel_stride == 1 {
                du_row.copy_from_slice(&u[u_base..u_base + dcw]);
                dv_row.copy_from_slice(&v[v_base..v_base + dcw]);
            } else {
                for col in 0..dcw {
                    du_row[col] = u[u_base + col * u_pixel_stride];
                    dv_row[col] = v[v_base + col * v_pixel_stride];
                }
            }
        }
        return Some(out);
    }

    // Y plane
    for out_y in 0..out_h {
        let dst = &mut dy[out_y * sy_stride..out_y * sy_stride + out_w];
        for (out_x, dst_px) in dst.iter_mut().enumerate().take(out_w) {
            let mx = if mirror { out_w - 1 - out_x } else { out_x };
            let (sx, sy) = match rot {
                90 => (out_y * sw / out_h, (out_w - 1 - mx) * sh / out_w),
                180 => (
                    (out_w - 1 - mx) * sw / out_w,
                    (out_h - 1 - out_y) * sh / out_h,
                ),
                270 => ((out_h - 1 - out_y) * sw / out_h, mx * sh / out_w),
                _ => (mx * sw / out_w, out_y * sh / out_h),
            };
            *dst_px = y[sy * y_row_stride + sx];
        }
    }

    // U/V planes
    let ocw = out_w / 2;
    let och = out_h / 2;
    for out_y in 0..och {
        let du_row = &mut du[out_y * su_stride..out_y * su_stride + ocw];
        let dv_row = &mut dv[out_y * sv_stride..out_y * sv_stride + ocw];
        for out_x in 0..ocw {
            let mx = if mirror { ocw - 1 - out_x } else { out_x };
            let (sx, sy) = match rot {
                90 => (out_y * scw / och, (ocw - 1 - mx) * sch / ocw),
                180 => ((ocw - 1 - mx) * scw / ocw, (och - 1 - out_y) * sch / och),
                270 => ((och - 1 - out_y) * scw / och, mx * sch / ocw),
                _ => (mx * scw / ocw, out_y * sch / och),
            };
            du_row[out_x] = u[sy * u_row_stride + sx * u_pixel_stride];
            dv_row[out_x] = v[sy * v_row_stride + sx * v_pixel_stride];
        }
    }

    Some(out)
}

/// The libyuv rotation, and whether to read the source bottom-up, that together
/// rotate clockwise by `rot` and then mirror left to right if asked.
/// A horizontal mirror is a vertical flip plus half a turn.
fn libyuv_transform(rot: i32, mirror: bool) -> (i32, bool) {
    match (rot, mirror) {
        (0, true) => (180, true),
        (180, true) => (0, true),
        (rot, mirror) => (rot, mirror),
    }
}

/// Converts, rotates and mirrors in one libyuv pass, then scales if needed. The
/// caller has checked that the planes are large enough for `sw` x `sh`, both even.
#[allow(clippy::too_many_arguments)]
fn convert_with_libyuv(
    sw: usize,
    sh: usize,
    out_w: usize,
    out_h: usize,
    y: &[u8],
    y_row_stride: usize,
    u: &[u8],
    u_row_stride: usize,
    v: &[u8],
    v_row_stride: usize,
    uv_pixel_stride: usize,
    rot: i32,
    mirror: bool,
) -> Option<I420Buffer> {
    if !matches!(rot, 0 | 90 | 180 | 270) {
        return None;
    }

    // Fast path for upright native iOS NV12 frames that need downscaling (e.g.
    // 720x1280 @ 60 fps -> 360x640): scale directly from NV12 into the small
    // output Y plane + a reusable small UV scratch, then split UV in NEON.
    // Avoids allocating and writing a full-size intermediate I420Buffer.
    if rot == 0
        && !mirror
        && uv_pixel_stride == 2
        && u_row_stride == v_row_stride
        && (sw != out_w || sh != out_h)
        && v.as_ptr() == u.as_ptr().wrapping_add(1)
    {
        let mut out = I420Buffer::new(out_w as u32, out_h as u32);
        let (dy_stride, du_stride, dv_stride) = out.strides();
        let (dy, du, dv) = out.data_mut();
        let uv_bytes = out_w * (out_h / 2);
        thread_local! {
            static UV_SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        let ok = UV_SCRATCH.with(|cell| {
            let mut scratch = cell.borrow_mut();
            if scratch.len() < uv_bytes {
                scratch.resize(uv_bytes, 0);
            }
            // SAFETY: caller validated source NV12 planes against `sw x sh`, `out`
            // holds `out_w x out_h`, and `scratch` holds `out_w * (out_h / 2)` bytes.
            let rc = unsafe {
                yuv_sys::rs_NV12Scale(
                    y.as_ptr(),
                    y_row_stride as i32,
                    u.as_ptr(),
                    u_row_stride as i32,
                    sw as i32,
                    sh as i32,
                    dy.as_mut_ptr(),
                    dy_stride as i32,
                    scratch.as_mut_ptr(),
                    out_w as i32,
                    out_w as i32,
                    out_h as i32,
                    yuv_sys::FilterMode_kFilterBox,
                )
            };
            if rc != 0 {
                return false;
            }
            unsafe {
                yuv_sys::rs_SplitUVPlane(
                    scratch.as_ptr(),
                    out_w as i32,
                    du.as_mut_ptr(),
                    du_stride as i32,
                    dv.as_mut_ptr(),
                    dv_stride as i32,
                    (out_w / 2) as i32,
                    (out_h / 2) as i32,
                );
            }
            true
        });
        if ok {
            return Some(out);
        }
    }

    let (rotation, bottom_up) = libyuv_transform(rot, mirror);
    let (full_w, full_h) = if rot % 180 == 90 { (sh, sw) } else { (sw, sh) };
    let mut full = I420Buffer::new(full_w as u32, full_h as u32);
    let (dy_stride, du_stride, dv_stride) = full.strides();
    let (dy, du, dv) = full.data_mut();
    // libyuv reads the source from its last row when the height is negative.
    let height = if bottom_up { -(sh as i32) } else { sh as i32 };
    // SAFETY: the caller checked the source planes against `sw` x `sh`, and the
    // destination was allocated for the rotated size with these strides.
    let result = unsafe {
        yuv_sys::rs_Android420ToI420Rotate(
            y.as_ptr(),
            y_row_stride as i32,
            u.as_ptr(),
            u_row_stride as i32,
            v.as_ptr(),
            v_row_stride as i32,
            uv_pixel_stride as i32,
            dy.as_mut_ptr(),
            dy_stride as i32,
            du.as_mut_ptr(),
            du_stride as i32,
            dv.as_mut_ptr(),
            dv_stride as i32,
            sw as i32,
            height,
            rotation as yuv_sys::RotationMode,
        )
    };
    if result != 0 {
        return None;
    }
    if (full_w, full_h) == (out_w, out_h) {
        Some(full)
    } else {
        Some(full.scale(out_w as i32, out_h as i32))
    }
}

#[allow(clippy::too_many_arguments)]
pub fn yuv_to_i420(
    width: usize,
    height: usize,
    y: &[u8],
    y_row_stride: usize,
    u: &[u8],
    u_row_stride: usize,
    u_pixel_stride: usize,
    v: &[u8],
    v_row_stride: usize,
    v_pixel_stride: usize,
    mirror: bool,
) -> Option<I420Buffer> {
    yuv_to_i420_transformed(
        width,
        height,
        width,
        height,
        y,
        y_row_stride,
        u,
        u_row_stride,
        u_pixel_stride,
        v,
        v_row_stride,
        v_pixel_stride,
        0,
        mirror,
    )
}

fn parse_codec(s: &str) -> VideoCodec {
    match s.to_ascii_lowercase().as_str() {
        "vp8" => VideoCodec::VP8,
        "vp9" => VideoCodec::VP9,
        "av1" => VideoCodec::AV1,
        "av2" | "av2x" => VideoCodec::AV2,
        "h264" => VideoCodec::H264,
        "h265" | "hevc" => VideoCodec::H265,
        _ => VideoCodec::AV1,
    }
}

fn parse_encoder(s: &str) -> VideoEncoderBackend {
    match s.to_ascii_lowercase().as_str() {
        "hardware" | "hw" => VideoEncoderBackend::Hardware,
        "software" | "sw" => VideoEncoderBackend::Software,
        _ => VideoEncoderBackend::Auto,
    }
}

fn parse_degradation(s: &str) -> DegradationPreference {
    match s.to_ascii_lowercase().as_str() {
        "disabled" | "maintain_both" | "off" | "none" => {
            DegradationPreference::MaintainFramerateAndResolution
        }
        "maintain_resolution" | "resolution" => DegradationPreference::MaintainResolution,
        "maintain_framerate" | "framerate" | "fps" => DegradationPreference::MaintainFramerate,
        _ => DegradationPreference::Balanced,
    }
}

fn is_platform_codec(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("mediacodec")
        || lower.contains("hardware")
        || lower.contains("c2.")
        || lower.contains("omx.")
        || lower.contains("qcom")
        || lower.contains("exynos")
        || lower.contains("mtk")
        || lower.contains("videotoolbox")
        || lower.contains("nvenc")
        || lower.contains("vaapi")
}

fn same_codec(a: RtcCodec, b: VideoCodec) -> bool {
    matches!(
        (a, b),
        (RtcCodec::VP8, VideoCodec::VP8)
            | (RtcCodec::VP9, VideoCodec::VP9)
            | (RtcCodec::AV1, VideoCodec::AV1)
            | (RtcCodec::H264, VideoCodec::H264)
            | (RtcCodec::H265, VideoCodec::H265)
            | (RtcCodec::AV2, VideoCodec::AV2)
    )
}

pub fn probe_capabilities() -> Capabilities {
    let runtime = LkRuntime::instance();
    let factory = runtime.pc_factory();
    let software = factory.video_encoder_codecs(VideoEncoderBackend::Software);
    let hardware = factory.video_encoder_codecs(VideoEncoderBackend::Hardware);
    let receiver = factory.get_rtp_receiver_capabilities(MediaType::Video);
    let decoder_mimes: Vec<String> = receiver
        .codecs
        .iter()
        .map(|c| c.mime_type.to_ascii_uppercase())
        .collect();

    let all = [
        ("vp8", "VP8", VideoCodec::VP8, "VP8"),
        ("vp9", "VP9", VideoCodec::VP9, "VP9"),
        ("av1", "AV1", VideoCodec::AV1, "AV1"),
        ("av2", "AV2", VideoCodec::AV2, "AV2X"),
        ("h264", "H.264", VideoCodec::H264, "H264"),
        ("h265", "H.265", VideoCodec::H265, "H265"),
    ];

    let codecs = all
        .into_iter()
        .map(|(id, name, codec, mime)| CodecCapability {
            id: id.into(),
            name: name.into(),
            hardware_encode: hardware.iter().any(|c| same_codec(*c, codec)),
            software_encode: software.iter().any(|c| same_codec(*c, codec))
                || (codec == VideoCodec::AV2 && cfg!(have_av2_encode)),
            decode: decoder_mimes
                .iter()
                .any(|m| m.ends_with(&format!("/{mime}")))
                || (codec == VideoCodec::AV2 && cfg!(have_av2_decode)),
        })
        .collect();

    Capabilities {
        codecs,
        has_av2_encode: cfg!(have_av2_encode),
        has_av2_decode: cfg!(have_av2_decode),
    }
}

#[derive(Clone, Default)]
struct InSample {
    time_ms: f64,
    bytes: u64,
    packets: u64,
    lost: i64,
    decoded: u32,
    decode_s: f64,
    buffer_s: f64,
    emitted: u64,
}

#[derive(Clone, Default)]
struct OutSample {
    time_ms: f64,
    bytes: u64,
    encoded: u32,
    encode_s: f64,
    pushed: u64,
    /// Cumulative dropped frames observed since the first encoded frame.
    cum_pushed: u64,
    cum_encoded: u64,
    cum_dropped: u64,
}

fn read_inbound(
    report: &[RtcStats],
    before: Option<&InSample>,
    device: &str,
) -> Option<(InboundStats, InSample)> {
    let i = report.iter().find_map(|s| match s {
        RtcStats::InboundRtp(i) if i.stream.kind == "video" => Some(i),
        _ => None,
    })?;
    let codec = report
        .iter()
        .find_map(|s| match s {
            RtcStats::Codec(c) if c.rtc.id == i.stream.codec_id => {
                Some(c.codec.mime_type.replace("video/", ""))
            }
            _ => None,
        })
        .unwrap_or_default();
    let now = InSample {
        time_ms: i.rtc.timestamp as f64 / 1000.0,
        bytes: i.inbound.bytes_received,
        packets: i.received.packets_received,
        lost: i.received.packets_lost,
        decoded: i.inbound.frames_decoded,
        decode_s: i.inbound.total_decode_time,
        buffer_s: i.inbound.jitter_buffer_delay,
        emitted: i.inbound.jitter_buffer_emitted_count,
    };
    let mut stats = InboundStats {
        codec,
        decoder: i.inbound.decoder_implementation.clone(),
        hardware: i.inbound.power_efficient_decoder
            || is_platform_codec(&i.inbound.decoder_implementation),
        width: i.inbound.frame_width,
        height: i.inbound.frame_height,
        freezes: i.inbound.freeze_count,
        freeze_seconds: i.inbound.total_freeze_duration,
        lost: i.received.packets_lost,
        nack: i.inbound.nack_count,
        pli: i.inbound.pli_count,
        power_efficient: i.inbound.power_efficient_decoder,
        user_agent: device.to_string(),
        ..Default::default()
    };
    if let Some(b) = before.filter(|b| b.bytes <= now.bytes && b.decoded <= now.decoded) {
        let seconds = (now.time_ms - b.time_ms) / 1000.0;
        if seconds > 0.0 {
            stats.mbps = (now.bytes - b.bytes) as f64 * 8.0 / seconds / 1e6;
            let frames = (now.decoded - b.decoded) as f64;
            stats.fps = frames / seconds;
            if frames > 0.0 {
                stats.decode_ms = (now.decode_s - b.decode_s) * 1000.0 / frames;
            }
            let emitted = now.emitted.saturating_sub(b.emitted) as f64;
            if emitted > 0.0 {
                stats.jitter_buffer_ms = (now.buffer_s - b.buffer_s) * 1000.0 / emitted;
            }
            let lost = (now.lost - b.lost).max(0) as f64;
            let all = now.packets.saturating_sub(b.packets) as f64 + lost;
            if all > 0.0 {
                stats.loss_ratio = lost / all;
            }
        }
    }
    Some((stats, now))
}

fn read_outbound(
    report: &[RtcStats],
    before: Option<&OutSample>,
    pushed_total: u64,
) -> Option<(OutboundStats, OutSample, f64, u64, u64, u64)> {
    let o = report
        .iter()
        .filter_map(|s| match s {
            RtcStats::OutboundRtp(o) if o.stream.kind == "video" => Some(o),
            _ => None,
        })
        .max_by_key(|o| o.outbound.frame_width * o.outbound.frame_height)?;
    let codec = report
        .iter()
        .find_map(|s| match s {
            RtcStats::Codec(c) if c.rtc.id == o.stream.codec_id => {
                Some(c.codec.mime_type.replace("video/", ""))
            }
            _ => None,
        })
        .unwrap_or_default();
    let mut now = OutSample {
        time_ms: o.rtc.timestamp as f64 / 1000.0,
        bytes: o.sent.bytes_sent,
        encoded: o.outbound.frames_encoded,
        encode_s: o.outbound.total_encode_time,
        pushed: pushed_total,
        cum_pushed: before.map_or(0, |b| b.cum_pushed),
        cum_encoded: before.map_or(0, |b| b.cum_encoded),
        cum_dropped: before.map_or(0, |b| b.cum_dropped),
    };
    let mut stats = OutboundStats {
        codec,
        encoder: o.outbound.encoder_implementation.clone(),
        hardware: o.outbound.power_efficient_encoder
            || is_platform_codec(&o.outbound.encoder_implementation),
        width: o.outbound.frame_width,
        height: o.outbound.frame_height,
        quality_limit: format!("{:?}", o.outbound.quality_limitation_reason),
        keyframes: o.outbound.key_frames_encoded,
        pli: o.outbound.pli_count,
        nack: o.outbound.nack_count,
        scalability_mode: o.outbound.scalibility_mode.clone(),
        ..Default::default()
    };
    let mut out_dt_ms = 0.0;
    let mut in_delta = 0u64;
    let mut enc_delta = 0u64;
    let mut drop_delta = 0u64;
    if let Some(b) = before.filter(|b| b.bytes <= now.bytes && b.encoded <= now.encoded) {
        let seconds = (now.time_ms - b.time_ms) / 1000.0;
        if seconds > 0.0 {
            stats.mbps = (now.bytes - b.bytes) as f64 * 8.0 / seconds / 1e6;
            enc_delta = (now.encoded - b.encoded) as u64;
            in_delta = now.pushed.saturating_sub(b.pushed);
            drop_delta = in_delta.saturating_sub(enc_delta);
            if now.encoded > 0 {
                now.cum_pushed += in_delta;
                now.cum_encoded += enc_delta;
                now.cum_dropped += drop_delta;
            }
            let frames = enc_delta as f64;
            stats.fps = frames / seconds;
            if frames > 0.0 {
                out_dt_ms = seconds * 1000.0 / frames;
                stats.encode_ms = (now.encode_s - b.encode_s) * 1000.0 / frames;
            }
        }
    }
    Some((stats, now, out_dt_ms, in_delta, enc_delta, drop_delta))
}

fn packed_rgb_to_i420(
    width: usize,
    height: usize,
    bytes: &[u8],
    row_stride: usize,
    is_bgra: bool,
) -> Option<I420Buffer> {
    let w = width & !1;
    let h = height & !1;
    if w < 2 || h < 2 || row_stride < w * 4 {
        return None;
    }
    if bytes.len() < row_stride * (h - 1) + w * 4 {
        return None;
    }
    let mut out = I420Buffer::new(w as u32, h as u32);
    let (sy, su, sv) = out.strides();
    let (dy, du, dv) = out.data_mut();
    if is_bgra {
        yuv_helper::argb_to_i420(
            bytes,
            row_stride as u32,
            dy,
            sy,
            du,
            su,
            dv,
            sv,
            w as i32,
            h as i32,
        );
    } else {
        yuv_helper::abgr_to_i420(
            bytes,
            row_stride as u32,
            dy,
            sy,
            du,
            su,
            dv,
            sv,
            w as i32,
            h as i32,
        );
    }
    Some(out)
}

struct RemoteVideoEntry {
    sid: TrackSid,
    participant_id: String,
    name: String,
    is_screenshare: bool,
    joined_seq: u64,
    publication: RemoteTrackPublication,
    track: RemoteVideoTrack,
    consumer: tokio::task::JoinHandle<()>,
    /// The last frame asked for a quarter turn, so it shows height by width.
    sideways: Arc<AtomicBool>,
    before: Option<InSample>,
    stats: InboundStats,
    video_muted: bool,
    audio_muted: bool,
    is_speaking: bool,
    visible: bool,
    remote_codec_attr: String,
    remote_encoder_attr: String,
}

fn build_routed_participants(
    remotes: &HashMap<String, RemoteVideoEntry>,
) -> Vec<ParticipantStatus> {
    let mut entries: Vec<(&String, &RemoteVideoEntry)> = remotes.iter().collect();
    // Stable ordering by join sequence (then ID) so tiles never shuffle on HashMap iteration.
    entries.sort_by(|(id_a, a), (id_b, b)| {
        a.joined_seq.cmp(&b.joined_seq).then_with(|| id_a.cmp(id_b))
    });
    entries
        .into_iter()
        .map(|(tile_id, e)| {
            let mut shown = e.stats.clone();
            if e.sideways.load(Ordering::Relaxed) {
                std::mem::swap(&mut shown.width, &mut shown.height);
            }
            ParticipantStatus {
                id: tile_id.clone(),
                name: e.name.clone(),
                has_video: shown.width > 0 && shown.height > 0,
                video_muted: e.video_muted,
                audio_muted: e.audio_muted,
                is_speaking: e.is_speaking,
                is_screenshare: e.is_screenshare,
                joined_seq: e.joined_seq,
                remote_codec_attr: e.remote_codec_attr.clone(),
                remote_encoder_attr: e.remote_encoder_attr.clone(),
                stats: shown,
            }
        })
        .collect()
}

struct LocalPublished {
    video_track: Option<LocalVideoTrack>,
    video_sid: Option<TrackSid>,
    screen_track: Option<LocalVideoTrack>,
    screen_sid: Option<TrackSid>,
    audio_track: Option<LocalAudioTrack>,
    audio_sid: Option<TrackSid>,
    platform_audio: Option<PlatformAudio>,
    out_before: Option<OutSample>,
}

async fn publish_local_media(
    room: &Room,
    cfg: &CallConfig,
    video_input: &LocalVideoInput,
    mic_muted: bool,
    cam_muted: bool,
) -> (LocalPublished, Option<String>) {
    let mut published = LocalPublished {
        video_track: None,
        video_sid: None,
        screen_track: None,
        screen_sid: None,
        audio_track: None,
        audio_sid: None,
        platform_audio: None,
        out_before: None,
    };
    let mut warning = None;

    let codec = parse_codec(&cfg.codec);
    if codec == VideoCodec::AV2 {
        let profile = if cfg.path == Path::Routed {
            0
        } else {
            cfg.av2_profile
        };
        // -1 for both lets SVT-AV2 choose the tiles; without the variables the SDK sets its own
        std::env::set_var("LK_AV2_TILE_COLS", cfg.av2_tile_cols.max(-1).to_string());
        std::env::set_var("LK_AV2_TILE_ROWS", cfg.av2_tile_rows.max(-1).to_string());
        apply_av2_options(cfg.av2_preset, cfg.av2_threads, profile);
    }

    let can_publish = room
        .local_participant()
        .permission()
        .is_some_and(|p| p.can_publish);
    if !can_publish {
        video_input.set_source(None, true);
        // Keep PlatformAudio alive so subscribed remote audio can play out.
        if let Ok(audio) = PlatformAudio::new() {
            published.platform_audio = Some(audio);
        }
        return (published, Some("Receive-only token".into()));
    }

    // Video track
    if cfg.publish_video && !(codec == VideoCodec::AV2 && cfg.path == Path::Relay) {
        let (w, h) = (cfg.width.max(160), cfg.height.max(120));
        let source = NativeVideoSource::new(
            VideoResolution {
                width: w,
                height: h,
            },
            false,
        );
        let track =
            LocalVideoTrack::create_video_track("camera", RtcVideoSource::Native(source.clone()));
        let (simulcast, scalability_mode) = if codec == VideoCodec::AV2 {
            (false, None)
        } else {
            match cfg.layering.as_str() {
                "simulcast" => (true, None),
                "svc" => (
                    false,
                    Some(cfg.svc_mode.clone().unwrap_or_else(|| "L1T3".into())),
                ),
                _ => (false, None),
            }
        };
        let opts = TrackPublishOptions {
            source: TrackSource::Camera,
            video_codec: codec,
            video_encoder: parse_encoder(&cfg.encoder),
            video_encoding: Some(VideoEncoding {
                max_bitrate: cfg.bitrate_bps.max(100_000),
                max_framerate: cfg.max_fps.max(1) as f64,
            }),
            degradation_preference: Some(parse_degradation(&cfg.degradation)),
            simulcast,
            scalability_mode,
            ..Default::default()
        };
        match room
            .local_participant()
            .publish_track(LocalTrack::Video(track.clone()), opts)
            .await
        {
            Ok(pub_info) => {
                if cam_muted {
                    track.mute();
                }
                video_input.set_source(Some((source, w as usize, h as usize)), cam_muted);
                published.video_sid = Some(pub_info.sid());
                published.video_track = Some(track);
                if codec == VideoCodec::AV2 {
                    cpu_affinity::pin_encoder_to_perf_cores();
                    // Catch lazy SVT-AV2 thread creation right after the first frame arrives.
                    tokio::spawn(async {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        cpu_affinity::pin_encoder_to_perf_cores();
                    });
                } else {
                    cpu_affinity::unpin_encoder_threads();
                }
            }
            Err(e) => {
                log::warn!("publish video failed ({}): {e}", cfg.codec);
                warning = Some(format!("Video publish failed: {e}"));
                video_input.set_source(None, true);
            }
        }
    } else {
        video_input.set_source(None, true);
        if cfg.publish_video && codec == VideoCodec::AV2 && cfg.path == Path::Relay {
            warning = Some("AV2 send over Relay coming next; use Routed for AV2 send".into());
        }
    }

    // Audio track via PlatformAudio (handles mic capture + remote speaker playout)
    if cfg.publish_audio {
        match PlatformAudio::new() {
            Ok(audio) => {
                let _ = audio.set_echo_cancellation(cfg.audio_echo_cancellation, false);
                let _ = audio.set_noise_suppression(cfg.audio_noise_suppression, false);
                let _ = audio.set_auto_gain_control(cfg.audio_auto_gain, false);
                let track = LocalAudioTrack::create_audio_track("microphone", audio.rtc_source());
                // Before publishing, as audio flows as soon as the track is published
                if mic_muted {
                    track.mute();
                }
                let opts = TrackPublishOptions {
                    source: TrackSource::Microphone,
                    audio_encoding: Some(AudioEncoding {
                        max_bitrate: cfg.audio_bitrate_bps.max(8_000),
                    }),
                    dtx: cfg.audio_dtx,
                    red: cfg.audio_red,
                    ..Default::default()
                };
                match room
                    .local_participant()
                    .publish_track(LocalTrack::Audio(track.clone()), opts)
                    .await
                {
                    Ok(pub_info) => {
                        published.audio_sid = Some(pub_info.sid());
                        published.audio_track = Some(track);
                        published.platform_audio = Some(audio);
                    }
                    Err(e) => {
                        log::warn!("publish audio failed: {e}");
                        warning.get_or_insert_with(|| format!("Audio publish failed: {e}"));
                        // Keep PlatformAudio alive so remote audio playout continues.
                        published.platform_audio = Some(audio);
                    }
                }
            }
            Err(e) => {
                log::warn!("PlatformAudio unavailable: {e}");
                warning.get_or_insert_with(|| format!("Microphone unavailable: {e}"));
            }
        }
    } else {
        // Still acquire PlatformAudio for remote playout even if mic is off.
        if let Ok(audio) = PlatformAudio::new() {
            published.platform_audio = Some(audio);
        }
    }

    (published, warning)
}

async fn publish_screen_share(
    room: &Room,
    cfg: &CallConfig,
    screen_input: &LocalVideoInput,
    width: u32,
    height: u32,
    fps: u32,
) -> Result<(LocalVideoTrack, TrackSid), String> {
    let can_publish = room
        .local_participant()
        .permission()
        .is_some_and(|p| p.can_publish);
    if !can_publish {
        return Err("Receive-only token cannot share screen".into());
    }
    let codec = parse_codec(&cfg.codec);
    if codec == VideoCodec::AV2 && cfg.path == Path::Relay {
        return Err("AV2 screen share requires Routed (SFU) path".into());
    }
    let w = (width.max(160)) & !1;
    let h = (height.max(120)) & !1;
    let source = NativeVideoSource::new(
        VideoResolution {
            width: w,
            height: h,
        },
        true,
    );
    let track =
        LocalVideoTrack::create_video_track("screen", RtcVideoSource::Native(source.clone()));
    let opts = TrackPublishOptions {
        source: TrackSource::Screenshare,
        video_codec: codec,
        video_encoder: parse_encoder(&cfg.encoder),
        video_encoding: Some(VideoEncoding {
            max_bitrate: cfg.bitrate_bps.max(1_500_000),
            max_framerate: fps.clamp(5, 30) as f64,
        }),
        degradation_preference: Some(DegradationPreference::MaintainResolution),
        simulcast: false,
        ..Default::default()
    };
    let pub_info = room
        .local_participant()
        .publish_track(LocalTrack::Video(track.clone()), opts)
        .await
        .map_err(|e| format!("Screen share publish failed: {e}"))?;
    screen_input.set_source(Some((source, w as usize, h as usize)), false);
    if codec == VideoCodec::AV2 {
        cpu_affinity::pin_encoder_to_perf_cores();
    }
    Ok((track, pub_info.sid()))
}

async fn unpublish_screen_share(
    room: &Room,
    screen_input: &LocalVideoInput,
    local: &mut LocalPublished,
) {
    screen_input.set_source(None, true);
    local.screen_track = None;
    if let Some(sid) = local.screen_sid.take() {
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            room.local_participant().unpublish_track(&sid),
        )
        .await;
    }
}

async fn unpublish_local_media(room: &Room, mut local: LocalPublished) {
    if let Some(sid) = local.screen_sid.take() {
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            room.local_participant().unpublish_track(&sid),
        )
        .await;
    }
    if let Some(sid) = local.video_sid.take() {
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            room.local_participant().unpublish_track(&sid),
        )
        .await;
    }
    if let Some(sid) = local.audio_sid.take() {
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            room.local_participant().unpublish_track(&sid),
        )
        .await;
    }
    drop(local.platform_audio);
}

/// The microphone and camera mute state once `commands` have run.
fn muted_after(commands: &VecDeque<Command>, mic: bool, cam: bool) -> (bool, bool) {
    commands
        .iter()
        .fold((mic, cam), |(mic, cam), command| match command {
            Command::SetMicMuted(muted) => (*muted, cam),
            Command::SetCamMuted(muted) => (mic, *muted),
            _ => (mic, cam),
        })
}

/// Fold mute presses into the publish state, then drop them so a queued unmute
/// cannot reopen a track that was published muted.
fn take_early_mute_state(commands: &mut VecDeque<Command>, mic: bool, cam: bool) -> (bool, bool) {
    let muted = muted_after(commands, mic, cam);
    commands
        .retain(|command| !matches!(command, Command::SetMicMuted(_) | Command::SetCamMuted(_)));
    muted
}

/// The commands set aside first, then new ones.
async fn next_command(
    early: &mut VecDeque<Command>,
    commands: &mut mpsc::UnboundedReceiver<Command>,
) -> Option<Command> {
    match early.pop_front() {
        Some(command) => Some(command),
        None => commands.recv().await,
    }
}

pub async fn run_call(
    mut cfg: CallConfig,
    draw: DrawParticipant,
    video_input: LocalVideoInput,
    screen_input: LocalVideoInput,
    status: Arc<Mutex<CallStatus>>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    mut stop: oneshot::Receiver<()>,
) {
    let set_state = {
        let status = status.clone();
        move |state: &str, text: String, active: bool| {
            log::info!("[{state}] {text}");
            let mut s = status.lock();
            s.state = state.to_string();
            s.text = text;
            s.active = active;
        }
    };

    {
        let mut s = status.lock();
        s.path = match cfg.path {
            Path::Relay => "relay".into(),
            Path::Routed => "routed".into(),
        };
    }

    set_state("connecting", format!("Connecting to {}", cfg.url), true);

    let mut options = RoomOptions::default();
    options.auto_subscribe = cfg.path == Path::Routed;
    let connected = tokio::select! {
        r = Room::connect(&cfg.url, &cfg.token, options) => r,
        _ = &mut stop => {
            video_input.set_source(None, true);
            return set_state("ended", "Left the call".into(), false);
        }
    };
    let (room, mut events) = match connected {
        Ok(r) => r,
        Err(e) => {
            video_input.set_source(None, true);
            return set_state("ended", format!("Could not connect: {e}"), false);
        }
    };

    let room_name = room.name();
    let can_publish = room
        .local_participant()
        .permission()
        .is_some_and(|p| p.can_publish);
    {
        let mut s = status.lock();
        s.room_name = room_name.clone();
        s.can_publish = can_publish;
    }
    set_state("connected", format!("In room \"{room_name}\""), true);

    let mut mic_muted = cfg.initial_mic_muted;
    let mut cam_muted = cfg.initial_cam_muted;
    // What the user pressed while connecting counts before anything is published
    let mut early_commands = VecDeque::new();
    while let Ok(command) = commands.try_recv() {
        early_commands.push_back(command);
    }
    (mic_muted, cam_muted) = take_early_mute_state(&mut early_commands, mic_muted, cam_muted);
    {
        let mut s = status.lock();
        s.mic_muted = mic_muted;
        s.cam_muted = cam_muted;
    }

    // Publish local media when allowed.
    let (mut local, warn) =
        publish_local_media(&room, &cfg, &video_input, mic_muted, cam_muted).await;
    if let Some(w) = warn {
        set_state("connected", w, true);
    }

    // In Relay mode auto_subscribe is off so SFU video stays unsubscribed,
    // but we still want remote audio tracks to play out via PlatformAudio.
    if cfg.path == Path::Relay {
        for participant in room.remote_participants().values() {
            for publication in participant.track_publications().values() {
                if publication.kind() == TrackKind::Audio {
                    publication.set_subscribed(true);
                }
            }
        }
    }

    // Relay subscriber for peer-to-peer AV2 receive (backward compatible with Workbench).
    let relay_sub = if cfg.path == Path::Relay {
        let notice = set_state.clone();
        let ended = set_state.clone();
        let draw_relay = draw.clone();
        let sink = Sink {
            frame: Arc::new(move |picture| draw_relay("relay", picture, 0)),
            ended: Arc::new(move || ended("connected", "Relay video ended".into(), true)),
            decode: true,
            own_video: false,
        };
        let me = room.local_participant();
        let notify = Arc::new(move |text| notice("connected", text, true));
        Some(if cfg.url.contains(&format!("//{EMULATOR_HOST}:")) {
            Subscriber::start(me, String::new(), FromEmulator, sink, notify)
        } else {
            Subscriber::start(me, String::new(), Direct, sink, notify)
        })
    } else {
        None
    };
    let inbox = relay_sub.as_ref().map(Subscriber::inbox);
    let mut relay_before: Option<InSample> = None;

    let mut remotes: HashMap<String, RemoteVideoEntry> = HashMap::new();
    let mut desired_visible: Option<HashSet<String>> = None;
    let mut active_screen_share: Option<(u32, u32, u32)> = None;
    let mut screen_share_attempt = 0;
    let mut next_join_seq: u64 = 1;
    let mut speaker_tracker = layout::ActiveSpeakerTracker::default();
    let mut announced_encoder: (String, String) = (String::new(), String::new());
    let mut tick = tokio::time::interval(Duration::from_secs(1));

    let sync_status_routed = |remotes: &HashMap<String, RemoteVideoEntry>,
                              tracker: &layout::ActiveSpeakerTracker| {
        let mut s = status.lock();
        s.active_speaker_id = tracker.current().map(str::to_string);
        s.participants = build_routed_participants(remotes);
    };

    let end = loop {
        tokio::select! {
            _ = &mut stop => break "Left the call".to_string(),
            cmd = next_command(&mut early_commands, &mut commands) => match cmd {
                Some(Command::Stop) => break "Left the call".to_string(),
                Some(Command::SetMicMuted(m)) => {
                    mic_muted = m;
                    if let Some(track) = &local.audio_track {
                        if m { track.mute(); } else { track.unmute(); }
                    }
                    status.lock().mic_muted = m;
                }
                Some(Command::SetCamMuted(m)) => {
                    cam_muted = m;
                    video_input.set_muted(m);
                    if let Some(track) = &local.video_track {
                        if m { track.mute(); } else { track.unmute(); }
                    }
                    status.lock().cam_muted = m;
                }
                Some(Command::SetVisibleParticipants(ids)) => {
                    if cfg.path == Path::Routed {
                        let visible_set: HashSet<String> = ids.into_iter().collect();
                        for (pid, entry) in remotes.iter_mut() {
                            let want = visible_set.contains(pid);
                            if entry.visible != want {
                                entry.visible = want;
                                entry.publication.set_enabled(want);
                            }
                        }
                        desired_visible = Some(visible_set);
                    }
                }
                Some(Command::StartScreenShare { width, height, fps }) => {
                    screen_share_attempt += 1;
                    unpublish_screen_share(&room, &screen_input, &mut local).await;
                    match publish_screen_share(&room, &cfg, &screen_input, width, height, fps).await {
                        Ok((track, sid)) => {
                            local.screen_track = Some(track);
                            local.screen_sid = Some(sid);
                            active_screen_share = Some((width, height, fps));
                            status.lock().screen_sharing = true;
                            set_state("connected", "Sharing screen".into(), true);
                        }
                        Err(err) => {
                            active_screen_share = None;
                            let mut s = status.lock();
                            s.screen_sharing = false;
                            s.screen_share_failure = Some(ScreenShareFailure {
                                attempt: screen_share_attempt,
                                reason: err.clone(),
                            });
                            drop(s);
                            log::warn!("{err}");
                            set_state("connected", err, true);
                        }
                    }
                }
                Some(Command::StopScreenShare) => {
                    unpublish_screen_share(&room, &screen_input, &mut local).await;
                    active_screen_share = None;
                    status.lock().screen_sharing = false;
                }
                Some(Command::ApplyConfig(mut new_cfg)) => {
                    let connected_path = cfg.path;
                    let path_changed = new_cfg.path != connected_path;
                    if path_changed {
                        log::warn!(
                            "Ignoring live path change ({:?} -> {:?}); reconnect to switch path",
                            connected_path,
                            new_cfg.path
                        );
                        new_cfg.path = connected_path;
                    }
                    let prev_share = if local.screen_track.is_some() {
                        active_screen_share
                    } else {
                        None
                    };
                    cfg = *new_cfg;
                    video_input.set_source(None, true);
                    screen_input.set_source(None, true);
                    unpublish_local_media(&room, local).await;
                    let (mut next, mut warn) =
                        publish_local_media(&room, &cfg, &video_input, mic_muted, cam_muted).await;
                    if path_changed {
                        warn.get_or_insert_with(|| {
                            "Reconnect to switch between Relay and Routed".into()
                        });
                    }
                    if let Some((sw, sh, sfps)) = prev_share {
                        match publish_screen_share(&room, &cfg, &screen_input, sw, sh, sfps).await {
                            Ok((track, sid)) => {
                                next.screen_track = Some(track);
                                next.screen_sid = Some(sid);
                                active_screen_share = Some((sw, sh, sfps));
                                status.lock().screen_sharing = true;
                            }
                            Err(err) => {
                                active_screen_share = None;
                                let mut s = status.lock();
                                s.screen_sharing = false;
                                s.screen_share_failure = Some(ScreenShareFailure {
                                    attempt: screen_share_attempt,
                                    reason: err.clone(),
                                });
                                drop(s);
                                warn.get_or_insert_with(|| err.clone());
                                log::warn!("republish screen share failed: {err}");
                            }
                        }
                    }
                    local = next;
                    announced_encoder = (String::new(), String::new());
                    if let Some(w) = warn {
                        set_state("connected", w, true);
                    } else {
                        set_state("connected", format!("Updated stream to {}", cfg.codec.to_uppercase()), true);
                    }
                }
                None => break "Command channel closed".to_string(),
            },
            event = events.recv() => {
                if let Some(ev) = &event {
                    if let Some(inbox) = &inbox {
                        inbox.event(ev);
                    }
                }
                match event {
                Some(RoomEvent::Disconnected { reason }) => {
                    break format!("Disconnected ({reason:?})");
                }
                Some(RoomEvent::Reconnecting) => {
                    set_state("reconnecting", "Reconnecting…".into(), true);
                }
                Some(RoomEvent::Reconnected) => {
                    set_state("connected", format!("Reconnected to \"{room_name}\""), true);
                }
                Some(RoomEvent::TrackPublished { publication, .. }) if cfg.path == Path::Relay => {
                    if publication.kind() == TrackKind::Audio {
                        publication.set_subscribed(true);
                    }
                }
                Some(RoomEvent::TrackSubscribed {
                    track: RemoteTrack::Video(video), publication, participant,
                }) if cfg.path == Path::Routed => {
                    let pid = participant.identity().to_string();
                    let pname = {
                        let n = participant.name();
                        if n.is_empty() { pid.clone() } else { n }
                    };
                    let is_screenshare = publication.source() == TrackSource::Screenshare;
                    let tile_id = if is_screenshare {
                        format!("{pid}#screen")
                    } else {
                        pid.clone()
                    };
                    let tile_name = if is_screenshare {
                        format!("{pname}'s screen")
                    } else {
                        pname
                    };
                    let attrs = participant.attributes();
                    let remote_codec_attr = attrs.get(ATTR_CODEC).cloned().unwrap_or_default();
                    let remote_encoder_attr = attrs.get(ATTR_ENCODER).cloned().unwrap_or_default();
                    let mut has_audio_pub = false;
                    let mut all_audio_muted = true;
                    for pub_item in participant.track_publications().values() {
                        if pub_item.kind() == TrackKind::Audio {
                            has_audio_pub = true;
                            if !pub_item.is_muted() {
                                all_audio_muted = false;
                            }
                        }
                    }
                    let audio_muted = has_audio_pub && all_audio_muted;

                    let prev_seq = if let Some(old) = remotes.remove(&tile_id) {
                        old.consumer.abort();
                        let _ = old.consumer.await;
                        Some(old.joined_seq)
                    } else {
                        None
                    };
                    let joined_seq = prev_seq.unwrap_or_else(|| {
                        let s = next_join_seq;
                        next_join_seq += 1;
                        s
                    });
                    let visible = desired_visible
                        .as_ref()
                        .is_none_or(|set| set.contains(&tile_id));
                    if !visible {
                        publication.set_enabled(false);
                    }
                    let mut stream = NativeVideoStream::new(video.rtc_track());
                    let draw_p = draw.clone();
                    let tid_draw = tile_id.clone();
                    let sideways = Arc::new(AtomicBool::new(false));
                    let sideways_draw = sideways.clone();
                    let consumer = tokio::spawn(async move {
                        while let Some(frame) = stream.next().await {
                            let rotation = frame.rotation as i32;
                            sideways_draw.store(rotation % 180 != 0, Ordering::Relaxed);
                            draw_p(&tid_draw, &*frame.buffer, rotation);
                        }
                    });
                    let video_muted = publication.is_muted();
                    remotes.insert(tile_id, RemoteVideoEntry {
                        sid: publication.sid(),
                        participant_id: pid,
                        name: tile_name,
                        is_screenshare,
                        joined_seq,
                        publication,
                        track: video,
                        consumer,
                        sideways,
                        before: None,
                        stats: InboundStats::default(),
                        video_muted,
                        audio_muted,
                        is_speaking: false,
                        visible,
                        remote_codec_attr,
                        remote_encoder_attr,
                    });
                    sync_status_routed(&remotes, &speaker_tracker);
                }
                Some(RoomEvent::TrackUnsubscribed { publication, .. }) if cfg.path == Path::Routed => {
                    let target_tid = remotes
                        .iter()
                        .find(|(_, e)| e.sid == publication.sid())
                        .map(|(tid, _)| tid.clone());
                    if let Some(tid) = target_tid {
                        if let Some(old) = remotes.remove(&tid) {
                            old.consumer.abort();
                            let _ = old.consumer.await;
                        }
                        speaker_tracker.remove(&tid);
                        sync_status_routed(&remotes, &speaker_tracker);
                    }
                }
                Some(RoomEvent::ParticipantDisconnected(participant)) => {
                    let pid = participant.identity().to_string();
                    let doomed: Vec<String> = remotes
                        .iter()
                        .filter(|(_, e)| e.participant_id == pid)
                        .map(|(tid, _)| tid.clone())
                        .collect();
                    for tid in doomed {
                        if let Some(old) = remotes.remove(&tid) {
                            old.consumer.abort();
                            let _ = old.consumer.await;
                        }
                        speaker_tracker.remove(&tid);
                    }
                    if cfg.path == Path::Routed {
                        sync_status_routed(&remotes, &speaker_tracker);
                    }
                }
                Some(RoomEvent::ActiveSpeakersChanged { speakers }) => {
                    if cfg.path == Path::Routed {
                        let local_id = room.local_participant().identity();
                        let mut speaking_pids: HashSet<String> = HashSet::new();
                        let mut candidates: Vec<(String, f32)> = Vec::new();
                        for sp in &speakers {
                            let id = sp.identity();
                            if id == local_id {
                                continue;
                            }
                            let id_str = id.to_string();
                            let lvl = sp.audio_level().max(0.25);
                            if remotes.contains_key(&id_str) {
                                speaking_pids.insert(id_str.clone());
                                candidates.push((id_str, lvl));
                            }
                        }
                        let mut changed = false;
                        for entry in remotes.values_mut() {
                            let now_speaking = !entry.is_screenshare && speaking_pids.contains(&entry.participant_id);
                            if entry.is_speaking != now_speaking {
                                entry.is_speaking = now_speaking;
                                changed = true;
                            }
                        }
                        let cand_refs: Vec<(&str, f32)> =
                            candidates.iter().map(|(id, lvl)| (id.as_str(), *lvl)).collect();
                        if speaker_tracker.update(&cand_refs, Instant::now()) {
                            changed = true;
                        }
                        if changed {
                            sync_status_routed(&remotes, &speaker_tracker);
                        }
                    }
                }
                Some(RoomEvent::ParticipantAttributesChanged { participant, changed_attributes }) => {
                    let pid = participant.identity().to_string();
                    let mut touched = false;
                    for entry in remotes.values_mut() {
                        if entry.participant_id == pid {
                            if let Some(c) = changed_attributes.get(ATTR_CODEC) {
                                entry.remote_codec_attr = c.clone();
                                touched = true;
                            }
                            if let Some(e) = changed_attributes.get(ATTR_ENCODER) {
                                entry.remote_encoder_attr = e.clone();
                                touched = true;
                            }
                        }
                    }
                    if touched && cfg.path == Path::Routed {
                        sync_status_routed(&remotes, &speaker_tracker);
                    }
                }
                Some(RoomEvent::TrackMuted { publication, participant }) => {
                    let pid = participant.identity().to_string();
                    let is_audio = publication.kind() == TrackKind::Audio;
                    let mut touched = false;
                    for entry in remotes.values_mut() {
                        if entry.sid == publication.sid() {
                            entry.video_muted = true;
                            touched = true;
                        } else if is_audio && entry.participant_id == pid && !entry.is_screenshare {
                            entry.audio_muted = true;
                            touched = true;
                        }
                    }
                    if touched && cfg.path == Path::Routed {
                        sync_status_routed(&remotes, &speaker_tracker);
                    }
                }
                Some(RoomEvent::TrackUnmuted { publication, participant }) => {
                    let pid = participant.identity().to_string();
                    let is_audio = publication.kind() == TrackKind::Audio;
                    let mut touched = false;
                    for entry in remotes.values_mut() {
                        if entry.sid == publication.sid() {
                            entry.video_muted = false;
                            touched = true;
                        } else if is_audio && entry.participant_id == pid && !entry.is_screenshare {
                            entry.audio_muted = false;
                            touched = true;
                        }
                    }
                    if touched && cfg.path == Path::Routed {
                        sync_status_routed(&remotes, &speaker_tracker);
                    }
                }
                Some(_) => {}
                None => break "Connection ended".to_string(),
                }
            },
            _ = tick.tick() => {
                // Keep AV2 encoder threads on performance cores across encoder re-inits (e.g. rotation).
                if local.video_track.is_some() && parse_codec(&cfg.codec) == VideoCodec::AV2 {
                    cpu_affinity::pin_encoder_to_perf_cores();
                }

                // 1. Outbound stats
                let mut local_stats = OutboundStats::default();
                if let Some(track) = &local.video_track {
                    let report = track.get_stats().await.unwrap_or_default();
                    let pushed_total = video_input.frames_pushed();
                    if let Some((out, now, out_dt_ms, in_d, enc_d, drop_d)) =
                        read_outbound(&report, local.out_before.as_ref(), pushed_total)
                    {
                        let (cum_drop, cum_in) = (now.cum_dropped, now.cum_pushed);
                        local.out_before = Some(now);
                        local_stats = out;
                        log::info!(
                            "OUT {}/{} {}x{} {:.1}fps dt={:.1}ms delay={:.1}ms {:.2}Mbps in={} enc={} drop={} (tot_drop={}/{}) limit={}",
                            local_stats.codec,
                            local_stats.encoder,
                            local_stats.width,
                            local_stats.height,
                            local_stats.fps,
                            out_dt_ms,
                            local_stats.encode_ms,
                            local_stats.mbps,
                            in_d,
                            enc_d,
                            drop_d,
                            cum_drop,
                            cum_in,
                            local_stats.quality_limit
                        );
                        let key = (local_stats.codec.clone(), local_stats.encoder.clone());
                        if !key.0.is_empty() && key != announced_encoder {
                            announced_encoder = key.clone();
                            let mut attrs = HashMap::new();
                            attrs.insert(ATTR_CODEC.into(), key.0);
                            attrs.insert(ATTR_ENCODER.into(), key.1);
                            let _ = room.local_participant().set_attributes(attrs).await;
                        }
                    }
                }

                // 2. Inbound stats (Relay or per-participant Routed)
                let mut participants_out = Vec::new();
                let mut legacy_stats = InboundStats::default();
                if let Some(sub) = &relay_sub {
                    let report = sub.stats().await.unwrap_or_default();
                    if let Some((st, now)) = read_inbound(&report, relay_before.as_ref(), &cfg.device) {
                        relay_before = Some(now);
                        legacy_stats = st.clone();
                        participants_out.push(ParticipantStatus {
                            id: "relay".into(),
                            name: "Workbench (Relay)".into(),
                            has_video: st.width > 0 && st.height > 0,
                            video_muted: false,
                            audio_muted: false,
                            is_speaking: false,
                            is_screenshare: false,
                            joined_seq: 1,
                            remote_codec_attr: String::new(),
                            remote_encoder_attr: String::new(),
                            stats: st,
                        });
                    }
                } else {
                    let pids: Vec<String> = remotes.keys().cloned().collect();
                    for pid in pids {
                        let report = match remotes.get(&pid) {
                            Some(e) => e.track.get_stats().await.unwrap_or_default(),
                            None => continue,
                        };
                        if let Some(e) = remotes.get_mut(&pid) {
                            if let Some((st, now)) = read_inbound(&report, e.before.as_ref(), &cfg.device) {
                                e.before = Some(now);
                                e.stats = st;
                            }
                            if legacy_stats.width == 0 && e.stats.width > 0 {
                                legacy_stats = e.stats.clone();
                            }
                        }
                    }
                    participants_out = build_routed_participants(&remotes);
                }

                // 3. Keep Workbench Stats & Telemetry fed when receiving
                if legacy_stats.width > 0 {
                    let packet = DataPacket {
                        payload: serde_json::to_vec(&legacy_stats).unwrap_or_default(),
                        topic: Some(STATS_TOPIC.into()),
                        reliable: false,
                        destination_identities: Vec::new(),
                    };
                    if let Err(e) = room.local_participant().publish_data(packet).await {
                        log::debug!("sending viewer stats: {e}");
                    }
                }

                let mut s = status.lock();
                s.active_speaker_id = speaker_tracker.current().map(str::to_string);
                s.local_stats = local_stats;
                s.participants = participants_out;
                s.stats = legacy_stats;
            }
        }
    };

    video_input.set_source(None, true);
    screen_input.set_source(None, true);
    if let Some(sub) = relay_sub {
        sub.stop();
    }
    for (_, entry) in remotes {
        entry.consumer.abort();
        let _ = entry.consumer.await;
    }
    unpublish_local_media(&room, local).await;
    let _ = tokio::time::timeout(Duration::from_secs(3), room.close()).await;

    {
        let mut s = status.lock();
        s.screen_sharing = false;
        s.participants.clear();
        s.local_stats = OutboundStats::default();
        s.stats = InboundStats::default();
    }
    set_state("ended", end, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mute_pressed_while_connecting_counts_before_publishing() {
        let pressed = VecDeque::from([
            Command::SetMicMuted(true),
            Command::StopScreenShare,
            Command::SetCamMuted(true),
            Command::SetCamMuted(false),
        ]);
        assert_eq!(muted_after(&pressed, false, true), (true, false));
        assert_eq!(muted_after(&VecDeque::new(), true, false), (true, false));
    }

    #[test]
    fn folded_early_mutes_are_not_replayed() {
        let mut pressed = VecDeque::from([
            Command::SetMicMuted(false),
            Command::StopScreenShare,
            Command::SetCamMuted(false),
            Command::SetMicMuted(true),
            Command::SetCamMuted(true),
        ]);
        assert_eq!(
            take_early_mute_state(&mut pressed, true, true),
            (true, true)
        );
        assert_eq!(pressed.len(), 1);
        assert!(matches!(pressed[0], Command::StopScreenShare));
    }

    #[test]
    fn yuv_nv12_to_i420_and_mirror() {
        let (w, h) = (4, 2);
        let y = [10, 20, 30, 40, 50, 60, 70, 80];
        // Interleaved UV (pixel_stride=2)
        let uv = [100, 200, 110, 210];
        let u = &uv[0..];
        let v = &uv[1..];
        let plain = yuv_to_i420(w, h, &y, w, u, 4, 2, v, 4, 2, false).unwrap();
        let (py, pu, pv) = plain.data();
        assert_eq!(&py[..4], &[10, 20, 30, 40]);
        assert_eq!(&pu[..2], &[100, 110]);
        assert_eq!(&pv[..2], &[200, 210]);

        let mir = yuv_to_i420(w, h, &y, w, u, 4, 2, v, 4, 2, true).unwrap();
        let (my, mu, mv) = mir.data();
        assert_eq!(&my[..4], &[40, 30, 20, 10]);
        assert_eq!(&mu[..2], &[110, 100]);
        assert_eq!(&mv[..2], &[210, 200]);
    }

    /// Every rotation, with and without mirroring, against the pixel it must show.
    #[test]
    fn rotation_and_mirror_pick_the_right_pixels() {
        let (w, h) = (36usize, 20usize);
        let y: Vec<u8> = (0..w * h).map(|i| (i * 7 % 251) as u8).collect();
        let uv: Vec<u8> = (0..w * h / 2).map(|i| (i * 5 % 241) as u8).collect();
        for rot in [0, 90, 180, 270] {
            for mirror in [false, true] {
                let out = yuv_to_i420_transformed(
                    w,
                    h,
                    w,
                    h,
                    &y,
                    w,
                    &uv,
                    w,
                    2,
                    &uv[1..],
                    w,
                    2,
                    rot,
                    mirror,
                )
                .unwrap();
                let (ow, oh) = if rot % 180 == 90 { (h, w) } else { (w, h) };
                assert_eq!((out.width() as usize, out.height() as usize), (ow, oh));
                let source = |x: usize, y: usize, ow: usize, oh: usize| {
                    let x = if mirror { ow - 1 - x } else { x };
                    match rot {
                        90 => (y, ow - 1 - x),
                        180 => (ow - 1 - x, oh - 1 - y),
                        270 => (oh - 1 - y, x),
                        _ => (x, y),
                    }
                };
                let (sy, su, sv) = out.strides();
                let (oy, ou, ov) = out.data();
                for r in 0..oh {
                    for c in 0..ow {
                        let (sx, srow) = source(c, r, ow, oh);
                        assert_eq!(oy[r * sy as usize + c], y[srow * w + sx], "{rot} {mirror}");
                    }
                }
                for r in 0..oh / 2 {
                    for c in 0..ow / 2 {
                        let (sx, srow) = source(c, r, ow / 2, oh / 2);
                        let at = srow * w + sx * 2;
                        assert_eq!(ou[r * su as usize + c], uv[at], "{rot} {mirror}");
                        assert_eq!(ov[r * sv as usize + c], uv[at + 1], "{rot} {mirror}");
                    }
                }
            }
        }
    }

    #[test]
    fn nv12_downscale_fast_path_preserves_uniform_planes() {
        let (sw, sh, dw, dh) = (64usize, 36usize, 32usize, 18usize);
        let y = vec![140u8; sw * sh];
        let mut uv = vec![0u8; sw * (sh / 2)];
        for pair in uv.as_chunks_mut::<2>().0 {
            pair[0] = 90;
            pair[1] = 190;
        }
        let out = yuv_to_i420_transformed(
            sw,
            sh,
            dw,
            dh,
            &y,
            sw,
            &uv,
            sw,
            2,
            &uv[1..],
            sw,
            2,
            0,
            false,
        )
        .unwrap();
        assert_eq!((out.width() as usize, out.height() as usize), (dw, dh));
        let (sy, su, sv) = out.strides();
        let (oy, ou, ov) = out.data();
        for r in 0..dh {
            assert!(oy[r * sy as usize..r * sy as usize + dw]
                .iter()
                .all(|&p| p == 140));
        }
        for r in 0..dh / 2 {
            assert!(ou[r * su as usize..r * su as usize + dw / 2]
                .iter()
                .all(|&p| p == 90));
            assert!(ov[r * sv as usize..r * sv as usize + dw / 2]
                .iter()
                .all(|&p| p == 190));
        }
    }

    #[test]
    fn direct_nv12_copies_and_downscales_with_padded_strides() {
        let (sw, sh, dw, dh) = (64usize, 36usize, 32usize, 18usize);
        let (y_stride, uv_stride) = (80usize, 80usize);
        let mut y = vec![0xEEu8; y_stride * sh];
        for r in 0..sh {
            y[r * y_stride..r * y_stride + sw].fill(140);
        }
        let mut uv = vec![0xDDu8; uv_stride * (sh / 2)];
        for r in 0..sh / 2 {
            for c in 0..sw / 2 {
                uv[r * uv_stride + c * 2] = 90;
                uv[r * uv_stride + c * 2 + 1] = 190;
            }
        }

        // 1:1 padded copy stays NV12
        let same = try_nv12_direct(
            sw,
            sh,
            sw,
            sh,
            &y,
            y_stride,
            &uv,
            uv_stride,
            2,
            &uv[1..],
            uv_stride,
            2,
            0,
            false,
        )
        .unwrap();
        assert_eq!((same.width() as usize, same.height() as usize), (sw, sh));
        let (sy, suv) = same.strides();
        let (oy, ouv) = same.data();
        for r in 0..sh {
            assert!(oy[r * sy as usize..r * sy as usize + sw]
                .iter()
                .all(|&p| p == 140));
        }
        for r in 0..sh / 2 {
            for pair in ouv[r * suv as usize..r * suv as usize + sw]
                .as_chunks::<2>()
                .0
            {
                assert_eq!(pair, &[90, 190]);
            }
        }

        // Downscale stays NV12 in a single NV12Scale pass
        let scaled = try_nv12_direct(
            sw,
            sh,
            dw,
            dh,
            &y,
            y_stride,
            &uv,
            uv_stride,
            2,
            &uv[1..],
            uv_stride,
            2,
            0,
            false,
        )
        .unwrap();
        assert_eq!(
            (scaled.width() as usize, scaled.height() as usize),
            (dw, dh)
        );
        let (sy, suv) = scaled.strides();
        let (oy, ouv) = scaled.data();
        for r in 0..dh {
            assert!(oy[r * sy as usize..r * sy as usize + dw]
                .iter()
                .all(|&p| p == 140));
        }
        for r in 0..dh / 2 {
            for pair in ouv[r * suv as usize..r * suv as usize + dw]
                .as_chunks::<2>()
                .0
            {
                assert_eq!(pair, &[90, 190]);
            }
        }

        // Rotation or mirroring falls back to None (handled by yuv_to_i420_transformed)
        assert!(try_nv12_direct(
            sw,
            sh,
            sw,
            sh,
            &y,
            y_stride,
            &uv,
            uv_stride,
            2,
            &uv[1..],
            uv_stride,
            2,
            90,
            false,
        )
        .is_none());
        assert!(try_nv12_direct(
            sw,
            sh,
            sw,
            sh,
            &y,
            y_stride,
            &uv,
            uv_stride,
            2,
            &uv[1..],
            uv_stride,
            2,
            0,
            true,
        )
        .is_none());
    }

    #[test]
    fn packed_rgb_to_i420_converts_bgra_and_rgba_with_padded_stride() {
        let (w, h, stride) = (16usize, 8usize, 80usize);
        // Pure red in BGRA = [0, 0, 255, 255]; pure red in RGBA = [255, 0, 0, 255]
        let mut bgra = vec![0u8; stride * h];
        let mut rgba = vec![0u8; stride * h];
        for r in 0..h {
            for c in 0..w {
                let off = r * stride + c * 4;
                bgra[off..off + 4].copy_from_slice(&[0, 0, 255, 255]);
                rgba[off..off + 4].copy_from_slice(&[255, 0, 0, 255]);
            }
        }
        let from_bgra = packed_rgb_to_i420(w, h, &bgra, stride, true).unwrap();
        let from_rgba = packed_rgb_to_i420(w, h, &rgba, stride, false).unwrap();
        assert_eq!(
            (from_bgra.width(), from_bgra.height()),
            (w as u32, h as u32)
        );
        assert_eq!(from_bgra.data().0[0], from_rgba.data().0[0]);
        assert_eq!(from_bgra.data().1[0], from_rgba.data().1[0]);
        assert_eq!(from_bgra.data().2[0], from_rgba.data().2[0]);
        // Red in BT.601 limited range: Y ~ 81, U ~ 90, V ~ 240
        assert!((70..=95).contains(&from_rgba.data().0[0]));
        assert!(from_rgba.data().2[0] > 210);
    }

    #[test]
    fn call_config_defaults_are_sane() {
        let cfg: CallConfig =
            serde_json::from_str(r#"{"url":"ws://127.0.0.1:17980","token":"t","device":"test"}"#)
                .unwrap();
        assert_eq!(cfg.path, Path::Routed);
        assert_eq!(cfg.av2_preset, 13);
        assert_eq!((cfg.width, cfg.height, cfg.fps), (640, 360, 30));
        assert!(cfg.publish_video && cfg.publish_audio);
    }
}

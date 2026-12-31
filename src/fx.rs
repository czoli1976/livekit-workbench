//! PulseFX Native effects configuration and asset discovery for Workbench.
//!
//! Model weights are always loaded from disk (never embedded) so GPL-3.0 RVM
//! weights are never compiled into the Workbench binary.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use pulsefx_livekit::{
    AppleVisionQuality, BackgroundMode, Dfn3Params, SegmentationEngine, VideoFxSettings,
};

pub const VIDEO_MODELS: &[(&str, &str)] = &[
    (
        "mediapipe-landscape",
        "MediaPipe 256×144 (fast, Apache-2.0)",
    ),
    ("mediapipe", "MediaPipe 256×256 (Apache-2.0)"),
    ("pp-humanseg-v2", "PP-HumanSegV2 256×144"),
    ("modnet", "MODNet 512×288"),
    ("rvm", "RVM MobileNetV3 fp16 (GPL-3.0 weights)"),
];

static NEXT_IMG_VERSION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq)]
pub enum VideoFxBg {
    Off,
    BlurLow,
    BlurHigh,
    Color([f32; 3]),
    Image(PathBuf),
}

pub fn video_model_filename(id: &str) -> Option<&'static str> {
    match id {
        "mediapipe-landscape" => Some("mediapipe_selfie_landscape.nnef.tgz"),
        "mediapipe" => Some("mediapipe_selfie_256.nnef.tgz"),
        "pp-humanseg-v2" => Some("pp_humanseg_v2.nnef.tgz"),
        "modnet" => Some("modnet_webcam.nnef.tgz"),
        "rvm" => Some("rvm_mobilenetv3_fp16.nnef.tgz"),
        _ => None,
    }
}

impl VideoFxBg {
    pub fn label(&self) -> &'static str {
        match self {
            VideoFxBg::Off => "Off",
            VideoFxBg::BlurLow => "Blur (low)",
            VideoFxBg::BlurHigh => "Blur (high)",
            VideoFxBg::Color(_) => "Solid colour",
            VideoFxBg::Image(_) => "Image",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct VideoFxConfig {
    pub enabled: bool,
    pub engine: SegmentationEngine,
    pub model_id: String,
    pub rvm_ratio: Option<f32>,
    pub bg: VideoFxBg,
    pub refine: bool,
    pub harmonize: f32,
    pub weights_dir: Option<PathBuf>,
}

impl VideoFxConfig {
    pub fn is_requested(&self) -> bool {
        self.enabled && !matches!(self.bg, VideoFxBg::Off)
    }

    pub fn has_model_weights(&self, model_id: &str) -> bool {
        match (&self.weights_dir, video_model_filename(model_id)) {
            (Some(dir), Some(file)) => dir.join(file).exists(),
            _ => false,
        }
    }
}

/// Enable joint bilateral edge refinement by default for low-resolution masks.
pub fn default_refine_for(engine: SegmentationEngine, model_id: &str) -> bool {
    match engine {
        SegmentationEngine::AppleVision { quality } => {
            matches!(quality, AppleVisionQuality::Fast)
        }
        SegmentationEngine::TractWgpu => matches!(
            model_id,
            "mediapipe-landscape" | "mediapipe" | "pp-humanseg-v2" | "selfie-multiclass"
        ),
    }
}

impl Default for VideoFxConfig {
    fn default() -> Self {
        let engine = SegmentationEngine::TractWgpu;
        let model_id = "mediapipe-landscape".to_string();
        let refine = default_refine_for(engine, &model_id);
        Self {
            enabled: false,
            engine,
            model_id,
            rvm_ratio: None,
            bg: VideoFxBg::BlurLow,
            refine,
            harmonize: 0.0,
            weights_dir: default_weights_dir(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioFxConfig {
    pub dfn3_enabled: bool,
    pub atten_lim_db: f32,
    pub post_filter_beta: f32,
    pub weights_dir: Option<PathBuf>,
}

impl Default for AudioFxConfig {
    fn default() -> Self {
        let base = default_weights_dir();
        Self {
            dfn3_enabled: false,
            atten_lim_db: 100.0,
            post_filter_beta: 0.0,
            weights_dir: base.map(|p| p.join("audio")),
        }
    }
}

impl AudioFxConfig {
    pub fn dfn3_params(&self) -> Dfn3Params {
        Dfn3Params {
            atten_lim_db: self.atten_lim_db,
            post_filter_beta: self.post_filter_beta,
            ..Default::default()
        }
    }

    pub fn has_dfn3_weights(&self) -> bool {
        self.weights_dir
            .as_ref()
            .is_some_and(|d| d.join("dfn3_enc.nnef.tgz").exists())
    }
}

pub fn default_weights_dir() -> Option<PathBuf> {
    if let Ok(env_dir) = std::env::var("PULSEFX_WEIGHTS_DIR") {
        let p = PathBuf::from(env_dir);
        if p.exists() {
            return Some(p);
        }
    }
    let candidates = [
        PathBuf::from("../pulsefx-sdk/web/samples/playground/weights"),
        PathBuf::from("pulsefx-sdk/web/samples/playground/weights"),
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../pulsefx-sdk/web/samples/playground/weights"),
    ];
    candidates.into_iter().find(|p| p.exists())
}

pub fn default_noisy_wav() -> Option<PathBuf> {
    let candidates = [
        PathBuf::from("../pulsefx-sdk/web/samples/playground/audio-samples/noisy-speech-48k.wav"),
        PathBuf::from("pulsefx-sdk/web/samples/playground/audio-samples/noisy-speech-48k.wav"),
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../pulsefx-sdk/web/samples/playground/audio-samples/noisy-speech-48k.wav"),
    ];
    candidates.into_iter().find(|p| p.exists())
}

pub fn default_bg_image() -> Option<PathBuf> {
    let candidates = [
        PathBuf::from("../pulsefx-sdk/web/samples/playground/backgrounds/library.jpg"),
        PathBuf::from("pulsefx-sdk/web/samples/playground/backgrounds/library.jpg"),
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../pulsefx-sdk/web/samples/playground/backgrounds/library.jpg"),
    ];
    candidates.into_iter().find(|p| p.exists())
}

pub fn to_pulsefx_video_settings(cfg: &VideoFxConfig) -> Result<VideoFxSettings, String> {
    if !cfg.is_requested() {
        return Ok(VideoFxSettings {
            enabled: false,
            engine: cfg.engine,
            model_id: cfg.model_id.clone(),
            background: BackgroundMode::None,
            refine: cfg.refine,
            harmonize: cfg.harmonize,
            rvm_ratio: cfg.rvm_ratio,
            orientation: 1,
        });
    }
    match cfg.engine {
        SegmentationEngine::TractWgpu => {
            let Some(dir) = &cfg.weights_dir else {
                return Err("PulseFX weights directory is not configured".into());
            };
            if let Some(file) = video_model_filename(&cfg.model_id) {
                let path = dir.join(file);
                if !path.exists() {
                    return Err(format!(
                        "model weights for \"{}\" not found at {}",
                        cfg.model_id,
                        path.display()
                    ));
                }
            }
        }
        SegmentationEngine::AppleVision { .. } => {
            if !pulsefx_livekit::apple_vision_supported() {
                return Err("Apple Vision segmentation is not supported on this platform".into());
            }
        }
    }
    let background = match &cfg.bg {
        VideoFxBg::Off => BackgroundMode::None,
        VideoFxBg::BlurLow => BackgroundMode::Blur { strength: 20.0 },
        VideoFxBg::BlurHigh => BackgroundMode::Blur { strength: 48.0 },
        VideoFxBg::Color(c) => BackgroundMode::Color(*c),
        VideoFxBg::Image(path) => {
            let img = image::open(path)
                .map_err(|e| format!("loading background image {}: {e}", path.display()))?
                .to_rgba8();
            let (width, height) = img.dimensions();
            BackgroundMode::Image {
                rgba: Arc::new(img.into_raw()),
                width,
                height,
                version: NEXT_IMG_VERSION.fetch_add(1, Ordering::Relaxed),
            }
        }
    };
    Ok(VideoFxSettings {
        enabled: true,
        engine: cfg.engine,
        model_id: cfg.model_id.clone(),
        background,
        refine: cfg.refine,
        harmonize: cfg.harmonize,
        rvm_ratio: cfg.rvm_ratio,
        orientation: 1,
    })
}

/// Load a WAV file as mono 48 kHz `i16` samples (mixing channels and doing simple
/// linear resampling when the input sample rate differs).
pub fn load_wav_mono_48k(path: &Path) -> Result<Vec<i16>, String> {
    let mut reader =
        hound::WavReader::open(path).map_err(|e| format!("open wav {}: {e}", path.display()))?;
    let spec = reader.spec();
    if spec.sample_rate == 0 {
        return Err(format!("wav {} has invalid sample rate 0", path.display()));
    }
    let ch = spec.channels.max(1) as usize;
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => {
            if spec.bits_per_sample == 0 || spec.bits_per_sample > 32 {
                return Err(format!(
                    "wav {} has unsupported bit depth {}",
                    path.display(),
                    spec.bits_per_sample
                ));
            }
            let scale = 2f32.powi(i32::from(spec.bits_per_sample) - 1);
            reader
                .samples::<i32>()
                .map(|s| s.unwrap_or(0) as f32 / scale)
                .collect()
        }
        hound::SampleFormat::Float => reader.samples::<f32>().map(|s| s.unwrap_or(0.0)).collect(),
    };
    let mono: Vec<f32> = raw
        .chunks_exact(ch)
        .map(|frame| frame.iter().sum::<f32>() / ch as f32)
        .collect();
    if mono.is_empty() {
        return Err(format!("wav {} contains no samples", path.display()));
    }
    let out_f32 = if spec.sample_rate == 48_000 {
        mono
    } else {
        let ratio = spec.sample_rate as f64 / 48_000.0;
        let out_len = ((mono.len() as f64) / ratio).round() as usize;
        if out_len == 0 {
            return Err(format!(
                "wav {} is too short after resampling to 48 kHz",
                path.display()
            ));
        }
        (0..out_len)
            .map(|i| {
                let pos = i as f64 * ratio;
                let idx = (pos as usize).min(mono.len() - 1);
                let next = (idx + 1).min(mono.len() - 1);
                let frac = (pos - idx as f64) as f32;
                mono[idx] * (1.0 - frac) + mono[next] * frac
            })
            .collect()
    };
    Ok(out_f32
        .into_iter()
        .map(|s| (s * 32768.0).clamp(-32768.0, 32767.0) as i16)
        .collect())
}

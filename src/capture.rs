//! Video sources: cameras (through nokhwa) and two synthetic generators.
//!
//! Every source produces I420 frames at the requested rate and hands them to a
//! callback; the session scales them to the publish size and feeds the SDK.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use livekit::webrtc::native::yuv_helper;
use livekit::webrtc::video_frame::{I420Buffer, NV12Buffer, VideoBuffer};

/// A captured video frame kept in its native planar/biplanar/IOSurface format to avoid
/// unnecessary conversions before inference and encoding.
pub enum CapturedFrame {
    I420(I420Buffer),
    Nv12(NV12Buffer),
    #[cfg(target_os = "macos")]
    Native(livekit::webrtc::video_frame::native::NativeBuffer),
}

impl CapturedFrame {
    pub fn width(&self) -> u32 {
        match self {
            CapturedFrame::I420(b) => b.width(),
            CapturedFrame::Nv12(b) => b.width(),
            #[cfg(target_os = "macos")]
            CapturedFrame::Native(b) => b.width(),
        }
    }

    pub fn height(&self) -> u32 {
        match self {
            CapturedFrame::I420(b) => b.height(),
            CapturedFrame::Nv12(b) => b.height(),
            #[cfg(target_os = "macos")]
            CapturedFrame::Native(b) => b.height(),
        }
    }

    pub fn scale(self, width: u32, height: u32) -> Self {
        match self {
            CapturedFrame::I420(mut b) => CapturedFrame::I420(b.scale(width as i32, height as i32)),
            CapturedFrame::Nv12(mut b) => CapturedFrame::Nv12(b.scale(width as i32, height as i32)),
            #[cfg(target_os = "macos")]
            CapturedFrame::Native(b) => {
                use livekit::webrtc::video_frame::native::VideoFrameBufferExt;
                let mut i420 = b.to_i420();
                CapturedFrame::I420(i420.scale(width as i32, height as i32))
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SourceKind {
    /// Index into the camera list.
    Camera(u32),
    /// A texture that scrolls sideways: cheap to encode, needs little bitrate.
    Pattern,
    /// The pattern plus grain that changes every frame: needs a realistic bitrate.
    Detail,
    /// A display or window. On macOS and Wayland the system picker asks which.
    Screen,
}

impl SourceKind {
    pub fn label(&self) -> String {
        match self {
            SourceKind::Camera(i) => format!("camera {i}"),
            SourceKind::Pattern => "synthetic pattern".into(),
            SourceKind::Detail => "synthetic detailed motion".into(),
            SourceKind::Screen => "screen".into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct CameraDesc {
    pub index: u32,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CameraFormat {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// What the capture side actually got (it can differ from what was asked).
#[derive(Clone, Debug, Default)]
pub struct CaptureInfo {
    pub width: u32,
    pub height: u32,
    pub note: String,
}

/// Ask the OS for camera access (macOS shows its permission prompt here).
pub fn init_camera_access() {
    #[cfg(target_os = "macos")]
    nokhwa::nokhwa_initialize(|granted| {
        if !granted {
            log::warn!("camera access was not granted; synthetic sources still work");
        }
    });
}

pub fn list_cameras() -> Result<Vec<CameraDesc>> {
    use nokhwa::utils::{ApiBackend, CameraIndex};
    let cams = nokhwa::query(ApiBackend::Auto).map_err(|e| anyhow!("{e}"))?;
    let names: Vec<String> = cams.iter().map(|c| c.human_name()).collect();
    // Not when a camera is opening: that can take a while, and the window waits
    if let Some(mut known) = CAMERA_FORMATS.try_lock() {
        if known.0 != names {
            *known = (names, HashMap::new());
        }
    }
    Ok(cams
        .iter()
        .enumerate()
        .map(|(i, c)| CameraDesc {
            index: match c.index() {
                CameraIndex::Index(n) => *n,
                _ => i as u32,
            },
            name: c.human_name(),
        })
        .collect())
}

/// The names of the cameras, and the formats of those opened so far. Locked
/// while a camera opens: nokhwa can only list the formats of a camera by opening
/// it, which changes the size of one that is already running.
type KnownFormats = (Vec<String>, HashMap<u32, Vec<CameraFormat>>);
static CAMERA_FORMATS: std::sync::LazyLock<parking_lot::Mutex<KnownFormats>> =
    std::sync::LazyLock::new(Default::default);

/// Formats the camera advertises, 16:9 first, then by size, one entry per size
/// and rate.
pub fn camera_formats(index: u32) -> Result<Vec<CameraFormat>> {
    camera_access()?;
    let mut known = CAMERA_FORMATS.lock();
    if let Some(f) = known.1.get(&index) {
        return Ok(f.clone());
    }
    // Opening the camera to list its formats would change the running preview.
    // An empty list is not kept: the next call tries again.
    #[cfg(target_os = "macos")]
    if let Ok(mut out) = camera_id(index).and_then(|id| crate::mac_camera::formats(&id)) {
        sort_formats(&mut out);
        if !out.is_empty() {
            known.1.insert(index, out.clone());
        }
        return Ok(out);
    }
    use nokhwa::pixel_format::RgbAFormat;
    use nokhwa::utils::{CameraIndex, RequestedFormat, RequestedFormatType};
    let mut cam = nokhwa::Camera::new(
        CameraIndex::Index(index),
        RequestedFormat::new::<RgbAFormat>(RequestedFormatType::AbsoluteHighestResolution),
    )
    .map_err(|e| anyhow!("{e}"))?;
    let out = distinct(&native_formats(&mut cam)?);
    // An empty list is a failed query. Keeping it would hide the formats
    // until the camera names change.
    if !out.is_empty() {
        known.1.insert(index, out.clone());
    }
    Ok(out)
}

/// The formats with their pixel formats.
#[cfg(not(target_os = "macos"))]
fn native_formats(cam: &mut nokhwa::Camera) -> Result<Vec<nokhwa::utils::CameraFormat>> {
    cam.compatible_camera_formats().map_err(|e| anyhow!("{e}"))
}

/// nokhwa's AVFoundation list for one pixel format holds those of all the others
/// instead, so it is empty for a camera with a single one, as in a MacBook. Two
/// lists together have all of them. The pixel format does not matter here:
/// AVFoundation picks the format by its size and rate.
#[cfg(target_os = "macos")]
fn native_formats(cam: &mut nokhwa::Camera) -> Result<Vec<nokhwa::utils::CameraFormat>> {
    use nokhwa::utils::{CameraFormat as NkFormat, FrameFormat};
    let mut out = Vec::new();
    for ff in [FrameFormat::NV12, FrameFormat::YUYV] {
        for (size, rates) in cam
            .compatible_list_by_resolution(ff)
            .map_err(|e| anyhow!("{e}"))?
        {
            // The list also has the lowest rate of a range, which nokhwa cannot set
            let top = rates.iter().copied().max().unwrap_or(0);
            out.extend(
                rates
                    .into_iter()
                    .filter(|&r| r == top || r >= 24)
                    .map(|r| NkFormat::new(size, FrameFormat::YUYV, r)),
            );
        }
    }
    Ok(out)
}

fn distinct(formats: &[nokhwa::utils::CameraFormat]) -> Vec<CameraFormat> {
    let mut out: Vec<CameraFormat> = formats
        .iter()
        .map(|f| CameraFormat {
            width: f.width(),
            height: f.height(),
            fps: f.frame_rate(),
        })
        .collect();
    sort_formats(&mut out);
    out
}

fn sort_formats(out: &mut Vec<CameraFormat>) {
    // The usual shape for a call first, then other landscape sizes
    out.sort_by_key(|f| {
        let wide = f.width * 9 == f.height * 16;
        std::cmp::Reverse((wide, f.width > f.height, f.width * f.height, f.fps))
    });
    out.dedup();
}

/// The offered format nearest to the wanted one: size first, then rate.
fn nearest(formats: &[CameraFormat], want: CameraFormat) -> Option<CameraFormat> {
    formats.iter().copied().min_by_key(|f| {
        (
            f.width.abs_diff(want.width) + f.height.abs_diff(want.height),
            f.fps.abs_diff(want.fps),
        )
    })
}

/// Show a camera without its pictures, see `mac_camera`.
#[cfg(target_os = "macos")]
pub fn show_camera(
    index: u32,
    want: CameraFormat,
    stop: &AtomicBool,
    on_info: impl FnOnce(CaptureInfo),
    alive: impl FnMut(),
) -> Result<()> {
    camera_access()?;
    let id = camera_id(index)?;
    let offered = crate::mac_camera::formats(&id)?;
    let want = nearest(&offered, want).unwrap_or(want);
    let started = |f: CameraFormat| {
        on_info(CaptureInfo {
            width: f.width,
            height: f.height,
            note: format!("camera · preview by macOS · {} fps", f.fps),
        })
    };
    crate::mac_camera::run(&id, want, stop, started, alive)
}

#[cfg(target_os = "macos")]
fn camera_id(index: u32) -> Result<String> {
    use nokhwa::utils::{ApiBackend, CameraIndex};
    let cameras = nokhwa::query(ApiBackend::Auto).map_err(|e| anyhow!("{e}"))?;
    cameras
        .iter()
        .find(|c| *c.index() == CameraIndex::Index(index))
        .map(|c| c.misc())
        .ok_or_else(|| anyhow!("the camera is not connected"))
}

/// Run a source until `stop` is set. `on_frame` receives each captured frame.
pub fn run(
    source: &SourceKind,
    width: u32,
    height: u32,
    fps: u32,
    stop: &AtomicBool,
    on_info: impl FnOnce(CaptureInfo),
    on_frame: impl FnMut(CapturedFrame),
) -> Result<()> {
    match source {
        SourceKind::Camera(index) => {
            run_camera(*index, width, height, fps, stop, on_info, on_frame)
        }
        SourceKind::Screen => run_screen(width, height, fps, stop, on_info, on_frame),
        SourceKind::Pattern | SourceKind::Detail => {
            let detail = *source == SourceKind::Detail;
            on_info(CaptureInfo {
                width,
                height,
                note: source.label(),
            });
            run_synthetic(width, height, fps, detail, stop, on_frame);
            Ok(())
        }
    }
}

fn run_synthetic(
    width: u32,
    height: u32,
    fps: u32,
    detail: bool,
    stop: &AtomicBool,
    mut on_frame: impl FnMut(CapturedFrame),
) {
    // WB_CLIP=file.y4m: play a recorded clip in place of the synthetic picture (tests).
    let mut clip =
        std::env::var("WB_CLIP")
            .ok()
            .and_then(|path| match Clip::open(&path, width, height) {
                Ok(clip) => Some(clip),
                Err(e) => {
                    log::error!("WB_CLIP {path}: {e:#}");
                    None
                }
            });
    let mut gen = Synthetic::new(width, height, detail);
    let interval = Duration::from_secs_f64(1.0 / fps.max(1) as f64);
    let mut next = Instant::now();
    while !stop.load(Ordering::SeqCst) {
        on_frame(CapturedFrame::I420(match &mut clip {
            Some(clip) => clip.next_frame(),
            None => gen.next_frame(),
        }));
        next += interval;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now; // the generator cannot keep up; do not build up a debt
        }
    }
}

/// Camera threads that had not finished when their capture ended, by camera.
static CAMERA_WORKERS: std::sync::LazyLock<
    parking_lot::Mutex<std::collections::HashMap<u32, std::thread::JoinHandle<()>>>,
> = std::sync::LazyLock::new(Default::default);

enum CamMsg {
    Info(CaptureInfo),
    Frame(CapturedFrame),
    Failed(String),
}

/// Capture a display or window with the SDK's desktop capturer. Frames are
/// scaled to fit within width × height, keeping their shape.
fn run_screen(
    width: u32,
    height: u32,
    fps: u32,
    stop: &AtomicBool,
    on_info: impl FnOnce(CaptureInfo),
    mut on_frame: impl FnMut(CapturedFrame),
) -> Result<()> {
    use livekit::webrtc::desktop_capturer::{
        DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions,
    };
    use livekit::webrtc::video_frame::VideoBuffer;
    use std::sync::mpsc::{sync_channel, TryRecvError};

    // macOS: ScreenCaptureKit's own picker chooses the display or window (the
    // generic capturer; the screen capturer's picker offers displays only).
    // Linux on Wayland: the desktop portal picker. Otherwise: the first screen.
    let wayland = cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let kind = if wayland || cfg!(target_os = "macos") {
        DesktopCaptureSourceType::Generic
    } else {
        DesktopCaptureSourceType::Screen
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let kind = DesktopCaptureSourceType::Screen;
    let use_picker = cfg!(target_os = "macos") || wayland;
    screen_access()?;
    let mut options = DesktopCapturerOptions::new(kind);
    options.set_include_cursor(true);
    let mut capturer = DesktopCapturer::new(options).ok_or_else(|| {
        anyhow!(
            "screen capture is not available here (the SDK could not create a desktop capturer)"
        )
    })?;
    let source = if use_picker {
        None
    } else {
        Some(
            capturer
                .get_source_list()
                .into_iter()
                .next()
                .ok_or_else(|| anyhow!("no screen to capture"))?,
        )
    };

    // Each frame with the screen's own size, before scaling.
    let (tx, rx) = sync_channel::<std::result::Result<(I420Buffer, (u32, u32)), String>>(2);
    capturer.start_capture(source, move |result| {
        let msg = match result {
            Ok(frame) => Ok((
                desktop_to_i420(&frame, width, height),
                (frame.width() as u32, frame.height() as u32),
            )),
            Err(livekit::webrtc::desktop_capturer::CaptureError::Temporary) => return,
            Err(e) => Err(format!("{e:?}")),
        };
        let _ = tx.try_send(msg);
    });

    let interval = Duration::from_secs_f64(1.0 / fps.max(1) as f64);
    let started = Instant::now();
    let mut on_info = Some(on_info);
    let mut last_frame: Option<Instant> = None;
    while !stop.load(Ordering::SeqCst) {
        let tick = Instant::now();
        capturer.capture_frame();
        loop {
            match rx.try_recv() {
                Ok(Ok((buf, (nw, nh)))) => {
                    if let Some(f) = on_info.take() {
                        let note = if (nw, nh) == (buf.width(), buf.height()) {
                            format!("screen at its own size {nw}×{nh}")
                        } else {
                            format!("screen {nw}×{nh}, scaled to fit {width}×{height}")
                        };
                        f(CaptureInfo {
                            width: buf.width(),
                            height: buf.height(),
                            note,
                        });
                    }
                    last_frame = Some(Instant::now());
                    on_frame(CapturedFrame::I420(buf));
                }
                Ok(Err(e)) => {
                    return Err(anyhow!(if last_frame.is_none() {
                        format!("screen capture failed ({e}): no screen was chosen in the picker, or {SCREEN_PERMISSION_HELP}")
                    } else {
                        format!("screen capture stopped ({e})")
                    }))
                }
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }
        // The picker waits for the user, so allow longer for the first frame.
        let limit = if last_frame.is_none() {
            Duration::from_secs(120)
        } else {
            FRAME_GAP_TIMEOUT
        };
        let since = last_frame.unwrap_or(started);
        if since.elapsed() > limit {
            return Err(anyhow!(if last_frame.is_none() {
                "no screen was chosen, or screen recording is not allowed for this app (System Settings › Privacy & Security › Screen & System Audio Recording)"
            } else {
                "the screen stopped sending frames"
            }));
        }
        if let Some(rest) = interval.checked_sub(tick.elapsed()) {
            std::thread::sleep(rest);
        }
    }
    Ok(())
}

/// BGRA desktop frame to I420, scaled to fit within max_w × max_h keeping
/// its shape (even dimensions, as I420 needs).
fn desktop_to_i420(
    frame: &livekit::webrtc::desktop_capturer::DesktopFrame,
    max_w: u32,
    max_h: u32,
) -> I420Buffer {
    let (w, h) = (
        frame.width().max(2) as u32 & !1,
        frame.height().max(2) as u32 & !1,
    );
    let mut full = I420Buffer::new(w, h);
    let (sy, su, sv) = full.strides();
    let (y, u, v) = full.data_mut();
    // Desktop frames are B,G,R,A in memory, which libyuv calls "ARGB".
    yuv_helper::argb_to_i420(
        frame.data(),
        frame.stride(),
        y,
        sy,
        u,
        su,
        v,
        sv,
        w as i32,
        h as i32,
    );
    let (fw, fh) = fit_within(w, h, max_w, max_h);
    if (fw, fh) == (w, h) {
        full
    } else {
        full.scale(fw as i32, fh as i32)
    }
}

/// The largest size with the same shape as w × h that fits in max_w × max_h.
pub fn fit_within(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if w == 0 || h == 0 || (w <= max_w && h <= max_h) {
        return (w & !1, h & !1);
    }
    let scale = (max_w as f64 / w as f64).min(max_h as f64 / h as f64);
    (
        ((w as f64 * scale) as u32).max(2) & !1,
        ((h as f64 * scale) as u32).max(2) & !1,
    )
}

/// No first frame within this long after the stream opened: give up.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(8);
/// Frames stopped arriving for this long: give up.
const FRAME_GAP_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

const SCREEN_PERMISSION_HELP: &str = "screen recording is not allowed for this app. Allow it in System Settings › Privacy & Security › Screen & System Audio Recording, then restart the app";

/// Whether this process may record the screen. On macOS the first refusal
/// also asks the system to show its permission prompt.
pub fn screen_access() -> Result<()> {
    #[cfg(target_os = "macos")]
    // SAFETY: plain CoreGraphics calls with no arguments.
    unsafe {
        if !CGPreflightScreenCaptureAccess() {
            CGRequestScreenCaptureAccess();
            return Err(anyhow!(SCREEN_PERMISSION_HELP));
        }
    }
    Ok(())
}

/// Is the app allowed to use the camera? On macOS the answer belongs to the
/// app bundle, or to the terminal the binary was started from.
pub fn camera_access() -> Result<()> {
    #[cfg(target_os = "macos")]
    if !nokhwa::nokhwa_check() && std::env::var_os("WB_SKIP_CAMERA_CHECK").is_none() {
        let bundled = std::env::current_exe()
            .map(|p| p.to_string_lossy().contains(".app/Contents/MacOS"))
            .unwrap_or(false);
        let who = if bundled {
            "Workbench for LiveKit"
        } else {
            "the terminal or app that started Workbench (or start it from dist/Workbench for LiveKit.app)"
        };
        return Err(anyhow!(
            "camera access is not allowed. Allow it in System Settings › Privacy & Security › Camera for {who}, then restart the app"
        ));
    }
    Ok(())
}

/// Capture from a camera. The camera runs on its own thread: reading a frame
/// can block indefinitely (no permission, a device that never starts), so this
/// side waits with timeouts, checks `stop` every 200 ms, and never waits for
/// that thread to finish.
fn run_camera(
    index: u32,
    width: u32,
    height: u32,
    fps: u32,
    stop: &AtomicBool,
    on_info: impl FnOnce(CaptureInfo),
    mut on_frame: impl FnMut(CapturedFrame),
) -> Result<()> {
    let mut on_info = Some(on_info);
    #[cfg(target_os = "macos")]
    {
        if let Some(res) =
            try_run_camera_avcap(index, width, height, fps, stop, &mut on_info, &mut on_frame)
        {
            return res;
        }
    }
    run_camera_nokhwa(
        index,
        width,
        height,
        fps,
        stop,
        |i| {
            if let Some(f) = on_info.take() {
                f(i);
            }
        },
        on_frame,
    )
}

#[cfg(target_os = "macos")]
fn try_run_camera_avcap(
    index: u32,
    width: u32,
    height: u32,
    fps: u32,
    stop: &AtomicBool,
    on_info: &mut Option<impl FnOnce(CaptureInfo)>,
    on_frame: &mut impl FnMut(CapturedFrame),
) -> Option<Result<()>> {
    // Only use AVFoundation zero-copy when we can get a real uniqueID.
    if let Err(e) = camera_access() {
        return Some(Err(e));
    }
    let id = match camera_id(index) {
        Ok(id) => id,
        Err(_) => return None,
    };
    let c_id = match std::ffi::CString::new(id) {
        Ok(c) => c,
        Err(_) => return None,
    };
    use std::sync::mpsc::{sync_channel, RecvTimeoutError};

    unsafe extern "C" {
        fn wb_avcap_start(
            unique_id: *const std::ffi::c_char,
            want_w: u32,
            want_h: u32,
            want_fps: u32,
            on_frame: extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void),
            ctx: *mut std::ffi::c_void,
            out_w: *mut u32,
            out_h: *mut u32,
            out_fps: *mut u32,
        ) -> *mut std::ffi::c_void;
        fn wb_avcap_stop(handle: *mut std::ffi::c_void);
    }

    extern "C" fn avcap_trampoline(ctx: *mut std::ffi::c_void, cvpb: *mut std::ffi::c_void) {
        let tx = unsafe { &*(ctx as *const std::sync::mpsc::SyncSender<CapturedFrame>) };
        let nb = unsafe {
            livekit::webrtc::video_frame::native::NativeBuffer::from_cv_pixel_buffer(cvpb)
        };
        // Drop late frames if the pipeline is busy.
        let _ = tx.try_send(CapturedFrame::Native(nb));
    }

    let (tx, rx) = sync_channel::<CapturedFrame>(2);
    let ctx_box = Box::new(tx);
    let ctx_ptr = Box::into_raw(ctx_box);
    let (mut ow, mut oh, mut ofps) = (0u32, 0u32, 0u32);
    let handle = unsafe {
        wb_avcap_start(
            c_id.as_ptr(),
            width,
            height,
            fps,
            avcap_trampoline,
            ctx_ptr as *mut std::ffi::c_void,
            &mut ow,
            &mut oh,
            &mut ofps,
        )
    };
    if handle.is_null() {
        unsafe { drop(Box::from_raw(ctx_ptr)) };
        return None;
    }

    if let Some(f) = on_info.take() {
        f(CaptureInfo {
            width: ow,
            height: oh,
            note: format!("camera · AVFoundation IOSurface NV12 · {ofps} fps"),
        });
    }

    let mut opened = Instant::now();
    let mut last_frame: Option<Instant> = None;
    let result = loop {
        if stop.load(Ordering::SeqCst) {
            break Ok(());
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(frame) => {
                if last_frame.is_none() {
                    opened = Instant::now();
                }
                last_frame = Some(Instant::now());
                on_frame(frame);
            }
            Err(RecvTimeoutError::Timeout) => match last_frame {
                None if opened.elapsed() > FIRST_FRAME_TIMEOUT => {
                    break Err(anyhow!(
                        "the camera sent no frames within {} s. It may be in use by another app, or camera access may be blocked",
                        FIRST_FRAME_TIMEOUT.as_secs()
                    ))
                }
                Some(t) if t.elapsed() > FRAME_GAP_TIMEOUT => {
                    break Err(anyhow!("the camera stopped sending frames"))
                }
                _ => {}
            },
            Err(RecvTimeoutError::Disconnected) => break Ok(()),
        }
    };

    unsafe {
        wb_avcap_stop(handle);
        drop(Box::from_raw(ctx_ptr));
    }
    Some(result)
}

fn run_camera_nokhwa(
    index: u32,
    width: u32,
    height: u32,
    fps: u32,
    stop: &AtomicBool,
    on_info: impl FnOnce(CaptureInfo),
    mut on_frame: impl FnMut(CapturedFrame),
) -> Result<()> {
    use std::sync::mpsc::{sync_channel, RecvTimeoutError};
    use std::sync::Arc;
    camera_access()?;
    // At most one camera thread per camera: one stuck inside the OS stays
    // registered until it exits, and no other is started for that camera.
    {
        let mut workers = CAMERA_WORKERS.lock();
        if let Some(h) = workers.get(&index) {
            if !h.is_finished() {
                return Err(anyhow!(
                    "the camera has not been released by its previous use yet; try again in a moment"
                ));
            }
            workers.remove(&index);
        }
    }
    let inner_stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = sync_channel::<CamMsg>(2);
    let camera_thread = {
        let inner_stop = inner_stop.clone();
        std::thread::Builder::new()
            .name("camera".into())
            .spawn(move || {
                if let Err(e) = camera_loop(index, width, height, fps, &inner_stop, &tx) {
                    let _ = tx.send(CamMsg::Failed(format!("{e:#}")));
                }
            })
            .map_err(|e| anyhow!("starting the camera thread: {e}"))?
    };
    let mut on_info = Some(on_info);
    let mut opened = Instant::now();
    let mut last_frame: Option<Instant> = None;
    let result = loop {
        if stop.load(Ordering::SeqCst) {
            break Ok(());
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(CamMsg::Info(i)) => {
                opened = Instant::now();
                if let Some(f) = on_info.take() {
                    f(i);
                }
            }
            Ok(CamMsg::Frame(buf)) => {
                last_frame = Some(Instant::now());
                on_frame(buf);
            }
            Ok(CamMsg::Failed(e)) => break Err(anyhow!(e)),
            Err(RecvTimeoutError::Timeout) => match last_frame {
                None if opened.elapsed() > FIRST_FRAME_TIMEOUT => {
                    break Err(anyhow!(
                        "the camera sent no frames within {} s. It may be in use by another app, or camera access may be blocked",
                        FIRST_FRAME_TIMEOUT.as_secs()
                    ))
                }
                Some(t) if t.elapsed() > FRAME_GAP_TIMEOUT => {
                    break Err(anyhow!("the camera stopped sending frames"))
                }
                _ => {}
            },
            Err(RecvTimeoutError::Disconnected) => break Ok(()),
        }
    };
    // Tell the camera thread to stop and give it up to 2 s to release the
    // camera, so the next user (preview to publisher) can open it. If it is
    // stuck inside the OS, do not wait longer: it ends when the OS returns.
    inner_stop.store(true, Ordering::SeqCst);
    drop(rx);
    let released = Instant::now();
    while !camera_thread.is_finished() && released.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(20));
    }
    if !camera_thread.is_finished() {
        CAMERA_WORKERS.lock().insert(index, camera_thread);
    }
    result
}

/// The camera itself, on its own thread.
fn camera_loop(
    index: u32,
    width: u32,
    height: u32,
    fps: u32,
    stop: &AtomicBool,
    tx: &std::sync::mpsc::SyncSender<CamMsg>,
) -> Result<()> {
    use nokhwa::pixel_format::RgbAFormat;
    use nokhwa::utils::{
        CameraFormat as NkFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType,
        Resolution,
    };

    let mut known = CAMERA_FORMATS.lock();
    let mut cam = nokhwa::Camera::new(
        CameraIndex::Index(index),
        RequestedFormat::new::<RgbAFormat>(RequestedFormatType::AbsoluteHighestFrameRate),
    )
    .map_err(|e| anyhow!("opening the camera: {e}"))?;
    let offered = distinct(&native_formats(&mut cam).unwrap_or_default());
    let want = CameraFormat { width, height, fps };
    let CameraFormat { width, height, fps } = nearest(&offered, want).unwrap_or(want);
    if !offered.is_empty() {
        known.1.insert(index, offered);
    }

    // Prefer formats that convert to I420 without a colour-space round trip.
    let mut chosen = false;
    for ff in [
        FrameFormat::NV12,
        FrameFormat::YUYV,
        FrameFormat::MJPEG,
        FrameFormat::RAWRGB,
    ] {
        let wanted = NkFormat::new(Resolution::new(width, height), ff, fps);
        if cam
            .set_camera_requset(RequestedFormat::new::<RgbAFormat>(
                RequestedFormatType::Exact(wanted),
            ))
            .is_ok()
        {
            chosen = true;
            break;
        }
    }
    if !chosen {
        let _ = cam.set_camera_requset(RequestedFormat::new::<RgbAFormat>(
            RequestedFormatType::Closest(NkFormat::new(
                Resolution::new(width, height),
                FrameFormat::NV12,
                fps,
            )),
        ));
    }
    cam.open_stream()
        .map_err(|e| anyhow!("starting the camera: {e}"))?;
    drop(known);
    let fmt = cam.camera_format();
    let _ = tx.send(CamMsg::Info(CaptureInfo {
        width: fmt.width(),
        height: fmt.height(),
        note: format!("camera · {} · {} fps", fmt.format(), fmt.frame_rate()),
    }));

    while !stop.load(Ordering::SeqCst) {
        let frame = cam
            .frame()
            .map_err(|e| anyhow!("reading a camera frame: {e}"))?;
        let res = frame.resolution();
        let (w, h) = (res.width(), res.height());
        let raw = frame.buffer();
        let buf = match frame.source_frame_format() {
            FrameFormat::NV12 if raw.len() >= (w * h * 3 / 2) as usize => {
                CapturedFrame::Nv12(nv12_from_raw(raw, w, h))
            }
            FrameFormat::YUYV if raw.len() >= (w * h * 2) as usize => {
                CapturedFrame::I420(yuyv_to_i420(raw, w, h))
            }
            _ => {
                let rgba = frame
                    .decode_image::<RgbAFormat>()
                    .map_err(|e| anyhow!("decoding: {e}"))?;
                let (w, h) = (rgba.width(), rgba.height());
                let mut buf = I420Buffer::new(w, h);
                let (sy, su, sv) = buf.strides();
                let (y, u, v) = buf.data_mut();
                // Bytes are R,G,B,A in memory, which libyuv calls "ABGR".
                yuv_helper::abgr_to_i420(
                    rgba.as_raw(),
                    w * 4,
                    y,
                    sy,
                    u,
                    su,
                    v,
                    sv,
                    w as i32,
                    h as i32,
                );
                CapturedFrame::I420(buf)
            }
        };
        // A full queue means the publisher is behind: drop this frame.
        match tx.try_send(CamMsg::Frame(buf)) {
            Ok(()) | Err(std::sync::mpsc::TrySendError::Full(_)) => {}
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => break,
        }
    }
    let _ = cam.stop_stream();
    Ok(())
}

fn nv12_from_raw(raw: &[u8], w: u32, h: u32) -> NV12Buffer {
    let mut buf = NV12Buffer::new(w, h);
    let (sy, suv) = buf.strides();
    let (dst_y, dst_uv) = buf.data_mut();
    let wu = w as usize;
    let hu = h as usize;
    let (src_y, src_uv) = raw.split_at(wu * hu);
    let sy = sy as usize;
    let suv = suv as usize;
    for row in 0..hu {
        dst_y[row * sy..row * sy + wu].copy_from_slice(&src_y[row * wu..row * wu + wu]);
    }
    let ch = hu / 2;
    for row in 0..ch {
        dst_uv[row * suv..row * suv + wu].copy_from_slice(&src_uv[row * wu..row * wu + wu]);
    }
    buf
}

/// Bytes from one row to the next in a packed frame. AVFoundation pads the rows
/// to a multiple of 16 bytes or more, for example at 1080x1920, and may add a few
/// bytes after the last one. nokhwa only passes the bytes on.
fn row_stride(len: usize, row: usize, h: usize) -> usize {
    let stride = len / h.max(1);
    if stride <= row {
        row
    } else {
        (stride & !15).max(row)
    }
}

/// YUYV (Y0 U Y1 V) to I420, taking chroma from even rows.
fn yuyv_to_i420(raw: &[u8], w: u32, h: u32) -> I420Buffer {
    let mut buf = I420Buffer::new(w, h);
    let (sy, su, sv) = buf.strides();
    let (sy, su, sv) = (sy as usize, su as usize, sv as usize);
    let (wu, hu) = (w as usize, h as usize);
    let stride = row_stride(raw.len(), wu * 2, hu);
    let (y, u, v) = buf.data_mut();
    for row in 0..hu {
        let src = &raw[row * stride..][..wu * 2];
        let dst = &mut y[row * sy..row * sy + wu];
        for (y, pair) in dst.iter_mut().zip(src.chunks_exact(2)) {
            *y = pair[0];
        }
        if row % 2 == 0 {
            let cr = row / 2;
            let u = &mut u[cr * su..][..wu / 2];
            let v = &mut v[cr * sv..][..wu / 2];
            for ((u, v), four) in u.iter_mut().zip(v).zip(src.chunks_exact(4)) {
                *u = four[1];
                *v = four[3];
            }
        }
    }
    buf
}

/// A raw 8-bit 4:2:0 Y4M clip, held in memory and played in a loop.
struct Clip {
    w: u32,
    h: u32,
    data: Vec<u8>,
    /// First byte of each picture, after its FRAME header.
    offsets: Vec<usize>,
    n: usize,
}

/// 8-bit 4:2:0. Omitted C means the same. Anything else is a different layout.
fn y4m_chroma_ok(header: &str) -> bool {
    header
        .split_whitespace()
        .filter(|f| f.len() > 1 && f.starts_with('C'))
        .all(|f| matches!(f, "C420" | "C420jpeg" | "C420mpeg2" | "C420paldv"))
}

impl Clip {
    fn open(path: &str, w: u32, h: u32) -> Result<Self> {
        let data = std::fs::read(path)?;
        let first = data
            .iter()
            .position(|b| *b == b'\n')
            .ok_or_else(|| anyhow!("not a Y4M file"))?
            + 1;
        let header = String::from_utf8_lossy(&data[..first]).to_string();
        let has = |field: String| header.split_whitespace().any(|f| f == field);
        if !header.starts_with("YUV4MPEG2")
            || !has(format!("W{w}"))
            || !has(format!("H{h}"))
            || !y4m_chroma_ok(&header)
            || !w.is_multiple_of(2)
            || !h.is_multiple_of(2)
        {
            return Err(anyhow!(
                "not a {w}x{h} 8-bit 4:2:0 Y4M file: {}",
                header.trim()
            ));
        }
        let picture = (w * h * 3 / 2) as usize;
        let mut offsets = Vec::new();
        let mut at = first;
        while at < data.len() {
            if data.len() - at < 5 || &data[at..at + 5] != b"FRAME" {
                return Err(anyhow!("expected a FRAME header in the Y4M file"));
            }
            let end = data[at..]
                .iter()
                .position(|b| *b == b'\n')
                .ok_or_else(|| anyhow!("a Y4M FRAME header does not end"))?;
            let payload = at + end + 1;
            if data.len() - payload < picture {
                return Err(anyhow!("a Y4M frame is shorter than a {w}x{h} picture"));
            }
            offsets.push(payload);
            at = payload + picture;
        }
        if offsets.is_empty() {
            return Err(anyhow!("no pictures in the file"));
        }
        Ok(Self {
            w,
            h,
            data,
            offsets,
            n: 0,
        })
    }

    fn next_frame(&mut self) -> I420Buffer {
        let (w, h) = (self.w as usize, self.h as usize);
        let picture = w * h * 3 / 2;
        let at = self.offsets[self.n % self.offsets.len()];
        self.n += 1;
        let (luma, chroma) = self.data[at..at + picture].split_at(w * h);
        let (cb, cr) = chroma.split_at(w * h / 4);
        let mut buf = I420Buffer::new(self.w, self.h);
        let (sy, su, sv) = buf.strides();
        let (y, u, v) = buf.data_mut();
        for (dst, stride, src, width) in [
            (y, sy as usize, luma, w),
            (u, su as usize, cb, w / 2),
            (v, sv as usize, cr, w / 2),
        ] {
            for (d, s) in dst.chunks_mut(stride).zip(src.chunks(width)) {
                d[..width].copy_from_slice(s);
            }
        }
        buf
    }
}

/// Synthetic I420 source. The picture scrolls sideways, so every frame differs.
struct Synthetic {
    w: u32,
    h: u32,
    /// Luma planes to cycle through: one for the pattern, several for detail.
    frames: Vec<Vec<u8>>,
    n: u64,
}

/// Peak-to-peak strength of the per-frame grain, in luma steps.
const DETAIL_GRAIN: u32 = 12;
/// Distinct grain fields; consecutive frames never share one.
const DETAIL_FRAMES: usize = 4;

impl Synthetic {
    fn new(w: u32, h: u32, detail: bool) -> Self {
        let (wu, hu) = (w as usize, h as usize);
        let mut rng = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let mut base = vec![0u8; wu * hu];
        for yy in 0..hu {
            let row = &mut base[yy * wu..(yy + 1) * wu];
            for (xx, px) in row.iter_mut().enumerate() {
                let grad = ((xx + yy) / 4) as u32 & 0xFF;
                let block = if ((xx / 64) + (yy / 64)) % 2 == 0 {
                    40
                } else {
                    0
                };
                let grain = (next() & 0x0F) as u32;
                *px = ((grad / 2 + block + grain + 16).min(220)) as u8;
            }
        }
        let frames = if detail {
            (0..DETAIL_FRAMES)
                .map(|_| {
                    let mut f = base.clone();
                    for chunk in f.chunks_mut(8) {
                        let mut r = next();
                        for px in chunk {
                            *px = px.saturating_add(((r & 0xFF) as u32 * DETAIL_GRAIN / 256) as u8);
                            r >>= 8;
                        }
                    }
                    f
                })
                .collect()
        } else {
            vec![base]
        };
        Self { w, h, frames, n: 0 }
    }

    fn next_frame(&mut self) -> I420Buffer {
        let (wu, hu) = (self.w as usize, self.h as usize);
        let mut buf = I420Buffer::new(self.w, self.h);
        let (sy, su, sv) = buf.strides();
        let (sy, su, sv) = (sy as usize, su as usize, sv as usize);
        let (cw, chh) = (wu.div_ceil(2), hu.div_ceil(2));
        let (y, u, v) = buf.data_mut();
        let src_frame = &self.frames[(self.n as usize) % self.frames.len()];
        let shift = (self.n as usize * 8) % wu.max(1);
        for r in 0..hu {
            let src = &src_frame[r * wu..(r + 1) * wu];
            let dst = &mut y[r * sy..r * sy + wu];
            dst[..wu - shift].copy_from_slice(&src[shift..]);
            dst[wu - shift..].copy_from_slice(&src[..shift]);
        }
        let phase = (self.n % 256) as u8;
        for r in 0..chh {
            u[r * su..r * su + cw].fill(96u8.wrapping_add(phase / 4));
            v[r * sv..r * sv + cw].fill(160u8.wrapping_sub(phase / 4));
        }
        self.n += 1;
        buf
    }
}

/// `--camera-test`: open the first camera and time each step, with a watchdog
/// so a step that never returns is reported instead of hanging.
pub fn camera_test() -> i32 {
    use std::sync::mpsc;
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let t0 = Instant::now();
        let say = |s: String| {
            let _ = tx.send(format!("{:>6} ms  {s}", t0.elapsed().as_millis()));
        };
        #[cfg(target_os = "macos")]
        say(format!(
            "access already granted: {}",
            nokhwa::nokhwa_check()
        ));
        let cams = match list_cameras() {
            Ok(c) => c,
            Err(e) => return say(format!("list failed: {e:#}")),
        };
        say(format!(
            "cameras: {:?}",
            cams.iter().map(|c| (c.index, &c.name)).collect::<Vec<_>>()
        ));
        let Some(cam) = cams.first() else {
            return say("no camera".into());
        };
        match camera_formats(cam.index) {
            Ok(f) => say(format!(
                "{} formats: {}",
                f.len(),
                f.iter()
                    .map(|f| format!("{}x{}@{}", f.width, f.height, f.fps))
                    .collect::<Vec<_>>()
                    .join(" ")
            )),
            Err(e) => return say(format!("formats failed: {e:#}")),
        }
        for (width, height) in [(1280, 720), (1920, 1080)] {
            let stop = AtomicBool::new(false);
            let mut n = 0u32;
            let started = Instant::now();
            let r = run_camera(
                cam.index,
                width,
                height,
                30,
                &stop,
                |i| {
                    say(format!(
                        "asked {width}x{height}, stream open: {}x{} {}",
                        i.width, i.height, i.note
                    ))
                },
                |f| {
                    n += 1;
                    if n == 1 || n == 30 {
                        say(format!("frame {n}: {}x{}", f.width(), f.height()));
                    }
                    if started.elapsed() > Duration::from_secs(3) {
                        stop.store(true, Ordering::SeqCst);
                    }
                },
            );
            say(format!("capture ended: {r:?} after {n} frames"));
        }
        say("done".into());
    });
    let mut failed = false;
    loop {
        // 20 s from the last progress line, not from the start.
        match rx.recv_timeout(Duration::from_secs(20)) {
            Ok(line) => {
                println!("{line}");
                if line.contains("failed") || line.contains("Err(") || line.ends_with("no camera") {
                    failed = true;
                }
                if line.ends_with("done")
                    || line.contains(" failed:")
                    || line.ends_with("no camera")
                {
                    return i32::from(failed);
                }
            }
            Err(_) => {
                println!("HUNG: no progress for 20 s (the last step above never returned)");
                return 1;
            }
        }
    }
}

#[cfg(test)]
mod screen_tests {
    use super::fit_within;

    #[test]
    fn fit_keeps_shape() {
        assert_eq!(fit_within(3024, 1964, 1920, 1080), (1662, 1080));
        assert_eq!(fit_within(1280, 720, 1920, 1080), (1280, 720));
        assert_eq!(fit_within(3840, 2160, 1920, 1080), (1920, 1080));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use livekit::webrtc::video_frame::VideoBuffer;

    #[test]
    fn padded_camera_rows() {
        // Each row has its own brightness, and white padding that must not show
        let (w, h) = (1080usize, 6usize);
        for (stride, extra) in [(w * 2, 0), (2176, 0), (2176, 5)] {
            let mut raw = vec![255u8; stride * h + extra];
            for row in 0..h {
                for x in 0..w {
                    raw[row * stride + x * 2] = 10 + row as u8;
                    raw[row * stride + x * 2 + 1] = 128;
                }
            }
            let buf = yuyv_to_i420(&raw, w as u32, h as u32);
            let (sy, _, _) = buf.strides();
            let (y, u, v) = buf.data();
            for row in 0..h {
                let line = &y[row * sy as usize..][..w];
                assert!(line.iter().all(|&p| p == 10 + row as u8), "row {row}");
            }
            assert!(u[..w / 2].iter().chain(&v[..w / 2]).all(|&p| p == 128));
        }
        assert_eq!(row_stride(1920 * 2 * 1080, 1920 * 2, 1080), 1920 * 2);
    }

    #[test]
    fn camera_formats_sorted_and_picked() {
        use nokhwa::utils::{CameraFormat as NkFormat, FrameFormat, Resolution};
        let native = |w, h, ff| NkFormat::new(Resolution::new(w, h), ff, 30);
        let all = distinct(&[
            native(1280, 720, FrameFormat::YUYV),
            native(1760, 1328, FrameFormat::YUYV),
            native(1080, 1920, FrameFormat::YUYV),
            native(1920, 1080, FrameFormat::NV12),
            native(1920, 1080, FrameFormat::YUYV),
        ]);
        let format = |width, height, fps| CameraFormat { width, height, fps };
        assert_eq!(
            all,
            [
                format(1920, 1080, 30),
                format(1280, 720, 30),
                format(1760, 1328, 30),
                format(1080, 1920, 30)
            ]
        );
        assert_eq!(nearest(&all, format(1920, 1080, 30)), Some(all[0]));
        assert_eq!(nearest(&all, format(960, 540, 60)), Some(all[1]));
        assert_eq!(nearest(&[], format(960, 540, 60)), None);
    }

    #[test]
    fn y4m_rejects_other_chroma_and_reads_a_tagged_frame() {
        let dir = std::env::temp_dir().join(format!("wb-y4m-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("c422.y4m");
        let good = dir.join("tagged.y4m");
        std::fs::write(&bad, "YUV4MPEG2 W2 H2 F30:1 Ip C422\nFRAME\n").unwrap();
        assert!(Clip::open(bad.to_str().unwrap(), 2, 2).is_err());
        let mut bytes = b"YUV4MPEG2 W2 H2 F30:1 Ip C420\nFRAME Xtag\n".to_vec();
        bytes.extend_from_slice(&[1, 2, 3, 4, 5, 6]);
        std::fs::write(&good, &bytes).unwrap();
        let mut clip = Clip::open(good.to_str().unwrap(), 2, 2).unwrap();
        let frame = clip.next_frame();
        let (sy, su, sv) = frame.strides();
        let (y, u, v) = frame.data();
        assert_eq!(y[0], 1);
        assert_eq!(y[1], 2);
        assert_eq!(y[sy as usize], 3);
        assert_eq!(y[sy as usize + 1], 4);
        assert_eq!(u[0], 5);
        assert_eq!(v[0], 6);
        assert!(su > 0 && sv > 0);
        let _ = std::fs::remove_file(&bad);
        let _ = std::fs::remove_file(&good);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn synthetic_frames_have_the_requested_size_and_change() {
        let mut g = Synthetic::new(64, 36, true);
        let a = g.next_frame();
        let b = g.next_frame();
        assert_eq!((a.width(), a.height()), (64, 36));
        assert_ne!(a.data().0, b.data().0, "consecutive frames differ");
    }

    #[test]
    fn yuyv_conversion_keeps_luma() {
        // 2x2 YUYV: Y0 U Y1 V per pair of pixels.
        let raw = [10u8, 100, 20, 200, 30, 110, 40, 210];
        let buf = yuyv_to_i420(&raw, 2, 2);
        let (y, u, v) = buf.data();
        let (sy, _, _) = buf.strides();
        assert_eq!(&y[0..2], &[10, 20]);
        assert_eq!(&y[sy as usize..sy as usize + 2], &[30, 40]);
        assert_eq!(u[0], 100);
        assert_eq!(v[0], 200);
    }
}

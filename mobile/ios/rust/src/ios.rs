//! C-FFI bridge for the iOS SwiftUI app (`Av2Call`): zero-copy remote I420
//! frame callbacks (with rotation) for the Metal 3-plane YUV renderer, NV12
//! camera frame push, capability probing, and live call control.

use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Once, OnceLock};

use av2_call_core::{self as call, CallConfig, CallStatus, Command, LocalVideoInput};
use livekit::webrtc::video_frame::VideoBuffer;
use log::{Level, LevelFilter, Metadata, Record};
use parking_lot::Mutex;
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, oneshot};

pub type Av2CallFrameCallback = Option<
    extern "C" fn(
        participant_id: *const c_char,
        width: i32,
        height: i32,
        rotation_deg: i32,
        y_ptr: *const u8,
        y_stride: i32,
        u_ptr: *const u8,
        u_stride: i32,
        v_ptr: *const u8,
        v_stride: i32,
        user_data: *mut c_void,
    ),
>;

struct FrameSink {
    cb: Av2CallFrameCallback,
    user_data: usize,
    active_call_id: u64,
}

impl FrameSink {
    const fn new() -> Self {
        Self {
            cb: None,
            user_data: 0,
            active_call_id: 0,
        }
    }

    fn deliver(
        &mut self,
        call_id: u64,
        participant_id: &str,
        picture: &dyn VideoBuffer,
        rotation_deg: i32,
    ) {
        if self.active_call_id != call_id {
            return;
        }
        let Some(cb) = self.cb else { return };
        let converted;
        let i420 = match picture.as_i420() {
            Some(i420) => i420,
            None => {
                converted = picture.to_i420();
                &converted
            }
        };
        let w = i420.width() as i32;
        let h = i420.height() as i32;
        if w <= 0 || h <= 0 {
            return;
        }
        let (y, u, v) = i420.data();
        let (sy, su, sv) = i420.strides();
        if let Ok(c_id) = CString::new(participant_id) {
            cb(
                c_id.as_ptr(),
                w,
                h,
                rotation_deg,
                y.as_ptr(),
                sy as i32,
                u.as_ptr(),
                su as i32,
                v.as_ptr(),
                sv as i32,
                self.user_data as *mut c_void,
            );
        }
    }
}

struct ActiveCall {
    stop: oneshot::Sender<()>,
    commands: mpsc::UnboundedSender<Command>,
    status: Arc<Mutex<CallStatus>>,
    video_input: LocalVideoInput,
    screen_input: LocalVideoInput,
}

static FRAME_SINK: Mutex<FrameSink> = Mutex::new(FrameSink::new());
static CALL: Mutex<Option<ActiveCall>> = Mutex::new(None);
static NEXT_CALL_ID: AtomicU64 = AtomicU64::new(1);
static LOG_INIT: Once = Once::new();

struct StderrLogger;

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= Level::Info
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            eprintln!(
                "[av2call] {:5} {}: {}",
                record.level(),
                record.target(),
                record.args()
            );
        }
    }

    fn flush(&self) {}
}

static LOGGER: StderrLogger = StderrLogger;

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("starting tokio runtime")
    })
}

fn cstr_to_string(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: caller passes a NUL-terminated UTF-8 C string.
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .ok()
        .map(str::to_owned)
}

fn into_c_string(s: String) -> *mut c_char {
    CString::new(s).map_or(std::ptr::null_mut(), CString::into_raw)
}

#[no_mangle]
pub extern "C" fn av2call_init_logging() {
    LOG_INIT.call_once(|| {
        let _ = log::set_logger(&LOGGER);
        log::set_max_level(LevelFilter::Info);
    });
}

#[no_mangle]
pub extern "C" fn av2call_set_frame_callback(cb: Av2CallFrameCallback, user_data: *mut c_void) {
    let mut sink = FRAME_SINK.lock();
    sink.cb = cb;
    sink.user_data = user_data as usize;
}

#[no_mangle]
pub extern "C" fn av2call_capabilities() -> *mut c_char {
    av2call_init_logging();
    let caps = call::probe_capabilities();
    serde_json::to_string(&caps)
        .map(into_c_string)
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "C" fn av2call_join(config_json: *const c_char) {
    av2call_init_logging();
    let json = cstr_to_string(config_json).unwrap_or_default();
    let (stop, stopped) = oneshot::channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let status = Arc::new(Mutex::new(CallStatus {
        active: true,
        state: "connecting".into(),
        ..Default::default()
    }));
    let video_input = LocalVideoInput::default();
    let screen_input = LocalVideoInput::default();

    let cfg: CallConfig = match serde_json::from_str(&json) {
        Ok(c) => c,
        Err(e) => {
            FRAME_SINK.lock().active_call_id = 0;
            let mut s = status.lock();
            s.active = false;
            s.state = "ended".into();
            s.text = format!("Invalid call config: {e}");
            drop(s);
            let old = CALL.lock().replace(ActiveCall {
                stop,
                commands: cmd_tx,
                status,
                video_input,
                screen_input,
            });
            if let Some(old) = old {
                let _ = old.stop.send(());
            }
            return;
        }
    };

    let call_id = NEXT_CALL_ID.fetch_add(1, Ordering::Relaxed);
    let old = CALL.lock().replace(ActiveCall {
        stop,
        commands: cmd_tx,
        status: status.clone(),
        video_input: video_input.clone(),
        screen_input: screen_input.clone(),
    });
    FRAME_SINK.lock().active_call_id = call_id;
    if let Some(old) = old {
        let _ = old.stop.send(());
    }

    let draw: call::DrawParticipant = Arc::new(move |participant_id, picture, rotation_deg| {
        FRAME_SINK
            .lock()
            .deliver(call_id, participant_id, picture, rotation_deg);
    });

    runtime().spawn(call::run_call(
        cfg,
        draw,
        video_input,
        screen_input,
        status,
        cmd_rx,
        stopped,
    ));
}

#[no_mangle]
pub extern "C" fn av2call_leave() {
    FRAME_SINK.lock().active_call_id = 0;
    if let Some(call) = CALL.lock().take() {
        let _ = call.stop.send(());
    }
}

#[no_mangle]
pub extern "C" fn av2call_status() -> *mut c_char {
    let status = CALL.lock().as_ref().map(|c| c.status.lock().clone());
    status
        .and_then(|s| serde_json::to_string(&s).ok())
        .map(into_c_string)
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "C" fn av2call_set_mic_muted(muted: bool) {
    if let Some(c) = CALL.lock().as_ref() {
        let _ = c.commands.send(Command::SetMicMuted(muted));
    }
}

#[no_mangle]
pub extern "C" fn av2call_set_cam_muted(muted: bool) {
    if let Some(c) = CALL.lock().as_ref() {
        let _ = c.commands.send(Command::SetCamMuted(muted));
    }
}

#[no_mangle]
pub extern "C" fn av2call_apply_config(config_json: *const c_char) {
    let Some(json) = cstr_to_string(config_json) else {
        return;
    };
    if let Ok(cfg) = serde_json::from_str::<CallConfig>(&json) {
        if let Some(c) = CALL.lock().as_ref() {
            let _ = c.commands.send(Command::ApplyConfig(Box::new(cfg)));
        }
    }
}

#[no_mangle]
pub extern "C" fn av2call_set_visible_participants(ids_json: *const c_char) {
    let Some(json) = cstr_to_string(ids_json) else {
        return;
    };
    if let Ok(ids) = serde_json::from_str::<Vec<String>>(&json) {
        if let Some(c) = CALL.lock().as_ref() {
            let _ = c.commands.send(Command::SetVisibleParticipants(ids));
        }
    }
}

#[no_mangle]
pub extern "C" fn av2call_compute_layout(request_json: *const c_char) -> *mut c_char {
    let Some(json) = cstr_to_string(request_json) else {
        return std::ptr::null_mut();
    };
    let Ok(req) = serde_json::from_str::<call::layout::LayoutRequest>(&json) else {
        return std::ptr::null_mut();
    };
    let layout = call::layout::compute_stage_layout(&req);
    serde_json::to_string(&layout)
        .map(into_c_string)
        .unwrap_or(std::ptr::null_mut())
}

/// # Safety
/// `y_ptr` and `uv_ptr` must point to readable NV12 planes for the duration of
/// this call, with at least `y_stride * height` and `uv_stride * (height / 2)` bytes.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn av2call_push_nv12_frame(
    width: i32,
    height: i32,
    y_ptr: *const u8,
    y_stride: i32,
    uv_ptr: *const u8,
    uv_stride: i32,
    rotation_deg: i32,
    mirror: bool,
    timestamp_us: i64,
) -> bool {
    if width < 2
        || height < 2
        || y_ptr.is_null()
        || uv_ptr.is_null()
        || y_stride < width
        || uv_stride < width
    {
        return false;
    }
    let video_input = match CALL.lock().as_ref() {
        Some(c) => c.video_input.clone(),
        None => return false,
    };

    let w = width as usize;
    let h = height as usize;
    let ys = y_stride as usize;
    let uvs = uv_stride as usize;
    let ch = h / 2;

    // SAFETY: Caller locks the CVPixelBuffer for the duration of this FFI call.
    let y = unsafe { std::slice::from_raw_parts(y_ptr, ys * h) };
    let uv = unsafe { std::slice::from_raw_parts(uv_ptr, uvs * ch) };
    if uv.len() < 2 {
        return false;
    }
    // NV12 bi-planar chroma: interleaved U, V, U, V -> pixel_stride = 2.
    let u = &uv[0..];
    let v = &uv[1..];

    video_input.push_yuv420(
        w,
        h,
        y,
        ys,
        u,
        uvs,
        2,
        v,
        uvs,
        2,
        rotation_deg,
        mirror,
        timestamp_us,
    )
}

#[no_mangle]
pub extern "C" fn av2call_start_screen_share(width: i32, height: i32, fps: i32) {
    if let Some(c) = CALL.lock().as_ref() {
        let _ = c.commands.send(Command::StartScreenShare {
            width: width.max(160) as u32,
            height: height.max(120) as u32,
            fps: fps.clamp(5, 30) as u32,
        });
    }
}

#[no_mangle]
pub extern "C" fn av2call_stop_screen_share() {
    if let Some(c) = CALL.lock().as_ref() {
        let _ = c.commands.send(Command::StopScreenShare);
    }
}

/// # Safety
/// `y_ptr` and `uv_ptr` must point to readable NV12 planes for the duration of
/// this call, with at least `y_stride * height` and `uv_stride * (height / 2)` bytes.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn av2call_push_screen_nv12_frame(
    width: i32,
    height: i32,
    y_ptr: *const u8,
    y_stride: i32,
    uv_ptr: *const u8,
    uv_stride: i32,
    rotation_deg: i32,
    timestamp_us: i64,
) -> bool {
    if width < 2
        || height < 2
        || y_ptr.is_null()
        || uv_ptr.is_null()
        || y_stride < width
        || uv_stride < width
    {
        return false;
    }
    let screen_input = match CALL.lock().as_ref() {
        Some(c) => c.screen_input.clone(),
        None => return false,
    };
    let (w, h) = (width as usize, height as usize);
    let (ys, uvs) = (y_stride as usize, uv_stride as usize);
    // SAFETY: caller guarantees readable NV12 planes for this call.
    let y = unsafe { std::slice::from_raw_parts(y_ptr, ys * h) };
    let uv = unsafe { std::slice::from_raw_parts(uv_ptr, uvs * (h / 2)) };
    screen_input.push_screen_nv12(w, h, y, ys, uv, uvs, rotation_deg, timestamp_us)
}

/// # Safety
/// `bgra_ptr` must point to at least `row_stride * height` readable bytes for
/// the duration of this call.
#[no_mangle]
pub unsafe extern "C" fn av2call_push_screen_bgra_frame(
    width: i32,
    height: i32,
    bgra_ptr: *const u8,
    row_stride: i32,
    rotation_deg: i32,
    timestamp_us: i64,
) -> bool {
    if width < 2 || height < 2 || bgra_ptr.is_null() || row_stride < width * 4 {
        return false;
    }
    let screen_input = match CALL.lock().as_ref() {
        Some(c) => c.screen_input.clone(),
        None => return false,
    };
    let (w, h, stride) = (width as usize, height as usize, row_stride as usize);
    // SAFETY: caller guarantees a readable BGRA buffer for this call.
    let bytes = unsafe { std::slice::from_raw_parts(bgra_ptr, stride * h) };
    screen_input.push_packed_rgb(w, h, bytes, stride, true, rotation_deg, timestamp_us)
}

/// # Safety
/// `ptr` must be null or a pointer previously returned by this library from
/// `CString::into_raw`, and must not be used again after this call.
#[no_mangle]
pub unsafe extern "C" fn av2call_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        // SAFETY: pointer was produced by CString::into_raw in this library.
        unsafe {
            let _ = CString::from_raw(ptr);
        }
    }
}

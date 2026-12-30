//! JNI bridge for `io.github.czoli1976.av2call.Native`: per-participant
//! `ANativeWindow` rendering (OpenGL ES, or the CPU where that fails), CameraX
//! YUV frame push, `PlatformAudio` context initialization, capability probing,
//! and live call control.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use jni::objects::{JByteBuffer, JClass, JObject, JString};
use jni::sys::{jboolean, jint, jlong, jobject, jstring, JNI_VERSION_1_6};
use jni::{JNIEnv, JavaVM};
use livekit::webrtc::video_frame::{VideoBuffer, VideoFormatType};
use parking_lot::Mutex;
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, oneshot};

use av2_call_core::{self as call, CallConfig, CallStatus, Command, LocalVideoInput};
use crate::gl_render::{Planes, Renderer};

/// `WINDOW_FORMAT_RGBA_8888`
const RGBA: i32 = 1;

#[repr(C)]
struct Buffer {
    width: i32,
    height: i32,
    stride: i32,
    format: i32,
    bits: *mut c_void,
    reserved: [u32; 6],
}

extern "C" {
    fn ANativeWindow_fromSurface(env: *mut jni::sys::JNIEnv, surface: jobject) -> *mut c_void;
    fn ANativeWindow_release(window: *mut c_void);
    fn ANativeWindow_getWidth(window: *mut c_void) -> i32;
    fn ANativeWindow_getHeight(window: *mut c_void) -> i32;
    fn ANativeWindow_setBuffersGeometry(window: *mut c_void, w: i32, h: i32, format: i32) -> i32;
    fn ANativeWindow_lock(window: *mut c_void, buffer: *mut Buffer, dirty: *mut c_void) -> i32;
    fn ANativeWindow_unlockAndPost(window: *mut c_void) -> i32;
}

struct Window {
    handle: *mut c_void,
    /// `None` once OpenGL failed: the CPU then draws, without rotation.
    gpu: Option<Renderer>,
    size: (i32, i32),
    closed: bool,
}

// SAFETY: accessed only under the window's own mutex.
unsafe impl Send for Window {}

impl Drop for Window {
    fn drop(&mut self) {
        self.close();
        // SAFETY: released once after ANativeWindow_fromSurface.
        unsafe { ANativeWindow_release(self.handle) }
    }
}

impl Window {
    /// Takes over the reference that `ANativeWindow_fromSurface` returned.
    fn new(handle: *mut c_void) -> Self {
        // SAFETY: the renderer goes before the handle does (see `drop`).
        let gpu = unsafe {
            Renderer::new(
                handle,
                ANativeWindow_setBuffersGeometry,
                ANativeWindow_getWidth,
                ANativeWindow_getHeight,
            )
        }
        .map_err(|e| log::warn!("Drawing video on the CPU: {e}"))
        .ok();
        Self {
            handle,
            gpu,
            size: (0, 0),
            closed: false,
        }
    }

    /// Lets go of the surface; later draws do nothing.
    fn close(&mut self) {
        self.closed = true;
        self.gpu = None;
    }

    fn resize(&mut self, width: i32, height: i32) {
        if self.closed {
            return;
        }
        if let Some(gpu) = &mut self.gpu {
            if let Err(e) = gpu.resize(width, height) {
                log::warn!("Resizing video surface failed: {e}");
            }
        }
    }

    fn draw(&mut self, picture: &dyn VideoBuffer, rotation: i32) {
        if self.closed {
            return;
        }
        if let Some(gpu) = &mut self.gpu {
            let converted;
            let i420 = match picture.as_i420() {
                Some(i420) => i420,
                None => {
                    converted = picture.to_i420();
                    &converted
                }
            };
            let (y, u, v) = i420.data();
            let (stride_y, stride_u, stride_v) = i420.strides();
            let planes = Planes {
                width: i420.width() as i32,
                height: i420.height() as i32,
                data: [y, u, v],
                strides: [stride_y, stride_u, stride_v],
            };
            match gpu.draw(&planes, rotation) {
                Ok(()) => return,
                Err(e) => {
                    log::warn!("Drawing video on the CPU from now on: {e}");
                    self.gpu = None;
                }
            }
        }
        self.draw_on_cpu(picture);
    }

    fn draw_on_cpu(&mut self, picture: &dyn VideoBuffer) {
        let size = (picture.width() as i32, picture.height() as i32);
        if size.0 <= 0 || size.1 <= 0 {
            return;
        }
        unsafe {
            if size != self.size {
                if ANativeWindow_setBuffersGeometry(self.handle, size.0, size.1, RGBA) != 0 {
                    return;
                }
                self.size = size;
            }
            let mut buffer: Buffer = std::mem::zeroed();
            if ANativeWindow_lock(self.handle, &mut buffer, std::ptr::null_mut()) != 0 {
                return;
            }
            if buffer.width >= size.0 && buffer.height >= size.1 && buffer.format == RGBA {
                let bytes = buffer.stride as usize * buffer.height as usize * 4;
                let pixels = std::slice::from_raw_parts_mut(buffer.bits.cast::<u8>(), bytes);
                // libyuv naming: ABGR is R, G, B, A in memory.
                picture.to_argb(
                    VideoFormatType::ABGR,
                    pixels,
                    buffer.stride as u32 * 4,
                    size.0,
                    size.1,
                );
            }
            ANativeWindow_unlockAndPost(self.handle);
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

static CONTEXT_INITIALIZED: AtomicBool = AtomicBool::new(false);
static WINDOWS: OnceLock<Mutex<HashMap<String, Arc<Mutex<Window>>>>> = OnceLock::new();
static CALL: Mutex<Option<ActiveCall>> = Mutex::new(None);

fn windows() -> &'static Mutex<HashMap<String, Arc<Mutex<Window>>>> {
    WINDOWS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Returns only after a draw in progress has ended: Android wants the surface
/// unused once `surfaceDestroyed` returns.
fn close_window(participant_id: &str) {
    let window = windows().lock().remove(participant_id);
    if let Some(window) = window {
        window.lock().close();
    }
}

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("starting the runtime")
    })
}

#[no_mangle]
pub extern "system" fn JNI_OnLoad(vm: JavaVM, _: *mut c_void) -> jint {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("av2call"),
    );
    livekit::webrtc::android::initialize_android(&vm);
    JNI_VERSION_1_6
}

fn text(env: &mut JNIEnv, s: &JString) -> String {
    env.get_string(s).map(Into::into).unwrap_or_default()
}

fn buffer_slice<'a>(env: &JNIEnv, buf: &'a JByteBuffer<'a>) -> Option<&'a [u8]> {
    let ptr = env.get_direct_buffer_address(buf).ok()?;
    let len = env.get_direct_buffer_capacity(buf).ok()?;
    if ptr.is_null() || len == 0 {
        return None;
    }
    // SAFETY: valid for the duration of the JNI call (CameraX keeps the Image open).
    Some(unsafe { std::slice::from_raw_parts(ptr, len) })
}

#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_initializeContext(
    env: JNIEnv,
    _: JClass,
    context: JObject,
) -> jboolean {
    if CONTEXT_INITIALIZED.swap(true, Ordering::SeqCst) {
        return 1;
    }
    let Ok(vm) = env.get_java_vm() else {
        CONTEXT_INITIALIZED.store(false, Ordering::SeqCst);
        return 0;
    };
    if livekit::webrtc::android::initialize_android_context(&vm, &context) {
        log::info!("Android WebRTC audio context initialized");
        1
    } else {
        log::error!("Failed to initialize Android WebRTC audio context");
        CONTEXT_INITIALIZED.store(false, Ordering::SeqCst);
        0
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_capabilities(
    env: JNIEnv,
    _: JClass,
) -> jstring {
    let caps = call::probe_capabilities();
    serde_json::to_string(&caps)
        .ok()
        .and_then(|s| env.new_string(s).ok())
        .map_or(std::ptr::null_mut(), |s| s.into_raw())
}

/// Why the phone does not have a performance hint, by name, as JSON.
#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_performanceHintSupport(
    env: JNIEnv,
    _: JClass,
) -> jstring {
    #[cfg(have_av2_encode)]
    let missing = crate::perf_hints::missing();
    #[cfg(not(have_av2_encode))]
    let missing = std::collections::BTreeMap::from(
        ["frameTimes", "loadHint", "splitTimes"].map(|name| (name, "no AV2 encoder in this build")),
    );
    serde_json::to_string(&missing)
        .ok()
        .and_then(|s| env.new_string(s).ok())
        .map_or(std::ptr::null_mut(), |s| s.into_raw())
}

#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_setPerformanceHints(
    _: JNIEnv,
    _: JClass,
    frame_times: jboolean,
    load_hint: jboolean,
    split_times: jboolean,
) {
    #[cfg(have_av2_encode)]
    crate::perf_hints::turn_on(frame_times != 0, load_hint != 0, split_times != 0);
    #[cfg(not(have_av2_encode))]
    let _ = (frame_times, load_hint, split_times);
}

#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_join(
    mut env: JNIEnv,
    _: JClass,
    config_json: JString,
) {
    let json = text(&mut env, &config_json);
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

    #[cfg(have_av2_encode)]
    crate::perf_hints::set_frame_rate(cfg.fps.min(cfg.max_fps));

    let old = CALL.lock().replace(ActiveCall {
        stop,
        commands: cmd_tx,
        status: status.clone(),
        video_input: video_input.clone(),
        screen_input: screen_input.clone(),
    });
    if let Some(old) = old {
        let _ = old.stop.send(());
    }

    let draw: call::DrawParticipant = Arc::new(|participant_id, picture, rotation| {
        // Only this participant waits while the frame is drawn.
        let window = windows().lock().get(participant_id).cloned();
        if let Some(window) = window {
            window.lock().draw(picture, rotation);
        }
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
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_leave(_: JNIEnv, _: JClass) {
    if let Some(call) = CALL.lock().take() {
        let _ = call.stop.send(());
    }
    let open: Vec<_> = windows().lock().drain().map(|(_, window)| window).collect();
    for window in open {
        window.lock().close();
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_setSurface(
    mut env: JNIEnv,
    _: JClass,
    participant_id: JString,
    surface: JObject,
) {
    let key = text(&mut env, &participant_id);
    // First, also for a new surface: a surface takes one renderer at a time.
    close_window(&key);
    if !surface.is_null() {
        // SAFETY: valid for the running JNI call.
        let handle = unsafe { ANativeWindow_fromSurface(env.get_raw(), surface.as_raw()) };
        if !handle.is_null() {
            let window = Arc::new(Mutex::new(Window::new(handle)));
            windows().lock().insert(key, window);
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_onSurfaceChanged(
    mut env: JNIEnv,
    _: JClass,
    participant_id: JString,
    width: jint,
    height: jint,
) {
    let key = text(&mut env, &participant_id);
    let window = windows().lock().get(&key).cloned();
    if let Some(window) = window {
        window.lock().resize(width, height);
    }
}

#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_pushVideoFrame(
    env: JNIEnv,
    _: JClass,
    width: jint,
    height: jint,
    y_buf: JByteBuffer,
    y_row_stride: jint,
    u_buf: JByteBuffer,
    u_row_stride: jint,
    u_pixel_stride: jint,
    v_buf: JByteBuffer,
    v_row_stride: jint,
    v_pixel_stride: jint,
    rotation_deg: jint,
    mirror: jboolean,
    timestamp_us: jlong,
) -> jboolean {
    let video_input = match CALL.lock().as_ref() {
        Some(c) => c.video_input.clone(),
        None => return 0,
    };
    let (Some(y), Some(u), Some(v)) = (
        buffer_slice(&env, &y_buf),
        buffer_slice(&env, &u_buf),
        buffer_slice(&env, &v_buf),
    ) else {
        return 0;
    };
    let ok = video_input.push_yuv420(
        width.max(0) as usize,
        height.max(0) as usize,
        y,
        y_row_stride.max(0) as usize,
        u,
        u_row_stride.max(0) as usize,
        u_pixel_stride.max(0) as usize,
        v,
        v_row_stride.max(0) as usize,
        v_pixel_stride.max(0) as usize,
        rotation_deg,
        mirror != 0,
        timestamp_us,
    );
    u8::from(ok)
}

#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_setMicMuted(
    _: JNIEnv,
    _: JClass,
    muted: jboolean,
) {
    if let Some(c) = CALL.lock().as_ref() {
        let _ = c.commands.send(Command::SetMicMuted(muted != 0));
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_setCamMuted(
    _: JNIEnv,
    _: JClass,
    muted: jboolean,
) {
    if let Some(c) = CALL.lock().as_ref() {
        let _ = c.commands.send(Command::SetCamMuted(muted != 0));
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_applyConfig(
    mut env: JNIEnv,
    _: JClass,
    config_json: JString,
) {
    let json = text(&mut env, &config_json);
    if let Ok(cfg) = serde_json::from_str::<CallConfig>(&json) {
        #[cfg(have_av2_encode)]
        crate::perf_hints::set_frame_rate(cfg.fps.min(cfg.max_fps));
        if let Some(c) = CALL.lock().as_ref() {
            let _ = c.commands.send(Command::ApplyConfig(Box::new(cfg)));
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_setVisibleParticipants(
    mut env: JNIEnv,
    _: JClass,
    ids_json: JString,
) {
    let json = text(&mut env, &ids_json);
    if let Ok(ids) = serde_json::from_str::<Vec<String>>(&json) {
        if let Some(c) = CALL.lock().as_ref() {
            let _ = c.commands.send(Command::SetVisibleParticipants(ids));
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_computeLayout(
    mut env: JNIEnv,
    _: JClass,
    request_json: JString,
) -> jstring {
    let json = text(&mut env, &request_json);
    let Ok(req) = serde_json::from_str::<call::layout::LayoutRequest>(&json) else {
        return std::ptr::null_mut();
    };
    let layout = call::layout::compute_stage_layout(&req);
    serde_json::to_string(&layout)
        .ok()
        .and_then(|s| env.new_string(s).ok())
        .map_or(std::ptr::null_mut(), |s| s.into_raw())
}

#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_startScreenShare(
    _: JNIEnv,
    _: JClass,
    width: jint,
    height: jint,
    fps: jint,
) {
    if let Some(c) = CALL.lock().as_ref() {
        let _ = c.commands.send(Command::StartScreenShare {
            width: width.max(160) as u32,
            height: height.max(120) as u32,
            fps: fps.clamp(5, 30) as u32,
        });
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_stopScreenShare(
    _: JNIEnv,
    _: JClass,
) {
    if let Some(c) = CALL.lock().as_ref() {
        let _ = c.commands.send(Command::StopScreenShare);
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_pushScreenRgbaFrame(
    env: JNIEnv,
    _: JClass,
    width: jint,
    height: jint,
    rgba_buf: JByteBuffer,
    row_stride: jint,
    timestamp_us: jlong,
) -> jboolean {
    let screen_input = match CALL.lock().as_ref() {
        Some(c) => c.screen_input.clone(),
        None => return 0,
    };
    let Some(bytes) = buffer_slice(&env, &rgba_buf) else {
        return 0;
    };
    // Android PixelFormat.RGBA_8888 is [R,G,B,A] in memory (is_bgra = false -> libyuv ABGRToI420).
    let ok = screen_input.push_packed_rgb(
        width.max(0) as usize,
        height.max(0) as usize,
        bytes,
        row_stride.max(0) as usize,
        false,
        0,
        timestamp_us,
    );
    u8::from(ok)
}

#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2call_Native_status(
    env: JNIEnv,
    _: JClass,
) -> jstring {
    let status = CALL.lock().as_ref().map(|c| c.status.lock().clone());
    status
        .and_then(|s| serde_json::to_string(&s).ok())
        .and_then(|s| env.new_string(s).ok())
        .map_or(std::ptr::null_mut(), |s| s.into_raw())
}

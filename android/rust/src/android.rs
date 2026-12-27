//! The functions the Kotlin side calls, and drawing on its surface.

use std::ffi::c_void;
use std::sync::{Arc, OnceLock};

use jni::objects::{JClass, JObject, JString};
use jni::sys::{jint, jobject, jstring, JNI_VERSION_1_6};
use jni::{JNIEnv, JavaVM};
use livekit::webrtc::video_frame::{VideoBuffer, VideoFormatType};
use parking_lot::Mutex;
use tokio::runtime::Runtime;
use tokio::sync::oneshot;

use crate::receiver::{self, Status};

/// `WINDOW_FORMAT_RGBA_8888`
const RGBA: i32 = 1;

#[repr(C)]
struct Buffer {
    width: i32,
    height: i32,
    /// In pixels
    stride: i32,
    format: i32,
    bits: *mut c_void,
    reserved: [u32; 6],
}

extern "C" {
    fn ANativeWindow_fromSurface(env: *mut jni::sys::JNIEnv, surface: jobject) -> *mut c_void;
    fn ANativeWindow_release(window: *mut c_void);
    fn ANativeWindow_setBuffersGeometry(window: *mut c_void, w: i32, h: i32, format: i32) -> i32;
    fn ANativeWindow_lock(window: *mut c_void, buffer: *mut Buffer, dirty: *mut c_void) -> i32;
    fn ANativeWindow_unlockAndPost(window: *mut c_void) -> i32;
}

/// The surface on the screen. It comes and goes with the activity.
struct Window {
    handle: *mut c_void,
    size: (i32, i32),
}

// SAFETY: the handle is counted and only used under the mutex around it.
unsafe impl Send for Window {}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: from ANativeWindow_fromSurface, released once.
        unsafe { ANativeWindow_release(self.handle) }
    }
}

impl Window {
    /// The surface scales the picture to its own size.
    fn draw(&mut self, picture: &dyn VideoBuffer) {
        let size = (picture.width() as i32, picture.height() as i32);
        // SAFETY: the handle is valid, and the buffer is only used until
        // unlockAndPost, within the size that Android reports.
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
                // The names are those of libyuv: ABGR is R, G, B, A in memory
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

struct Call {
    stop: oneshot::Sender<()>,
    status: Arc<Mutex<Status>>,
}

static WINDOW: Mutex<Option<Window>> = Mutex::new(None);
static CALL: Mutex<Option<Call>> = Mutex::new(None);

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
            .with_tag("av2receiver"),
    );
    livekit::webrtc::android::initialize_android(&vm);
    JNI_VERSION_1_6
}

fn text(env: &mut JNIEnv, s: &JString) -> String {
    env.get_string(s).map(Into::into).unwrap_or_default()
}

#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2receiver_Native_join(
    mut env: JNIEnv,
    _: JClass,
    url: JString,
    token: JString,
    device: JString,
) {
    let url = text(&mut env, &url);
    let token = text(&mut env, &token);
    let device = text(&mut env, &device);
    let (stop, stopped) = oneshot::channel();
    let status = Arc::new(Mutex::new(Status {
        active: true,
        ..Default::default()
    }));
    let old = CALL.lock().replace(Call {
        stop,
        status: status.clone(),
    });
    if let Some(old) = old {
        let _ = old.stop.send(());
    }
    let draw: receiver::Draw = Arc::new(|picture| {
        if let Some(window) = WINDOW.lock().as_mut() {
            window.draw(picture);
        }
    });
    runtime().spawn(receiver::run(url, token, device, draw, status, stopped));
}

#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2receiver_Native_leave(_: JNIEnv, _: JClass) {
    if let Some(call) = CALL.lock().take() {
        let _ = call.stop.send(());
    }
}

/// `surface` is null when the old one goes away. It is not used after this
/// returns, which Android asks for.
#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2receiver_Native_setSurface(
    env: JNIEnv,
    _: JClass,
    surface: JObject,
) {
    let window = if surface.is_null() {
        None
    } else {
        // SAFETY: both come from the running JNI call.
        let handle = unsafe { ANativeWindow_fromSurface(env.get_raw(), surface.as_raw()) };
        (!handle.is_null()).then_some(Window {
            handle,
            size: (0, 0),
        })
    };
    *WINDOW.lock() = window;
}

/// The state as JSON, or null without a call.
#[no_mangle]
pub extern "system" fn Java_io_github_czoli1976_av2receiver_Native_status(
    env: JNIEnv,
    _: JClass,
) -> jstring {
    let status = CALL.lock().as_ref().map(|c| c.status.lock().clone());
    status
        .and_then(|s| serde_json::to_string(&s).ok())
        .and_then(|s| env.new_string(s).ok())
        .map_or(std::ptr::null_mut(), |s| s.into_raw())
}

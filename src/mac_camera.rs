//! The camera through AVFoundation itself, for the preview while nothing is
//! published: macOS draws it in our window, so no picture passes through the app.

// objc 0.2 macros name a cfg this compiler does not know.
#![allow(unexpected_cfgs)]

use std::ffi::{c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use objc::rc::{autoreleasepool, StrongPtr};
use objc::runtime::{Object, BOOL, NO, YES};
use objc::{class, msg_send, sel, sel_impl};
use parking_lot::Mutex;

use crate::capture::CameraFormat;

type Id = *mut Object;

#[repr(C)]
#[derive(Clone, Copy)]
struct Dimensions {
    width: i32,
    height: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CgRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[link(name = "AVFoundation", kind = "framework")]
extern "C" {}

#[link(name = "QuartzCore", kind = "framework")]
extern "C" {}

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMVideoFormatDescriptionGetDimensions(description: *const c_void) -> Dimensions;
}

/// The preview layer of a running session, with a number to tell sessions apart.
struct Running(u64, StrongPtr);
// Core Animation and AVFoundation objects can be used from any thread
unsafe impl Send for Running {}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);
static SESSIONS: AtomicU64 = AtomicU64::new(1);

unsafe fn string(s: &CStr) -> Id {
    msg_send![class!(NSString), stringWithUTF8String: s.as_ptr()]
}

unsafe fn items(array: Id) -> Vec<Id> {
    let count: usize = msg_send![array, count];
    (0..count)
        .map(|i| msg_send![array, objectAtIndex: i])
        .collect()
}

unsafe fn device(unique_id: &str) -> Result<Id> {
    let id = CString::new(unique_id)?;
    let device: Id = msg_send![class!(AVCaptureDevice), deviceWithUniqueID: string(&id)];
    if device.is_null() {
        return Err(anyhow!("the camera is not connected"));
    }
    Ok(device)
}

unsafe fn size(format: Id) -> (u32, u32) {
    let description: *const c_void = msg_send![format, formatDescription];
    let d = CMVideoFormatDescriptionGetDimensions(description);
    (d.width as u32, d.height as u32)
}

/// Each format of the device with its frame rate ranges at their highest rate.
unsafe fn device_formats(device: Id) -> Vec<(CameraFormat, Id, Id)> {
    let mut out = Vec::new();
    for format in items(msg_send![device, formats]) {
        let (width, height) = size(format);
        for range in items(msg_send![format, videoSupportedFrameRateRanges]) {
            let rate: f64 = msg_send![range, maxFrameRate];
            let fps = rate as u32;
            out.push((CameraFormat { width, height, fps }, format, range));
        }
    }
    out
}

/// The formats of a camera, without opening it.
pub fn formats(unique_id: &str) -> Result<Vec<CameraFormat>> {
    autoreleasepool(|| unsafe {
        let device = device(unique_id)?;
        Ok(device_formats(device).into_iter().map(|f| f.0).collect())
    })
}

/// Run the camera for `View` until `stop` is set. `on_start` gets the format in
/// use, `alive` is called twice a second while the camera runs.
pub fn run(
    unique_id: &str,
    want: CameraFormat,
    stop: &AtomicBool,
    on_start: impl FnOnce(CameraFormat),
    mut alive: impl FnMut(),
) -> Result<()> {
    autoreleasepool(|| unsafe {
        let device = device(unique_id)?;
        let session: Id = msg_send![class!(AVCaptureSession), alloc];
        let session = StrongPtr::new(msg_send![session, init]);
        let input: Id = msg_send![class!(AVCaptureDeviceInput),
            deviceInputWithDevice: device error: std::ptr::null_mut::<Id>()];
        if input.is_null() {
            return Err(anyhow!("macOS does not let the app open the camera"));
        }
        let accepted: BOOL = msg_send![*session, canAddInput: input];
        if accepted == NO {
            return Err(anyhow!("the camera cannot be used"));
        }
        let _: () = msg_send![*session, addInput: input];
        let layer: Id = msg_send![class!(AVCaptureVideoPreviewLayer), layerWithSession: *session];
        let layer = StrongPtr::retain(layer);
        // As sent to the encoder: not mirrored
        let connection: Id = msg_send![*layer, connection];
        let can_mirror: BOOL = msg_send![connection, isVideoMirroringSupported];
        if can_mirror == YES {
            let _: () = msg_send![connection, setAutomaticallyAdjustsVideoMirroring: NO];
            let _: () = msg_send![connection, setVideoMirrored: NO];
        }

        // Locked until the session runs, or it would choose a format of its own
        let locked: BOOL = msg_send![device, lockForConfiguration: std::ptr::null_mut::<Id>()];
        if locked == YES {
            let chosen = device_formats(device)
                .into_iter()
                .filter(|(f, ..)| (f.width, f.height) == (want.width, want.height))
                .min_by_key(|(f, ..)| f.fps.abs_diff(want.fps));
            if let Some((_, format, range)) = chosen {
                let _: () = msg_send![device, setActiveFormat: format];
                let duration: Id = msg_send![range, valueForKey: string(c"minFrameDuration")];
                for key in [
                    c"activeVideoMinFrameDuration",
                    c"activeVideoMaxFrameDuration",
                ] {
                    let _: () = msg_send![device, setValue: duration forKey: string(key)];
                }
            }
        }
        let _: () = msg_send![*session, startRunning];
        if locked == YES {
            let _: () = msg_send![device, unlockForConfiguration];
        }

        let number = SESSIONS.fetch_add(1, Ordering::Relaxed);
        *RUNNING.lock() = Some(Running(number, layer));
        let (width, height) = size(msg_send![device, activeFormat]);
        on_start(CameraFormat {
            width,
            height,
            fps: want.fps,
        });
        let mut checked = Instant::now();
        let mut last_run = Instant::now();
        let result = loop {
            if stop.load(Ordering::SeqCst) {
                break Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
            if checked.elapsed() < Duration::from_millis(500) {
                continue;
            }
            checked = Instant::now();
            let running: BOOL = msg_send![*session, isRunning];
            let connected: BOOL = msg_send![device, isConnected];
            if running == YES && connected == YES {
                last_run = Instant::now();
                alive();
            } else if last_run.elapsed() > Duration::from_secs(3) {
                break Err(anyhow!("the camera stopped"));
            }
        };
        *RUNNING.lock() = None;
        let _: () = msg_send![*session, stopRunning];
        result
    })
}

/// Shows the running camera on top of the window. For the main thread only.
#[derive(Default)]
pub struct View {
    /// The session's number, a layer that cuts off what is outside the visible
    /// part, and the camera's layer inside it.
    shown: Option<(u64, StrongPtr, StrongPtr)>,
}

impl View {
    /// `place` is where the picture goes and the part of the window that may show
    /// it, in points from the top left corner of the window. None hides it.
    pub fn update(&mut self, ns_view: *mut c_void, place: Option<(egui::Rect, egui::Rect)>) {
        let number = RUNNING.lock().as_ref().map(|r| r.0);
        if number.is_none() && self.shown.is_none() {
            return;
        }
        autoreleasepool(|| unsafe {
            let _: () = msg_send![class!(CATransaction), begin];
            // No animation when it moves
            let _: () = msg_send![class!(CATransaction), setDisableActions: YES];
            if self.shown.as_ref().map(|s| s.0) != number {
                if let Some((_, clip, _)) = self.shown.take() {
                    let _: () = msg_send![*clip, removeFromSuperlayer];
                }
            }
            let root: Id = msg_send![ns_view as Id, layer];
            if self.shown.is_none() && !root.is_null() {
                if let Some(Running(number, layer)) = &*RUNNING.lock() {
                    let clip: Id = msg_send![class!(CALayer), layer];
                    let _: () = msg_send![clip, setMasksToBounds: YES];
                    let _: () = msg_send![clip, setZPosition: 1.0f64];
                    let _: () = msg_send![clip, addSublayer: **layer];
                    let _: () = msg_send![root, addSublayer: clip];
                    self.shown = Some((*number, StrongPtr::retain(clip), layer.clone()));
                }
            }
            if let Some((_, clip, layer)) = &self.shown {
                let place = place
                    .map(|(picture, visible)| (picture, picture.intersect(visible)))
                    .filter(|(_, part)| part.is_positive());
                let _: () = msg_send![**clip, setHidden: if place.is_some() { NO } else { YES }];
                if let Some((picture, part)) = place {
                    let bounds: CgRect = msg_send![root, bounds];
                    let from_top: BOOL = msg_send![root, contentsAreFlipped];
                    let within = |r: egui::Rect, outer_top: f32, outer_height: f64, left: f32| {
                        let top = (r.top() - outer_top) as f64;
                        let height = r.height() as f64;
                        CgRect {
                            x: (r.left() - left) as f64,
                            y: if from_top == YES {
                                top
                            } else {
                                outer_height - top - height
                            },
                            width: r.width() as f64,
                            height,
                        }
                    };
                    let frame = within(part, 0.0, bounds.height, 0.0);
                    let _: () = msg_send![**clip, setFrame: frame];
                    let frame = within(picture, part.top(), part.height() as f64, part.left());
                    let _: () = msg_send![**layer, setFrame: frame];
                }
            }
            let _: () = msg_send![class!(CATransaction), commit];
        });
    }
}

#[cfg(test)]
mod tests {
    /// Every camera of this Mac has formats, and listing them opens none.
    #[test]
    fn lists_formats() {
        for camera in nokhwa::query(nokhwa::utils::ApiBackend::Auto).unwrap_or_default() {
            let formats = super::formats(&camera.misc()).unwrap();
            println!("{}: {formats:?}", camera.human_name());
            assert!(!formats.is_empty());
        }
        assert!(super::formats("no such camera").is_err());
    }
}

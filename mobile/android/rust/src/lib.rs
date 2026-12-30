//! Android JNI bridge and OpenGL ES 3 YUV renderer backed by `av2-call-core`.

#[cfg(target_os = "android")]
mod android;
#[cfg(any(test, all(target_os = "android", have_av2_encode)))]
mod frame_times;
#[cfg(target_os = "android")]
mod gl_render;
#[cfg(all(target_os = "android", have_av2_encode))]
mod perf_hints;
mod receiver;

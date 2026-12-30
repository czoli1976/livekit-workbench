//! Android JNI bridge and OpenGL ES 3 YUV renderer backed by `av2-call-core`.

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
mod gl_render;
mod receiver;

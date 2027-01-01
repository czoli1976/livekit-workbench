#ifndef AV2CALL_H
#define AV2CALL_H

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/// Callback invoked synchronously on the decode thread for each remote video
/// frame as planar 8-bit I420 (zero-copy from dav2d).
/// The plane pointers are only valid for the duration of the callback;
/// `rotation_deg` is 0, 90, 180, or 270 degrees clockwise.
typedef void (*Av2CallFrameCallback)(
    const char* participant_id,
    int32_t width,
    int32_t height,
    int32_t rotation_deg,
    const uint8_t* y_ptr,
    int32_t y_stride,
    const uint8_t* u_ptr,
    int32_t u_stride,
    const uint8_t* v_ptr,
    int32_t v_stride,
    void* user_data
);

/// Initializes Rust stderr logging once.
void av2call_init_logging(void);

/// Registers (or clears when cb == NULL) the remote video frame callback.
void av2call_set_frame_callback(Av2CallFrameCallback cb, void* user_data);

/// Returns a heap-allocated JSON string describing codec capabilities.
/// Caller must release with `av2call_free_string`.
char* av2call_capabilities(void);

/// Joins a call using a JSON CallConfig payload. Ends any existing call first.
void av2call_join(const char* config_json);

/// Ends the active call and releases resources.
void av2call_leave(void);

/// Returns a heap-allocated JSON string with the live CallStatus, or NULL.
/// Caller must release with `av2call_free_string`.
char* av2call_status(void);

/// Toggles local microphone mute on the active call.
void av2call_set_mic_muted(bool muted);

/// Toggles local camera mute on the active call.
void av2call_set_cam_muted(bool muted);

/// Re-applies live publish settings (JSON CallConfig) during an active call.
void av2call_apply_config(const char* config_json);

/// Informs the engine which remote participant IDs (JSON string array) are
/// currently visible on screen so off-screen overflow streams pause decoding.
void av2call_set_visible_participants(const char* ids_json);

/// Pure stage layout solver shared with Android: takes a JSON LayoutRequest
/// and returns a heap-allocated JSON StageLayout (free with `av2call_free_string`).
char* av2call_compute_layout(const char* request_json);

/// Pushes a captured NV12 (420YpCbCr8BiPlanar) camera frame into the active
/// call's NativeVideoSource. Returns true if accepted.
bool av2call_push_nv12_frame(
    int32_t width,
    int32_t height,
    const uint8_t* y_ptr,
    int32_t y_stride,
    const uint8_t* uv_ptr,
    int32_t uv_stride,
    int32_t rotation_deg,
    bool mirror,
    int64_t timestamp_us
);

/// Starts publishing an in-process screen/content share track on the active room.
void av2call_start_screen_share(int32_t width, int32_t height, int32_t fps);

/// Stops and unpublishes the active screen/content share track.
void av2call_stop_screen_share(void);

/// Pushes an NV12 screen-share frame from ScreenCaptureKit into the active room.
bool av2call_push_screen_nv12_frame(
    int32_t width,
    int32_t height,
    const uint8_t* y_ptr,
    int32_t y_stride,
    const uint8_t* uv_ptr,
    int32_t uv_stride,
    int32_t rotation_deg,
    int64_t timestamp_us
);

/// Pushes a 32BGRA screen-share frame from ScreenCaptureKit into the active room.
bool av2call_push_screen_bgra_frame(
    int32_t width,
    int32_t height,
    const uint8_t* bgra_ptr,
    int32_t row_stride,
    int32_t rotation_deg,
    int64_t timestamp_us
);

/// Releases any string returned by `av2call_capabilities` or `av2call_status`.
void av2call_free_string(char* ptr);

#ifdef __cplusplus
}
#endif

#endif /* AV2CALL_H */

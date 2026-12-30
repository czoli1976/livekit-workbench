import Foundation

enum NativeBridge {
    private static var initialized = false

    static func initialize() {
        guard !initialized else { return }
        initialized = true
        av2call_init_logging()
        av2call_set_frame_callback({ participantIdPtr, width, height, rotationDeg, yPtr, yStride, uPtr, uStride, vPtr, vStride, _ in
            guard let participantIdPtr, let yPtr, let uPtr, let vPtr else { return }
            let participantId = String(cString: participantIdPtr)
            RemoteFrameRouter.shared.deliver(
                participantId: participantId,
                width: Int(width),
                height: Int(height),
                rotationDeg: Int(rotationDeg),
                yPtr: yPtr,
                yStride: Int(yStride),
                uPtr: uPtr,
                uStride: Int(uStride),
                vPtr: vPtr,
                vStride: Int(vStride)
            )
        }, nil)
    }

    static func capabilities() -> DeviceCaps {
        initialize()
        guard let ptr = av2call_capabilities() else { return DeviceCaps() }
        defer { av2call_free_string(ptr) }
        return DeviceCaps.fromJSON(String(cString: ptr))
    }

    static func join(configJson: String) {
        initialize()
        configJson.withCString { cstr in
            av2call_join(cstr)
        }
    }

    static func leave() {
        av2call_leave()
    }

    static func status() -> CallStatusModel? {
        guard let ptr = av2call_status() else { return nil }
        defer { av2call_free_string(ptr) }
        return CallStatusModel.fromJSON(String(cString: ptr))
    }

    static func setMicMuted(_ muted: Bool) {
        av2call_set_mic_muted(muted)
    }

    static func setCamMuted(_ muted: Bool) {
        av2call_set_cam_muted(muted)
    }

    static func applyConfig(configJson: String) {
        configJson.withCString { cstr in
            av2call_apply_config(cstr)
        }
    }

    static func setVisibleParticipants(_ ids: [String]) {
        guard let data = try? JSONEncoder().encode(ids),
              let json = String(data: data, encoding: .utf8)
        else { return }
        json.withCString { cstr in
            av2call_set_visible_participants(cstr)
        }
    }

    static func computeLayout(_ request: StageLayoutRequest) -> StageLayoutModel {
        guard let data = try? JSONEncoder().encode(request),
              let json = String(data: data, encoding: .utf8)
        else { return StageLayoutModel() }
        return json.withCString { cstr in
            guard let ptr = av2call_compute_layout(cstr) else { return StageLayoutModel() }
            defer { av2call_free_string(ptr) }
            return StageLayoutModel.fromJSON(String(cString: ptr))
        }
    }

    static func pushNV12Frame(
        width: Int32,
        height: Int32,
        yPtr: UnsafePointer<UInt8>,
        yStride: Int32,
        uvPtr: UnsafePointer<UInt8>,
        uvStride: Int32,
        rotationDeg: Int32,
        mirror: Bool,
        timestampUs: Int64
    ) -> Bool {
        av2call_push_nv12_frame(
            width,
            height,
            yPtr,
            yStride,
            uvPtr,
            uvStride,
            rotationDeg,
            mirror,
            timestampUs
        )
    }

    static func startScreenShare(width: Int32, height: Int32, fps: Int32) {
        av2call_start_screen_share(width, height, fps)
    }

    static func stopScreenShare() {
        av2call_stop_screen_share()
    }

    static func pushScreenNV12Frame(
        width: Int32,
        height: Int32,
        yPtr: UnsafePointer<UInt8>,
        yStride: Int32,
        uvPtr: UnsafePointer<UInt8>,
        uvStride: Int32,
        rotationDeg: Int32,
        timestampUs: Int64
    ) -> Bool {
        av2call_push_screen_nv12_frame(
            width,
            height,
            yPtr,
            yStride,
            uvPtr,
            uvStride,
            rotationDeg,
            timestampUs
        )
    }

    static func pushScreenBGRAFrame(
        width: Int32,
        height: Int32,
        bgraPtr: UnsafePointer<UInt8>,
        rowStride: Int32,
        rotationDeg: Int32,
        timestampUs: Int64
    ) -> Bool {
        av2call_push_screen_bgra_frame(
            width,
            height,
            bgraPtr,
            rowStride,
            rotationDeg,
            timestampUs
        )
    }
}

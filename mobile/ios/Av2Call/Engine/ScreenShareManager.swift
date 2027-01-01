import CoreImage
import CoreMedia
import CoreVideo
import Foundation
import OSLog
import UIKit

#if canImport(ScreenCaptureKit)
import ScreenCaptureKit
#endif

/// Caps screen-share dimensions to keep software/hardware encoders crisp and responsive
/// (longest edge ≤ 1280 px, aligned to 16 px; fallback 1280×720).
enum ScreenShareFrameSize {
    static let maxEdge: CGFloat = 1280
    static let alignment: Int = 16

    static func outputSize(contentRect: CGRect, pointPixelScale: CGFloat) -> (width: Int, height: Int) {
        let rawW = Int((contentRect.width * pointPixelScale).rounded())
        let rawH = Int((contentRect.height * pointPixelScale).rounded())
        return outputSize(inputWidth: rawW, inputHeight: rawH)
    }

    static func outputSize(inputWidth: Int, inputHeight: Int) -> (width: Int, height: Int) {
        guard inputWidth > 0, inputHeight > 0 else { return (1280, 720) }
        var w = CGFloat(inputWidth)
        var h = CGFloat(inputHeight)
        let longest = max(w, h)
        if longest > maxEdge {
            let scale = maxEdge / longest
            w = (w * scale).rounded()
            h = (h * scale).rounded()
        }
        let align = { (v: CGFloat) -> Int in
            let iv = max(alignment, Int(v.rounded()))
            return ((iv + alignment - 1) / alignment) * alignment
        }
        return (align(w), align(h))
    }
}

/// Manages in-process iOS 27 `ScreenCaptureKit` + `SCContentSharingPicker` content sharing.
///
/// Runs directly inside the main app process (no Broadcast Upload Extension and no 50 MB
/// jetsam memory ceiling), feeding NV12 or BGRA frames straight into `av2-call-core`'s
/// `TrackSource::Screenshare` track so SVT-AV2 (or any selected codec) can encode live content.
@MainActor
final class ScreenShareManager: ObservableObject {
    @Published private(set) var isSharing: Bool = false

    var isSupported: Bool {
        #if canImport(ScreenCaptureKit)
        if #available(iOS 27, *) {
            return true
        }
        #endif
        return false
    }

    var onStarted: ((Int, Int, Int) -> Void)?
    var onStopped: (() -> Void)?

    private var impl: AnyObject?

    func activate() {
        #if canImport(ScreenCaptureKit)
        if #available(iOS 27, *) {
            if impl == nil {
                let controller = ScreenCaptureKitShareImpl()
                controller.onStateChange = { [weak self] sharing, width, height, fps in
                    Task { @MainActor [weak self] in
                        guard let self else { return }
                        let wasSharing = self.isSharing
                        self.isSharing = sharing
                        if sharing {
                            self.onStarted?(width, height, fps)
                        } else if wasSharing {
                            self.onStopped?()
                        }
                    }
                }
                impl = controller
            }
            (impl as? ScreenCaptureKitShareImpl)?.activate()
        }
        #endif
    }

    func presentPickerOrStop() {
        #if canImport(ScreenCaptureKit)
        if #available(iOS 27, *) {
            guard let controller = impl as? ScreenCaptureKitShareImpl else { return }
            if isSharing {
                controller.stopSharing()
            } else {
                controller.presentPicker()
            }
        }
        #endif
    }

    func stopSharing() {
        #if canImport(ScreenCaptureKit)
        if #available(iOS 27, *) {
            (impl as? ScreenCaptureKitShareImpl)?.stopSharing()
        }
        #endif
        isSharing = false
    }

    func deactivate() {
        #if canImport(ScreenCaptureKit)
        if #available(iOS 27, *) {
            (impl as? ScreenCaptureKitShareImpl)?.deactivate()
        }
        #endif
        isSharing = false
    }
}

#if canImport(ScreenCaptureKit)
@available(iOS 27, *)
private final class ScreenCaptureKitShareImpl: NSObject, SCContentSharingPickerObserver, SCStreamDelegate, SCStreamOutput, @unchecked Sendable {
    private let logger = Logger(subsystem: "io.github.czoli1976.av2call", category: "ScreenShare")
    private let sampleQueue = DispatchQueue(label: "io.github.czoli1976.av2call.screenshare.capture", qos: .userInteractive)
    private let retransmitQueue = DispatchQueue(label: "io.github.czoli1976.av2call.screenshare.retransmit")
    private let frameLock = NSLock()
    private let ciContext = CIContext(options: [.useSoftwareRenderer: false])

    /// Called on arbitrary queue; receiver hops to MainActor.
    /// Params: (isSharing, width, height, fps)
    var onStateChange: ((Bool, Int, Int, Int) -> Void)?

    private var stream: SCStream?
    private var isActivated = false

    // Protected by frameLock
    private weak var activeStreamRef: SCStream?
    private var deliveryEnabled: Bool = false
    private var lastPixelBuffer: CVPixelBuffer?
    private var lastRotationDeg: Int32 = 0
    private var lastTimestampSec: Double = -1
    private var retransmitTimer: DispatchSourceTimer?
    private var timerGen: UInt64 = 0
    private var fallbackBgraBuffer: CVPixelBuffer?
    private var fallbackBgraSize: (Int, Int) = (0, 0)

    private static let targetFps = 15
    private static let duplicateThresholdSec = 0.002
    private static let retransmitIntervalMs = 250

    func activate() {
        onMainSync {
            guard !self.isActivated else { return }
            let picker = SCContentSharingPicker.shared
            picker.add(self)
            picker.isActive = true
            self.isActivated = true
        }
    }

    func deactivate() {
        onMainSync {
            guard self.isActivated else { return }
            let picker = SCContentSharingPicker.shared
            picker.isActive = false
            picker.remove(self)
            self.isActivated = false
            self.stopStreamOnMain(notify: true)
        }
    }

    func presentPicker() {
        onMainSync {
            let picker = SCContentSharingPicker.shared
            guard picker.isActive else { return }
            picker.present()
        }
    }

    func stopSharing() {
        onMainSync {
            self.stopStreamOnMain(notify: true)
        }
    }

    private func onMainSync(_ work: @escaping () -> Void) {
        if Thread.isMainThread {
            work()
        } else {
            DispatchQueue.main.sync(execute: work)
        }
    }

    private func apply(filter: SCContentFilter) {
        dispatchPrecondition(condition: .onQueue(.main))
        // Stop any previous stream before creating the replacement so its stop
        // callback cannot tear down the new share.
        stopStreamOnMain(notify: false)

        let size = ScreenShareFrameSize.outputSize(
            contentRect: filter.contentRect,
            pointPixelScale: CGFloat(filter.pointPixelScale)
        )
        let config = SCStreamConfiguration()
        config.width = size.width
        config.height = size.height
        // SCStreamConfiguration.minimumFrameInterval is unavailable on iOS 27;
        // Self.targetFps is enforced by WebRTC's track encoding max_framerate.
        config.capturesAudio = false

        let newStream = SCStream(filter: filter, configuration: config, delegate: self)
        do {
            try newStream.addStreamOutput(self, type: .screen, sampleHandlerQueue: sampleQueue)
        } catch {
            logger.error("Failed to attach ScreenCaptureKit output: \(error.localizedDescription, privacy: .public)")
            onStateChange?(false, 0, 0, 0)
            return
        }

        self.stream = newStream
        frameLock.lock()
        activeStreamRef = newStream
        deliveryEnabled = true
        frameLock.unlock()
        onStateChange?(true, size.width, size.height, Self.targetFps)

        newStream.startCapture { [weak self] error in
            guard let error else { return }
            let nsErr = error as NSError
            DispatchQueue.main.async { [weak self] in
                guard let self, self.stream === newStream else { return }
                self.logger.error("Screen capture start failed: \(nsErr.localizedDescription, privacy: .public)")
                self.stopStreamOnMain(notify: true)
            }
        }
    }

    private func stopStreamOnMain(notify: Bool) {
        dispatchPrecondition(condition: .onQueue(.main))
        cancelRetransmitAndClearLastFrame()
        guard let active = stream else {
            if notify { onStateChange?(false, 0, 0, 0) }
            return
        }
        stream = nil
        active.stopCapture { _ in }
        if notify {
            onStateChange?(false, 0, 0, 0)
        }
    }

    // MARK: - SCContentSharingPickerObserver

    func contentSharingPicker(_ picker: SCContentSharingPicker, didCancelFor stream: SCStream?) {
        // User dismissed picker without changing active share.
    }

    func contentSharingPicker(_ picker: SCContentSharingPicker, didUpdateWith filter: SCContentFilter, for stream: SCStream?) {
        DispatchQueue.main.async { [weak self] in
            guard let self, self.isActivated else { return }
            self.apply(filter: filter)
        }
    }

    func contentSharingPickerStartDidFailWithError(_ error: Error) {
        logger.error("Content sharing picker failed: \(error.localizedDescription, privacy: .public)")
        DispatchQueue.main.async { [weak self] in
            self?.stopStreamOnMain(notify: true)
        }
    }

    // MARK: - SCStreamDelegate

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        let nsErr = error as NSError
        DispatchQueue.main.async { [weak self] in
            guard let self, self.stream === stream else { return }
            let isExpected = nsErr.domain == SCStreamErrorDomain &&
                (nsErr.code == SCStreamError.Code.userStopped.rawValue || nsErr.code == -3821)
            if !isExpected {
                self.logger.error("Screen capture stopped: \(nsErr.localizedDescription, privacy: .public)")
            }
            self.stream = nil
            self.cancelRetransmitAndClearLastFrame()
            self.onStateChange?(false, 0, 0, 0)
        }
    }

    // MARK: - SCStreamOutput

    func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen,
              CMSampleBufferIsValid(sampleBuffer),
              CMSampleBufferDataIsReady(sampleBuffer),
              isForwardableStatus(sampleBuffer),
              let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer)
        else { return }

        // Drop overlapping frame rather than queueing backpressure.
        guard frameLock.try() else { return }
        defer { frameLock.unlock() }
        guard deliveryEnabled, activeStreamRef === stream else { return }

        let pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        let ptsSec = CMTimeGetSeconds(pts)
        if ptsSec.isFinite && lastTimestampSec >= 0 && abs(ptsSec - lastTimestampSec) < Self.duplicateThresholdSec {
            return
        }
        if ptsSec.isFinite {
            lastTimestampSec = ptsSec
        }

        let rotDeg = resolveRotationDegrees(sampleBuffer: sampleBuffer)
        let tsUs = ptsSec.isFinite ? Int64(ptsSec * 1_000_000.0) : Int64(CACurrentMediaTime() * 1_000_000.0)

        lastPixelBuffer = pixelBuffer
        lastRotationDeg = rotDeg
        pushPixelBufferLocked(pixelBuffer, rotationDeg: rotDeg, timestampUs: tsUs)
        scheduleRetransmitLocked()
    }

    private func isForwardableStatus(_ sampleBuffer: CMSampleBuffer) -> Bool {
        guard let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
              let rawVal = attachments.first?[.status]
        else { return false }
        let rawInt: Int? = (rawVal as? NSNumber)?.intValue ?? (rawVal as? Int)
        guard let rawInt, let status = SCFrameStatus(rawValue: rawInt) else { return false }
        return status == .complete || status == .started
    }

    /// iOS 27 declares `SCStreamFrameInfo.videoOrientation` but may omit it on device,
    /// so fall back to the active scene's interface orientation when absent.
    private func resolveRotationDegrees(sampleBuffer: CMSampleBuffer) -> Int32 {
        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
           let raw = (attachments.first?[.videoOrientation] as? NSNumber)?.uint32Value,
           (1...8).contains(raw),
           let cgOri = CGImagePropertyOrientation(rawValue: raw)
        {
            switch cgOri {
            case .right, .rightMirrored: return 90
            case .down, .downMirrored: return 180
            case .left, .leftMirrored: return 270
            default: return 0
            }
        }
        return 0
    }

    private func pushPixelBufferLocked(_ pb: CVPixelBuffer, rotationDeg: Int32, timestampUs: Int64) {
        let fmt = CVPixelBufferGetPixelFormatType(pb)
        let width = CVPixelBufferGetWidth(pb)
        let height = CVPixelBufferGetHeight(pb)
        guard width >= 2, height >= 2 else { return }

        if fmt == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange ||
           fmt == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
        {
            CVPixelBufferLockBaseAddress(pb, .readOnly)
            defer { CVPixelBufferUnlockBaseAddress(pb, .readOnly) }
            guard let yBase = CVPixelBufferGetBaseAddressOfPlane(pb, 0),
                  let uvBase = CVPixelBufferGetBaseAddressOfPlane(pb, 1)
            else { return }
            let yStride = CVPixelBufferGetBytesPerRowOfPlane(pb, 0)
            let uvStride = CVPixelBufferGetBytesPerRowOfPlane(pb, 1)
            _ = NativeBridge.pushScreenNV12Frame(
                width: Int32(width),
                height: Int32(height),
                yPtr: yBase.assumingMemoryBound(to: UInt8.self),
                yStride: Int32(yStride),
                uvPtr: uvBase.assumingMemoryBound(to: UInt8.self),
                uvStride: Int32(uvStride),
                rotationDeg: rotationDeg,
                timestampUs: timestampUs
            )
            return
        }

        if fmt == kCVPixelFormatType_32BGRA {
            CVPixelBufferLockBaseAddress(pb, .readOnly)
            defer { CVPixelBufferUnlockBaseAddress(pb, .readOnly) }
            guard let base = CVPixelBufferGetBaseAddress(pb) else { return }
            let stride = CVPixelBufferGetBytesPerRow(pb)
            _ = NativeBridge.pushScreenBGRAFrame(
                width: Int32(width),
                height: Int32(height),
                bgraPtr: base.assumingMemoryBound(to: UInt8.self),
                rowStride: Int32(stride),
                rotationDeg: rotationDeg,
                timestampUs: timestampUs
            )
            return
        }

        // Fallback for exotic formats: GPU CIContext render to reusable 32BGRA buffer.
        let target = ScreenShareFrameSize.outputSize(inputWidth: width, inputHeight: height)
        if fallbackBgraBuffer == nil || fallbackBgraSize.0 != target.width || fallbackBgraSize.1 != target.height {
            var out: CVPixelBuffer?
            CVPixelBufferCreate(
                kCFAllocatorDefault,
                target.width,
                target.height,
                kCVPixelFormatType_32BGRA,
                nil,
                &out
            )
            fallbackBgraBuffer = out
            fallbackBgraSize = (target.width, target.height)
        }
        guard let dst = fallbackBgraBuffer else { return }
        var ciImage = CIImage(cvPixelBuffer: pb)
        if width != target.width || height != target.height {
            ciImage = ciImage.transformed(by: CGAffineTransform(
                scaleX: CGFloat(target.width) / CGFloat(width),
                y: CGFloat(target.height) / CGFloat(height)
            ))
        }
        ciContext.render(ciImage, to: dst)
        CVPixelBufferLockBaseAddress(dst, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(dst, .readOnly) }
        guard let base = CVPixelBufferGetBaseAddress(dst) else { return }
        _ = NativeBridge.pushScreenBGRAFrame(
            width: Int32(target.width),
            height: Int32(target.height),
            bgraPtr: base.assumingMemoryBound(to: UInt8.self),
            rowStride: Int32(CVPixelBufferGetBytesPerRow(dst)),
            rotationDeg: rotationDeg,
            timestampUs: timestampUs
        )
    }

    /// ScreenCaptureKit stops emitting buffers when the screen is static; re-push
    /// the last frame every 250 ms so WebRTC keyframes & remote decoders stay alive.
    private func scheduleRetransmitLocked() {
        timerGen &+= 1
        let gen = timerGen
        retransmitTimer?.cancel()
        let timer = DispatchSource.makeTimerSource(flags: .strict, queue: retransmitQueue)
        timer.schedule(deadline: .now() + .milliseconds(Self.retransmitIntervalMs), leeway: .milliseconds(25))
        timer.setEventHandler { [weak self] in
            self?.retransmitIfCurrent(expectedGen: gen)
        }
        retransmitTimer = timer
        timer.activate()
    }

    private func retransmitIfCurrent(expectedGen: UInt64) {
        guard frameLock.try() else { return }
        defer { frameLock.unlock() }
        guard timerGen == expectedGen, let pb = lastPixelBuffer else { return }
        let tsUs = Int64(CACurrentMediaTime() * 1_000_000.0)
        pushPixelBufferLocked(pb, rotationDeg: lastRotationDeg, timestampUs: tsUs)
        scheduleRetransmitLocked()
    }

    private func cancelRetransmitAndClearLastFrame() {
        frameLock.lock()
        deliveryEnabled = false
        activeStreamRef = nil
        timerGen &+= 1
        retransmitTimer?.cancel()
        retransmitTimer = nil
        lastPixelBuffer = nil
        lastTimestampSec = -1
        fallbackBgraBuffer = nil
        fallbackBgraSize = (0, 0)
        frameLock.unlock()
    }
}
#endif

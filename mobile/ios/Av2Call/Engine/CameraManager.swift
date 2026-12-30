import AVFoundation
import CoreMedia
import CoreVideo
import SwiftUI
import UIKit

/// Captures NV12 frames from the iPhone camera on a serial queue, drops late
/// frames cleanly, and forwards them to Rust `av2call_push_nv12_frame`.
final class CameraManager: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate {
    let session = AVCaptureSession()

    private let queue = DispatchQueue(label: "io.github.czoli1976.av2call.camera", qos: .userInteractive)
    private let videoOutput = AVCaptureVideoDataOutput()

    private var currentFront: Bool = true
    private var currentWidth: Int = 640
    private var currentHeight: Int = 360
    private var currentFps: Int = 30
    private var lastOrientation: AVCaptureVideoOrientation = .portrait
    private var activeDevice: AVCaptureDevice? {
        didSet { observePressure() }
    }
    private var pressureObservation: NSKeyValueObservation?
    private var onPressure: ((AVCaptureDevice.SystemPressureState) -> Void)?
    private var lockedFrameDuration: CMTime?
    private var isConfigured = false
    private var sendFrames = false
    private var halfRate = false
    private var skipNext = false

    private var statsFrames = 0
    private var statsWindowStart = CACurrentMediaTime()

    func configureAndStart(front: Bool, width: Int, height: Int, fps: Int, sendToCall: Bool) {
        queue.async { [weak self] in
            guard let self else { return }
            self.sendFrames = sendToCall
            let needsReconfigure = !self.isConfigured
                || self.currentFront != front
                || self.currentWidth != width
                || self.currentHeight != height
                || self.currentFps != fps

            if needsReconfigure {
                self.reconfigureLocked(front: front, width: width, height: height, fps: fps)
            }
            if !self.session.isRunning {
                self.session.startRunning()
                self.reapplyLockedFrameDurationIfNeeded()
            }
        }
    }

    func updateSendFrames(_ send: Bool) {
        queue.async { [weak self] in
            self?.sendFrames = send
        }
    }

    /// Leaves out every other frame, to give the phone less to encode.
    func setHalfRate(_ half: Bool) {
        queue.async { [weak self] in
            guard let self, self.halfRate != half else { return }
            self.halfRate = half
            fputs("[av2call] Heat: sending \(half ? "half the" : "all") frames\n", stderr)
        }
    }

    /// Calls back with how strained the camera is, now and on each change. nil stops it.
    func setPressureHandler(_ handler: ((AVCaptureDevice.SystemPressureState) -> Void)?) {
        queue.async { [weak self] in
            self?.onPressure = handler
            self?.observePressure()
        }
    }

    private func observePressure() {
        pressureObservation = nil
        guard let onPressure, let activeDevice else { return }
        pressureObservation = activeDevice.observe(\.systemPressureState, options: [.initial, .new]) { device, _ in
            onPressure(device.systemPressureState)
        }
    }

    func stop() {
        queue.async { [weak self] in
            guard let self else { return }
            self.sendFrames = false
            if self.session.isRunning {
                self.session.stopRunning()
            }
        }
    }

    private func reconfigureLocked(front: Bool, width: Int, height: Int, fps: Int) {
        session.beginConfiguration()
        defer { session.commitConfiguration() }

        for input in session.inputs {
            session.removeInput(input)
        }
        for output in session.outputs {
            session.removeOutput(output)
        }

        // Use .inputPriority so AVFoundation honors our explicit activeFormat and
        // 60 fps frame duration instead of overriding them with a 30 fps sessionPreset.
        session.sessionPreset = .inputPriority

        let position: AVCaptureDevice.Position = front ? .front : .back
        guard let device = AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: position)
            ?? AVCaptureDevice.default(for: .video) else {
            activeDevice = nil
            lockedFrameDuration = nil
            return
        }

        guard let input = try? AVCaptureDeviceInput(device: device), session.canAddInput(input) else {
            activeDevice = nil
            lockedFrameDuration = nil
            return
        }
        session.addInput(input)

        videoOutput.alwaysDiscardsLateVideoFrames = true
        videoOutput.videoSettings = [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        ]
        videoOutput.setSampleBufferDelegate(self, queue: queue)
        if session.canAddOutput(videoOutput) {
            session.addOutput(videoOutput)
        }

        activeDevice = device
        configureFormatAndFrameRate(device: device, front: front, width: width, height: height, targetFps: fps)
        applyVideoConnectionOrientation(front: front)

        currentFront = front
        currentWidth = width
        currentHeight = height
        currentFps = fps
        isConfigured = true
    }

    private func configureFormatAndFrameRate(
        device: AVCaptureDevice,
        front: Bool,
        width: Int,
        height: Int,
        targetFps: Int
    ) {
        let reqW = max(width, height)
        let reqH = min(width, height)
        let target = Double(max(15, min(60, targetFps)))
        let targetAspect = Double(reqW) / Double(max(1, reqH))

        struct Candidate {
            let format: AVCaptureDevice.Format
            let range: AVFrameRateRange
            let w: Int
            let h: Int
            let coversFps: Bool
            let maxRate: Double
            let coversSize: Bool
            let matchesAspect: Bool
            let isVideoRange: Bool
            let area: Int
            let fov: Float
        }

        var candidates: [Candidate] = []
        for format in device.formats {
            let subType = CMFormatDescriptionGetMediaSubType(format.formatDescription)
            let isVideoRange = subType == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
            let isFullRange = subType == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
            guard isVideoRange || isFullRange else { continue }

            let dims = CMVideoFormatDescriptionGetDimensions(format.formatDescription)
            let fw = Int(dims.width)
            let fh = Int(dims.height)
            guard fw >= 320, fh >= 240 else { continue }

            let ranges = format.videoSupportedFrameRateRanges
            guard let bestRange = ranges
                .filter({ $0.minFrameRate <= target + 0.1 && target <= $0.maxFrameRate + 0.1 })
                .min(by: { $0.maxFrameRate < $1.maxFrameRate })
                ?? ranges.max(by: { $0.maxFrameRate < $1.maxFrameRate }) else {
                continue
            }

            let coversFps = bestRange.minFrameRate <= target + 0.1 && target <= bestRange.maxFrameRate + 0.1
            let aspect = Double(fw) / Double(max(1, fh))
            candidates.append(Candidate(
                format: format,
                range: bestRange,
                w: fw,
                h: fh,
                coversFps: coversFps,
                maxRate: bestRange.maxFrameRate,
                coversSize: fw >= reqW && fh >= reqH,
                matchesAspect: abs(aspect - targetAspect) < 0.05,
                isVideoRange: isVideoRange,
                area: fw * fh,
                fov: format.videoFieldOfView
            ))
        }

        let best = candidates.min { a, b in
            if a.coversFps != b.coversFps { return a.coversFps }
            if !a.coversFps && abs(a.maxRate - b.maxRate) > 0.5 { return a.maxRate > b.maxRate }
            if a.coversSize != b.coversSize { return a.coversSize }
            if a.matchesAspect != b.matchesAspect { return a.matchesAspect }
            if a.isVideoRange != b.isVideoRange { return a.isVideoRange }
            if a.area != b.area { return a.area < b.area }
            // Prefer 60 fps native format over 120/240 fps slow-mo formats at the same size.
            if abs(a.maxRate - b.maxRate) > 0.5 { return a.maxRate < b.maxRate }
            return a.fov > b.fov
        }

        guard let chosen = best else {
            lockedFrameDuration = nil
            return
        }

        let clampedFps = min(max(target, chosen.range.minFrameRate), chosen.range.maxFrameRate)
        var duration = CMTime(value: 1, timescale: CMTimeScale(clampedFps.rounded()))
        if CMTimeCompare(duration, chosen.range.minFrameDuration) < 0 {
            duration = chosen.range.minFrameDuration
        }
        if CMTimeCompare(duration, chosen.range.maxFrameDuration) > 0 {
            duration = chosen.range.maxFrameDuration
        }

        do {
            try device.lockForConfiguration()
            defer { device.unlockForConfiguration() }
            device.activeFormat = chosen.format
            if #available(iOS 18.0, *) {
                if device.isAutoVideoFrameRateEnabled {
                    device.isAutoVideoFrameRateEnabled = false
                }
            }
            device.activeVideoMinFrameDuration = duration
            device.activeVideoMaxFrameDuration = duration
            lockedFrameDuration = duration

            let lockedFps = duration.seconds > 0 ? (1.0 / duration.seconds) : 0
            fputs(String(
                format: "[av2call] Camera format: %@ %dx%d (req %dx%d) range=%.0f-%.0ffps locked=%.1ffps fov=%.1f\n",
                front ? "front" : "back", chosen.w, chosen.h, width, height,
                chosen.range.minFrameRate, chosen.range.maxFrameRate, lockedFps, chosen.fov
            ), stderr)
        } catch {
            lockedFrameDuration = nil
            fputs("[av2call] Camera format lock failed: \(error.localizedDescription)\n", stderr)
        }
    }

    private func reapplyLockedFrameDurationIfNeeded() {
        guard let device = activeDevice, let duration = lockedFrameDuration else { return }
        if CMTimeCompare(device.activeVideoMinFrameDuration, duration) == 0 &&
           CMTimeCompare(device.activeVideoMaxFrameDuration, duration) == 0 {
            return
        }
        do {
            try device.lockForConfiguration()
            defer { device.unlockForConfiguration() }
            device.activeVideoMinFrameDuration = duration
            device.activeVideoMaxFrameDuration = duration
        } catch {
            // Best-effort re-lock after session start.
        }
    }

    func updateInterfaceOrientation() {
        DispatchQueue.main.async { [weak self] in
            let orientation = Self.videoOrientation(from: Self.readInterfaceOrientation())
            self?.queue.async { [weak self] in
                guard let self else { return }
                self.lastOrientation = orientation
                self.applyVideoConnectionOrientation(front: self.currentFront, orientation: orientation)
            }
        }
    }

    private func applyVideoConnectionOrientation(front: Bool, orientation: AVCaptureVideoOrientation? = nil) {
        guard let conn = videoOutput.connection(with: .video) else { return }
        if conn.isVideoOrientationSupported {
            conn.videoOrientation = orientation ?? lastOrientation
        }
        if orientation == nil {
            DispatchQueue.main.async { [weak self] in
                let o = Self.videoOrientation(from: Self.readInterfaceOrientation())
                self?.queue.async { [weak self] in
                    guard let self else { return }
                    self.lastOrientation = o
                    guard let c = self.videoOutput.connection(with: .video) else { return }
                    if c.isVideoOrientationSupported && c.videoOrientation != o {
                        c.videoOrientation = o
                    }
                }
            }
        }
        if conn.isVideoMirroringSupported {
            conn.isVideoMirrored = front
        }
    }

    private static func videoOrientation(from interfaceOrientation: UIInterfaceOrientation) -> AVCaptureVideoOrientation {
        switch interfaceOrientation {
        case .landscapeLeft: return .landscapeLeft
        case .landscapeRight: return .landscapeRight
        case .portraitUpsideDown: return .portraitUpsideDown
        default: return .portrait
        }
    }

    private static func readInterfaceOrientation() -> UIInterfaceOrientation {
        let scene = UIApplication.shared.connectedScenes
            .compactMap { $0 as? UIWindowScene }
            .first(where: { $0.activationState == .foregroundActive })
            ?? UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        return scene?.interfaceOrientation ?? .portrait
    }

    func captureOutput(
        _ output: AVCaptureOutput,
        didOutput sampleBuffer: CMSampleBuffer,
        from connection: AVCaptureConnection
    ) {
        guard sendFrames, let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else {
            return
        }
        guard CVPixelBufferGetPlaneCount(pixelBuffer) >= 2 else { return }

        CVPixelBufferLockBaseAddress(pixelBuffer, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(pixelBuffer, .readOnly) }

        guard let yBase = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 0),
              let uvBase = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 1) else {
            return
        }

        let width = Int32(CVPixelBufferGetWidth(pixelBuffer))
        let height = Int32(CVPixelBufferGetHeight(pixelBuffer))
        let yStride = Int32(CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 0))
        let uvStride = Int32(CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 1))

        let pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        let timestampUs: Int64 = pts.isValid
            ? Int64(CMTimeGetSeconds(pts) * 1_000_000.0)
            : Int64(CACurrentMediaTime() * 1_000_000.0)

        skipNext = halfRate && !skipNext
        if !skipNext {
            // Connection orientation and mirroring already deliver upright frames.
            _ = NativeBridge.pushNV12Frame(
                width: width,
                height: height,
                yPtr: yBase.assumingMemoryBound(to: UInt8.self),
                yStride: yStride,
                uvPtr: uvBase.assumingMemoryBound(to: UInt8.self),
                uvStride: uvStride,
                rotationDeg: 0,
                mirror: false,
                timestampUs: timestampUs
            )
        }

        statsFrames += 1
        let now = CACurrentMediaTime()
        let elapsed = now - statsWindowStart
        if elapsed >= 2.0 {
            let measuredFps = Double(statsFrames) / elapsed
            fputs(String(format: "[av2call] AVFoundation capture: %dx%d fps=%.1f\n", width, height, measuredFps), stderr)
            statsFrames = 0
            statsWindowStart = now
        }
    }
}

final class CameraPreviewUIView: UIView {
    override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }

    var previewLayer: AVCaptureVideoPreviewLayer {
        layer as! AVCaptureVideoPreviewLayer
    }

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = UIColor(red: 0.09, green: 0.13, blue: 0.12, alpha: 1.0)
        previewLayer.videoGravity = .resizeAspectFill
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        if let conn = previewLayer.connection, conn.isVideoOrientationSupported {
            let scene = window?.windowScene
            switch scene?.interfaceOrientation {
            case .landscapeLeft: conn.videoOrientation = .landscapeLeft
            case .landscapeRight: conn.videoOrientation = .landscapeRight
            case .portraitUpsideDown: conn.videoOrientation = .portraitUpsideDown
            default: conn.videoOrientation = .portrait
            }
        }
    }
}

struct LocalCameraPreviewView: UIViewRepresentable {
    let session: AVCaptureSession

    func makeUIView(context: Context) -> CameraPreviewUIView {
        let view = CameraPreviewUIView()
        view.previewLayer.session = session
        return view
    }

    func updateUIView(_ uiView: CameraPreviewUIView, context: Context) {
        if uiView.previewLayer.session !== session {
            uiView.previewLayer.session = session
        }
    }
}

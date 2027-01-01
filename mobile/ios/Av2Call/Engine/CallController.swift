import AVFoundation
import Combine
import Foundation
import SwiftUI
import UIKit

enum AppScreen {
    case home
    case preview
    case call
}

@MainActor
final class CallController: ObservableObject {
    @Published var screen: AppScreen = .home
    @Published var settings: CallSettings
    @Published var recentRooms: [RecentRoom]
    @Published var caps: DeviceCaps = DeviceCaps()
    @Published var callStatus: CallStatusModel = CallStatusModel()
    @Published var sysMetrics: SystemMetrics = SystemMetrics()

    @Published var showSettings: Bool = false
    @Published var micMuted: Bool = false
    @Published var camMuted: Bool = false
    @Published var frontCamera: Bool = true
    @Published var speakerOn: Bool = true
    @Published var showStats: Bool = false
    @Published var gridMode: Bool = false
    @Published var screenSharing: Bool = false
    @Published var screenShareError: String? = nil
    @Published var pinnedParticipantId: String? = nil
    @Published var hasCamPermission: Bool = false
    @Published var hasMicPermission: Bool = false
    @Published var statusMessage: String = ""

    let cameraManager = CameraManager()
    let screenShareManager = ScreenShareManager()
    private let store = PreferencesStore()
    private let audioManager = AudioSessionManager()
    private let metricsMonitor = SystemMetricsMonitor()
    private lazy var performanceMonitor = PerformanceMonitor(camera: cameraManager)
    private var pollTask: Task<Void, Never>?
    private var lastVisibleRemoteIds: [String] = []
    /// Counts the screen shares started in this call, as the engine does
    private var screenShareAttempt = 0

    var canShareScreen: Bool { screenShareManager.isSupported && callStatus.canPublish }

    init() {
        self.settings = store.loadSettings()
        self.recentRooms = store.loadRecentRooms()
        NativeBridge.initialize()
        self.caps = NativeBridge.capabilities()
        fputs("[av2call] iOS capabilities: av2Encode=\(self.caps.hasAv2Encode) av2Decode=\(self.caps.hasAv2Decode) codecs=\(self.caps.codecs.map(\.id).joined(separator: ","))\n", stderr)
        screenShareManager.onStarted = { [weak self] width, height, fps in
            guard let self else { return }
            self.screenShareAttempt += 1
            self.screenSharing = true
            NativeBridge.startScreenShare(width: Int32(width), height: Int32(height), fps: Int32(fps))
        }
        screenShareManager.onStopped = { [weak self] in
            guard let self else { return }
            self.screenSharing = false
            NativeBridge.stopScreenShare()
        }
        refreshPermissions()
    }

    func refreshPermissions() {
        hasCamPermission = AVCaptureDevice.authorizationStatus(for: .video) == .authorized
        hasMicPermission = AVCaptureDevice.authorizationStatus(for: .audio) == .authorized
    }

    func requestMediaPermissions(reapplyInCall: Bool = false) {
        AVCaptureDevice.requestAccess(for: .video) { [weak self] granted in
            Task { @MainActor in
                guard let self else { return }
                self.hasCamPermission = granted
                self.syncCameraState()
                if reapplyInCall && granted && self.screen == .call {
                    self.applySettingsLive()
                }
            }
        }
        AVCaptureDevice.requestAccess(for: .audio) { [weak self] granted in
            Task { @MainActor in
                guard let self else { return }
                self.hasMicPermission = granted
                if reapplyInCall && granted && self.screen == .call {
                    self.applySettingsLive()
                }
            }
        }
    }

    func updateSettings(_ next: CallSettings) {
        settings = next.sanitized()
        store.saveSettings(settings)
        if screen == .preview || screen == .call {
            syncCameraState()
        }
    }

    func pickRecent(_ room: RecentRoom) {
        var next = settings
        next.roomName = room.room
        next.serverUrl = room.url
        next.path = room.path
        updateSettings(next)
    }

    func openPreview() {
        statusMessage = ""
        refreshPermissions()
        if !hasCamPermission || !hasMicPermission {
            requestMediaPermissions()
        }
        screen = .preview
        syncCameraState()
    }

    func backToHome() {
        cameraManager.stop()
        screen = .home
    }

    func startCall(with cfg: CallSettings? = nil) {
        if screen == .call {
            screenShareManager.deactivate()
            screenSharing = false
        }
        let activeCfg = (cfg ?? settings).sanitized()
        settings = activeCfg
        store.saveSettings(activeCfg)
        store.pushRecentRoom(room: activeCfg.roomName, url: activeCfg.serverUrl, path: activeCfg.path)
        recentRooms = store.loadRecentRooms()

        audioManager.configure(speakerOn: speakerOn)
        UIApplication.shared.isIdleTimerDisabled = true

        let deviceDesc = "\(UIDevice.current.model), iOS \(UIDevice.current.systemVersion)"
        // Keep video/audio publications alive when muted initially so toggling
        // camera or microphone ON later sends media immediately without republishing.
        let payload = activeCfg.toJSON(
            device: deviceDesc,
            publishVideo: hasCamPermission,
            publishAudio: hasMicPermission,
            initialMicMuted: micMuted,
            initialCamMuted: camMuted
        )
        screenShareAttempt = 0
        performanceMonitor.start(activeCfg)
        NativeBridge.join(configJson: payload)
        screen = .call
        screenShareManager.activate()
        syncCameraState()
        startPolling()
    }

    func leaveCall() {
        stopPolling()
        screenShareManager.deactivate()
        screenSharing = false
        NativeBridge.leave()
        performanceMonitor.stop()
        cameraManager.stop()
        audioManager.release()
        UIApplication.shared.isIdleTimerDisabled = false
        pinnedParticipantId = nil
        lastVisibleRemoteIds = []
        callStatus = CallStatusModel()
        screen = .home
    }

    func toggleScreenShare() {
        guard screen == .call else { return }
        screenShareManager.presentPickerOrStop()
    }

    func togglePin(_ participantId: String) {
        if pinnedParticipantId == participantId {
            pinnedParticipantId = nil
        } else {
            pinnedParticipantId = participantId
        }
    }

    func syncVisibleParticipants(_ ids: [String]) {
        guard screen == .call, ids != lastVisibleRemoteIds else { return }
        lastVisibleRemoteIds = ids
        NativeBridge.setVisibleParticipants(ids)
    }

    func toggleMic() {
        micMuted.toggle()
        if screen == .call {
            NativeBridge.setMicMuted(micMuted)
        }
    }

    func toggleCam() {
        camMuted.toggle()
        if screen == .call {
            NativeBridge.setCamMuted(camMuted)
        }
        syncCameraState()
    }

    func flipCamera() {
        frontCamera.toggle()
        syncCameraState()
    }

    func toggleSpeaker() {
        speakerOn.toggle()
        if screen == .call {
            audioManager.setSpeaker(speakerOn)
        }
    }

    func applySettingsLive() {
        store.saveSettings(settings)
        guard screen == .call else { return }
        let deviceDesc = "\(UIDevice.current.model), iOS \(UIDevice.current.systemVersion)"
        let payload = settings.toJSON(
            device: deviceDesc,
            publishVideo: hasCamPermission,
            publishAudio: hasMicPermission,
            initialMicMuted: micMuted,
            initialCamMuted: camMuted
        )
        NativeBridge.applyConfig(configJson: payload)
        syncCameraState()
    }

    func handleDeepLink(_ url: URL) {
        guard url.scheme?.lowercased() == "av2call",
              let comps = URLComponents(url: url, resolvingAgainstBaseURL: false) else {
            return
        }
        let items = comps.queryItems ?? []
        func param(_ name: String) -> String? {
            items.first(where: { $0.name == name })?.value
        }

        var cfg = store.loadSettings()
        if let u = param("url"), !u.isEmpty { cfg.serverUrl = u }
        cfg.token = param("token") ?? ""
        if let p = param("path") {
            cfg.path = (p == "relay") ? .relay : .routed
        }
        if let r = param("room"), !r.isEmpty { cfg.roomName = r }
        if let c = param("codec"), !c.isEmpty { cfg.codec = c.lowercased() }
        if let w = param("width").flatMap(Int.init), w >= 160 { cfg.width = w }
        if let h = param("height").flatMap(Int.init), h >= 120 { cfg.height = h }
        if let f = param("fps").flatMap(Int.init), f >= 15 { cfg.fps = min(60, f) }
        if let b = param("mbps").flatMap(Double.init), b >= 0.2 { cfg.bitrateMbps = min(4.0, b) }
        if let t = param("threads").flatMap(Int.init) { cfg.av2Threads = t }
        if let p = param("preset").flatMap(Int.init) { cfg.av2Preset = p }
        if let d = param("degradation")?.lowercased(), let choice = DegradationChoice(rawValue: d) {
            cfg.degradation = choice
        }
        cfg.av2TileCols = param("tileCols").flatMap(Int.init) ?? -1
        cfg.av2TileRows = param("tileRows").flatMap(Int.init) ?? -1

        cfg = cfg.sanitized()
        let trimmedToken = cfg.token.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedToken.isEmpty else {
            // Keep any active call controls visible instead of hiding CallView behind Home.
            statusMessage = "Invitation missing token"
            if screen != .call {
                screen = .home
            }
            return
        }

        cfg.token = trimmedToken
        settings = cfg
        refreshPermissions()
        if screen == .call {
            leaveCall()
        }
        openPreview()
    }

    func handleScenePhase(_ phase: ScenePhase) {
        switch phase {
        case .active:
            refreshPermissions()
            if screen == .preview || screen == .call {
                syncCameraState()
            }
        case .background:
            // Keep audio/room alive in background (UIBackgroundModes=audio,voip),
            // while pausing camera capture cleanly until returning to foreground.
            cameraManager.stop()
        default:
            break
        }
    }

    func handleOrientationChange() {
        cameraManager.updateInterfaceOrientation()
    }

    private func syncCameraState() {
        if (screen == .preview || screen == .call) && hasCamPermission && !camMuted {
            cameraManager.configureAndStart(
                front: frontCamera,
                width: settings.width,
                height: settings.height,
                fps: settings.fps,
                sendToCall: screen == .call
            )
        } else {
            cameraManager.updateSendFrames(false)
            if camMuted || screen == .home {
                cameraManager.stop()
            }
        }
    }

    private func startPolling() {
        stopPolling()
        pollTask = Task { [weak self] in
            var ticks: UInt64 = 0
            while !Task.isCancelled {
                guard let self else { break }
                if let latest = NativeBridge.status() {
                    if let pinned = self.pinnedParticipantId,
                       !latest.participants.contains(where: { $0.id == pinned }) {
                        self.pinnedParticipantId = nil
                    }
                    self.callStatus = latest
                    if self.screenSharing, let failure = latest.screenShareFailure,
                       failure.attempt == self.screenShareAttempt {
                        self.screenShareManager.stopSharing()
                        NativeBridge.stopScreenShare()
                        self.screenSharing = false
                        self.screenShareError = failure.reason
                    }
                    if latest.state == "ended" {
                        // The call ended by itself: release the camera, microphone and screen too
                        self.leaveCall()
                        self.statusMessage = latest.text
                        break
                    }
                }
                if ticks % 2 == 0 {
                    self.sysMetrics = self.metricsMonitor.sample()
                }
                ticks &+= 1
                try? await Task.sleep(nanoseconds: 250_000_000)
            }
        }
    }

    private func stopPolling() {
        pollTask?.cancel()
        pollTask = nil
    }
}

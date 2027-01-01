import Foundation

enum VideoPath: String, CaseIterable, Codable, Identifiable {
    case relay = "relay"
    case routed = "routed"

    var id: String { rawValue }
    var label: String {
        switch self {
        case .relay: return "Relay (P2P)"
        case .routed: return "Routed (SFU)"
        }
    }
}

enum EncoderChoice: String, CaseIterable, Codable, Identifiable {
    case auto = "auto"
    case hardware = "hardware"
    case software = "software"

    var id: String { rawValue }
    var label: String {
        switch self {
        case .auto: return "Automatic"
        case .hardware: return "Hardware"
        case .software: return "Software"
        }
    }
}

enum DegradationChoice: String, CaseIterable, Codable, Identifiable {
    case resolution = "maintain_resolution"
    case framerate = "maintain_framerate"
    case balanced = "balanced"
    case disabled = "disabled"

    var id: String { rawValue }
    var label: String {
        switch self {
        case .resolution: return "Resolution"
        case .framerate: return "FPS"
        case .balanced: return "Balance"
        case .disabled: return "None"
        }
    }
}

enum LayeringChoice: String, CaseIterable, Codable, Identifiable {
    case single = "single"
    case simulcast = "simulcast"
    case svc = "svc"

    var id: String { rawValue }
    var label: String {
        switch self {
        case .single: return "Single"
        case .simulcast: return "Simulcast"
        case .svc: return "SVC"
        }
    }
}

enum Av2Profile: Int, CaseIterable, Codable, Identifiable {
    case flat = 0
    case groups2 = 1
    case groups4 = 2

    var id: Int { rawValue }
    var label: String {
        switch self {
        case .flat: return "Flat (L1T1)"
        case .groups2: return "Groups of 2 frames"
        case .groups4: return "Groups of 4 frames"
        }
    }
}

/// Settings mirroring Workbench PublishConfig, av2::Options, and AudioConfig.
struct CallSettings: Equatable {
    var serverUrl: String = "ws://127.0.0.1:17980"
    var roomName: String = "workbench"
    var displayName: String = "iPhone"
    var token: String = ""
    var path: VideoPath = .routed
    var codec: String = "av1"
    var encoder: EncoderChoice = .auto
    var width: Int = 640
    var height: Int = 360
    var fps: Int = 30
    var bitrateMbps: Double = 1.0
    var degradation: DegradationChoice = .balanced
    var layering: LayeringChoice = .single
    var svcMode: String = "L1T3"
    var av2Preset: Int = 13
    var av2Threads: Int = 0
    var av2Profile: Av2Profile = .flat
    var av2TileCols: Int = -1
    var av2TileRows: Int = -1
    var audioBitrateKbps: Int = 32
    var audioDtx: Bool = true
    var audioRed: Bool = true
    var audioEchoCancellation: Bool = true
    var audioNoiseSuppression: Bool = true
    var audioAutoGain: Bool = true
    var easeWhenHot: Bool = false
    var performance: Set<PerformanceFunction> = []

    func sanitized() -> CallSettings {
        var copy = self
        if copy.codec == "av2" {
            copy.layering = .single
            if copy.path == .routed {
                copy.av2Profile = .flat
            }
        }
        return copy
    }

    func toJSON(
        device: String,
        publishVideo: Bool,
        publishAudio: Bool,
        initialMicMuted: Bool = false,
        initialCamMuted: Bool = false
    ) -> String {
        let s = sanitized()
        var dict: [String: Any] = [
            "url": s.serverUrl.trimmingCharacters(in: .whitespacesAndNewlines),
            "token": s.token.trimmingCharacters(in: .whitespacesAndNewlines),
            "device": device,
            "path": s.path.rawValue,
            "publishVideo": publishVideo,
            "publishAudio": publishAudio,
            "initialMicMuted": initialMicMuted,
            "initialCamMuted": initialCamMuted,
            "codec": s.codec,
            "encoder": s.encoder.rawValue,
            "width": s.width,
            "height": s.height,
            "fps": s.fps,
            "maxFps": s.fps,
            "bitrateBps": Int64(s.bitrateMbps * 1_000_000.0),
            "degradation": s.degradation.rawValue,
            "layering": s.layering.rawValue,
            "av2Preset": s.av2Preset,
            "av2Threads": s.av2Threads,
            "av2Profile": s.av2Profile.rawValue,
            "av2TileCols": s.av2TileCols,
            "av2TileRows": s.av2TileRows,
            "audioBitrateBps": Int64(s.audioBitrateKbps) * 1000,
            "audioDtx": s.audioDtx,
            "audioRed": s.audioRed,
            "audioEchoCancellation": s.audioEchoCancellation,
            "audioNoiseSuppression": s.audioNoiseSuppression,
            "audioAutoGain": s.audioAutoGain,
        ]
        if s.layering == .svc {
            dict["svcMode"] = s.svcMode
        }
        guard let data = try? JSONSerialization.data(withJSONObject: dict),
              let str = String(data: data, encoding: .utf8) else {
            return "{}"
        }
        return str
    }
}

struct RecentRoom: Codable, Equatable, Identifiable {
    var room: String
    var url: String
    var path: VideoPath
    var timestampMs: Int64

    var id: String { "\(url)#\(room)" }
}

struct CodecCapInfo: Codable, Equatable, Identifiable {
    let id: String
    let name: String
    let hardwareEncode: Bool
    let softwareEncode: Bool
    let decode: Bool
}

struct DeviceCaps: Codable, Equatable {
    var codecs: [CodecCapInfo] = []
    var hasAv2Encode: Bool = false
    var hasAv2Decode: Bool = false

    func supportsCodec(_ id: String) -> Bool {
        if let found = codecs.first(where: { $0.id == id }) {
            return found.hardwareEncode || found.softwareEncode || found.decode
        }
        return ["vp8", "vp9", "av1", "h264", "h265"].contains(id)
    }

    static func fromJSON(_ raw: String?) -> DeviceCaps {
        guard let raw, let data = raw.data(using: .utf8) else { return DeviceCaps() }
        return (try? JSONDecoder().decode(DeviceCaps.self, from: data)) ?? DeviceCaps()
    }
}

struct OutboundStatsModel: Codable, Equatable {
    var codec: String = ""
    var encoder: String = ""
    var hardware: Bool = false
    var width: Int = 0
    var height: Int = 0
    var fps: Double = 0
    var mbps: Double = 0
    var encodeMs: Double = 0
    var qualityLimit: String = ""
}

struct InboundStatsModel: Codable, Equatable {
    var codec: String = ""
    var decoder: String = ""
    var hardware: Bool = false
    var width: Int = 0
    var height: Int = 0
    var fps: Double = 0
    var mbps: Double = 0
    var decodeMs: Double = 0
    var jitterBufferMs: Double = 0
    var freezes: Int = 0
    var freezeSeconds: Double = 0
    var lost: Int64 = 0
    var lossRatio: Double = 0
}

struct ParticipantModel: Codable, Equatable, Identifiable {
    var id: String
    var name: String
    var hasVideo: Bool
    var videoMuted: Bool
    var audioMuted: Bool
    var isSpeaking: Bool = false
    var isScreenshare: Bool = false
    var joinedSeq: UInt64 = 0
    var remoteCodecAttr: String
    var remoteEncoderAttr: String
    var stats: InboundStatsModel

    enum CodingKeys: String, CodingKey {
        case id, name, hasVideo, videoMuted, audioMuted, isSpeaking, isScreenshare, joinedSeq
        case remoteCodecAttr, remoteEncoderAttr, stats
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        name = try c.decode(String.self, forKey: .name)
        hasVideo = try c.decodeIfPresent(Bool.self, forKey: .hasVideo) ?? false
        videoMuted = try c.decodeIfPresent(Bool.self, forKey: .videoMuted) ?? false
        audioMuted = try c.decodeIfPresent(Bool.self, forKey: .audioMuted) ?? false
        isSpeaking = try c.decodeIfPresent(Bool.self, forKey: .isSpeaking) ?? false
        isScreenshare = try c.decodeIfPresent(Bool.self, forKey: .isScreenshare) ?? false
        joinedSeq = try c.decodeIfPresent(UInt64.self, forKey: .joinedSeq) ?? 0
        remoteCodecAttr = try c.decodeIfPresent(String.self, forKey: .remoteCodecAttr) ?? ""
        remoteEncoderAttr = try c.decodeIfPresent(String.self, forKey: .remoteEncoderAttr) ?? ""
        stats = try c.decodeIfPresent(InboundStatsModel.self, forKey: .stats) ?? InboundStatsModel()
    }
}

struct ScreenShareFailureModel: Codable, Equatable {
    var attempt: Int
    var reason: String
}

struct CallStatusModel: Codable, Equatable {
    var active: Bool = false
    var state: String = "idle"
    var text: String = ""
    var roomName: String = ""
    var path: String = "routed"
    var canPublish: Bool = false
    var micMuted: Bool = false
    var camMuted: Bool = false
    var screenSharing: Bool = false
    var screenShareFailure: ScreenShareFailureModel? = nil
    var activeSpeakerId: String? = nil
    var localStats: OutboundStatsModel = OutboundStatsModel()
    var participants: [ParticipantModel] = []

    static func fromJSON(_ raw: String?) -> CallStatusModel? {
        guard let raw, let data = raw.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(CallStatusModel.self, from: data)
    }
}

struct LayoutParticipantInput: Codable, Equatable {
    var id: String
    var name: String
    var isScreenshare: Bool
    var isPinned: Bool
    var isActiveSpeaker: Bool
    var joinedSeq: UInt64
}

struct StageLayoutRequest: Codable, Equatable {
    var width: Float
    var height: Float
    var topInset: Float
    var bottomInset: Float
    var mode: String // "speaker" | "grid"
    var pipCorner: UInt8
    var includeSelf: Bool
    var participants: [LayoutParticipantInput]
}

struct TilePlacementModel: Codable, Equatable, Identifiable {
    var id: String
    var isLocal: Bool
    var x: CGFloat
    var y: CGFloat
    var width: CGFloat
    var height: CGFloat
    var cornerRadius: CGFloat
    var zIndex: Double
    var role: String // "full" | "main" | "strip" | "grid" | "pip"
    var compactBadge: Bool
}

struct OverflowPlacementModel: Codable, Equatable {
    var x: CGFloat
    var y: CGFloat
    var width: CGFloat
    var height: CGFloat
    var cornerRadius: CGFloat
    var hiddenIds: [String]
    var hiddenNames: [String]
}

struct StageLayoutModel: Codable, Equatable {
    var tiles: [TilePlacementModel] = []
    var overflow: OverflowPlacementModel? = nil
    var visibleRemoteIds: [String] = []

    static func fromJSON(_ raw: String?) -> StageLayoutModel {
        guard let raw, let data = raw.data(using: .utf8) else { return StageLayoutModel() }
        return (try? JSONDecoder().decode(StageLayoutModel.self, from: data)) ?? StageLayoutModel()
    }
}

struct SystemMetrics: Equatable {
    var appCpuOneCorePct: Double = 0
    var appCpuDevicePct: Double = 0
    var cores: Int = ProcessInfo.processInfo.processorCount
    var thermalLabel: String = "Nominal"
}

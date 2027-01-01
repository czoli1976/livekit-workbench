import Foundation

final class PreferencesStore {
    private let defaults = UserDefaults.standard
    private let prefix = "av2call."

    func loadSettings() -> CallSettings {
        var s = CallSettings()
        if let v = defaults.string(forKey: prefix + "serverUrl"), !v.isEmpty { s.serverUrl = v }
        if let v = defaults.string(forKey: prefix + "roomName"), !v.isEmpty { s.roomName = v }
        if let v = defaults.string(forKey: prefix + "displayName"), !v.isEmpty { s.displayName = v }
        if let v = defaults.string(forKey: prefix + "path"), let p = VideoPath(rawValue: v) { s.path = p }
        if let v = defaults.string(forKey: prefix + "codec"), !v.isEmpty { s.codec = v }
        if let v = defaults.string(forKey: prefix + "encoder"), let e = EncoderChoice(rawValue: v) { s.encoder = e }
        if defaults.object(forKey: prefix + "width") != nil { s.width = defaults.integer(forKey: prefix + "width") }
        if defaults.object(forKey: prefix + "height") != nil { s.height = defaults.integer(forKey: prefix + "height") }
        if defaults.object(forKey: prefix + "fps") != nil { s.fps = defaults.integer(forKey: prefix + "fps") }
        if defaults.object(forKey: prefix + "bitrateMbps") != nil { s.bitrateMbps = defaults.double(forKey: prefix + "bitrateMbps") }
        if let v = defaults.string(forKey: prefix + "degradation"), let d = DegradationChoice(rawValue: v) { s.degradation = d }
        if let v = defaults.string(forKey: prefix + "layering"), let l = LayeringChoice(rawValue: v) { s.layering = l }
        if let v = defaults.string(forKey: prefix + "svcMode"), !v.isEmpty { s.svcMode = v }
        let migratedKey = prefix + "av2PresetMigratedTo13"
        if defaults.object(forKey: prefix + "av2Preset") != nil {
            var preset = defaults.integer(forKey: prefix + "av2Preset")
            if !defaults.bool(forKey: migratedKey) {
                if preset == 12 {
                    preset = 13
                    defaults.set(13, forKey: prefix + "av2Preset")
                }
                defaults.set(true, forKey: migratedKey)
            }
            s.av2Preset = preset
        } else if !defaults.bool(forKey: migratedKey) {
            defaults.set(true, forKey: migratedKey)
        }
        if defaults.object(forKey: prefix + "av2Threads") != nil { s.av2Threads = defaults.integer(forKey: prefix + "av2Threads") }
        if defaults.object(forKey: prefix + "av2Profile") != nil,
           let prof = Av2Profile(rawValue: defaults.integer(forKey: prefix + "av2Profile")) {
            s.av2Profile = prof
        }
        if defaults.object(forKey: prefix + "audioBitrateKbps") != nil {
            s.audioBitrateKbps = defaults.integer(forKey: prefix + "audioBitrateKbps")
        }
        if defaults.object(forKey: prefix + "audioDtx") != nil { s.audioDtx = defaults.bool(forKey: prefix + "audioDtx") }
        if defaults.object(forKey: prefix + "audioRed") != nil { s.audioRed = defaults.bool(forKey: prefix + "audioRed") }
        if defaults.object(forKey: prefix + "audioEchoCancellation") != nil {
            s.audioEchoCancellation = defaults.bool(forKey: prefix + "audioEchoCancellation")
        }
        if defaults.object(forKey: prefix + "audioNoiseSuppression") != nil {
            s.audioNoiseSuppression = defaults.bool(forKey: prefix + "audioNoiseSuppression")
        }
        if defaults.object(forKey: prefix + "audioAutoGain") != nil {
            s.audioAutoGain = defaults.bool(forKey: prefix + "audioAutoGain")
        }
        s.easeWhenHot = defaults.bool(forKey: prefix + "easeWhenHot")
        s.performance = Set((defaults.stringArray(forKey: prefix + "performance") ?? []).compactMap(PerformanceFunction.init))
        return s.sanitized()
    }

    func saveSettings(_ settings: CallSettings) {
        let s = settings.sanitized()
        // Never persist join tokens to UserDefaults.
        defaults.set(s.serverUrl, forKey: prefix + "serverUrl")
        defaults.set(s.roomName, forKey: prefix + "roomName")
        defaults.set(s.displayName, forKey: prefix + "displayName")
        defaults.set(s.path.rawValue, forKey: prefix + "path")
        defaults.set(s.codec, forKey: prefix + "codec")
        defaults.set(s.encoder.rawValue, forKey: prefix + "encoder")
        defaults.set(s.width, forKey: prefix + "width")
        defaults.set(s.height, forKey: prefix + "height")
        defaults.set(s.fps, forKey: prefix + "fps")
        defaults.set(s.bitrateMbps, forKey: prefix + "bitrateMbps")
        defaults.set(s.degradation.rawValue, forKey: prefix + "degradation")
        defaults.set(s.layering.rawValue, forKey: prefix + "layering")
        defaults.set(s.svcMode, forKey: prefix + "svcMode")
        defaults.set(s.av2Preset, forKey: prefix + "av2Preset")
        defaults.set(s.av2Threads, forKey: prefix + "av2Threads")
        defaults.set(s.av2Profile.rawValue, forKey: prefix + "av2Profile")
        defaults.set(s.audioBitrateKbps, forKey: prefix + "audioBitrateKbps")
        defaults.set(s.audioDtx, forKey: prefix + "audioDtx")
        defaults.set(s.audioRed, forKey: prefix + "audioRed")
        defaults.set(s.audioEchoCancellation, forKey: prefix + "audioEchoCancellation")
        defaults.set(s.audioNoiseSuppression, forKey: prefix + "audioNoiseSuppression")
        defaults.set(s.audioAutoGain, forKey: prefix + "audioAutoGain")
        defaults.set(s.easeWhenHot, forKey: prefix + "easeWhenHot")
        defaults.set(s.performance.map(\.rawValue).sorted(), forKey: prefix + "performance")
    }

    func loadRecentRooms() -> [RecentRoom] {
        guard let data = defaults.data(forKey: prefix + "recentRooms") else { return [] }
        return (try? JSONDecoder().decode([RecentRoom].self, from: data)) ?? []
    }

    func pushRecentRoom(room: String, url: String, path: VideoPath) {
        let trimmedUrl = url.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedUrl.isEmpty else { return }
        let name = room.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "room" : room
        let entry = RecentRoom(
            room: name,
            url: trimmedUrl,
            path: path,
            timestampMs: Int64(Date().timeIntervalSince1970 * 1000)
        )
        let existing = loadRecentRooms().filter { !($0.url == trimmedUrl && $0.room == name) }
        let updated = Array(([entry] + existing).prefix(5))
        if let data = try? JSONEncoder().encode(updated) {
            defaults.set(data, forKey: prefix + "recentRooms")
        }
    }
}

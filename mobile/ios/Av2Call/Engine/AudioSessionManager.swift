import AVFoundation
import Foundation

final class AudioSessionManager {
    private var active = false

    func configure(speakerOn: Bool) {
        let session = AVAudioSession.sharedInstance()
        do {
            let options: AVAudioSession.CategoryOptions = [
                .allowBluetooth,
                .allowBluetoothA2DP,
            ]
            // Use .voiceChat (not .videoChat) without .defaultToSpeaker so
            // overrideOutputAudioPort(.none) resolves to the earpiece/receiver
            // when speakerOn is false, while .speaker routes to the loudspeaker.
            try session.setCategory(.playAndRecord, mode: .voiceChat, options: options)
            try session.setActive(true)
            try session.overrideOutputAudioPort(speakerOn ? .speaker : .none)
            active = true
        } catch {
            fputs("[av2call] AudioSessionManager configure failed: \(error)\n", stderr)
        }
    }

    func setSpeaker(_ speakerOn: Bool) {
        let session = AVAudioSession.sharedInstance()
        do {
            if !active {
                configure(speakerOn: speakerOn)
                return
            }
            try session.overrideOutputAudioPort(speakerOn ? .speaker : .none)
        } catch {
            fputs("[av2call] AudioSessionManager speaker toggle failed: \(error)\n", stderr)
        }
    }

    func release() {
        guard active else { return }
        active = false
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }
}

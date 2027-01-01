import SwiftUI

struct SettingsSheetView: View {
    @ObservedObject var controller: CallController
    @Environment(\.dismiss) private var dismiss

    private var s: CallSettings { controller.settings }
    private var av2Selected: Bool { s.codec == "av2" }
    private var routedLocked: Bool { av2Selected && s.path == .routed }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    SectionHeader(title: "Video PublishConfig")
                    SettingsCard {
                        FieldTitle("Codec (supported by this build)")
                        let rows: [[(String, String)]] = [
                            [("vp8", "VP8"), ("vp9", "VP9"), ("av1", "AV1")],
                            [("av2", "AV2"), ("h264", "H.264"), ("h265", "H.265")],
                        ]
                        VStack(spacing: 6) {
                            ForEach(0..<rows.count, id: \.self) { rIdx in
                                HStack(spacing: 6) {
                                    ForEach(rows[rIdx], id: \.0) { id, label in
                                        let supported = controller.caps.supportsCodec(id) || (id == "av2" && controller.caps.hasAv2Decode)
                                        let badge = (id == "av2" && !controller.caps.hasAv2Encode) ? " (RX)" : ""
                                        ChipButton(
                                            label: "\(label)\(badge)",
                                            selected: s.codec == id,
                                            enabled: supported
                                        ) {
                                            var next = s
                                            next.codec = id
                                            if id == "av2" {
                                                next.width = 640
                                                next.height = 360
                                                next.fps = 30
                                                next.av2Preset = 13
                                            }
                                            controller.updateSettings(next)
                                        }
                                    }
                                }
                            }
                        }

                        FieldTitle("Encoder").padding(.top, 10)
                        HStack(spacing: 6) {
                            ForEach(EncoderChoice.allCases) { enc in
                                ChipButton(label: enc.label, selected: s.encoder == enc) {
                                    var next = s; next.encoder = enc; controller.updateSettings(next)
                                }
                            }
                        }

                        FieldTitle("Resolution").padding(.top, 10)
                        let sizes: [(Int, Int, String)] = [
                            (640, 360, "640×360 (360p)"),
                            (960, 540, "960×540 (540p)"),
                            (1280, 720, "1280×720 (720p)"),
                        ]
                        HStack(spacing: 6) {
                            ForEach(sizes, id: \.2) { w, h, lbl in
                                ChipButton(label: lbl, selected: s.width == w && s.height == h) {
                                    var next = s; next.width = w; next.height = h; controller.updateSettings(next)
                                }
                            }
                        }

                        FieldTitle("Frame rate").padding(.top, 10)
                        HStack(spacing: 6) {
                            ForEach([15, 24, 30, 60], id: \.self) { fps in
                                ChipButton(label: "\(fps) fps", selected: s.fps == fps) {
                                    var next = s; next.fps = fps; controller.updateSettings(next)
                                }
                            }
                        }

                        HStack {
                            FieldTitle("Video bitrate cap")
                            Spacer()
                            Text(String(format: "%.1f Mbps", s.bitrateMbps))
                                .font(.system(size: 12, design: .monospaced))
                                .foregroundColor(.white)
                        }
                        .padding(.top, 10)

                        Slider(
                            value: Binding(
                                get: { s.bitrateMbps },
                                set: {
                                    var next = s
                                    next.bitrateMbps = (Double(($0 * 10).rounded()) / 10.0)
                                    controller.updateSettings(next)
                                }
                            ),
                            in: 0.2...4.0,
                            step: 0.1
                        )
                        .tint(AppTheme.accentBlue)

                        FieldTitle("When bandwidth is short").padding(.top, 6)
                        HStack(spacing: 6) {
                            ForEach(DegradationChoice.allCases) { d in
                                ChipButton(label: d.label, selected: s.degradation == d) {
                                    var next = s; next.degradation = d; controller.updateSettings(next)
                                }
                            }
                        }

                        HStack {
                            FieldTitle("Layers")
                            Spacer()
                            if av2Selected {
                                Text("AV2: Single only")
                                    .font(.system(size: 11))
                                    .foregroundColor(AppTheme.warnText)
                            }
                        }
                        .padding(.top, 10)
                        HStack(spacing: 6) {
                            ForEach(LayeringChoice.allCases) { l in
                                let enabled = !av2Selected || l == .single
                                ChipButton(label: l.label, selected: s.layering == l, enabled: enabled) {
                                    var next = s; next.layering = l; controller.updateSettings(next)
                                }
                            }
                        }

                        if !av2Selected && s.layering == .svc {
                            FieldTitle("SVC scalability mode").padding(.top, 8)
                            HStack(spacing: 4) {
                                ForEach(["L1T2", "L1T3", "L2T2_KEY", "L3T3_KEY"], id: \.self) { mode in
                                    ChipButton(label: mode, selected: s.svcMode == mode) {
                                        var next = s; next.svcMode = mode; controller.updateSettings(next)
                                    }
                                }
                            }
                        }
                    }

                    SectionHeader(title: "AV2 Options (av2.rs)")
                    SettingsCard {
                        HStack {
                            FieldTitle("AV2 path")
                            Spacer()
                            if controller.screen == .call {
                                Text("Reconnect to change")
                                    .font(.system(size: 11))
                                    .foregroundColor(AppTheme.warnText)
                            }
                        }
                        HStack(spacing: 6) {
                            ForEach(VideoPath.allCases) { p in
                                ChipButton(
                                    label: p.label,
                                    selected: s.path == p,
                                    enabled: controller.screen != .call
                                ) {
                                    var next = s; next.path = p; controller.updateSettings(next)
                                }
                            }
                        }

                        FieldTitle("Preset (0 = Auto, 13 = fastest)").padding(.top, 10)
                        HStack(spacing: 4) {
                            ForEach([0, 7, 8, 9, 10, 11, 12, 13], id: \.self) { p in
                                ChipButton(label: p == 0 ? "Auto" : "\(p)", selected: s.av2Preset == p) {
                                    var next = s; next.av2Preset = p; controller.updateSettings(next)
                                }
                            }
                        }

                        FieldTitle("Threads").padding(.top, 10)
                        HStack(spacing: 6) {
                            ForEach([0, 3, 4, 6, 8], id: \.self) { t in
                                ChipButton(label: t == 0 ? "Auto" : "\(t)", selected: s.av2Threads == t) {
                                    var next = s; next.av2Threads = t; controller.updateSettings(next)
                                }
                            }
                        }

                        HStack {
                            FieldTitle("Frame structure")
                            Spacer()
                            if routedLocked {
                                Text("Routed: Flat only")
                                    .font(.system(size: 11))
                                    .foregroundColor(AppTheme.warnText)
                            }
                        }
                        .padding(.top, 10)
                        VStack(spacing: 6) {
                            ForEach(Av2Profile.allCases) { prof in
                                let enabled = !routedLocked || prof == .flat
                                ChipButton(label: prof.label, selected: s.av2Profile == prof, enabled: enabled) {
                                    var next = s; next.av2Profile = prof; controller.updateSettings(next)
                                }
                            }
                        }

                        if !controller.caps.hasAv2Encode {
                            Text("AV2 decode (dav2d) is active; AV2 send activates when libsvtav2.dylib is bundled.")
                                .font(.system(size: 11))
                                .foregroundColor(AppTheme.warnText)
                                .padding(.top, 6)
                        }
                    }

                    SectionHeader(title: "Audio (AudioConfig)")
                    SettingsCard {
                        HStack {
                            FieldTitle("Opus bitrate")
                            Spacer()
                            Text("\(s.audioBitrateKbps) kbps")
                                .font(.system(size: 12, design: .monospaced))
                                .foregroundColor(.white)
                        }
                        Slider(
                            value: Binding(
                                get: { Double(s.audioBitrateKbps) },
                                set: {
                                    var next = s
                                    next.audioBitrateKbps = Int(($0 / 8.0).rounded()) * 8
                                    controller.updateSettings(next)
                                }
                            ),
                            in: 16...96,
                            step: 8
                        )
                        .tint(AppTheme.accentBlue)

                        Toggle("DTX (silence suppression)", isOn: Binding(
                            get: { s.audioDtx },
                            set: { var next = s; next.audioDtx = $0; controller.updateSettings(next) }
                        ))
                        .tint(AppTheme.accentBlue)

                        Toggle("Redundancy (RED)", isOn: Binding(
                            get: { s.audioRed },
                            set: { var next = s; next.audioRed = $0; controller.updateSettings(next) }
                        ))
                        .tint(AppTheme.accentBlue)

                        Toggle("Echo cancellation", isOn: Binding(
                            get: { s.audioEchoCancellation },
                            set: { var next = s; next.audioEchoCancellation = $0; controller.updateSettings(next) }
                        ))
                        .tint(AppTheme.accentBlue)

                        Toggle("Noise suppression", isOn: Binding(
                            get: { s.audioNoiseSuppression },
                            set: { var next = s; next.audioNoiseSuppression = $0; controller.updateSettings(next) }
                        ))
                        .tint(AppTheme.accentBlue)

                        Toggle("Auto gain control", isOn: Binding(
                            get: { s.audioAutoGain },
                            set: { var next = s; next.audioAutoGain = $0; controller.updateSettings(next) }
                        ))
                        .tint(AppTheme.accentBlue)
                    }
                    .foregroundColor(.white.opacity(0.87))
                    .font(.system(size: 13))

                    PerformanceSection(controller: controller)
                }
                .padding(.horizontal, 16)
                .padding(.bottom, 28)
            }
            .background(AppTheme.screenBg.ignoresSafeArea())
            .navigationTitle("Call Settings")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    if controller.screen == .call {
                        Button("Apply live") {
                            controller.applySettingsLive()
                            dismiss()
                        }
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundColor(AppTheme.accentLight)
                    }
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Button("Done") { dismiss() }
                        .foregroundColor(AppTheme.mutedText)
                }
            }
        }
        .preferredColorScheme(.dark)
    }
}

/// Same names and order as the Android app, where both have the function.
private struct PerformanceSection: View {
    @ObservedObject var controller: CallController
    @State private var open = false

    private var s: CallSettings { controller.settings }

    var body: some View {
        Button(open ? "Advanced: performance ▲" : "Advanced: performance ▼") { open.toggle() }
            .font(.system(size: 14, weight: .medium))
            .foregroundColor(AppTheme.accentLight)
        if open {
            SettingsCard {
                FieldTitle("iOS performance functions. Changes count from the next call.")
                let available = PerformanceFunction.available
                PerformanceToggle(
                    label: "All functions",
                    note: "Turns on every function in this list that the phone supports",
                    isOn: Binding(
                        get: { !available.isEmpty && s.performance.isSuperset(of: available) },
                        set: { var next = s; next.performance = $0 ? available : []; controller.updateSettings(next) }
                    )
                )
                ForEach(PerformanceFunction.allCases) { function in
                    PerformanceToggle(
                        label: function.label,
                        note: function.note,
                        unsupported: function.whyNot,
                        isOn: Binding(
                            get: { s.performance.contains(function) && function.whyNot == nil },
                            set: { on in
                                var next = s
                                if on { next.performance.insert(function) } else { next.performance.remove(function) }
                                controller.updateSettings(next)
                            }
                        )
                    )
                }
                PerformanceToggle(
                    label: "Send half the frames when hot",
                    note: "Lowers the frame rate. All functions does not turn this on",
                    isOn: Binding(
                        get: { s.easeWhenHot },
                        set: { var next = s; next.easeWhenHot = $0; controller.updateSettings(next) }
                    )
                )
                .padding(.top, 10)
            }
        }
    }
}

private struct PerformanceToggle: View {
    let label: String
    let note: String
    var unsupported: String? = nil
    @Binding var isOn: Bool
    @State private var explain = false

    var body: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(label)
                    .font(.system(size: 13))
                    .foregroundColor(.white.opacity(unsupported == nil ? 0.87 : 0.4))
                Text(note)
                    .font(.system(size: 11))
                    .foregroundColor(AppTheme.mutedText)
            }
            Spacer(minLength: 0)
            if let unsupported {
                Button { explain = true } label: { Image(systemName: "exclamationmark.circle.fill") }
                    .foregroundColor(AppTheme.warnText)
                    .accessibilityLabel("Why \(label) is not supported")
                    .alert("Not supported", isPresented: $explain) {
                        Button("OK", role: .cancel) {}
                    } message: {
                        Text("\(label): \(unsupported)")
                    }
            }
            Toggle(label, isOn: $isOn)
                .labelsHidden()
                .tint(AppTheme.accentBlue)
                .disabled(unsupported != nil)
        }
    }
}

private struct SectionHeader: View {
    let title: String

    var body: some View {
        Text(title.uppercased())
            .font(.system(size: 11, weight: .semibold))
            .tracking(0.8)
            .foregroundColor(.white.opacity(0.53))
            .padding(.leading, 2)
    }
}

private struct FieldTitle: View {
    let text: String
    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text)
            .font(.system(size: 12))
            .foregroundColor(AppTheme.mutedText)
            .padding(.bottom, 4)
    }
}

private struct SettingsCard<Content: View>: View {
    @ViewBuilder let content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            content
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(14)
        .background(AppTheme.cardBg)
        .overlay(RoundedRectangle(cornerRadius: 16).stroke(AppTheme.cardBorder, lineWidth: 1))
        .clipShape(RoundedRectangle(cornerRadius: 16))
    }
}

private struct ChipButton: View {
    let label: String
    let selected: Bool
    var enabled: Bool = true
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Text(label)
                .font(.system(size: 11, weight: .medium))
                .foregroundColor(!enabled ? .white.opacity(0.27) : (selected ? .white : .white.opacity(0.80)))
                .lineLimit(1)
                .minimumScaleFactor(0.75)
                .padding(.horizontal, 4)
                .frame(maxWidth: .infinity)
                .frame(height: 34)
                .background(!enabled ? AppTheme.darkPlate : (selected ? AppTheme.accentBlue : AppTheme.screenBg))
                .overlay(
                    RoundedRectangle(cornerRadius: 9)
                        .stroke(selected ? AppTheme.accentLight : AppTheme.cardBorder, lineWidth: 1)
                )
                .clipShape(RoundedRectangle(cornerRadius: 9))
        }
        .disabled(!enabled)
    }
}

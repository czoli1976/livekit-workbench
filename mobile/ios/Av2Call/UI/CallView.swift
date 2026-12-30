import SwiftUI

struct CallView: View {
    @ObservedObject var controller: CallController
    @State private var pipCorner: Int = 0 // 0=BR, 1=BL, 2=TL, 3=TR

    private var participants: [ParticipantModel] { controller.callStatus.participants }
    private var showGrid: Bool { controller.gridMode || participants.count > 1 }

    var body: some View {
        GeometryReader { geo in
            let isLandscape = geo.size.width > geo.size.height
            let pipSize = isLandscape ? CGSize(width: 156, height: 108) : CGSize(width: 116, height: 156)

            ZStack {
                Color.black.ignoresSafeArea()

                // Video Stage
                if participants.isEmpty {
                    ZStack {
                        Color(red: 0.071, green: 0.094, blue: 0.129).ignoresSafeArea()
                        VStack(spacing: 10) {
                            Image(systemName: "person.fill")
                                .font(.system(size: 48))
                                .foregroundColor(.white.opacity(0.4))
                            Text(controller.callStatus.text.isEmpty ? "Waiting for participants…" : controller.callStatus.text)
                                .font(.system(size: 14))
                                .foregroundColor(.white.opacity(0.8))
                        }
                    }
                } else if showGrid {
                    GridStageView(controller: controller)
                        .padding(.top, 64)
                        .padding(.bottom, 82)
                        .padding(.horizontal, 6)
                } else if let first = participants.first {
                    RemoteParticipantTile(participant: first, showOverlays: false)
                        .id(first.id)
                        .ignoresSafeArea()
                }

                // Movable self-view PiP in 1:1 mode
                if !showGrid && controller.callStatus.canPublish && controller.hasCamPermission {
                    ZStack(alignment: pipAlignment) {
                        Color.clear
                        LocalPipTile(controller: controller, compactBadge: true)
                            .frame(width: pipSize.width, height: pipSize.height)
                            .onTapGesture {
                                withAnimation(.spring(response: 0.25)) {
                                    pipCorner = (pipCorner + 1) % 4
                                }
                            }
                            .padding(.top, pipCorner >= 2 ? (isLandscape ? 58 : 74) : 0)
                            .padding(.bottom, pipCorner < 2 ? (isLandscape ? 74 : 92) : 0)
                            .padding(.horizontal, 12)
                    }
                }

                // Top header + optional stats drawer
                VStack(spacing: 8) {
                    VStack(spacing: 8) {
                        HStack {
                            HStack(spacing: 8) {
                                Circle()
                                    .fill(controller.callStatus.state == "reconnecting"
                                          ? Color(red: 0.984, green: 0.749, blue: 0.141)
                                          : Color(red: 0.204, green: 0.827, blue: 0.600))
                                    .frame(width: 9, height: 9)
                                VStack(alignment: .leading, spacing: 1) {
                                    Text(controller.callStatus.roomName.isEmpty ? "Room" : controller.callStatus.roomName)
                                        .font(.system(size: 14, weight: .semibold))
                                        .foregroundColor(.white)
                                    Text("\(controller.callStatus.path) · \(participants.count) remote")
                                        .font(.system(size: 11))
                                        .foregroundColor(.white.opacity(0.67))
                                }
                            }
                            Spacer()
                            HStack(spacing: 6) {
                                TopPillButton(
                                    systemName: "square.grid.2x2",
                                    label: controller.gridMode ? "1:1" : "Grid",
                                    active: controller.gridMode
                                ) { controller.gridMode.toggle() }

                                TopPillButton(
                                    systemName: "chart.bar.fill",
                                    label: "Stats",
                                    active: controller.showStats
                                ) { controller.showStats.toggle() }
                            }
                        }

                        if controller.callStatus.state == "reconnecting" {
                            HStack {
                                Text("Reconnecting… restoring \(controller.callStatus.path) media")
                                    .font(.system(size: 12, weight: .semibold))
                                    .foregroundColor(.black)
                                Spacer()
                            }
                            .padding(.horizontal, 12)
                            .padding(.vertical, 6)
                            .background(Color(red: 0.961, green: 0.620, blue: 0.043).opacity(0.92))
                            .clipShape(RoundedRectangle(cornerRadius: 10))
                        }

                        if controller.showStats {
                            StatsDrawerView(status: controller.callStatus, sys: controller.sysMetrics)
                        }

                        // In 1:1 full-screen mode, place the decoded remote codec badge
                        // cleanly below the header & stats drawer (inside safe area) so it
                        // is never covered by the top bar or Dynamic Island.
                        if !showGrid, let first = participants.first {
                            HStack {
                                RuntimeCodecBadgeView(
                                    codec: first.stats.codec,
                                    implementation: first.stats.decoder,
                                    hardware: first.stats.hardware,
                                    remoteEncoderAttr: first.remoteEncoderAttr
                                )
                                Spacer()
                            }
                        }
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                    .background(
                        LinearGradient(
                            colors: [Color.black.opacity(0.80), Color.clear],
                            startPoint: .top,
                            endPoint: .bottom
                        )
                    )

                    Spacer()

                    if !showGrid, let first = participants.first {
                        HStack {
                            Text(first.name)
                                .font(.system(size: 11, weight: .medium))
                                .foregroundColor(.white)
                                .lineLimit(1)
                                .padding(.horizontal, 8)
                                .padding(.vertical, 4)
                                .background(Color.black.opacity(0.60))
                                .clipShape(RoundedRectangle(cornerRadius: 6))
                            Spacer()
                        }
                        .padding(.horizontal, 12)
                    }

                    // Bottom controls
                    HStack {
                        Spacer()
                        RoundControlButton(
                            systemName: controller.micMuted ? "mic.slash.fill" : "mic.fill",
                            activeAlert: controller.micMuted
                        ) { controller.toggleMic() }
                        Spacer()
                        RoundControlButton(
                            systemName: controller.camMuted ? "video.slash.fill" : "video.fill",
                            activeAlert: controller.camMuted
                        ) { controller.toggleCam() }
                        Spacer()
                        RoundControlButton(systemName: "arrow.triangle.2.circlepath.camera.fill") {
                            controller.flipCamera()
                        }
                        Spacer()
                        RoundControlButton(
                            systemName: controller.speakerOn ? "speaker.wave.2.fill" : "ear.fill"
                        ) { controller.toggleSpeaker() }
                        Spacer()
                        RoundControlButton(systemName: "gearshape.fill") {
                            controller.showSettings = true
                        }
                        Spacer()
                        Button {
                            controller.leaveCall()
                        } label: {
                            Image(systemName: "phone.down.fill")
                                .font(.system(size: 19, weight: .semibold))
                                .foregroundColor(.white)
                                .frame(width: 56, height: 48)
                                .background(AppTheme.leaveRed)
                                .clipShape(RoundedRectangle(cornerRadius: 16))
                        }
                        Spacer()
                    }
                    .padding(.vertical, 14)
                    .background(
                        LinearGradient(
                            colors: [Color.clear, Color.black.opacity(0.90)],
                            startPoint: .top,
                            endPoint: .bottom
                        )
                    )
                }
            }
        }
    }

    private var pipAlignment: Alignment {
        switch pipCorner {
        case 1: return .bottomLeading
        case 2: return .topLeading
        case 3: return .topTrailing
        default: return .bottomTrailing
        }
    }
}

private struct GridStageView: View {
    @ObservedObject var controller: CallController

    var body: some View {
        let participants = controller.callStatus.participants
        let includeSelf = controller.callStatus.canPublish && controller.hasCamPermission
        let columns = [GridItem(.flexible(), spacing: 6), GridItem(.flexible(), spacing: 6)]

        LazyVGrid(columns: columns, spacing: 6) {
            ForEach(participants) { p in
                RemoteParticipantTile(participant: p)
                    .aspectRatio(3.0 / 4.0, contentMode: .fit)
            }
            if includeSelf {
                LocalPipTile(controller: controller)
                    .aspectRatio(3.0 / 4.0, contentMode: .fit)
            }
        }
    }
}

private struct RemoteParticipantTile: View {
    let participant: ParticipantModel
    var showOverlays: Bool = true

    var body: some View {
        ZStack {
            RemoteVideoView(participantId: participant.id)

            if showOverlays {
                VStack {
                    HStack {
                        RuntimeCodecBadgeView(
                            codec: participant.stats.codec,
                            implementation: participant.stats.decoder,
                            hardware: participant.stats.hardware,
                            remoteEncoderAttr: participant.remoteEncoderAttr
                        )
                        Spacer()
                    }
                    .padding(10)

                    Spacer()

                    HStack {
                        Text(participant.name)
                            .font(.system(size: 11))
                            .foregroundColor(.white)
                            .lineLimit(1)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(Color.black.opacity(0.55))
                            .clipShape(RoundedRectangle(cornerRadius: 6))
                        Spacer()
                    }
                    .padding(10)
                }
            }
        }
        .background(Color(red: 0.039, green: 0.051, blue: 0.071))
        .clipShape(RoundedRectangle(cornerRadius: showOverlays ? 14 : 0))
    }
}

private struct LocalPipTile: View {
    @ObservedObject var controller: CallController
    var compactBadge: Bool = false

    var body: some View {
        ZStack(alignment: .topLeading) {
            if controller.camMuted {
                ZStack {
                    Color(red: 0.094, green: 0.133, blue: 0.118)
                    Image(systemName: "video.slash.fill")
                        .foregroundColor(AppTheme.mutedText)
                }
            } else {
                LocalCameraPreviewView(session: controller.cameraManager.session)
            }

            RuntimeCodecBadgeView(
                codec: controller.callStatus.localStats.codec,
                implementation: controller.callStatus.localStats.encoder,
                hardware: controller.callStatus.localStats.hardware,
                compact: compactBadge
            )
            .padding(6)
        }
        .background(Color(red: 0.094, green: 0.133, blue: 0.118))
        .overlay(RoundedRectangle(cornerRadius: 16).stroke(Color.white.opacity(0.28), lineWidth: 1))
        .clipShape(RoundedRectangle(cornerRadius: 16))
    }
}

private struct StatsDrawerView: View {
    let status: CallStatusModel
    let sys: SystemMetrics

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            ForEach(status.participants) { p in
                let st = p.stats
                let shortName = String(p.name.prefix(10)).padding(toLength: 10, withPad: " ", startingAt: 0)
                Text(String(
                    format: "IN %@ %@/%@ %d×%d %.1ffps %.2fMbps dec %.1fms buf %.0fms lost %lld frz %d",
                    shortName,
                    st.codec.isEmpty ? "-" : st.codec,
                    st.decoder.isEmpty ? "-" : st.decoder,
                    st.width,
                    st.height,
                    st.fps,
                    st.mbps,
                    st.decodeMs,
                    st.jitterBufferMs,
                    st.lost,
                    st.freezes
                ))
                .font(.system(size: 10, design: .monospaced))
                .foregroundColor(Color(red: 0.729, green: 0.902, blue: 0.992))
            }

            if !status.canPublish {
                Text("OUT disabled (receive-only token)")
                    .font(.system(size: 10, design: .monospaced))
                    .foregroundColor(AppTheme.warnText)
            } else {
                let out = status.localStats
                Text(String(
                    format: "OUT %@/%@ %d×%d %.1ffps %.2fMbps enc %.1fms (%@)",
                    out.codec.isEmpty ? "-" : out.codec,
                    out.encoder.isEmpty ? "-" : out.encoder,
                    out.width,
                    out.height,
                    out.fps,
                    out.mbps,
                    out.encodeMs,
                    out.qualityLimit.isEmpty ? "none" : out.qualityLimit
                ))
                .font(.system(size: 10, design: .monospaced))
                .foregroundColor(Color(red: 0.655, green: 0.953, blue: 0.816))
            }

            Text(String(
                format: "CPU app %.0f%% (%.0f%% of %dc) · thermal: %@",
                sys.appCpuOneCorePct,
                sys.appCpuDevicePct,
                sys.cores,
                sys.thermalLabel
            ))
            .font(.system(size: 10, design: .monospaced))
            .foregroundColor(Color(red: 0.898, green: 0.906, blue: 0.922))
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .background(Color.black.opacity(0.75))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(AppTheme.cardBorder, lineWidth: 1))
        .clipShape(RoundedRectangle(cornerRadius: 12))
    }
}

struct TopPillButton: View {
    let systemName: String
    let label: String
    let active: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 4) {
                Image(systemName: systemName)
                    .font(.system(size: 13))
                Text(label)
                    .font(.system(size: 11, weight: .medium))
            }
            .foregroundColor(.white)
            .padding(.horizontal, 8)
            .frame(height: 32)
            .background(active ? AppTheme.accentBlue : Color.black.opacity(0.55))
            .overlay(
                RoundedRectangle(cornerRadius: 8)
                    .stroke(active ? AppTheme.accentLight : AppTheme.cardBorder, lineWidth: 1)
            )
            .clipShape(RoundedRectangle(cornerRadius: 8))
        }
    }
}

struct RoundIconButton: View {
    let systemName: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: systemName)
                .font(.system(size: 17, weight: .medium))
                .foregroundColor(.white)
                .frame(width: 38, height: 38)
                .background(Color.black.opacity(0.55))
                .clipShape(Circle())
        }
    }
}

struct RoundControlButton: View {
    let systemName: String
    var activeAlert: Bool = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: systemName)
                .font(.system(size: 18, weight: .medium))
                .foregroundColor(.white)
                .frame(width: 48, height: 48)
                .background(activeAlert ? AppTheme.leaveRed : Color.white.opacity(0.16))
                .overlay(Circle().stroke(Color.white.opacity(0.14), lineWidth: 1))
                .clipShape(Circle())
        }
    }
}

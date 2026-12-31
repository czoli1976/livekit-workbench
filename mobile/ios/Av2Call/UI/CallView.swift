import SwiftUI

struct CallView: View {
    @ObservedObject var controller: CallController
    @State private var pipCorner: UInt8 = 0 // 0=BR, 1=BL, 2=TL, 3=TR
    @State private var showOverflowPicker: Bool = false

    private var participants: [ParticipantModel] { controller.callStatus.participants }
    private var includeSelf: Bool { controller.callStatus.canPublish && controller.hasCamPermission }

    private func computeLayout(for size: CGSize, grid: Bool) -> StageLayoutModel {
        let isLandscape = size.width > size.height
        let topInset: Float = isLandscape ? 54 : 66
        let bottomInset: Float = isLandscape ? 72 : 84
        let inputs = participants.map { p in
            LayoutParticipantInput(
                id: p.id,
                name: p.name,
                isScreenshare: p.isScreenshare,
                isPinned: controller.pinnedParticipantId == p.id,
                isActiveSpeaker: controller.callStatus.activeSpeakerId == p.id,
                joinedSeq: p.joinedSeq
            )
        }
        return NativeBridge.computeLayout(
            StageLayoutRequest(
                width: Float(max(size.width, 1)),
                height: Float(max(size.height, 1)),
                topInset: topInset,
                bottomInset: bottomInset,
                mode: grid ? "grid" : "speaker",
                pipCorner: pipCorner,
                includeSelf: includeSelf,
                participants: inputs
            )
        )
    }

    var body: some View {
        GeometryReader { geo in
            let stageLayout = computeLayout(for: geo.size, grid: controller.gridMode)
            let participantMap = Dictionary(uniqueKeysWithValues: participants.map { ($0.id, $0) })
            let fullTile = stageLayout.tiles.first(where: { $0.role == "full" })
            let fullParticipant = fullTile.flatMap { participantMap[$0.id] }
            let multiTile = stageLayout.tiles.filter { !$0.isLocal }.count > 1 || controller.gridMode

            ZStack {
                Color.black.ignoresSafeArea()

                // Waiting state when alone in the room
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
                }

                // Single flat video stage: every tile stays keyed strictly by its bare
                // participant ID (or "__local__") across 1:1, Speaker, and Grid modes so
                // MetalVideoView is never torn down and tiles glide smoothly into place.
                ZStack(alignment: .topLeading) {
                    Color.clear

                    ForEach(stageLayout.tiles) { tile in
                        if tile.isLocal {
                            LocalStageTile(
                                controller: controller,
                                compactBadge: tile.compactBadge,
                                cornerRadius: tile.cornerRadius,
                                showBorder: tile.role == "pip"
                            )
                            .frame(width: tile.width, height: tile.height)
                            .offset(x: tile.x, y: tile.y)
                            .zIndex(tile.zIndex)
                            .onTapGesture {
                                if tile.role == "pip" {
                                    withAnimation(.spring(response: 0.30, dampingFraction: 0.85)) {
                                        pipCorner = (pipCorner + 1) % 4
                                    }
                                }
                            }
                        } else if let p = participantMap[tile.id] {
                            let isPinned = controller.pinnedParticipantId == p.id
                            let isSpeaking = multiTile && (p.isSpeaking || controller.callStatus.activeSpeakerId == p.id)
                            RemoteParticipantTile(
                                participant: p,
                                showOverlays: tile.role != "full",
                                compactBadge: tile.compactBadge,
                                cornerRadius: tile.cornerRadius,
                                isPinned: isPinned,
                                isSpeaking: isSpeaking
                            )
                            .frame(width: tile.width, height: tile.height)
                            .offset(x: tile.x, y: tile.y)
                            .zIndex(tile.zIndex)
                            .onTapGesture {
                                if tile.role != "full" {
                                    withAnimation(.spring(response: 0.34, dampingFraction: 0.86)) {
                                        controller.togglePin(p.id)
                                    }
                                }
                            }
                        }
                    }

                    if let ov = stageLayout.overflow {
                        OverflowParticipantsTile(hiddenNames: ov.hiddenNames, cornerRadius: ov.cornerRadius)
                            .frame(width: ov.width, height: ov.height)
                            .offset(x: ov.x, y: ov.y)
                            .zIndex(2)
                            .onTapGesture {
                                showOverflowPicker = true
                            }
                            .sheet(isPresented: $showOverflowPicker) {
                                OverflowParticipantsSheet(
                                    hiddenIds: ov.hiddenIds,
                                    participantMap: participantMap,
                                    onSelect: { pid in
                                        showOverflowPicker = false
                                        withAnimation(.spring(response: 0.34, dampingFraction: 0.86)) {
                                            controller.pinnedParticipantId = pid
                                            // A shared screen keeps the main tile, and a low window can have no other
                                            let speaker = computeLayout(for: geo.size, grid: false)
                                            controller.gridMode = !speaker.visibleRemoteIds.contains(pid)
                                        }
                                    }
                                )
                            }
                    }
                }
                .animation(.spring(response: 0.34, dampingFraction: 0.86), value: stageLayout)
                .onAppear {
                    controller.syncVisibleParticipants(stageLayout.visibleRemoteIds)
                }
                .onChange(of: stageLayout.visibleRemoteIds) { newIds in
                    controller.syncVisibleParticipants(newIds)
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
                                    systemName: controller.gridMode ? "person.crop.rectangle" : "square.grid.2x2",
                                    label: controller.gridMode ? "Speaker" : "Grid",
                                    active: controller.gridMode
                                ) {
                                    withAnimation(.spring(response: 0.34, dampingFraction: 0.86)) {
                                        controller.gridMode.toggle()
                                    }
                                }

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

                        // In 1:1 full-bleed mode, place the decoded remote codec badge
                        // cleanly below the header & stats drawer (inside safe area) so it
                        // is never covered by the top bar or Dynamic Island.
                        if let first = fullParticipant {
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

                    if let first = fullParticipant {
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

                    // Bottom controls: seven of them leave almost no gap on a 375-point screen
                    HStack(spacing: 0) {
                        Spacer(minLength: 0)
                        RoundControlButton(
                            systemName: controller.micMuted ? "mic.slash.fill" : "mic.fill",
                            activeAlert: controller.micMuted
                        ) { controller.toggleMic() }
                        Spacer(minLength: 0)
                        RoundControlButton(
                            systemName: controller.camMuted ? "video.slash.fill" : "video.fill",
                            activeAlert: controller.camMuted
                        ) { controller.toggleCam() }
                        Spacer(minLength: 0)
                        RoundControlButton(systemName: "arrow.triangle.2.circlepath.camera.fill") {
                            controller.flipCamera()
                        }
                        if controller.canShareScreen {
                            Spacer(minLength: 0)
                            RoundControlButton(
                                systemName: controller.screenSharing ? "rectangle.inset.filled.and.person.filled" : "rectangle.on.rectangle",
                                activeAccent: controller.screenSharing
                            ) { controller.toggleScreenShare() }
                        }
                        Spacer(minLength: 0)
                        RoundControlButton(
                            systemName: controller.speakerOn ? "speaker.wave.2.fill" : "ear.fill"
                        ) { controller.toggleSpeaker() }
                        Spacer(minLength: 0)
                        RoundControlButton(systemName: "gearshape.fill") {
                            controller.showSettings = true
                        }
                        Spacer(minLength: 0)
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
                        Spacer(minLength: 0)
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
        .alert(
            "Screen not shared",
            isPresented: Binding(
                get: { controller.screenShareError != nil },
                set: { if !$0 { controller.screenShareError = nil } }
            )
        ) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(controller.screenShareError ?? "")
        }
    }
}

private struct RemoteParticipantTile: View {
    let participant: ParticipantModel
    var showOverlays: Bool = true
    var compactBadge: Bool = false
    var cornerRadius: CGFloat = 14
    var isPinned: Bool = false
    var isSpeaking: Bool = false

    private var initials: String {
        let parts = participant.name.split(separator: " ")
        let letters = parts.prefix(2).compactMap { $0.first.map(String.init) }.joined()
        return letters.isEmpty ? "?" : letters.uppercased()
    }

    var body: some View {
        ZStack {
            RemoteVideoView(participantId: participant.id)

            if participant.videoMuted {
                GeometryReader { g in
                    let diameter = min(max(min(g.size.width, g.size.height) * 0.45, 36), 88)
                    ZStack {
                        Color(red: 0.090, green: 0.114, blue: 0.153)
                        Circle()
                            .fill(Color.white.opacity(0.14))
                            .frame(width: diameter, height: diameter)
                            .overlay(
                                Text(initials)
                                    .font(.system(size: diameter * 0.38, weight: .semibold))
                                    .foregroundColor(.white)
                            )
                    }
                }
            }

            if showOverlays {
                VStack {
                    HStack(alignment: .top) {
                        RuntimeCodecBadgeView(
                            codec: participant.stats.codec,
                            implementation: participant.stats.decoder,
                            hardware: participant.stats.hardware,
                            remoteEncoderAttr: participant.remoteEncoderAttr,
                            compact: compactBadge
                        )
                        Spacer()
                        if isPinned {
                            Image(systemName: "pin.fill")
                                .font(.system(size: 10, weight: .bold))
                                .foregroundColor(.white)
                                .padding(5)
                                .background(AppTheme.accentBlue.opacity(0.9))
                                .clipShape(Circle())
                        }
                    }
                    .padding(compactBadge ? 6 : 10)

                    Spacer()

                    HStack(spacing: 4) {
                        if participant.isScreenshare {
                            Image(systemName: "rectangle.on.rectangle")
                                .font(.system(size: 10))
                                .foregroundColor(AppTheme.accentLight)
                        } else if participant.audioMuted {
                            Image(systemName: "mic.slash.fill")
                                .font(.system(size: 10))
                                .foregroundColor(AppTheme.leaveRed)
                        }
                        Text(participant.name)
                            .font(.system(size: compactBadge ? 10 : 11, weight: .medium))
                            .foregroundColor(.white)
                            .lineLimit(1)
                    }
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(Color.black.opacity(0.60))
                    .clipShape(RoundedRectangle(cornerRadius: 6))
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(compactBadge ? 6 : 10)
                }
            }
        }
        .background(Color(red: 0.039, green: 0.051, blue: 0.071))
        .overlay(
            RoundedRectangle(cornerRadius: cornerRadius)
                .stroke(
                    isSpeaking ? AppTheme.accentLight : (isPinned ? AppTheme.accentBlue.opacity(0.85) : Color.white.opacity(cornerRadius > 0 ? 0.14 : 0)),
                    lineWidth: isSpeaking ? 2.5 : (cornerRadius > 0 ? 1 : 0)
                )
        )
        .clipShape(RoundedRectangle(cornerRadius: cornerRadius))
    }
}

private struct LocalStageTile: View {
    @ObservedObject var controller: CallController
    var compactBadge: Bool = false
    var cornerRadius: CGFloat = 16
    var showBorder: Bool = true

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
        .overlay(
            RoundedRectangle(cornerRadius: cornerRadius)
                .stroke(showBorder ? Color.white.opacity(0.28) : Color(red: 0.204, green: 0.827, blue: 0.600).opacity(0.35), lineWidth: 1)
        )
        .clipShape(RoundedRectangle(cornerRadius: cornerRadius))
    }
}

private struct OverflowParticipantsTile: View {
    let hiddenNames: [String]
    let cornerRadius: CGFloat

    var body: some View {
        ZStack {
            Color(red: 0.110, green: 0.137, blue: 0.184)
            VStack(spacing: 4) {
                Text("+\(hiddenNames.count)")
                    .font(.system(size: 20, weight: .bold))
                    .foregroundColor(.white)
                Text(hiddenNames.count == 1 ? "more" : "others")
                    .font(.system(size: 11, weight: .medium))
                    .foregroundColor(.white.opacity(0.70))
            }
        }
        .overlay(
            RoundedRectangle(cornerRadius: cornerRadius)
                .stroke(Color.white.opacity(0.18), lineWidth: 1)
        )
        .clipShape(RoundedRectangle(cornerRadius: cornerRadius))
    }
}

private struct OverflowParticipantsSheet: View {
    let hiddenIds: [String]
    let participantMap: [String: ParticipantModel]
    let onSelect: (String) -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            List {
                ForEach(hiddenIds, id: \.self) { pid in
                    if let p = participantMap[pid] {
                        Button {
                            onSelect(pid)
                        } label: {
                            HStack {
                                Image(systemName: p.isScreenshare ? "rectangle.on.rectangle" : "person.fill")
                                    .foregroundColor(AppTheme.accentLight)
                                Text(p.name)
                                    .foregroundColor(.white)
                                Spacer()
                                Image(systemName: "pin")
                                    .font(.system(size: 12))
                                    .foregroundColor(AppTheme.mutedText)
                            }
                        }
                        .listRowBackground(AppTheme.cardBg)
                    }
                }
            }
            .scrollContentBackground(.hidden)
            .background(AppTheme.screenBg)
            .navigationTitle("More Participants")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button("Done") { dismiss() }
                        .foregroundColor(AppTheme.mutedText)
                }
            }
        }
        .preferredColorScheme(.dark)
        .presentationDetents([.medium])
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
    var activeAccent: Bool = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: systemName)
                .font(.system(size: 18, weight: .medium))
                .foregroundColor(.white)
                .frame(width: 48, height: 48)
                .background(activeAlert ? AppTheme.leaveRed : (activeAccent ? AppTheme.accentBlue : Color.white.opacity(0.16)))
                .overlay(Circle().stroke(Color.white.opacity(0.14), lineWidth: 1))
                .clipShape(Circle())
        }
    }
}

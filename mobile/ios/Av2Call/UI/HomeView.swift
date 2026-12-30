import SwiftUI

struct HomeView: View {
    @ObservedObject var controller: CallController

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                // Header
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("AV2 Call")
                            .font(.system(size: 22, weight: .bold))
                            .foregroundColor(.white)
                        Text("LiveKit · SVT-AV2 / dav2d")
                            .font(.system(size: 12))
                            .foregroundColor(AppTheme.mutedText)
                    }
                    Spacer()
                    Button {
                        controller.showSettings = true
                    } label: {
                        Image(systemName: "gearshape.fill")
                            .font(.system(size: 18))
                            .foregroundColor(.white)
                            .frame(width: 40, height: 40)
                            .background(Color.white.opacity(0.10))
                            .clipShape(Circle())
                    }
                }

                // Deep-link ready banner
                HStack(spacing: 8) {
                    Image(systemName: "link")
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundColor(Color(red: 0.431, green: 0.906, blue: 0.718))
                    Text("Ready for av2call:// Workbench invites")
                        .font(.system(size: 12))
                        .foregroundColor(Color(red: 0.655, green: 0.953, blue: 0.816))
                    Spacer()
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 10)
                .background(Color(red: 0.063, green: 0.725, blue: 0.506).opacity(0.14))
                .overlay(
                    RoundedRectangle(cornerRadius: 12)
                        .stroke(Color(red: 0.204, green: 0.827, blue: 0.600).opacity(0.28), lineWidth: 1)
                )
                .clipShape(RoundedRectangle(cornerRadius: 12))

                if !controller.statusMessage.isEmpty {
                    Text(controller.statusMessage)
                        .font(.system(size: 12))
                        .foregroundColor(AppTheme.warnText)
                }

                // Join form card
                VStack(alignment: .leading, spacing: 12) {
                    LabeledInputField(
                        title: "Server URL",
                        placeholder: "ws://192.168.1.x:17980",
                        text: Binding(
                            get: { controller.settings.serverUrl },
                            set: { var s = controller.settings; s.serverUrl = $0; controller.updateSettings(s) }
                        )
                    )

                    HStack(spacing: 10) {
                        LabeledInputField(
                            title: "Room",
                            placeholder: "workbench",
                            text: Binding(
                                get: { controller.settings.roomName },
                                set: { var s = controller.settings; s.roomName = $0; controller.updateSettings(s) }
                            )
                        )
                        LabeledInputField(
                            title: "Your name",
                            placeholder: "iPhone",
                            text: Binding(
                                get: { controller.settings.displayName },
                                set: { var s = controller.settings; s.displayName = $0; controller.updateSettings(s) }
                            )
                        )
                    }

                    LabeledSecureField(
                        title: "Join token (from Workbench or script)",
                        placeholder: "Paste LiveKit JWT",
                        text: Binding(
                            get: { controller.settings.token },
                            set: { var s = controller.settings; s.token = $0; controller.updateSettings(s) }
                        )
                    )

                    VStack(alignment: .leading, spacing: 6) {
                        Text("AV2 path")
                            .font(.system(size: 12))
                            .foregroundColor(AppTheme.mutedText)
                        HStack(spacing: 4) {
                            ForEach(VideoPath.allCases) { path in
                                let selected = controller.settings.path == path
                                Button {
                                    var s = controller.settings
                                    s.path = path
                                    controller.updateSettings(s)
                                } label: {
                                    Text(path.label)
                                        .font(.system(size: 12, weight: selected ? .semibold : .regular))
                                        .foregroundColor(selected ? .white : AppTheme.mutedText)
                                        .frame(maxWidth: .infinity)
                                        .frame(height: 36)
                                        .background(selected ? AppTheme.accentBlue : Color.clear)
                                        .clipShape(RoundedRectangle(cornerRadius: 9))
                                }
                            }
                        }
                        .padding(4)
                        .background(AppTheme.screenBg)
                        .overlay(RoundedRectangle(cornerRadius: 12).stroke(AppTheme.cardBorder, lineWidth: 1))
                        .clipShape(RoundedRectangle(cornerRadius: 12))
                    }

                    Button {
                        controller.openPreview()
                    } label: {
                        Text("Preview & Join")
                            .font(.system(size: 14, weight: .semibold))
                            .foregroundColor(.white)
                            .frame(maxWidth: .infinity)
                            .frame(height: 46)
                            .background(AppTheme.accentBlue)
                            .clipShape(RoundedRectangle(cornerRadius: 12))
                    }
                }
                .padding(14)
                .background(AppTheme.cardBg)
                .overlay(RoundedRectangle(cornerRadius: 18).stroke(AppTheme.cardBorder, lineWidth: 1))
                .clipShape(RoundedRectangle(cornerRadius: 18))

                // Outgoing media summary card
                Button {
                    controller.showSettings = true
                } label: {
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("Outgoing media")
                                .font(.system(size: 11))
                                .foregroundColor(AppTheme.mutedText)
                            Text(String(
                                format: "%@ · %d×%d @ %d fps · %.1f Mbps",
                                controller.settings.codec.uppercased(),
                                controller.settings.width,
                                controller.settings.height,
                                controller.settings.fps,
                                controller.settings.bitrateMbps
                            ))
                            .font(.system(size: 13, weight: .medium))
                            .foregroundColor(.white)
                        }
                        Spacer()
                        Text("Edit")
                            .font(.system(size: 12, weight: .semibold))
                            .foregroundColor(AppTheme.accentLight)
                    }
                    .padding(.horizontal, 14)
                    .padding(.vertical, 12)
                    .background(AppTheme.cardBg)
                    .overlay(RoundedRectangle(cornerRadius: 14).stroke(AppTheme.cardBorder, lineWidth: 1))
                    .clipShape(RoundedRectangle(cornerRadius: 14))
                }

                // Recent rooms
                if !controller.recentRooms.isEmpty {
                    Text("Recent rooms")
                        .font(.system(size: 12, weight: .medium))
                        .foregroundColor(AppTheme.mutedText)
                    VStack(spacing: 8) {
                        ForEach(controller.recentRooms) { room in
                            Button {
                                controller.pickRecent(room)
                            } label: {
                                HStack {
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(room.room)
                                            .font(.system(size: 13, weight: .medium))
                                            .foregroundColor(.white)
                                        Text(room.url)
                                            .font(.system(size: 11, design: .monospaced))
                                            .foregroundColor(AppTheme.mutedText)
                                            .lineLimit(1)
                                            .truncationMode(.tail)
                                    }
                                    Spacer(minLength: 8)
                                    Text(room.path.label)
                                        .font(.system(size: 11, weight: .medium))
                                        .foregroundColor(Color(red: 0.576, green: 0.773, blue: 0.992))
                                }
                                .padding(.horizontal, 14)
                                .padding(.vertical, 12)
                                .background(AppTheme.recentBg)
                                .overlay(RoundedRectangle(cornerRadius: 14).stroke(AppTheme.cardBorder, lineWidth: 1))
                                .clipShape(RoundedRectangle(cornerRadius: 14))
                            }
                        }
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 14)
        }
        .background(AppTheme.screenBg.ignoresSafeArea())
    }
}

private struct LabeledInputField: View {
    let title: String
    let placeholder: String
    @Binding var text: String

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title)
                .font(.system(size: 11))
                .foregroundColor(AppTheme.mutedText)
            TextField(placeholder, text: $text)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .font(.system(size: 14))
                .foregroundColor(.white)
                .padding(.horizontal, 12)
                .frame(height: 42)
                .background(AppTheme.screenBg)
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(AppTheme.cardBorder, lineWidth: 1))
                .clipShape(RoundedRectangle(cornerRadius: 10))
        }
    }
}

private struct LabeledSecureField: View {
    let title: String
    let placeholder: String
    @Binding var text: String

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title)
                .font(.system(size: 11))
                .foregroundColor(AppTheme.mutedText)
            SecureField(placeholder, text: $text)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .font(.system(size: 14))
                .foregroundColor(.white)
                .padding(.horizontal, 12)
                .frame(height: 42)
                .background(AppTheme.screenBg)
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(AppTheme.cardBorder, lineWidth: 1))
                .clipShape(RoundedRectangle(cornerRadius: 10))
        }
    }
}

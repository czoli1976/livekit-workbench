import SwiftUI

struct PreviewView: View {
    @ObservedObject var controller: CallController

    var body: some View {
        VStack(spacing: 12) {
            ZStack {
                if controller.hasCamPermission && !controller.camMuted {
                    LocalCameraPreviewView(session: controller.cameraManager.session)
                } else {
                    VStack(spacing: 10) {
                        Image(systemName: controller.hasCamPermission ? "person.fill" : "video.slash.fill")
                            .font(.system(size: 44))
                            .foregroundColor(AppTheme.mutedText)
                        Text(controller.hasCamPermission ? "Camera is off" : "Camera permission needed for video")
                            .font(.system(size: 14))
                            .foregroundColor(.white)
                        if !controller.hasCamPermission || !controller.hasMicPermission {
                            Button("Grant Permissions") {
                                controller.requestMediaPermissions()
                            }
                            .padding(.horizontal, 16)
                            .padding(.vertical, 10)
                            .background(AppTheme.accentBlue)
                            .foregroundColor(.white)
                            .clipShape(RoundedRectangle(cornerRadius: 10))
                        }
                    }
                    .padding(24)
                }

                // Top bar overlay
                VStack {
                    HStack {
                        RoundIconButton(systemName: "chevron.left") {
                            controller.backToHome()
                        }
                        Spacer()
                        HStack(spacing: 8) {
                            RuntimeCodecBadgeView(
                                codec: controller.settings.codec.uppercased(),
                                implementation: controller.settings.codec == "av2" ? "SVT-AV2" : controller.settings.encoder.label,
                                hardware: controller.settings.encoder == .hardware
                            )
                            RoundIconButton(systemName: "gearshape.fill") {
                                controller.showSettings = true
                            }
                        }
                    }
                    .padding(12)

                    Spacer()

                    // Preview control pills
                    HStack(spacing: 12) {
                        RoundControlButton(
                            systemName: controller.micMuted ? "mic.slash.fill" : "mic.fill",
                            activeAlert: controller.micMuted
                        ) { controller.toggleMic() }

                        RoundControlButton(
                            systemName: controller.camMuted ? "video.slash.fill" : "video.fill",
                            activeAlert: controller.camMuted
                        ) { controller.toggleCam() }

                        RoundControlButton(systemName: "arrow.triangle.2.circlepath.camera.fill") {
                            controller.flipCamera()
                        }

                        RoundControlButton(
                            systemName: controller.speakerOn ? "speaker.wave.2.fill" : "ear.fill"
                        ) { controller.toggleSpeaker() }
                    }
                    .padding(.bottom, 16)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(Color(red: 0.102, green: 0.133, blue: 0.125))
            .overlay(RoundedRectangle(cornerRadius: 26).stroke(AppTheme.cardBorder, lineWidth: 1))
            .clipShape(RoundedRectangle(cornerRadius: 26))

            // Footer + Join CTA
            let trimmedUrl = controller.settings.serverUrl.trimmingCharacters(in: .whitespacesAndNewlines)
            let trimmedToken = controller.settings.token.trimmingCharacters(in: .whitespacesAndNewlines)
            let serverHost = URL(string: trimmedUrl)?.host ?? trimmedUrl
            let canJoin = !trimmedUrl.isEmpty && !trimmedToken.isEmpty
            VStack(spacing: 8) {
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(controller.settings.roomName.isEmpty ? "workbench" : controller.settings.roomName)
                            .font(.system(size: 15, weight: .semibold))
                            .foregroundColor(.white)
                        Text("\(serverHost.isEmpty ? "No server" : serverHost) · \(controller.settings.path.label) · \(controller.speakerOn ? "Speaker" : "Earpiece") · \(controller.frontCamera ? "Front" : "Rear")")
                            .font(.system(size: 12))
                            .foregroundColor(AppTheme.mutedText)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                    Spacer()
                    Text("\(controller.settings.fps) fps")
                        .font(.system(size: 12, design: .monospaced))
                        .foregroundColor(.white.opacity(0.8))
                }
                .padding(.horizontal, 4)

                Button {
                    controller.startCall()
                } label: {
                    Text(trimmedToken.isEmpty ? "Enter token on Home to join" : "Join Call")
                        .font(.system(size: 15, weight: .semibold))
                        .foregroundColor(.white)
                        .frame(maxWidth: .infinity)
                        .frame(height: 48)
                        .background(canJoin ? AppTheme.joinGreen : AppTheme.cardBg)
                        .clipShape(RoundedRectangle(cornerRadius: 14))
                }
                .disabled(!canJoin)
            }
        }
        .padding(12)
        .background(Color(red: 0.047, green: 0.059, blue: 0.075).ignoresSafeArea())
    }
}

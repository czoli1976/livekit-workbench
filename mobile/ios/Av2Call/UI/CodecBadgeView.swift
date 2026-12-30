import SwiftUI

/// Runtime codec badge strictly driven by WebRTC stats (never the requested setting).
/// Official AOMedia AV2 and VideoLAN dav1d SVG logos sit unmodified on solid white
/// plates (`renderingMode(.original)`), separate from text badges like `dav2d` or `SVT-AV2`.
struct RuntimeCodecBadgeView: View {
    let codec: String
    let implementation: String
    let hardware: Bool
    var remoteEncoderAttr: String = ""
    var compact: Bool = false

    private var normalizedCodec: String {
        codec.uppercased().replacingOccurrences(of: "VIDEO/", with: "").trimmingCharacters(in: .whitespaces)
    }

    private var trimmedImpl: String {
        implementation.trimmingCharacters(in: .whitespaces)
    }

    private var implLower: String { trimmedImpl.lowercased() }
    private var isDav1d: Bool { implLower.contains("dav1d") }
    private var isDav2d: Bool { implLower.contains("dav2d") }
    private var isSvtAv2: Bool {
        implLower.contains("svt-av2") || implLower.contains("svtav2") ||
            (!isAv1 && remoteEncoderAttr.lowercased().contains("svt-av2"))
    }
    private var isAv2: Bool { normalizedCodec.contains("AV2") || isDav2d || isSvtAv2 }
    private var isAv1: Bool { normalizedCodec == "AV1" }

    @ViewBuilder
    private var plates: some View {
        if isAv2 {
            OfficialLogoPlate(assetName: "av2-logo", fallback: "AV2", compact: compact)
            if isDav2d {
                TextPlate(text: "dav2d", compact: compact)
            }
            if isSvtAv2 {
                TextPlate(text: "SVT-AV2", compact: compact)
            }
            if !isDav2d && !isSvtAv2 && !trimmedImpl.isEmpty {
                TextPlate(text: trimmedImpl, compact: compact)
            }
        } else if isAv1 && isDav1d {
            OfficialLogoPlate(assetName: "dav1d_logo", fallback: "dav1d", compact: compact)
            TextPlate(text: "AV1", compact: compact)
        } else {
            let base = normalizedCodec.isEmpty ? trimmedImpl : normalizedCodec
            TextPlate(text: base, compact: compact)
            if !trimmedImpl.isEmpty && trimmedImpl.caseInsensitiveCompare(base) != .orderedSame {
                TextPlate(text: hardware ? "\(trimmedImpl) · HW" : trimmedImpl, compact: compact)
            } else if hardware {
                TextPlate(text: "HW", compact: compact)
            }
        }
    }

    var body: some View {
        if !normalizedCodec.isEmpty || !trimmedImpl.isEmpty {
            if compact {
                VStack(alignment: .leading, spacing: 3) {
                    plates
                }
            } else {
                HStack(spacing: 4) {
                    plates
                }
            }
        }
    }
}

private struct TextPlate: View {
    let text: String
    var compact: Bool = false

    var body: some View {
        Text(text)
            .font(.system(size: compact ? 10 : 11, weight: .bold))
            .foregroundColor(Color(red: 0.957, green: 0.965, blue: 0.980))
            .lineLimit(1)
            .padding(.horizontal, compact ? 5 : 7)
            .frame(height: compact ? 20 : 24)
            .background(AppTheme.darkPlate)
            .overlay(
                RoundedRectangle(cornerRadius: compact ? 5 : 6)
                    .stroke(AppTheme.darkPlateBorder, lineWidth: 1)
            )
            .clipShape(RoundedRectangle(cornerRadius: compact ? 5 : 6))
    }
}

private struct OfficialLogoPlate: View {
    let assetName: String
    let fallback: String
    var compact: Bool = false

    var body: some View {
        if UIImage(named: assetName) != nil {
            Image(assetName)
                .renderingMode(.original)
                .resizable()
                .scaledToFit()
                .frame(height: compact ? 14 : 17)
                .padding(.horizontal, compact ? 5 : 6)
                .frame(height: compact ? 20 : 24)
                .background(Color.white)
                .clipShape(RoundedRectangle(cornerRadius: compact ? 5 : 6))
        } else {
            TextPlate(text: fallback, compact: compact)
        }
    }
}

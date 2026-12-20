// Icebow's Polar brand mark rendered natively in SwiftUI from the exact 1024x1024 geometry
// shared with docs/brand/icons.py and src/presence/app_icon.rs.

import SwiftUI
import WidgetKit

enum PolarTheme: String, Equatable {
    case midnight
    case frost
    case glacier
    case obsidian

    init(key: String) {
        self = PolarTheme(rawValue: key.lowercased()) ?? .midnight
    }

    var bgTop: Color {
        switch self {
        case .midnight: return Color(hex: 0x0E2444)
        case .frost: return Color(hex: 0xF8FBFF)
        case .glacier: return Color(hex: 0x1876C9)
        case .obsidian: return Color(hex: 0x191C24)
        }
    }

    var bgMid: Color {
        switch self {
        case .midnight: return Color(hex: 0x081730)
        case .frost: return Color(hex: 0xEEF4FA)
        case .glacier: return Color(hex: 0x0E5296)
        case .obsidian: return Color(hex: 0x11131A)
        }
    }

    var bgBottom: Color {
        switch self {
        case .midnight: return Color(hex: 0x050E1E)
        case .frost: return Color(hex: 0xE3ECF6)
        case .glacier: return Color(hex: 0x09376B)
        case .obsidian: return Color(hex: 0x0B0C11)
        }
    }

    var glow: Color {
        switch self {
        case .midnight: return Color(hex: 0x22579A).opacity(0.30)
        case .frost: return Color(hex: 0xB8DCFA).opacity(0.36)
        case .glacier: return Color(hex: 0x64D2FF).opacity(0.28)
        case .obsidian: return Color(hex: 0x3C465E).opacity(0.24)
        }
    }

    var leftTop: Color {
        switch self {
        case .midnight: return Color(hex: 0xFFFFFF)
        case .frost: return Color(hex: 0x122B4F)
        case .glacier: return Color(hex: 0xFFFFFF)
        case .obsidian: return Color(hex: 0xFFFFFF)
        }
    }

    var leftBottom: Color {
        switch self {
        case .midnight: return Color(hex: 0xEEF5FB)
        case .frost: return Color(hex: 0x0A1B35)
        case .glacier: return Color(hex: 0xEDF7FF)
        case .obsidian: return Color(hex: 0xE8EDF5)
        }
    }

    var rightTop: Color {
        switch self {
        case .midnight: return Color(hex: 0x67DBFF)
        case .frost: return Color(hex: 0x3BC3F3)
        case .glacier: return Color(hex: 0x8CE8FF)
        case .obsidian: return Color(hex: 0x9AA8BE)
        }
    }

    var rightBottom: Color {
        switch self {
        case .midnight: return Color(hex: 0x36B8EB)
        case .frost: return Color(hex: 0x1C97D8)
        case .glacier: return Color(hex: 0x4CC7F4)
        case .obsidian: return Color(hex: 0x738299)
        }
    }

    var shadow: Color {
        switch self {
        case .midnight: return Color(hex: 0x10679E).opacity(0.36)
        case .frost: return Color(hex: 0x094270).opacity(0.28)
        case .glacier: return Color(hex: 0x0B588C).opacity(0.34)
        case .obsidian: return Color(hex: 0x242B38).opacity(0.42)
        }
    }

    var bevelStops: [Gradient.Stop] {
        switch self {
        case .midnight:
            return [
                .init(color: Color(hex: 0x6EE2FF), location: 0.0),
                .init(color: Color(hex: 0xF7C59E), location: 0.58),
                .init(color: Color(hex: 0xBEEBFF), location: 1.0),
            ]
        case .frost:
            return [
                .init(color: Color(hex: 0x7CE4FF), location: 0.0),
                .init(color: Color(hex: 0xF6B483), location: 0.58),
                .init(color: Color(hex: 0x6AD3F8), location: 1.0),
            ]
        case .glacier:
            return [
                .init(color: Color(hex: 0xB2F2FF), location: 0.0),
                .init(color: Color(hex: 0xFFD0A8), location: 0.58),
                .init(color: Color(hex: 0xA8ECFF), location: 1.0),
            ]
        case .obsidian:
            return [
                .init(color: Color(hex: 0xD2E2FA), location: 0.0),
                .init(color: Color(hex: 0xF0CBAE), location: 0.58),
                .init(color: Color(hex: 0xBCCCE2), location: 1.0),
            ]
        }
    }

    var rim: Color {
        switch self {
        case .frost: return Color(hex: 0x0F1C34).opacity(0.12)
        case .glacier: return Color.white.opacity(0.20)
        case .midnight, .obsidian: return Color.white.opacity(0.14)
        }
    }
}

// MARK: - Exact Polar Geometry

private enum PolarGeometry {
    static func appendArc(
        to path: inout Path,
        cx: Double,
        cy: Double,
        r: Double,
        a0: Double,
        a1: Double,
        steps: Int,
        scale: Double,
        ox: Double,
        oy: Double,
        moveToFirst: Bool
    ) {
        for i in 0 ... steps {
            let t = Double(i) / Double(steps)
            let a = a0 + (a1 - a0) * t
            let pt = CGPoint(x: ox + (cx + r * cos(a)) * scale, y: oy + (cy + r * sin(a)) * scale)
            if i == 0 && moveToFirst {
                path.move(to: pt)
            } else {
                path.addLine(to: pt)
            }
        }
    }

    static func leftWing(scale: Double, ox: Double, oy: Double) -> Path {
        var path = Path()
        let aL0 = atan2(735.12 - 670.92, 175.02 - 552.66)
        let aL1 = atan2(297.36 - 670.92, 637.45 - 552.66) + 2.0 * .pi
        appendArc(
            to: &path, cx: 552.66, cy: 670.92, r: 383.06,
            a0: aL0, a1: aL1, steps: 28, scale: scale, ox: ox, oy: oy, moveToFirst: true
        )
        let aInT = atan2(565.06 - 707.30, 369.76 - 512.0)
        let aInL = atan2(683.76 - 707.30, 312.22 - 512.0)
        appendArc(
            to: &path, cx: 512.0, cy: 707.30, r: 201.16,
            a0: aInT, a1: aInL, steps: 16, scale: scale, ox: ox, oy: oy, moveToFirst: false
        )
        path.closeSubpath()
        return path
    }

    static func rightWing(scale: Double, ox: Double, oy: Double, opticalGap: Bool) -> Path {
        var path = Path()
        let startX = opticalGap ? 621.24 : 578.33
        let startY = opticalGap ? 368.05 : 356.49
        let endInX = opticalGap ? 480.70 : 369.76
        let endInY = opticalGap ? 508.59 : 565.06

        let aR0 = atan2(startY - 688.04, startX - 512.0)
        let aR1 = atan2(735.12 - 688.04, 846.83 - 512.0)
        appendArc(
            to: &path, cx: 512.0, cy: 688.04, r: 338.12,
            a0: aR0, a1: aR1, steps: 24, scale: scale, ox: ox, oy: oy, moveToFirst: true
        )
        let aInR = atan2(683.76 - 707.30, 711.78 - 512.0)
        let aInG = atan2(endInY - 707.30, endInX - 512.0)
        appendArc(
            to: &path, cx: 512.0, cy: 707.30, r: 201.16,
            a0: aInR, a1: aInG, steps: 18, scale: scale, ox: ox, oy: oy, moveToFirst: false
        )
        path.closeSubpath()
        return path
    }

    static func bevel(scale: Double, ox: Double, oy: Double) -> Path {
        var path = Path()
        let p = { (x: Double, y: Double) in CGPoint(x: ox + x * scale, y: oy + y * scale) }
        path.move(to: p(637.45, 297.36))
        path.addLine(to: p(637.45, 316.28))
        let aStart = atan2(523.52 - 707.30, 430.22 - 512.0)
        let aEnd = atan2(565.06 - 707.30, 369.76 - 512.0)
        appendArc(
            to: &path, cx: 512.0, cy: 707.30, r: 201.16,
            a0: aStart, a1: aEnd, steps: 10, scale: scale, ox: ox, oy: oy, moveToFirst: false
        )
        path.closeSubpath()
        return path
    }

    static func shadowStrip(scale: Double, ox: Double, oy: Double) -> Path {
        var path = Path()
        let p = { (x: Double, y: Double) in CGPoint(x: ox + x * scale, y: oy + y * scale) }
        path.move(to: p(677.45, 257.36))
        path.addLine(to: p(712.26, 292.17))
        path.addLine(to: p(324.56, 679.86))
        path.addLine(to: p(289.76, 645.06))
        path.closeSubpath()
        return path
    }
}

/// Full Polar app icon badge (rounded squircle tile with colourway gradient, bevel dispersion,
/// and interlocking glacial wings) for Home Screen widget headers and empty states.
struct PolarBadgeView: View {
    @Environment(\.widgetRenderingMode) private var renderingMode
    let theme: PolarTheme
    var size: CGFloat = 20

    var body: some View {
        let radius = size * 0.27
        if renderingMode != .fullColor {
            PolarGlyphView(
                leftColor: .primary,
                rightColor: .primary.opacity(0.62)
            )
            .frame(width: size, height: size * 0.72)
        } else {
            Canvas { context, canvasSize in
                let side = min(canvasSize.width, canvasSize.height)
                let scale = Double(side) / 1024.0
                let ox = Double(canvasSize.width - side) * 0.5
                let oy = Double(canvasSize.height - side) * 0.5
                let rect = CGRect(x: ox, y: oy, width: side, height: side)

                // Background gradient + top radial glow
                context.fill(
                    Path(rect),
                    with: .linearGradient(
                        Gradient(stops: [
                            .init(color: theme.bgTop, location: 0.0),
                            .init(color: theme.bgMid, location: 0.52),
                            .init(color: theme.bgBottom, location: 1.0),
                        ]),
                        startPoint: CGPoint(x: rect.minX + side * 0.2, y: rect.minY),
                        endPoint: CGPoint(x: rect.minX + side * 0.6, y: rect.maxY)
                    )
                )
                context.fill(
                    Path(rect),
                    with: .radialGradient(
                        Gradient(colors: [theme.glow, .clear]),
                        center: CGPoint(x: rect.midX, y: rect.minY + side * 0.34),
                        startRadius: 0,
                        endRadius: side * 0.62
                    )
                )

                // Right companion wing
                let rightPath = PolarGeometry.rightWing(scale: scale, ox: ox, oy: oy, opticalGap: false)
                context.fill(
                    rightPath,
                    with: .linearGradient(
                        Gradient(colors: [theme.rightTop, theme.rightBottom]),
                        startPoint: CGPoint(x: rect.minX + side * 0.25, y: rect.minY + side * 0.10),
                        endPoint: CGPoint(x: rect.minX + side * 0.85, y: rect.minY + side * 0.95)
                    )
                )

                // Clipped cast shadow from primary wing onto companion wing
                var clipped = context
                clipped.clip(to: rightPath)
                clipped.fill(
                    PolarGeometry.shadowStrip(scale: scale, ox: ox, oy: oy),
                    with: .color(theme.shadow)
                )

                // Warm solar dispersion bevel
                let bevelPath = PolarGeometry.bevel(scale: scale, ox: ox, oy: oy)
                context.fill(
                    bevelPath,
                    with: .linearGradient(
                        Gradient(stops: theme.bevelStops),
                        startPoint: CGPoint(x: ox + 637.5 * scale, y: oy + 297.4 * scale),
                        endPoint: CGPoint(x: ox + 430.2 * scale, y: oy + 523.5 * scale)
                    )
                )

                // Primary glacial arch wing
                let leftPath = PolarGeometry.leftWing(scale: scale, ox: ox, oy: oy)
                context.fill(
                    leftPath,
                    with: .linearGradient(
                        Gradient(colors: [theme.leftTop, theme.leftBottom]),
                        startPoint: CGPoint(x: rect.minX + side * 0.15, y: rect.minY + side * 0.10),
                        endPoint: CGPoint(x: rect.minX + side * 0.85, y: rect.minY + side * 0.95)
                    )
                )
            }
            .frame(width: size, height: size)
            .clipShape(RoundedRectangle(cornerRadius: radius, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: radius, style: .continuous)
                    .strokeBorder(theme.rim, lineWidth: 0.6)
            )
            .shadow(color: .black.opacity(0.14), radius: 2, y: 1)
        }
    }
}

/// Crisp bare Polar two-wing glyph with optical 45° gap for Lock Screen, tinted mode, and inline headers.
struct PolarGlyphView: View {
    var leftColor: Color = .primary
    var rightColor: Color = Color(hex: 0x36B8EB)

    var body: some View {
        Canvas { context, size in
            // Polar wings span x: [175.02..846.83] (671.81), y: [297.36..735.12] (437.76)
            let spanW = 671.81
            let spanH = 437.76
            let scale = min(Double(size.width) / spanW, Double(size.height) / spanH)
            let drawnW = spanW * scale
            let drawnH = spanH * scale
            let ox = (Double(size.width) - drawnW) * 0.5 - 175.02 * scale
            let oy = (Double(size.height) - drawnH) * 0.5 - 297.36 * scale

            let left = PolarGeometry.leftWing(scale: scale, ox: ox, oy: oy)
            let right = PolarGeometry.rightWing(scale: scale, ox: ox, oy: oy, opticalGap: true)
            context.fill(left, with: .color(leftColor))
            context.fill(right, with: .color(rightColor))
        }
    }
}

extension Color {
    init(hex: UInt32, alpha: Double = 1.0) {
        let r = Double((hex >> 16) & 0xFF) / 255.0
        let g = Double((hex >> 8) & 0xFF) / 255.0
        let b = Double(hex & 0xFF) / 255.0
        self.init(.sRGB, red: r, green: g, blue: b, opacity: alpha)
    }
}

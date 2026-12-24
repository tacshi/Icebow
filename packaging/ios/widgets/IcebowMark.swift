// Icebow's mark, an agent under its icebow at its bench, drawn in SwiftUI. The scene and its
// colours are those of docs/brand/icons.py and src/presence/app_icon.rs.

import SwiftUI
import WidgetKit

enum IcebowTheme: String, Equatable {
    case glacier
    case midnight
    case frost
    case obsidian

    init(key: String) {
        self = IcebowTheme(rawValue: key.lowercased()) ?? .glacier
    }

    fileprivate var palette: Palette {
        switch self {
        case .glacier:
            return Palette(
                sky: [0x3419B6, 0x2F45EE, 0x2E8CFF], glow: 0x5FA8FF, bow: Palette.spectrum,
                body: [0xFFFFFF, 0xA9C8FF], eye: 0x2A1878, bench: [0x93CDFF, 0x5FB2FF], lip: 0xF2FBFF,
                rim: Color.white.opacity(0.24)
            )
        case .midnight:
            return Palette(
                sky: [0x080D29, 0x10235C, 0x1B3F80], glow: 0x2F74D8, bow: Palette.spectrum,
                body: [0xFFFFFF, 0xA9C8FF], eye: 0x14205A, bench: [0x5B8FD6, 0x4A6DB4], lip: 0xBFE2FA,
                rim: Color.white.opacity(0.14)
            )
        case .frost:
            return Palette(
                sky: [0xE0E8FF, 0xD8E6FF, 0xCFE6FF], glow: 0xFFFFFF, bow: Palette.spectrum,
                body: [0xFFFFFF, 0xCADEFF], eye: 0x283388, bench: [0xEAF6FF, 0xBFE4FF], lip: 0xFFFFFF,
                rim: Color(hex: 0x0F1C34).opacity(0.12)
            )
        case .obsidian:
            return Palette(
                sky: [0x1A1B21, 0x2A2C34, 0x3C3F49], glow: 0x7C8496,
                bow: [0x5E6675, 0xA0A8B6, 0xD6DAE2, 0xE4E7ED, 0xAEB5C2],
                body: [0xFFFFFF, 0xB4BAC7], eye: 0x1E2027, bench: [0x7D828F, 0x666B78], lip: 0xE9EBF0,
                rim: Color.white.opacity(0.14)
            )
        }
    }
}

/// Each gradient runs top to bottom, the bow's from its inner edge to its outer.
private struct Palette {
    static let spectrum: [UInt32] = [0x2FB4FF, 0x8AF3EC, 0xFFF5BC, 0xFFB98C, 0xFF7FB0]

    let sky: [UInt32]
    let glow: UInt32
    let bow: [UInt32]
    let body: [UInt32]
    let eye: UInt32
    let bench: [UInt32]
    let lip: UInt32
    let rim: Color
}

/// A half disc whose sides run straight down to `floor`.
private func dome(_ centre: CGPoint, _ radius: CGFloat, floor: CGFloat) -> Path {
    var path = Path()
    path.move(to: CGPoint(x: centre.x - radius, y: floor))
    path.addLine(to: CGPoint(x: centre.x - radius, y: centre.y))
    path.addArc(
        center: centre, radius: radius, startAngle: .degrees(180), endAngle: .degrees(360), clockwise: false
    )
    path.addLine(to: CGPoint(x: centre.x + radius, y: floor))
    path.closeSubpath()
    return path
}

private func ellipse(_ x: CGFloat, _ y: CGFloat, _ halfWidth: CGFloat, _ halfHeight: CGFloat) -> Path {
    Path(ellipseIn: CGRect(x: x - halfWidth, y: y - halfHeight, width: 2 * halfWidth, height: 2 * halfHeight))
}

/// The app icon as a small rounded tile, for Home Screen widget headers and empty states.
struct IcebowBadgeView: View {
    @Environment(\.widgetRenderingMode) private var renderingMode
    let theme: IcebowTheme
    var size: CGFloat = 20

    var body: some View {
        if renderingMode != .fullColor {
            IcebowGlyphView(agentColor: .primary, bowColor: .primary.opacity(0.62))
                .frame(width: size, height: size * 0.75)
        } else {
            let palette = theme.palette
            let corner = RoundedRectangle(cornerRadius: size * 0.27, style: .continuous)
            Canvas { context, canvas in
                // Laid out in the icon's own 1024x1024 coordinates.
                context.scaleBy(x: canvas.width / 1024, y: canvas.height / 1024)
                scene(palette, in: context)
            }
            .frame(width: size, height: size)
            .clipShape(corner)
            .overlay(corner.strokeBorder(palette.rim, lineWidth: 0.6))
            .shadow(color: .black.opacity(0.14), radius: 2, y: 1)
        }
    }

    private func scene(_ palette: Palette, in context: GraphicsContext) {
        let centre = CGPoint(x: 512, y: 620)
        let whole = Path(CGRect(x: 0, y: 0, width: 1024, height: 1024))
        let fall = { (colours: [UInt32], top: CGFloat, bottom: CGFloat) -> GraphicsContext.Shading in
            .linearGradient(
                Gradient(colors: colours.map { Color(hex: $0) }),
                startPoint: CGPoint(x: 0, y: top), endPoint: CGPoint(x: 0, y: bottom)
            )
        }

        context.fill(whole, with: fall(palette.sky, 0, 1024))
        context.fill(
            whole,
            with: .radialGradient(
                Gradient(colors: [Color(hex: palette.glow).opacity(0.4), Color(hex: palette.glow).opacity(0)]),
                center: centre, startRadius: 372, endRadius: 600
            )
        )
        context.fill(
            dome(centre, 400, floor: 740),
            with: .radialGradient(
                Gradient(colors: palette.bow.map { Color(hex: $0) }),
                center: centre, startRadius: 284, endRadius: 400
            )
        )
        context.fill(dome(centre, 284, floor: 740), with: fall(palette.body, 336, 740))
        for x in [472.0, 602.0] {
            context.fill(ellipse(x, 554, 34, 59), with: .color(Color(hex: palette.eye)))
        }
        context.fill(Path(CGRect(x: 0, y: 724, width: 1024, height: 300)), with: fall(palette.bench, 758, 1024))
        context.fill(Path(CGRect(x: 0, y: 724, width: 1024, height: 34)), with: .color(Color(hex: palette.lip)))
        for x in [316.0, 708.0] {
            context.fill(ellipse(x, 746, 68, 55), with: .color(.white))
        }
    }
}

/// The bare mark for the Lock Screen, tinted mode and inline headers, its eyes cut out.
struct IcebowGlyphView: View {
    var agentColor: Color = .primary
    var bowColor: Color = Color(hex: 0x36B8EB)

    var body: some View {
        Canvas { context, size in
            // The glyph fills x 1...23 and y 3.5...20.6 of a 24x24 square.
            let scale = min(size.width / 22, size.height / 17.1)
            context.translateBy(x: size.width / 2, y: size.height / 2)
            context.scaleBy(x: scale, y: scale)
            context.translateBy(x: -12, y: -12.05)

            let centre = CGPoint(x: 12, y: 14)
            var bow = Path()
            bow.move(to: CGPoint(x: 2.7, y: 16.5))
            bow.addLine(to: CGPoint(x: 2.7, y: 14))
            bow.addArc(
                center: centre, radius: 9.3, startAngle: .degrees(180), endAngle: .degrees(360), clockwise: false
            )
            bow.addLine(to: CGPoint(x: 21.3, y: 16.5))
            context.stroke(bow, with: .color(bowColor), lineWidth: 2.4)

            var agent = dome(centre, 6.5, floor: 16.5)
            agent.addPath(ellipse(11, 12.25, 1.05, 1.65))
            agent.addPath(ellipse(14.7, 12.25, 1.05, 1.65))
            agent.addPath(Path(roundedRect: CGRect(x: 1, y: 18, width: 22, height: 2.6), cornerRadius: 1.3))
            context.fill(agent, with: .color(agentColor), style: FillStyle(eoFill: true))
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

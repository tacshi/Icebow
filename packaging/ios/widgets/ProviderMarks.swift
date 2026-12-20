// Authentic vector provider glyphs and badges for Icebow's iOS widgets.
// All paths live on a 24x24 coordinate grid matching src/ui/icons/mod.rs.

import SwiftUI
import WidgetKit

enum AgentProvider: String, Equatable {
    case claude
    case codex
    case antigravity
    case gemini
    case opencode
    case copilot
    case pi
    case omp
    case droid
    case amp
    case trae
    case agent

    init(provider: String, id: String, name: String) {
        if let exact = AgentProvider(rawValue: provider.lowercased()), !provider.isEmpty {
            self = exact
            return
        }
        let combined = "\(id) \(name)".lowercased()
        let words = Set(combined.split { !$0.isLetter && !$0.isNumber }.map(String.init))
        if combined.contains("claude") {
            self = .claude
        } else if combined.contains("codex") || combined.contains("openai") {
            self = .codex
        } else if combined.contains("antigravity") || words.contains("agy") {
            self = .antigravity
        } else if combined.contains("opencode") {
            self = .opencode
        } else if combined.contains("gemini") {
            self = .gemini
        } else if combined.contains("copilot") {
            self = .copilot
        } else if combined.contains("oh-my-pi") || combined.contains("oh my pi") || words.contains("omp") {
            self = .omp
        } else if words.contains("pi") {
            self = .pi
        } else if combined.contains("droid") {
            self = .droid
        } else if words.contains("amp") {
            self = .amp
        } else if combined.contains("trae") {
            self = .trae
        } else {
            self = .agent
        }
    }

    var badgeCode: String {
        switch self {
        case .claude: return "CLD"
        case .codex: return "CDX"
        case .antigravity: return "AGY"
        case .gemini: return "GEM"
        case .opencode: return "OPC"
        case .copilot: return "CPL"
        case .pi: return "PI"
        case .omp: return "OMP"
        case .droid: return "DRD"
        case .amp: return "AMP"
        case .trae: return "TRE"
        case .agent: return "AGT"
        }
    }

    func accentColor(for scheme: ColorScheme) -> Color {
        switch self {
        case .claude: return Color(hex: 0xD97757)
        case .codex: return scheme == .dark ? Color(hex: 0x10B981) : Color(hex: 0x0D8A62)
        case .antigravity: return Color(hex: 0x3186FF)
        case .gemini: return Color(hex: 0x4796E3)
        case .opencode: return scheme == .dark ? Color(hex: 0xE5E7EB) : Color(hex: 0x1F2937)
        case .copilot: return scheme == .dark ? Color(hex: 0xA78BFA) : Color(hex: 0x6D28D9)
        case .pi: return Color(hex: 0x0EA5E9)
        case .omp: return Color(hex: 0x9362F4)
        case .droid: return scheme == .dark ? Color(hex: 0xFB923C) : Color(hex: 0xEA580C)
        case .amp: return scheme == .dark ? Color(hex: 0xF472B6) : Color(hex: 0xDB2777)
        case .trae: return scheme == .dark ? Color(hex: 0x32F08C) : Color(hex: 0x16A34A)
        case .agent: return Color(hex: 0x36B8EB)
        }
    }
}

/// Crisp provider vector glyph drawn natively via SwiftUI Canvas on a 24x24 grid.
struct ProviderMarkView: View {
    @Environment(\.widgetRenderingMode) private var renderingMode
    @Environment(\.colorScheme) private var colorScheme

    let provider: AgentProvider
    var size: CGFloat = 14
    var monochrome: Bool = false

    private var isMonochrome: Bool {
        monochrome || renderingMode != .fullColor
    }

    var body: some View {
        Canvas { context, canvasSize in
            let side = min(canvasSize.width, canvasSize.height)
            let s = side / 24.0
            let ox = (canvasSize.width - side) * 0.5
            let oy = (canvasSize.height - side) * 0.5

            context.translateBy(x: ox, y: oy)
            context.scaleBy(x: s, y: s)

            switch provider {
            case .claude:
                drawClaude(in: &context)
            case .codex:
                drawOpenAI(in: &context)
            case .antigravity:
                drawAntigravity(in: &context)
            case .gemini:
                drawGemini(in: &context)
            case .opencode:
                drawOpenCode(in: &context)
            case .copilot:
                drawCopilot(in: &context)
            case .pi:
                drawPi(in: &context)
            case .omp:
                drawOmp(in: &context)
            case .trae:
                drawTrae(in: &context)
            case .droid, .amp, .agent:
                drawGenericAgent(in: &context)
            }
        }
        .frame(width: size, height: size)
    }

    private var inkColor: Color {
        if isMonochrome { return .primary }
        return colorScheme == .dark ? Color(hex: 0xF3F4F6) : Color(hex: 0x18181B)
    }

    // MARK: - Claude (Anthropic 12-ray starburst)

    private func drawClaude(in context: inout GraphicsContext) {
        let color: Color = isMonochrome ? .primary : Color(hex: 0xD97757)
        // 12 slightly organic radial rays matching Claude's spark silhouette.
        let rays: [(angle: Double, length: Double, width: Double)] = [
            (-90, 10.6, 1.85),
            (-58, 9.9, 1.65),
            (-28, 10.3, 1.75),
            (3, 10.7, 1.80),
            (34, 9.8, 1.65),
            (63, 10.5, 1.75),
            (92, 10.6, 1.85),
            (122, 9.8, 1.65),
            (151, 10.4, 1.75),
            (182, 10.8, 1.85),
            (212, 9.9, 1.65),
            (242, 10.3, 1.75),
        ]
        var path = Path()
        for ray in rays {
            let rad = ray.angle * .pi / 180.0
            let perp = rad + .pi / 2.0
            let dx = cos(rad)
            let dy = sin(rad)
            let px = cos(perp)
            let py = sin(perp)
            let innerR = 1.6
            let tipR = ray.length
            let baseHalf = ray.width * 0.42
            let tipHalf = ray.width * 0.62

            let p0 = CGPoint(x: 12 + dx * innerR - px * baseHalf, y: 12 + dy * innerR - py * baseHalf)
            let p1 = CGPoint(x: 12 + dx * tipR - px * tipHalf, y: 12 + dy * tipR - py * tipHalf)
            let tip = CGPoint(x: 12 + dx * (tipR + 0.9), y: 12 + dy * (tipR + 0.9))
            let p2 = CGPoint(x: 12 + dx * tipR + px * tipHalf, y: 12 + dy * tipR + py * tipHalf)
            let p3 = CGPoint(x: 12 + dx * innerR + px * baseHalf, y: 12 + dy * innerR + py * baseHalf)

            path.move(to: p0)
            path.addLine(to: p1)
            path.addQuadCurve(to: p2, control: tip)
            path.addLine(to: p3)
            path.closeSubpath()
        }
        path.addEllipse(in: CGRect(x: 9.4, y: 9.4, width: 5.2, height: 5.2))
        context.fill(path, with: .color(color))
    }

    // MARK: - Codex / OpenAI (6-fold interlocking blossom knot)

    private func drawOpenAI(in context: inout GraphicsContext) {
        let strokeColor = inkColor
        let style = StrokeStyle(lineWidth: 1.75, lineCap: .round, lineJoin: .round)

        // 6-fold symmetry: each arm starts from an inner hexagon vertex, runs outward along
        // its tangent, curves around a circular petal lobe, and meets the neighboring arm.
        let rInner = 3.25
        let lobeOffset = 5.45
        let lobeRadius = 4.55

        for i in 0 ..< 6 {
            let theta = Double(i) * (.pi / 3.0) - (.pi / 6.0)
            var arm = Path()

            // Inner vertex
            let vx = 12.0 + rInner * cos(theta)
            let vy = 12.0 + rInner * sin(theta)

            // Petal center rotated slightly to create OpenAI's signature pinwheel interlock
            let lobeAngle = theta + 0.36
            let cx = 12.0 + lobeOffset * cos(lobeAngle)
            let cy = 12.0 + lobeOffset * sin(lobeAngle)

            // Start of arc on the lobe circle (tangent line from inner vertex)
            let startA = lobeAngle - 1.38
            let endA = lobeAngle + 1.32

            let sx = cx + lobeRadius * cos(startA)
            let sy = cy + lobeRadius * sin(startA)

            arm.move(to: CGPoint(x: vx, y: vy))
            arm.addLine(to: CGPoint(x: sx, y: sy))

            let steps = 16
            for step in 1 ... steps {
                let a = startA + (endA - startA) * Double(step) / Double(steps)
                arm.addLine(to: CGPoint(x: cx + lobeRadius * cos(a), y: cy + lobeRadius * sin(a)))
            }

            context.stroke(arm, with: .color(strokeColor), style: style)
        }
    }

    // MARK: - Antigravity (exact curve & 4-color Google radial blend from src/ui/icons/mod.rs)

    private func drawAntigravity(in context: inout GraphicsContext) {
        var path = Path()
        path.move(to: CGPoint(x: 21.751, y: 22.607))
        path.addCurve(
            to: CGPoint(x: 23.259, y: 21.099),
            control1: CGPoint(x: 23.091, y: 23.612),
            control2: CGPoint(x: 25.101, y: 22.942)
        )
        path.addCurve(
            to: CGPoint(x: 12.037, y: 1.0),
            control1: CGPoint(x: 17.73, y: 15.74),
            control2: CGPoint(x: 18.904, y: 1.0)
        )
        path.addCurve(
            to: CGPoint(x: 0.815, y: 21.1),
            control1: CGPoint(x: 5.17, y: 1.0),
            control2: CGPoint(x: 6.342, y: 15.74)
        )
        path.addCurve(
            to: CGPoint(x: 2.322, y: 22.606),
            control1: CGPoint(x: -1.195, y: 23.109),
            control2: CGPoint(x: 0.982, y: 23.611)
        )
        path.addCurve(
            to: CGPoint(x: 12.037, y: 12.892),
            control1: CGPoint(x: 7.514, y: 19.089),
            control2: CGPoint(x: 7.179, y: 12.892)
        )
        path.addCurve(
            to: CGPoint(x: 21.751, y: 22.607),
            control1: CGPoint(x: 16.894, y: 12.892),
            control2: CGPoint(x: 16.559, y: 19.089)
        )
        path.closeSubpath()

        if isMonochrome {
            context.fill(path, with: .color(.primary))
            return
        }

        // Exact 4-layer Google spectrum blend matching src/ui/icons/mod.rs
        context.fill(path, with: .color(Color(hex: 0x3186FF)))
        context.fill(
            path,
            with: .radialGradient(
                Gradient(stops: [
                    .init(color: Color(hex: 0x00B95C), location: 0.0),
                    .init(color: Color(hex: 0x00B95C, alpha: 0.85), location: 0.55),
                    .init(color: Color(hex: 0x00B95C, alpha: 0.0), location: 1.0),
                ]),
                center: CGPoint(x: 3.5, y: 9.5),
                startRadius: 0,
                endRadius: 11.5
            )
        )
        context.fill(
            path,
            with: .radialGradient(
                Gradient(stops: [
                    .init(color: Color(hex: 0xFC413D), location: 0.0),
                    .init(color: Color(hex: 0xFC413D, alpha: 0.88), location: 0.55),
                    .init(color: Color(hex: 0xFC413D, alpha: 0.0), location: 1.0),
                ]),
                center: CGPoint(x: 20.5, y: 6.5),
                startRadius: 0,
                endRadius: 11.0
            )
        )
        context.fill(
            path,
            with: .radialGradient(
                Gradient(stops: [
                    .init(color: Color(hex: 0xFFE432), location: 0.0),
                    .init(color: Color(hex: 0xFBBC04, alpha: 0.92), location: 0.45),
                    .init(color: Color(hex: 0xFBBC04, alpha: 0.0), location: 1.0),
                ]),
                center: CGPoint(x: 11.2, y: 1.2),
                startRadius: 0,
                endRadius: 8.5
            )
        )
    }

    // MARK: - Gemini (4-point curved star)

    private func drawGemini(in context: inout GraphicsContext) {
        var path = Path()
        path.move(to: CGPoint(x: 12, y: 0.6))
        path.addQuadCurve(to: CGPoint(x: 23.4, y: 12), control: CGPoint(x: 12.6, y: 11.4))
        path.addQuadCurve(to: CGPoint(x: 12, y: 23.4), control: CGPoint(x: 12.6, y: 12.6))
        path.addQuadCurve(to: CGPoint(x: 0.6, y: 12), control: CGPoint(x: 11.4, y: 12.6))
        path.addQuadCurve(to: CGPoint(x: 12, y: 0.6), control: CGPoint(x: 11.4, y: 11.4))
        path.closeSubpath()

        if isMonochrome {
            context.fill(path, with: .color(.primary))
        } else {
            context.fill(
                path,
                with: .linearGradient(
                    Gradient(colors: [Color(hex: 0x5BA8F7), Color(hex: 0x3478D7)]),
                    startPoint: CGPoint(x: 2, y: 2),
                    endPoint: CGPoint(x: 22, y: 22)
                )
            )
        }
    }

    // MARK: - OpenCode (exact nested geometric frame from src/ui/icons/mod.rs)

    private func drawOpenCode(in context: inout GraphicsContext) {
        let color = inkColor
        let innerFill = Path(CGRect(x: 8, y: 12, width: 8, height: 6))
        context.fill(innerFill, with: .color(color.opacity(0.42)))

        var frame = Path()
        frame.addRect(CGRect(x: 4, y: 2, width: 16, height: 20))
        frame.addRect(CGRect(x: 8, y: 6, width: 8, height: 12))
        context.fill(frame, with: .color(color), style: FillStyle(eoFill: true))
    }

    // MARK: - GitHub Copilot

    private func drawCopilot(in context: inout GraphicsContext) {
        let color = inkColor
        let outer = Path(roundedRect: CGRect(x: 2.5, y: 5.5, width: 19, height: 13.5), cornerRadius: 5.5)
        context.stroke(outer, with: .color(color), lineWidth: 2.1)
        let leftEye = Path(roundedRect: CGRect(x: 7.5, y: 10.2, width: 2.6, height: 4.2), cornerRadius: 1.3)
        let rightEye = Path(roundedRect: CGRect(x: 13.9, y: 10.2, width: 2.6, height: 4.2), cornerRadius: 1.3)
        context.fill(leftEye, with: .color(color))
        context.fill(rightEye, with: .color(color))
    }

    // MARK: - Pi

    private func drawPi(in context: inout GraphicsContext) {
        let color = inkColor
        var p = Path()
        p.move(to: CGPoint(x: 4, y: 7))
        p.addLine(to: CGPoint(x: 20, y: 7))
        p.move(to: CGPoint(x: 9, y: 7))
        p.addLine(to: CGPoint(x: 9, y: 18))
        p.move(to: CGPoint(x: 15, y: 7))
        p.addLine(to: CGPoint(x: 15, y: 15))
        p.addQuadCurve(to: CGPoint(x: 18.5, y: 18), control: CGPoint(x: 15, y: 18))
        context.stroke(p, with: .color(color), style: StrokeStyle(lineWidth: 2.3, lineCap: .round, lineJoin: .round))
    }

    // MARK: - OMP

    private func drawOmp(in context: inout GraphicsContext) {
        var path = Path()
        path.move(to: CGPoint(x: 2, y: 4))
        path.addLine(to: CGPoint(x: 22, y: 4))
        path.addLine(to: CGPoint(x: 22, y: 8))
        path.addLine(to: CGPoint(x: 18, y: 8))
        path.addLine(to: CGPoint(x: 18, y: 21))
        path.addLine(to: CGPoint(x: 14, y: 21))
        path.addLine(to: CGPoint(x: 14, y: 8))
        path.addLine(to: CGPoint(x: 10, y: 8))
        path.addLine(to: CGPoint(x: 10, y: 17))
        path.addLine(to: CGPoint(x: 6, y: 17))
        path.addLine(to: CGPoint(x: 6, y: 8))
        path.addLine(to: CGPoint(x: 2, y: 8))
        path.closeSubpath()

        if isMonochrome {
            context.fill(path, with: .color(.primary))
        } else {
            context.fill(
                path,
                with: .linearGradient(
                    Gradient(colors: [Color(hex: 0xF84FCC), Color(hex: 0x9362F4), Color(hex: 0x00DBE4)]),
                    startPoint: CGPoint(x: 2, y: 4),
                    endPoint: CGPoint(x: 22, y: 21)
                )
            )
        }
    }

    // MARK: - Trae

    private func drawTrae(in context: inout GraphicsContext) {
        let color: Color = isMonochrome ? .primary : Color(hex: 0x32F08C)
        let frame = Path(roundedRect: CGRect(x: 2.5, y: 4.5, width: 19, height: 15), cornerRadius: 2.5)
        context.stroke(frame, with: .color(color), lineWidth: 2.4)
        for cx in [9.5, 15.5] {
            var d = Path()
            d.move(to: CGPoint(x: cx, y: 9.4))
            d.addLine(to: CGPoint(x: cx + 2.4, y: 12))
            d.addLine(to: CGPoint(x: cx, y: 14.6))
            d.addLine(to: CGPoint(x: cx - 2.4, y: 12))
            d.closeSubpath()
            context.fill(d, with: .color(color))
        }
    }

    // MARK: - Generic Agent

    private func drawGenericAgent(in context: inout GraphicsContext) {
        let color = inkColor
        let box = Path(roundedRect: CGRect(x: 4.5, y: 7.5, width: 15, height: 11.5), cornerRadius: 3)
        context.stroke(box, with: .color(color), lineWidth: 2.0)
        var ant = Path()
        ant.move(to: CGPoint(x: 12, y: 7.5))
        ant.addLine(to: CGPoint(x: 12, y: 4))
        context.stroke(ant, with: .color(color), style: StrokeStyle(lineWidth: 2.0, lineCap: .round))
        context.fill(Path(ellipseIn: CGRect(x: 8.3, y: 11.8, width: 2.3, height: 2.3)), with: .color(color))
        context.fill(Path(ellipseIn: CGRect(x: 13.4, y: 11.8, width: 2.3, height: 2.3)), with: .color(color))
    }
}

/// Soft-tinted rounded badge holding a provider's vector glyph for crisp visual scanning.
struct ProviderIconTile: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.widgetRenderingMode) private var renderingMode

    let provider: AgentProvider
    var tileSize: CGFloat = 20

    var body: some View {
        let iconSize = tileSize * 0.64
        let accent = provider.accentColor(for: colorScheme)
        ZStack {
            if renderingMode == .fullColor {
                RoundedRectangle(cornerRadius: tileSize * 0.30, style: .continuous)
                    .fill(accent.opacity(colorScheme == .dark ? 0.17 : 0.11))
                    .overlay(
                        RoundedRectangle(cornerRadius: tileSize * 0.30, style: .continuous)
                            .strokeBorder(accent.opacity(colorScheme == .dark ? 0.24 : 0.16), lineWidth: 0.5)
                    )
            } else {
                RoundedRectangle(cornerRadius: tileSize * 0.30, style: .continuous)
                    .fill(Color.primary.opacity(0.10))
            }
            ProviderMarkView(provider: provider, size: iconSize)
        }
        .frame(width: tileSize, height: tileSize)
    }
}

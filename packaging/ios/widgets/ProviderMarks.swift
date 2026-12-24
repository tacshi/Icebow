// Authentic vector provider glyphs and badges for Icebow's iOS widgets.
// All paths live on a 24x24 coordinate grid matching src/ui/icons/mod.rs.

import SwiftUI
import WidgetKit

enum AgentProvider: String, Equatable {
    case claude
    case codex
    case antigravity
    case gemini
    case grok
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
        } else if combined.contains("grok") {
            self = .grok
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
        case .grok: return "GRK"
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
        case .grok: return scheme == .dark ? Color(hex: 0xE5E7EB) : Color(hex: 0x1F2937)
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
            case .grok:
                drawGrok(in: &context)
            case .opencode:
                drawOpenCode(in: &context)
            case .copilot:
                drawCopilot(in: &context)
            case .pi:
                drawPi(in: &context)
            case .omp:
                drawOmp(in: &context)
            case .droid:
                drawFactoryDroid(in: &context)
            case .amp:
                drawAmp(in: &context)
            case .trae:
                drawTrae(in: &context)
            case .agent:
                drawGenericAgent(in: &context)
            }
        }
        .frame(width: size, height: size)
    }

    private var inkColor: Color {
        if isMonochrome { return .primary }
        return colorScheme == .dark ? Color(hex: 0xF3F4F6) : Color(hex: 0x18181B)
    }

    // MARK: - Claude (exact path from src/ui/icons/mod.rs)

    private func drawClaude(in context: inout GraphicsContext) {
        let color: Color = isMonochrome ? .primary : Color(hex: 0xD97757)
        context.fill(ProviderPaths.claude, with: .color(color))
    }

    // MARK: - Codex / OpenAI (exact even-odd path from src/ui/icons/mod.rs)

    private func drawOpenAI(in context: inout GraphicsContext) {
        context.fill(ProviderPaths.openAI, with: .color(inkColor), style: FillStyle(eoFill: true))
    }

    // MARK: - Antigravity (exact curve & 4-color Google radial blend from src/ui/icons/mod.rs)

    private func drawAntigravity(in context: inout GraphicsContext) {
        let path = ProviderPaths.antigravity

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

    // MARK: - Gemini (exact 4-point star from src/ui/icons/mod.rs)

    private func drawGemini(in context: inout GraphicsContext) {
        let color: Color = isMonochrome ? .primary : Color(hex: 0x4796E3)
        context.fill(ProviderPaths.gemini, with: .color(color))
    }

    // MARK: - Grok (exact path from src/ui/icons/mod.rs)

    private func drawGrok(in context: inout GraphicsContext) {
        context.fill(ProviderPaths.grok, with: .color(inkColor))
    }

    // MARK: - OpenCode (exact nested geometric frame from src/ui/icons/mod.rs)

    private func drawOpenCode(in context: inout GraphicsContext) {
        let color = inkColor
        context.fill(ProviderPaths.openCodeInner, with: .color(color.opacity(0.45)))
        context.fill(ProviderPaths.openCodeFrame, with: .color(color), style: FillStyle(eoFill: true))
    }

    // MARK: - GitHub Copilot (exact path from src/ui/icons/mod.rs)

    private func drawCopilot(in context: inout GraphicsContext) {
        context.fill(ProviderPaths.copilot, with: .color(inkColor))
    }

    // MARK: - Pi (exact path from src/ui/icons/mod.rs)

    private func drawPi(in context: inout GraphicsContext) {
        context.stroke(
            ProviderPaths.pi,
            with: .color(inkColor),
            style: StrokeStyle(lineWidth: 2.25, lineCap: .round, lineJoin: .round)
        )
    }

    // MARK: - OMP (exact path & gradient from src/ui/icons/mod.rs)

    private func drawOmp(in context: inout GraphicsContext) {
        let path = ProviderPaths.omp
        if isMonochrome {
            context.fill(path, with: .color(.primary))
        } else {
            context.fill(
                path,
                with: .linearGradient(
                    Gradient(colors: [Color(hex: 0xF84FCC), Color(hex: 0x9362F4), Color(hex: 0x00DBE4)]),
                    startPoint: CGPoint(x: 2.0, y: 2.667),
                    endPoint: CGPoint(x: 22.0, y: 21.333)
                )
            )
        }
    }

    // MARK: - Factory Droid (exact path from src/ui/icons/mod.rs)

    private func drawFactoryDroid(in context: inout GraphicsContext) {
        context.fill(ProviderPaths.factoryDroid, with: .color(inkColor))
    }

    // MARK: - Amp (exact paths from src/ui/icons/mod.rs)

    private func drawAmp(in context: inout GraphicsContext) {
        context.fill(ProviderPaths.amp, with: .color(inkColor))
    }

    // MARK: - Trae (exact path from src/ui/icons/mod.rs)

    private func drawTrae(in context: inout GraphicsContext) {
        let color: Color = isMonochrome ? .primary : Color(hex: 0x32F08C)
        context.fill(ProviderPaths.trae, with: .color(color))
    }

    // MARK: - Generic Agent (exact Lucide bot glyph from src/ui/icons/mod.rs)

    private func drawGenericAgent(in context: inout GraphicsContext) {
        context.stroke(
            ProviderPaths.genericAgent,
            with: .color(inkColor),
            style: StrokeStyle(lineWidth: 1.75, lineCap: .round, lineJoin: .round)
        )
    }
}

// MARK: - Cached Canonical SVG Paths (verbatim from src/ui/icons/mod.rs)

private enum ProviderPaths {
    static let claude: Path = SVGPathParser.parse(
        "m4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z"
    )

    static let openAI: Path = SVGPathParser.parse(
        "M9.205 8.658v-2.26c0-.19.072-.333.238-.428l4.543-2.616c.619-.357 1.356-.523 2.117-.523 2.854 0 4.662 2.212 4.662 4.566 0 .167 0 .357-.024.547l-4.71-2.759a.797.797 0 00-.856 0l-5.97 3.473zm10.609 8.8V12.06c0-.333-.143-.57-.429-.737l-5.97-3.473 1.95-1.118a.433.433 0 01.476 0l4.543 2.617c1.309.76 2.189 2.378 2.189 3.948 0 1.808-1.07 3.473-2.76 4.163zM7.802 12.703l-1.95-1.142c-.167-.095-.239-.238-.239-.428V5.899c0-2.545 1.95-4.472 4.591-4.472 1 0 1.927.333 2.712.928L8.23 5.067c-.285.166-.428.404-.428.737v6.898zM12 15.128l-2.795-1.57v-3.33L12 8.658l2.795 1.57v3.33L12 15.128zm1.796 7.23c-1 0-1.927-.332-2.712-.927l4.686-2.712c.285-.166.428-.404.428-.737v-6.898l1.974 1.142c.167.095.238.238.238.428v5.233c0 2.545-1.974 4.472-4.614 4.472zm-5.637-5.303l-4.544-2.617c-1.308-.761-2.188-2.378-2.188-3.948A4.482 4.482 0 014.21 6.327v5.423c0 .333.143.571.428.738l5.947 3.449-1.95 1.118a.432.432 0 01-.476 0zm-.262 3.9c-2.688 0-4.662-2.021-4.662-4.519 0-.19.024-.38.047-.57l4.686 2.71c.286.167.571.167.856 0l5.97-3.448v2.26c0 .19-.07.333-.237.428l-4.543 2.616c-.619.357-1.356.523-2.117.523zm5.899 2.83a5.947 5.947 0 005.827-4.756C22.287 18.339 24 15.84 24 13.296c0-1.665-.713-3.282-1.998-4.448.119-.5.19-.999.19-1.498 0-3.401-2.759-5.947-5.946-5.947-.642 0-1.26.095-1.88.31A5.962 5.962 0 0010.205 0a5.947 5.947 0 00-5.827 4.757C1.713 5.447 0 7.945 0 10.49c0 1.666.713 3.283 1.998 4.448-.119.5-.19 1-.19 1.499 0 3.401 2.759 5.946 5.946 5.946.642 0 1.26-.095 1.88-.309a5.96 5.96 0 004.162 1.713z"
    )

    static let antigravity: Path = SVGPathParser.parse(
        "M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z"
    )

    static let gemini: Path = SVGPathParser.parse(
        "M11.04 19.32Q12 21.51 12 24q0-2.49.93-4.68.96-2.19 2.58-3.81t3.81-2.55Q21.51 12 24 12q-2.49 0-4.68-.93a12.3 12.3 0 0 1-3.81-2.58 12.3 12.3 0 0 1-2.58-3.81Q12 2.49 12 0q0 2.49-.96 4.68-.93 2.19-2.55 3.81a12.3 12.3 0 0 1-3.81 2.58Q2.49 12 0 12q2.49 0 4.68.96 2.19.93 3.81 2.55t2.55 3.81"
    )

    static let grok: Path = SVGPathParser.parse(
        "M.58392448 14.9254204 .8326 14.66295C2.004465 13.42985 3.1678 12.2082 2.45814 10.48105 1.50813 8.1701 2.061355 5.4619 3.820575 3.70057 5.6495 1.8709 8.3431 1.40957 10.59295 2.336505 11.0907 2.52161 11.5245 2.785025 11.86295 3.02993L9.98425 3.89849C8.235 3.163775 6.23115 3.66355 5.0081 4.88809 3.354105 6.5426 3.019895 9.4117 4.95835 11.2656L-.335 15.99995C-.066496 15.62975 .2538896 15.275934 .58392448 14.9254204ZM14.0391 2.288155 16.33165 0 16.20795.172288C14.4658 2.574355 13.6153 3.749045 14.29795 6.6879 14.76445 8.68415 14.261 10.90255 12.63545 12.53005 10.5861 14.58325 7.3066 15.0403 4.6059 13.19215L6.48885 12.3193C8.2125 12.99705 10.0983 12.69945 11.4536 11.34255 12.80895 9.9856 13.1133 8.00925 12.4321 6.3647 12.30265 6.05285 11.9144 5.97455 11.64275 6.1753L6.102 10.27035Z"
    ).applying(CGAffineTransform(scaleX: 1.5, y: 1.5))

    static let openCodeInner: Path = Path(CGRect(x: 8, y: 12, width: 8, height: 6))

    static let openCodeFrame: Path = {
        var frame = Path()
        frame.addRect(CGRect(x: 4, y: 2, width: 16, height: 20))
        frame.addRect(CGRect(x: 8, y: 6, width: 8, height: 12))
        return frame
    }()

    static let copilot: Path = SVGPathParser.parse(
        "M23.922 16.997C23.061 18.492 18.063 22.02 12 22.02 5.937 22.02.939 18.492.078 16.997A.641.641 0 0 1 0 16.741v-2.869a.883.883 0 0 1 .053-.22c.372-.935 1.347-2.292 2.605-2.656.167-.429.414-1.055.644-1.517a10.098 10.098 0 0 1-.052-1.086c0-1.331.282-2.499 1.132-3.368.397-.406.89-.717 1.474-.952C7.255 2.937 9.248 1.98 11.978 1.98c2.731 0 4.767.957 6.166 2.093.584.235 1.077.546 1.474.952.85.869 1.132 2.037 1.132 3.368 0 .368-.014.733-.052 1.086.23.462.477 1.088.644 1.517 1.258.364 2.233 1.721 2.605 2.656a.841.841 0 0 1 .053.22v2.869a.641.641 0 0 1-.078.256Zm-11.75-5.992h-.344a4.359 4.359 0 0 1-.355.508c-.77.947-1.918 1.492-3.508 1.492-1.725 0-2.989-.359-3.782-1.259a2.137 2.137 0 0 1-.085-.104L4 11.746v6.585c1.435.779 4.514 2.179 8 2.179 3.486 0 6.565-1.4 8-2.179v-6.585l-.098-.104s-.033.045-.085.104c-.793.9-2.057 1.259-3.782 1.259-1.59 0-2.738-.545-3.508-1.492a4.359 4.359 0 0 1-.355-.508Zm2.328 3.25c.549 0 1 .451 1 1v2c0 .549-.451 1-1 1-.549 0-1-.451-1-1v-2c0-.549.451-1 1-1Zm-5 0c.549 0 1 .451 1 1v2c0 .549-.451 1-1 1-.549 0-1-.451-1-1v-2c0-.549.451-1 1-1Zm3.313-6.185c.136 1.057.403 1.913.878 2.497.442.544 1.134.938 2.344.938 1.573 0 2.292-.337 2.657-.751.384-.435.558-1.15.558-2.361 0-1.14-.243-1.847-.705-2.319-.477-.488-1.319-.862-2.824-1.025-1.487-.161-2.192.138-2.533.529-.269.307-.437.808-.438 1.578v.021c0 .265.021.562.063.893Zm-1.626 0c.042-.331.063-.628.063-.894v-.02c-.001-.77-.169-1.271-.438-1.578-.341-.391-1.046-.69-2.533-.529-1.505.163-2.347.537-2.824 1.025-.462.472-.705 1.179-.705 2.319 0 1.211.175 1.926.558 2.361.365.414 1.084.751 2.657.751 1.21 0 1.902-.394 2.344-.938.475-.584.742-1.44.878-2.497Z"
    )

    static let pi: Path = SVGPathParser.parse("M4 7h16M9 7v11M15 7v8a3 3 0 0 0 3 3")

    static let omp: Path = SVGPathParser.parse(
        "M10 14h45v9h-9v33h-9V23h-9v22h-9V23h-9z"
    ).applying(CGAffineTransform(translationX: -2.444, y: -3.556).scaledBy(x: 0.444444, y: 0.444444))

    static let factoryDroid: Path = SVGPathParser.parse(
        "M622.037 192.524a10.58 10.58 0 0 1-4.056-2.001 10.573 10.573 0 0 1-3.98-7.89 10.595 10.595 0 0 1 .804-4.452c20.214-49.194 29.134-88.555 14.74-105.033-38.123-43.716-191.004 43.219-239.75 72.663a10.596 10.596 0 0 1-10.841.041 10.576 10.576 0 0 1-4.396-5.07c-20.491-49.089-42.031-83.233-63.865-84.714-57.871-3.96-104.516 165.624-118.17 220.895a10.574 10.574 0 0 1-1.993 4.057 10.572 10.572 0 0 1-7.884 3.977 10.586 10.586 0 0 1-4.447-.802c-49.194-20.215-88.572-29.134-105.033-14.74-43.717 38.123 43.202 191.005 72.644 239.75a10.553 10.553 0 0 1 1.454 4.279 10.573 10.573 0 0 1-6.481 10.958c-49.072 20.491-83.216 42.031-84.715 63.864-3.944 57.871 165.624 104.516 220.913 118.171a10.566 10.566 0 0 1 5.658 3.601 10.57 10.57 0 0 1 2.355 6.281 10.58 10.58 0 0 1-.799 4.442c-20.214 49.194-29.134 88.572-14.739 105.033 38.121 43.717 191.021-43.202 239.767-72.644a10.566 10.566 0 0 1 15.238 5.027c20.489 49.072 42.013 83.216 63.862 84.715 57.871 3.944 104.516-165.624 118.153-220.913a10.603 10.603 0 0 1 9.895-8.021 10.566 10.566 0 0 1 4.449.808c49.193 20.214 88.553 29.116 105.032 14.738 43.718-38.121-43.219-191.022-72.663-239.767a10.602 10.602 0 0 1 1.326-12.655 10.604 10.604 0 0 1 3.703-2.582c49.089-20.49 83.233-42.031 84.714-63.863 3.96-57.871-165.624-104.516-220.895-118.153Zm-66.394-55.478c11.123 19.938-46.196 152.797-88.83 245.724a8.36 8.36 0 0 1-8.239 4.855 8.374 8.374 0 0 1-7.412-6.043c-17.219-60.42-36.899-131.411-57.957-191.675a10.557 10.557 0 0 1 4.924-12.759c52.586-28.721 142.568-66.86 157.514-40.102ZM303.635 153.49c21.953 6.233 75.365 140.709 110.92 236.564a8.364 8.364 0 0 1-2.394 9.249 8.364 8.364 0 0 1-9.504.978c-54.943-30.493-119.013-66.824-176.522-94.546a10.565 10.565 0 0 1-5.528-12.501c16.926-57.44 53.532-148.095 83.028-139.744ZM137.064 343.322c19.921-11.123 152.795 46.197 245.707 88.83a8.369 8.369 0 0 1-1.189 15.652c-60.401 17.219-131.411 36.899-191.675 57.957a10.552 10.552 0 0 1-12.742-4.925c-28.668-52.584-66.876-142.568-40.101-157.514Zm16.443 252.009c6.217-21.953 140.709-75.365 236.564-110.921a8.368 8.368 0 0 1 10.227 11.898c-30.511 54.945-66.842 119.014-94.563 176.507a10.548 10.548 0 0 1-5.229 5.075 10.544 10.544 0 0 1-7.271.468c-57.441-16.822-148.095-53.531-139.728-83.027ZM343.34 761.902c-11.14-19.922 46.197-152.796 88.829-245.707a8.383 8.383 0 0 1 5.713-4.66 8.38 8.38 0 0 1 7.182 1.664 8.371 8.371 0 0 1 2.758 4.184c17.217 60.403 36.898 131.412 57.957 191.675a10.558 10.558 0 0 1-4.942 12.743c-52.568 28.668-142.568 66.875-157.445 40.101h-.052Zm252.009-16.443c-21.971-6.216-75.383-140.709-110.939-236.564a8.37 8.37 0 0 1 11.916-10.228c54.926 30.494 119.014 66.842 176.506 94.563a10.538 10.538 0 0 1 5.527 12.502c-16.909 57.526-53.515 148.094-83.01 139.727Zm166.57-189.834c-19.938 11.141-152.796-46.197-245.724-88.83a8.367 8.367 0 0 1-2.993-12.892 8.378 8.378 0 0 1 4.182-2.759c60.419-17.218 131.41-36.899 191.675-57.958a10.577 10.577 0 0 1 12.758 4.943c28.652 52.568 66.86 142.569 40.102 157.496Zm-16.444-252.009c-6.232 21.971-140.709 75.383-236.562 110.94a8.371 8.371 0 0 1-10.229-11.917c30.495-54.926 66.825-119.012 94.547-176.505a10.555 10.555 0 0 1 12.5-5.528c57.441 16.909 148.096 53.516 139.744 83.01Z"
    ).applying(CGAffineTransform(scaleX: 0.0266667, y: 0.0266667))

    static let amp: Path = SVGPathParser.parse(
        "M13.9197 13.61L17.3816 26.566L14.242 27.4049L11.2645 16.2643L0.119926 13.2906L0.957817 10.15L13.9197 13.61Z"
            + "M13.7391 16.0892L4.88169 24.9056L2.58872 22.6019L11.4461 13.7865L13.7391 16.0892Z"
            + "M18.9386 8.58315L22.4005 21.5392L19.2609 22.3781L16.2833 11.2374L5.13879 8.26381L5.97668 5.12318L18.9386 8.58315Z"
            + "M23.9803 3.55632L27.4422 16.5124L24.3025 17.3512L21.325 6.21062L10.1805 3.23698L11.0183 0.0963593L23.9803 3.55632Z"
    ).applying(CGAffineTransform(scaleX: 0.857143, y: 0.857143))

    static let trae: Path = SVGPathParser.parse(
        "M24 20.541H3.428v-3.426H0V3.4h24V20.54zM3.428 17.115h17.144V6.827H3.428v10.288zm8.573-5.196l-2.425 2.424-2.424-2.424 2.424-2.424 2.425 2.424zm6.857-.001l-2.424 2.423-2.425-2.423 2.425-2.425 2.424 2.425z"
    )

    static let genericAgent: Path = {
        var p = Path()
        p.addPath(SVGPathParser.parse("M12 8V4H8M2 14h2M20 14h2M15 13v2M9 13v2"))
        p.addRoundedRect(in: CGRect(x: 4, y: 8, width: 16, height: 12), cornerSize: CGSize(width: 2, height: 2))
        return p
    }()
}

// MARK: - Minimal Spec-Compliant SVG Path Parser

private enum SVGPathParser {
    static func parse(_ d: String) -> Path {
        let bytes = Array(d.utf8)
        var index = 0
        var path = Path()
        var current = CGPoint.zero
        var subpathStart = CGPoint.zero
        var lastCubicControl: CGPoint?
        var lastQuadControl: CGPoint?
        var command: UInt8 = 0

        @inline(__always)
        func skipSeparators() {
            while index < bytes.count {
                let c = bytes[index]
                if c == 0x20 || c == 0x09 || c == 0x0A || c == 0x0D || c == 0x2C {
                    index += 1
                } else {
                    break
                }
            }
        }

        @inline(__always)
        func isCommand(_ c: UInt8) -> Bool {
            (c >= 0x41 && c <= 0x5A) || (c >= 0x61 && c <= 0x7A)
        }

        func readNumber() -> Double? {
            skipSeparators()
            guard index < bytes.count else { return nil }
            let start = index
            if bytes[index] == 0x2B || bytes[index] == 0x2D { // + or -
                index += 1
            }
            var hasDigits = false
            while index < bytes.count, bytes[index] >= 0x30, bytes[index] <= 0x39 {
                hasDigits = true
                index += 1
            }
            if index < bytes.count, bytes[index] == 0x2E { // .
                index += 1
                while index < bytes.count, bytes[index] >= 0x30, bytes[index] <= 0x39 {
                    hasDigits = true
                    index += 1
                }
            }
            guard hasDigits else {
                index = start
                return nil
            }
            if index < bytes.count, bytes[index] == 0x65 || bytes[index] == 0x45 { // e or E
                let expStart = index
                index += 1
                if index < bytes.count, bytes[index] == 0x2B || bytes[index] == 0x2D {
                    index += 1
                }
                var hasExpDigits = false
                while index < bytes.count, bytes[index] >= 0x30, bytes[index] <= 0x39 {
                    hasExpDigits = true
                    index += 1
                }
                if !hasExpDigits {
                    index = expStart
                }
            }
            let slice = String(decoding: bytes[start ..< index], as: UTF8.self)
            return Double(slice)
        }

        func readFlag() -> Bool? {
            skipSeparators()
            guard index < bytes.count else { return nil }
            let c = bytes[index]
            if c == 0x30 {
                index += 1
                return false
            }
            if c == 0x31 {
                index += 1
                return true
            }
            return nil
        }

        while true {
            skipSeparators()
            guard index < bytes.count else { break }
            if isCommand(bytes[index]) {
                command = bytes[index]
                index += 1
            } else if command == 0 {
                break
            }

            switch command {
            case 0x4D, 0x6D: // M, m
                guard let x = readNumber(), let y = readNumber() else { return path }
                let rel = (command == 0x6D)
                let pt = rel ? CGPoint(x: current.x + x, y: current.y + y) : CGPoint(x: x, y: y)
                path.move(to: pt)
                current = pt
                subpathStart = pt
                lastCubicControl = nil
                lastQuadControl = nil
                command = rel ? 0x6C : 0x4C // subsequent pairs are l or L

            case 0x4C, 0x6C: // L, l
                guard let x = readNumber(), let y = readNumber() else { return path }
                let pt = (command == 0x6C) ? CGPoint(x: current.x + x, y: current.y + y) : CGPoint(x: x, y: y)
                path.addLine(to: pt)
                current = pt
                lastCubicControl = nil
                lastQuadControl = nil

            case 0x48, 0x68: // H, h
                guard let x = readNumber() else { return path }
                let pt = CGPoint(x: (command == 0x68) ? current.x + x : x, y: current.y)
                path.addLine(to: pt)
                current = pt
                lastCubicControl = nil
                lastQuadControl = nil

            case 0x56, 0x76: // V, v
                guard let y = readNumber() else { return path }
                let pt = CGPoint(x: current.x, y: (command == 0x76) ? current.y + y : y)
                path.addLine(to: pt)
                current = pt
                lastCubicControl = nil
                lastQuadControl = nil

            case 0x43, 0x63: // C, c
                guard let x1 = readNumber(), let y1 = readNumber(),
                      let x2 = readNumber(), let y2 = readNumber(),
                      let x = readNumber(), let y = readNumber() else { return path }
                let rel = (command == 0x63)
                let c1 = rel ? CGPoint(x: current.x + x1, y: current.y + y1) : CGPoint(x: x1, y: y1)
                let c2 = rel ? CGPoint(x: current.x + x2, y: current.y + y2) : CGPoint(x: x2, y: y2)
                let end = rel ? CGPoint(x: current.x + x, y: current.y + y) : CGPoint(x: x, y: y)
                path.addCurve(to: end, control1: c1, control2: c2)
                lastCubicControl = c2
                lastQuadControl = nil
                current = end

            case 0x53, 0x73: // S, s
                guard let x2 = readNumber(), let y2 = readNumber(),
                      let x = readNumber(), let y = readNumber() else { return path }
                let rel = (command == 0x73)
                let c1 = lastCubicControl.map {
                    CGPoint(x: 2 * current.x - $0.x, y: 2 * current.y - $0.y)
                } ?? current
                let c2 = rel ? CGPoint(x: current.x + x2, y: current.y + y2) : CGPoint(x: x2, y: y2)
                let end = rel ? CGPoint(x: current.x + x, y: current.y + y) : CGPoint(x: x, y: y)
                path.addCurve(to: end, control1: c1, control2: c2)
                lastCubicControl = c2
                lastQuadControl = nil
                current = end

            case 0x51, 0x71: // Q, q
                guard let x1 = readNumber(), let y1 = readNumber(),
                      let x = readNumber(), let y = readNumber() else { return path }
                let rel = (command == 0x71)
                let c = rel ? CGPoint(x: current.x + x1, y: current.y + y1) : CGPoint(x: x1, y: y1)
                let end = rel ? CGPoint(x: current.x + x, y: current.y + y) : CGPoint(x: x, y: y)
                path.addQuadCurve(to: end, control: c)
                lastQuadControl = c
                lastCubicControl = nil
                current = end

            case 0x54, 0x74: // T, t
                guard let x = readNumber(), let y = readNumber() else { return path }
                let rel = (command == 0x74)
                let c = lastQuadControl.map {
                    CGPoint(x: 2 * current.x - $0.x, y: 2 * current.y - $0.y)
                } ?? current
                let end = rel ? CGPoint(x: current.x + x, y: current.y + y) : CGPoint(x: x, y: y)
                path.addQuadCurve(to: end, control: c)
                lastQuadControl = c
                lastCubicControl = nil
                current = end

            case 0x41, 0x61: // A, a
                guard let rx = readNumber(), let ry = readNumber(),
                      let rotation = readNumber(),
                      let largeArc = readFlag(), let sweep = readFlag(),
                      let x = readNumber(), let y = readNumber() else { return path }
                let rel = (command == 0x61)
                let end = rel ? CGPoint(x: current.x + x, y: current.y + y) : CGPoint(x: x, y: y)
                addArc(
                    to: &path,
                    from: current,
                    to: end,
                    rx: rx,
                    ry: ry,
                    xAxisRotationDegrees: rotation,
                    largeArc: largeArc,
                    sweep: sweep
                )
                current = end
                lastCubicControl = nil
                lastQuadControl = nil

            case 0x5A, 0x7A: // Z, z
                path.closeSubpath()
                current = subpathStart
                lastCubicControl = nil
                lastQuadControl = nil
                command = 0

            default:
                return path
            }
        }

        return path
    }

    /// W3C SVG 1.1 F.6.5/F.6.6 endpoint-to-center elliptical arc conversion into cubic Beziers.
    private static func addArc(
        to path: inout Path,
        from start: CGPoint,
        to end: CGPoint,
        rx rawRx: Double,
        ry rawRy: Double,
        xAxisRotationDegrees: Double,
        largeArc: Bool,
        sweep: Bool
    ) {
        if start == end { return }
        var rx = abs(rawRx)
        var ry = abs(rawRy)
        if rx == 0 || ry == 0 {
            path.addLine(to: end)
            return
        }

        let phi = xAxisRotationDegrees * .pi / 180.0
        let cosPhi = cos(phi)
        let sinPhi = sin(phi)

        let dx2 = (start.x - end.x) * 0.5
        let dy2 = (start.y - end.y) * 0.5
        let x1p = cosPhi * dx2 + sinPhi * dy2
        let y1p = -sinPhi * dx2 + cosPhi * dy2

        let x1p2 = x1p * x1p
        let y1p2 = y1p * y1p
        var rx2 = rx * rx
        var ry2 = ry * ry

        let lambda = x1p2 / rx2 + y1p2 / ry2
        if lambda > 1.0 {
            let scale = sqrt(lambda)
            rx *= scale
            ry *= scale
            rx2 = rx * rx
            ry2 = ry * ry
        }

        let num = max(0.0, rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2)
        let den = rx2 * y1p2 + ry2 * x1p2
        let coef = (largeArc == sweep ? -1.0 : 1.0) * (den > 0 ? sqrt(num / den) : 0.0)
        let cxp = coef * (rx * y1p) / ry
        let cyp = -coef * (ry * x1p) / rx

        let cx = cosPhi * cxp - sinPhi * cyp + (start.x + end.x) * 0.5
        let cy = sinPhi * cxp + cosPhi * cyp + (start.y + end.y) * 0.5

        let ux = (x1p - cxp) / rx
        let uy = (y1p - cyp) / ry
        let vx = (-x1p - cxp) / rx
        let vy = (-y1p - cyp) / ry

        let theta1 = atan2(uy, ux)
        var dTheta = atan2(ux * vy - uy * vx, ux * vx + uy * vy)
        if !sweep && dTheta > 0 {
            dTheta -= 2.0 * .pi
        } else if sweep && dTheta < 0 {
            dTheta += 2.0 * .pi
        }

        let segments = max(1, Int(ceil(abs(dTheta) / (.pi * 0.5))))
        let delta = dTheta / Double(segments)
        let alpha = (4.0 / 3.0) * tan(delta * 0.25)

        @inline(__always)
        func mapPoint(_ px: Double, _ py: Double) -> CGPoint {
            let ex = rx * px
            let ey = ry * py
            return CGPoint(
                x: cosPhi * ex - sinPhi * ey + cx,
                y: sinPhi * ex + cosPhi * ey + cy
            )
        }

        for i in 0 ..< segments {
            let t1 = theta1 + Double(i) * delta
            let t2 = t1 + delta
            let cos1 = cos(t1)
            let sin1 = sin(t1)
            let cos2 = cos(t2)
            let sin2 = sin(t2)

            let c1 = mapPoint(cos1 - alpha * sin1, sin1 + alpha * cos1)
            let c2 = mapPoint(cos2 + alpha * sin2, sin2 - alpha * cos2)
            let segEnd = (i == segments - 1) ? end : mapPoint(cos2, sin2)
            path.addCurve(to: segEnd, control1: c1, control2: c2)
        }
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

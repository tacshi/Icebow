// Icebow's iOS Widget extension. Reads the compact JSON snapshot Icebow writes into the
// shared App Group (`group.dev.icebow.app/quota.json`) and renders Home Screen (Small,
// Medium, Large) and Lock Screen (Circular, Rectangular, Inline) widgets with the Icebow
// brand mark, per-provider vector glyphs, multi-window/pool breakdowns, and live countdowns.

import Foundation
import SwiftUI
import WidgetKit

private let appGroupID = "group.dev.icebow.app"
private let snapshotFile = "quota.json"
private let quotaDeepLink = URL(string: "icebow1://quota")!

// MARK: - Snapshot Model

struct QuotaSnapshot: Codable, Equatable {
    let hostName: String
    let updatedMs: UInt64
    let connected: Bool
    let appIcon: String
    let activeSessions: Int
    let waitingSessions: Int
    let agents: [WidgetAgent]
    let readyProviders: [ReadyProvider]

    enum CodingKeys: String, CodingKey {
        case hostName = "host_name"
        case updatedMs = "updated_ms"
        case connected
        case appIcon = "app_icon"
        case activeSessions = "active_sessions"
        case waitingSessions = "waiting_sessions"
        case agents
        case readyProviders = "ready_providers"
    }

    init(
        hostName: String,
        updatedMs: UInt64,
        connected: Bool = true,
        appIcon: String = "glacier",
        activeSessions: Int = 0,
        waitingSessions: Int = 0,
        agents: [WidgetAgent],
        readyProviders: [ReadyProvider] = []
    ) {
        self.hostName = hostName
        self.updatedMs = updatedMs
        self.connected = connected
        self.appIcon = appIcon
        self.activeSessions = activeSessions
        self.waitingSessions = waitingSessions
        self.agents = agents
        self.readyProviders = readyProviders
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        hostName = try c.decodeIfPresent(String.self, forKey: .hostName) ?? "Icebow"
        updatedMs = try c.decodeIfPresent(UInt64.self, forKey: .updatedMs) ?? 0
        connected = try c.decodeIfPresent(Bool.self, forKey: .connected) ?? true
        appIcon = try c.decodeIfPresent(String.self, forKey: .appIcon) ?? "glacier"
        activeSessions = try c.decodeIfPresent(Int.self, forKey: .activeSessions) ?? 0
        waitingSessions = try c.decodeIfPresent(Int.self, forKey: .waitingSessions) ?? 0
        agents = try c.decodeIfPresent([WidgetAgent].self, forKey: .agents) ?? []
        readyProviders = try c.decodeIfPresent([ReadyProvider].self, forKey: .readyProviders) ?? []
    }

    var iconTheme: IcebowTheme {
        IcebowTheme(key: appIcon)
    }

    static func load() -> QuotaSnapshot? {
        guard let folder = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: appGroupID),
              let data = try? Data(contentsOf: folder.appendingPathComponent(snapshotFile)),
              let decoded = try? JSONDecoder().decode(QuotaSnapshot.self, from: data)
        else {
            return nil
        }
        return decoded
    }

    static var placeholder: QuotaSnapshot {
        let now = UInt64(Date().timeIntervalSince1970 * 1000)
        return QuotaSnapshot(
            hostName: "Studio Mac",
            updatedMs: now - 120_000,
            connected: true,
            appIcon: "glacier",
            activeSessions: 2,
            waitingSessions: 0,
            agents: [
                WidgetAgent(
                    id: "claude-agent-acp",
                    provider: "claude",
                    name: "Claude Code",
                    shortName: "Claude",
                    remainingPct: 74,
                    resetsAtMs: now + 2 * 3_600_000 + 18 * 60_000,
                    spent: false,
                    unlimited: false,
                    balance: "",
                    windowLabel: "5-hour",
                    secondaryPct: 62,
                    secondaryLabel: "Weekly",
                    secondaryResetsAtMs: now + 3 * 86_400_000 + 4 * 3_600_000,
                    resetTickets: 0,
                    windows: [
                        WidgetWindow(
                            id: "5h", label: "5-hour", shortLabel: "5h",
                            remainingPct: 74, windowMins: 300,
                            resetsAtMs: now + 2 * 3_600_000 + 18 * 60_000, pool: ""
                        ),
                        WidgetWindow(
                            id: "7d", label: "Weekly", shortLabel: "7d",
                            remainingPct: 62, windowMins: 10_080,
                            resetsAtMs: now + 3 * 86_400_000 + 4 * 3_600_000, pool: ""
                        ),
                    ]
                ),
                WidgetAgent(
                    id: "codex-acp",
                    provider: "codex",
                    name: "Codex",
                    shortName: "Codex",
                    remainingPct: 19,
                    resetsAtMs: now + 42 * 60_000,
                    spent: false,
                    unlimited: false,
                    balance: "",
                    windowLabel: "5-hour",
                    secondaryPct: 83,
                    secondaryLabel: "Weekly",
                    secondaryResetsAtMs: now + 5 * 86_400_000,
                    resetTickets: 2,
                    windows: [
                        WidgetWindow(
                            id: "codex:primary", label: "5-hour", shortLabel: "5h",
                            remainingPct: 19, windowMins: 300,
                            resetsAtMs: now + 42 * 60_000, pool: ""
                        ),
                        WidgetWindow(
                            id: "codex:secondary", label: "Weekly", shortLabel: "7d",
                            remainingPct: 83, windowMins: 10_080,
                            resetsAtMs: now + 5 * 86_400_000, pool: ""
                        ),
                    ]
                ),
                WidgetAgent(
                    id: "agy",
                    provider: "antigravity",
                    name: "Antigravity",
                    shortName: "Antigravity",
                    remainingPct: 92,
                    resetsAtMs: now + 4 * 3_600_000 + 10 * 60_000,
                    spent: false,
                    unlimited: false,
                    balance: "",
                    windowLabel: "Gemini · 5-hour",
                    secondaryPct: 88,
                    secondaryLabel: "Gemini · Weekly",
                    secondaryResetsAtMs: now + 6 * 86_400_000,
                    resetTickets: 0,
                    windows: [
                        WidgetWindow(
                            id: "gemini-5h", label: "Gemini · 5-hour", shortLabel: "Gemini 5h",
                            remainingPct: 92, windowMins: 300,
                            resetsAtMs: now + 4 * 3_600_000 + 10 * 60_000, pool: "Gemini"
                        ),
                        WidgetWindow(
                            id: "gemini-7d", label: "Gemini · Weekly", shortLabel: "Gemini 7d",
                            remainingPct: 88, windowMins: 10_080,
                            resetsAtMs: now + 6 * 86_400_000, pool: "Gemini"
                        ),
                        WidgetWindow(
                            id: "3p-5h", label: "Claude/GPT · 5-hour", shortLabel: "Claude/GPT 5h",
                            remainingPct: 54, windowMins: 300,
                            resetsAtMs: now + 3 * 3_600_000, pool: "Claude/GPT"
                        ),
                    ]
                ),
            ],
            readyProviders: [
                ReadyProvider(id: "opencode", provider: "opencode", name: "OpenCode", shortName: "OpenCode"),
            ]
        )
    }
}

struct WidgetWindow: Codable, Equatable, Identifiable {
    let id: String
    let label: String
    let shortLabel: String
    let remainingPct: Int
    let windowMins: UInt64
    let resetsAtMs: UInt64
    let pool: String

    enum CodingKeys: String, CodingKey {
        case id
        case label
        case shortLabel = "short_label"
        case remainingPct = "remaining_pct"
        case windowMins = "window_mins"
        case resetsAtMs = "resets_at_ms"
        case pool
    }

    init(
        id: String,
        label: String,
        shortLabel: String,
        remainingPct: Int,
        windowMins: UInt64,
        resetsAtMs: UInt64,
        pool: String
    ) {
        self.id = id
        self.label = label
        self.shortLabel = shortLabel
        self.remainingPct = remainingPct
        self.windowMins = windowMins
        self.resetsAtMs = resetsAtMs
        self.pool = pool
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? UUID().uuidString
        label = try c.decodeIfPresent(String.self, forKey: .label) ?? ""
        shortLabel = try c.decodeIfPresent(String.self, forKey: .shortLabel) ?? label
        remainingPct = try c.decodeIfPresent(Int.self, forKey: .remainingPct) ?? 0
        windowMins = try c.decodeIfPresent(UInt64.self, forKey: .windowMins) ?? 0
        resetsAtMs = try c.decodeIfPresent(UInt64.self, forKey: .resetsAtMs) ?? 0
        pool = try c.decodeIfPresent(String.self, forKey: .pool) ?? ""
    }

    var resetDate: Date? {
        guard resetsAtMs > 0 else { return nil }
        return Date(timeIntervalSince1970: Double(resetsAtMs) / 1000.0)
    }

    var tone: QuotaTone {
        if remainingPct <= 0 { return .spent }
        if remainingPct <= 25 { return .low }
        return .healthy
    }
}

struct ReadyProvider: Codable, Equatable, Identifiable {
    let id: String
    let provider: String
    let name: String
    let shortName: String

    enum CodingKeys: String, CodingKey {
        case id
        case provider
        case name
        case shortName = "short_name"
    }

    var agentProvider: AgentProvider {
        AgentProvider(provider: provider, id: id, name: name)
    }
}

struct WidgetAgent: Codable, Equatable, Identifiable {
    let id: String
    let provider: String
    let name: String
    let shortName: String
    let remainingPct: Int?
    let resetsAtMs: UInt64
    let spent: Bool
    let unlimited: Bool
    let balance: String
    let windowLabel: String
    let secondaryPct: Int?
    let secondaryLabel: String
    let secondaryResetsAtMs: UInt64
    let resetTickets: Int
    let windows: [WidgetWindow]

    enum CodingKeys: String, CodingKey {
        case id
        case provider
        case name
        case shortName = "short_name"
        case remainingPct = "remaining_pct"
        case resetsAtMs = "resets_at_ms"
        case spent
        case unlimited
        case balance
        case windowLabel = "window_label"
        case secondaryPct = "secondary_pct"
        case secondaryLabel = "secondary_label"
        case secondaryResetsAtMs = "secondary_resets_at_ms"
        case resetTickets = "reset_tickets"
        case windows
    }

    init(
        id: String,
        provider: String = "",
        name: String,
        shortName: String,
        remainingPct: Int?,
        resetsAtMs: UInt64,
        spent: Bool,
        unlimited: Bool,
        balance: String,
        windowLabel: String,
        secondaryPct: Int?,
        secondaryLabel: String,
        secondaryResetsAtMs: UInt64 = 0,
        resetTickets: Int = 0,
        windows: [WidgetWindow] = []
    ) {
        self.id = id
        self.provider = provider
        self.name = name
        self.shortName = shortName
        self.remainingPct = remainingPct
        self.resetsAtMs = resetsAtMs
        self.spent = spent
        self.unlimited = unlimited
        self.balance = balance
        self.windowLabel = windowLabel
        self.secondaryPct = secondaryPct
        self.secondaryLabel = secondaryLabel
        self.secondaryResetsAtMs = secondaryResetsAtMs
        self.resetTickets = resetTickets
        self.windows = windows
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        provider = try c.decodeIfPresent(String.self, forKey: .provider) ?? ""
        name = try c.decode(String.self, forKey: .name)
        shortName = try c.decodeIfPresent(String.self, forKey: .shortName) ?? name
        remainingPct = try c.decodeIfPresent(Int.self, forKey: .remainingPct)
        resetsAtMs = try c.decodeIfPresent(UInt64.self, forKey: .resetsAtMs) ?? 0
        spent = try c.decodeIfPresent(Bool.self, forKey: .spent) ?? false
        unlimited = try c.decodeIfPresent(Bool.self, forKey: .unlimited) ?? false
        balance = try c.decodeIfPresent(String.self, forKey: .balance) ?? ""
        windowLabel = try c.decodeIfPresent(String.self, forKey: .windowLabel) ?? ""
        secondaryPct = try c.decodeIfPresent(Int.self, forKey: .secondaryPct)
        secondaryLabel = try c.decodeIfPresent(String.self, forKey: .secondaryLabel) ?? ""
        secondaryResetsAtMs = try c.decodeIfPresent(UInt64.self, forKey: .secondaryResetsAtMs) ?? 0
        resetTickets = try c.decodeIfPresent(Int.self, forKey: .resetTickets) ?? 0
        windows = try c.decodeIfPresent([WidgetWindow].self, forKey: .windows) ?? []
    }

    var agentProvider: AgentProvider {
        AgentProvider(provider: provider, id: id, name: name)
    }

    var resetDate: Date? {
        guard resetsAtMs > 0 else { return nil }
        return Date(timeIntervalSince1970: Double(resetsAtMs) / 1000.0)
    }

    var effectivePct: Int? {
        if spent { return 0 }
        return remainingPct
    }

    var valueText: String {
        if let pct = effectivePct { return "\(pct)%" }
        if unlimited { return "∞" }
        return balance.isEmpty ? "—" : balance
    }

    var tone: QuotaTone {
        if spent || remainingPct == 0 { return .spent }
        if let pct = remainingPct, pct <= 25 { return .low }
        if unlimited && remainingPct == nil { return .unlimited }
        return .healthy
    }

    /// Compact tag for the leading window (`5h`, `7d`, `Gemini 5h`, etc.).
    var primaryShortTag: String {
        if let first = windows.first, !first.shortLabel.isEmpty {
            return compactTag(first.shortLabel)
        }
        return compactTag(windowLabel)
    }

    /// Ultra-compact duration tag (`5h`, `7d`, `24h`) for tight card columns so rows never truncate.
    var primaryDurationTag: String {
        if let first = windows.first {
            if let dur = durationOnlyTag(mins: first.windowMins, label: first.shortLabel) {
                return dur
            }
        }
        return durationOnlyTag(mins: 0, label: windowLabel) ?? primaryShortTag
    }

    /// Compact tag for the secondary window (`7d`, `5h`, etc.).
    var secondaryShortTag: String {
        if windows.count >= 2, !windows[1].shortLabel.isEmpty {
            return compactTag(windows[1].shortLabel)
        }
        return compactTag(secondaryLabel)
    }

    /// Ultra-compact duration tag for the secondary window (`7d`, `5h`, `24h`).
    var secondaryDurationTag: String {
        if windows.count >= 2 {
            if let dur = durationOnlyTag(mins: windows[1].windowMins, label: windows[1].shortLabel) {
                return dur
            }
        }
        return durationOnlyTag(mins: 0, label: secondaryLabel) ?? secondaryShortTag
    }

    /// First window from an alternate pool (e.g. Antigravity's `Claude/GPT` pool alongside `Gemini`), if any.
    var alternatePoolWindow: WidgetWindow? {
        guard let primaryPool = windows.first?.pool, !primaryPool.isEmpty else { return nil }
        return windows.first { !$0.pool.isEmpty && $0.pool.caseInsensitiveCompare(primaryPool) != .orderedSame }
    }

    /// Resolved list of windows (synthesized from primary + secondary if decoding a legacy snapshot).
    var resolvedWindows: [WidgetWindow] {
        if !windows.isEmpty { return windows }
        var list: [WidgetWindow] = []
        if let pct = effectivePct {
            let label = windowLabel.isEmpty ? "Limit" : windowLabel
            list.append(WidgetWindow(
                id: "\(id)-primary",
                label: label,
                shortLabel: compactTag(label),
                remainingPct: pct,
                windowMins: 0,
                resetsAtMs: resetsAtMs,
                pool: ""
            ))
        }
        if let sec = secondaryPct, !secondaryLabel.isEmpty {
            list.append(WidgetWindow(
                id: "\(id)-secondary",
                label: secondaryLabel,
                shortLabel: compactTag(secondaryLabel),
                remainingPct: sec,
                windowMins: 0,
                resetsAtMs: secondaryResetsAtMs,
                pool: ""
            ))
        }
        return list
    }

    /// Compact display name when tight card width needs extra breathing room.
    var compactCardName: String {
        switch agentProvider {
        case .antigravity: return "Antigravity"
        case .claude: return "Claude"
        case .codex: return "Codex"
        case .gemini: return "Gemini"
        case .opencode: return "OpenCode"
        case .copilot: return "Copilot"
        default: return shortName
        }
    }
}

// MARK: - Smooth Health Ramp & Adaptive Palette

enum QuotaTone {
    case healthy
    case low
    case spent
    case unlimited

    func textColor(for scheme: ColorScheme) -> Color {
        switch self {
        case .healthy: return .primary
        case .low: return scheme == .dark ? Color(hex: 0xF2C94C) : Color(hex: 0xB86200)
        case .spent: return scheme == .dark ? Color(hex: 0xFF645C) : Color(hex: 0xC42B1E)
        case .unlimited: return .secondary
        }
    }
}

/// Smooth green -> amber -> orange -> red ramp matching src/ui/widgets/quota.rs.
private enum HealthRamp {
    private struct Stop {
        let pct: Double
        let r: Double
        let g: Double
        let b: Double
    }

    private static let lightStops: [Stop] = [
        Stop(pct: 0, r: 0xC4, g: 0x2B, b: 0x1E),
        Stop(pct: 25, r: 0xDF, g: 0x5E, b: 0x14),
        Stop(pct: 55, r: 0xD9, g: 0x9B, b: 0x00),
        Stop(pct: 100, r: 0x1E, g: 0x9E, b: 0x52),
    ]

    private static let darkStops: [Stop] = [
        Stop(pct: 0, r: 0xFF, g: 0x64, b: 0x5C),
        Stop(pct: 25, r: 0xFB, g: 0x92, b: 0x3C),
        Stop(pct: 55, r: 0xF2, g: 0xC9, b: 0x4C),
        Stop(pct: 100, r: 0x3E, g: 0xCF, b: 0x7A),
    ]

    static func color(pct: Int?, spent: Bool, unlimited: Bool, scheme: ColorScheme) -> Color {
        if unlimited && pct == nil && !spent {
            return scheme == .dark ? Color(hex: 0x67DBFF) : Color(hex: 0x0E7490)
        }
        let clamped = Double(spent ? 0 : max(0, min(100, pct ?? 100)))
        let stops = scheme == .dark ? darkStops : lightStops
        for i in 0 ..< (stops.count - 1) {
            let a = stops[i]
            let b = stops[i + 1]
            if clamped <= b.pct {
                let span = b.pct - a.pct
                let t = span > 0 ? (clamped - a.pct) / span : 0
                let r = (a.r + (b.r - a.r) * t) / 255.0
                let g = (a.g + (b.g - a.g) * t) / 255.0
                let bl = (a.b + (b.b - a.b) * t) / 255.0
                return Color(.sRGB, red: r, green: g, blue: bl, opacity: 1.0)
            }
        }
        let last = stops[stops.count - 1]
        return Color(.sRGB, red: last.r / 255.0, green: last.g / 255.0, blue: last.b / 255.0, opacity: 1.0)
    }

    static func trackColor(spent: Bool, scheme: ColorScheme) -> Color {
        if spent {
            return (scheme == .dark ? Color(hex: 0xFF645C) : Color(hex: 0xC42B1E)).opacity(0.22)
        }
        return scheme == .dark ? Color.white.opacity(0.11) : Color.black.opacity(0.08)
    }
}

private enum WidgetSurface {
    static func cardFill(for scheme: ColorScheme, renderingMode: WidgetRenderingMode) -> Color {
        if renderingMode != .fullColor {
            return Color.primary.opacity(0.08)
        }
        return scheme == .dark ? Color(hex: 0x1B1F28).opacity(0.92) : Color.white.opacity(0.88)
    }

    static func cardStroke(for scheme: ColorScheme, renderingMode: WidgetRenderingMode) -> Color {
        if renderingMode != .fullColor {
            return Color.primary.opacity(0.14)
        }
        return scheme == .dark ? Color.white.opacity(0.08) : Color(hex: 0xDDDAD1).opacity(0.75)
    }

    static func pillFill(for scheme: ColorScheme, renderingMode: WidgetRenderingMode) -> Color {
        if renderingMode != .fullColor {
            return Color.primary.opacity(0.10)
        }
        return scheme == .dark ? Color.white.opacity(0.08) : Color.black.opacity(0.05)
    }
}

// MARK: - Timeline Provider

struct QuotaEntry: TimelineEntry {
    let date: Date
    let snapshot: QuotaSnapshot?
}

struct QuotaProvider: TimelineProvider {
    func placeholder(in context: Context) -> QuotaEntry {
        QuotaEntry(date: Date(), snapshot: .placeholder)
    }

    func getSnapshot(in context: Context, completion: @escaping (QuotaEntry) -> Void) {
        let snap = QuotaSnapshot.load() ?? (context.isPreview ? .placeholder : nil)
        completion(QuotaEntry(date: Date(), snapshot: snap))
    }

    func getTimeline(in context: Context, completion: @escaping (Timeline<QuotaEntry>) -> Void) {
        let now = Date()
        let snap = QuotaSnapshot.load()
        var dates: [Date] = [now]

        if let snap {
            let horizon = now.addingTimeInterval(8 * 3600)
            for agent in snap.agents {
                if let reset = agent.resetDate, reset > now, reset < horizon {
                    dates.append(reset)
                }
                for win in agent.windows {
                    if let reset = win.resetDate, reset > now, reset < horizon {
                        dates.append(reset)
                    }
                }
            }
        }

        let uniqueDates = Array(Set(dates)).sorted()
        let entries = uniqueDates.map { QuotaEntry(date: $0, snapshot: snap) }
        let nextRefresh = now.addingTimeInterval(15 * 60)
        completion(Timeline(entries: entries, policy: .after(nextRefresh)))
    }
}

// MARK: - Formatting Helpers

private func durationOnlyTag(mins: UInt64, label: String) -> String? {
    switch mins {
    case 300: return "5h"
    case 1_440: return "24h"
    case 10_080: return "7d"
    case let m where m > 0 && m % 1_440 == 0: return "\(m / 1_440)d"
    case let m where m > 0 && m % 60 == 0: return "\(m / 60)h"
    default: break
    }
    let lower = label.lowercased()
    if lower.contains("5-hour") || lower.hasSuffix("5h") { return "5h" }
    if lower.contains("weekly") || lower.contains("7-day") || lower.hasSuffix("7d") { return "7d" }
    if lower.contains("daily") || lower.hasSuffix("24h") { return "24h" }
    return nil
}

private func compactTag(_ raw: String) -> String {
    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    switch trimmed.lowercased() {
    case "5-hour", "5h": return "5h"
    case "weekly", "7-day", "7d": return "7d"
    case "daily", "24h": return "24h"
    default:
        return trimmed
            .replacingOccurrences(of: " · 5-hour", with: " 5h")
            .replacingOccurrences(of: " · Weekly", with: " 7d")
            .replacingOccurrences(of: " weekly", with: " 7d")
            .replacingOccurrences(of: " Weekly", with: " 7d")
    }
}

private func countdownText(from now: Date, to target: Date?, compact: Bool = false) -> String? {
    guard let target else { return nil }
    let seconds = Int(target.timeIntervalSince(now))
    if seconds < -60 { return nil }
    if seconds <= 60 { return "now" }
    let mins = seconds / 60
    let hours = mins / 60
    let remMins = mins % 60
    if hours >= 24 {
        let days = hours / 24
        let remHours = hours % 24
        if compact { return "\(days)d" }
        return remHours > 0 ? "\(days)d \(remHours)h" : "\(days)d"
    }
    if hours > 0 {
        if compact { return remMins >= 30 ? "\(hours + 1)h" : "\(hours)h" }
        return remMins > 0 ? "\(hours)h \(remMins)m" : "\(hours)h"
    }
    return "\(mins)m"
}

private func updatedAgoText(from now: Date, updatedMs: UInt64) -> String {
    guard updatedMs > 0 else { return "" }
    let updated = Date(timeIntervalSince1970: Double(updatedMs) / 1000.0)
    let seconds = max(0, Int(now.timeIntervalSince(updated)))
    if seconds < 60 { return "Just now" }
    let mins = seconds / 60
    if mins < 60 { return "\(mins)m ago" }
    let hours = mins / 60
    if hours < 24 { return "\(hours)h ago" }
    return "\(hours / 24)d ago"
}

private func bindingAgent(_ agents: [WidgetAgent]) -> WidgetAgent? {
    agents.min { lhs, rhs in
        (lhs.effectivePct ?? 101) < (rhs.effectivePct ?? 101)
    }
}

private func soonestReset(_ agents: [WidgetAgent], now: Date) -> (WidgetAgent, Date)? {
    agents
        .compactMap { agent in agent.resetDate.map { (agent, $0) } }
        .filter { $0.1 > now }
        .min { $0.1 < $1.1 }
}

// MARK: - Shared UI Components

struct WidgetCanvasBackground: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.widgetRenderingMode) private var renderingMode

    var body: some View {
        if renderingMode != .fullColor {
            Color.clear
        } else if colorScheme == .dark {
            ZStack {
                LinearGradient(
                    colors: [Color(hex: 0x151820), Color(hex: 0x0E1016)],
                    startPoint: .topLeading,
                    endPoint: .bottomTrailing
                )
                RadialGradient(
                    colors: [Color(hex: 0x1E4B85).opacity(0.22), .clear],
                    center: .topLeading,
                    startRadius: 4,
                    endRadius: 210
                )
            }
        } else {
            LinearGradient(
                colors: [Color(hex: 0xFAF9F6), Color(hex: 0xF1F4F8)],
                startPoint: .topLeading,
                endPoint: .bottomTrailing
            )
        }
    }
}

struct QuotaMeterBar: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.widgetRenderingMode) private var renderingMode

    let pct: Int?
    let spent: Bool
    var unlimited: Bool = false
    var height: CGFloat = 4.5

    var body: some View {
        let isSpent = spent || pct == 0
        let fraction = isSpent ? 0.0 : CGFloat(max(0, min(100, pct ?? 100))) / 100.0
        let fill = HealthRamp.color(pct: pct, spent: isSpent, unlimited: unlimited, scheme: colorScheme)
        let track = renderingMode == .fullColor
            ? HealthRamp.trackColor(spent: isSpent, scheme: colorScheme)
            : Color.primary.opacity(0.18)

        GeometryReader { geo in
            ZStack(alignment: .leading) {
                Capsule()
                    .fill(track)
                if fraction > 0 {
                    let barW = max(height, geo.size.width * fraction)
                    if renderingMode == .fullColor {
                        Capsule()
                            .fill(
                                LinearGradient(
                                    colors: [fill.opacity(0.86), fill],
                                    startPoint: .leading,
                                    endPoint: .trailing
                                )
                            )
                            .frame(width: barW)
                    } else {
                        Capsule()
                            .fill(Color.primary)
                            .frame(width: barW)
                            .widgetAccentable()
                    }
                }
            }
        }
        .frame(height: height)
    }
}

struct HeroValueTagRow: View {
    @Environment(\.colorScheme) private var colorScheme
    let agent: WidgetAgent
    let fontSize: CGFloat

    var body: some View {
        ViewThatFits(in: .horizontal) {
            fittedRow(tag: agent.primaryShortTag)
            fittedRow(tag: agent.primaryDurationTag)
            HStack(alignment: .firstTextBaseline, spacing: 4) {
                Text(agent.valueText)
                    .font(.system(size: fontSize, weight: .bold, design: .rounded))
                    .monospacedDigit()
                    .foregroundStyle(agent.tone.textColor(for: colorScheme))
                    .lineLimit(1)
                    .minimumScaleFactor(0.7)
                    .layoutPriority(2)
                    .widgetAccentable()
                WindowTagPill(text: agent.primaryDurationTag)
                    .fixedSize(horizontal: true, vertical: false)
                    .layoutPriority(1)
                Spacer(minLength: 0)
            }
        }
    }

    private func fittedRow(tag: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 5) {
            Text(agent.valueText)
                .font(.system(size: fontSize, weight: .bold, design: .rounded))
                .monospacedDigit()
                .foregroundStyle(agent.tone.textColor(for: colorScheme))
                .lineLimit(1)
                .fixedSize(horizontal: true, vertical: false)
                .widgetAccentable()
            WindowTagPill(text: tag)
                .fixedSize(horizontal: true, vertical: false)
            Spacer(minLength: 0)
        }
    }
}

struct WindowTagPill: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.widgetRenderingMode) private var renderingMode
    let text: String

    var body: some View {
        if !text.isEmpty {
            Text(text)
                .font(.system(size: 9, weight: .semibold, design: .rounded))
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .minimumScaleFactor(0.85)
                .padding(.horizontal, 4.5)
                .padding(.vertical, 1.5)
                .background(
                    Capsule()
                        .fill(WidgetSurface.pillFill(for: colorScheme, renderingMode: renderingMode))
                )
        }
    }
}

struct TicketPill: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.widgetRenderingMode) private var renderingMode
    let count: Int
    var verbose: Bool = false
    var compact: Bool = false

    var body: some View {
        if count > 0 {
            let tint = colorScheme == .dark ? Color(hex: 0x5FD0C5) : Color(hex: 0x096D60)
            HStack(spacing: compact ? 2 : 2.5) {
                Image(systemName: "ticket.fill")
                    .font(.system(size: compact ? 7.5 : 8.5, weight: .semibold))
                Text(verbose ? "\(count) \(count == 1 ? "ticket" : "tickets")" : "\(count)")
                    .font(.system(size: compact ? 8.5 : 9.5, weight: .semibold, design: .rounded))
                    .monospacedDigit()
            }
            .foregroundStyle(renderingMode == .fullColor ? tint : .primary)
            .padding(.horizontal, compact ? 4 : 5)
            .padding(.vertical, compact ? 1.5 : 2)
            .background(
                Capsule()
                    .fill(
                        renderingMode == .fullColor
                            ? tint.opacity(colorScheme == .dark ? 0.18 : 0.12)
                            : Color.primary.opacity(0.12)
                    )
            )
            .lineLimit(1)
            .fixedSize(horizontal: true, vertical: false)
        }
    }
}

struct SessionStatusPill: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.widgetRenderingMode) private var renderingMode
    let snapshot: QuotaSnapshot

    var body: some View {
        if !snapshot.connected {
            statusChip(label: "Offline", dot: .secondary, bg: Color.secondary.opacity(0.14), fg: .secondary)
        } else if snapshot.waitingSessions > 0 {
            let amber = colorScheme == .dark ? Color(hex: 0xF2D45C) : Color(hex: 0x9A6700)
            let dot = Color(hex: 0xEFC52E)
            statusChip(
                label: "\(snapshot.waitingSessions) waiting",
                dot: dot,
                bg: dot.opacity(colorScheme == .dark ? 0.20 : 0.22),
                fg: amber
            )
        } else if snapshot.activeSessions > 0 {
            let live = colorScheme == .dark ? Color(hex: 0x5FD0C5) : Color(hex: 0x096D60)
            statusChip(
                label: "\(snapshot.activeSessions) active",
                dot: live,
                bg: live.opacity(colorScheme == .dark ? 0.18 : 0.12),
                fg: live
            )
        }
    }

    private func statusChip(label: String, dot: Color, bg: Color, fg: Color) -> some View {
        HStack(spacing: 4) {
            Circle()
                .fill(renderingMode == .fullColor ? dot : .primary)
                .frame(width: 5, height: 5)
            Text(label)
                .font(.system(size: 10, weight: .semibold, design: .rounded))
                .monospacedDigit()
        }
        .foregroundStyle(renderingMode == .fullColor ? fg : .primary)
        .padding(.horizontal, 6.5)
        .padding(.vertical, 2.5)
        .background(
            Capsule()
                .fill(renderingMode == .fullColor ? bg : Color.primary.opacity(0.12))
        )
        .lineLimit(1)
        .fixedSize(horizontal: true, vertical: false)
    }
}

struct ProviderCardContainer<Content: View>: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.widgetRenderingMode) private var renderingMode
    var cornerRadius: CGFloat = 12
    var paddingH: CGFloat = 10
    var paddingV: CGFloat = 8
    var expandHeight: Bool = true
    @ViewBuilder let content: () -> Content

    var body: some View {
        content()
            .padding(.horizontal, paddingH)
            .padding(.vertical, paddingV)
            .frame(maxWidth: .infinity, maxHeight: expandHeight ? .infinity : nil, alignment: .topLeading)
            .background(
                RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                    .fill(WidgetSurface.cardFill(for: colorScheme, renderingMode: renderingMode))
                    .overlay(
                        RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                            .strokeBorder(WidgetSurface.cardStroke(for: colorScheme, renderingMode: renderingMode), lineWidth: 0.5)
                    )
                    .shadow(
                        color: renderingMode == .fullColor && colorScheme == .light
                            ? Color.black.opacity(0.035) : .clear,
                        radius: 2,
                        y: 1
                    )
            )
    }
}

// MARK: - Small Home Screen Widget (.systemSmall)

struct SmallQuotaView: View {
    @Environment(\.colorScheme) private var colorScheme
    let entry: QuotaEntry

    var body: some View {
        if let snap = entry.snapshot, !snap.agents.isEmpty {
            VStack(alignment: .leading, spacing: 0) {
                smallHeader(snap)
                    .padding(.bottom, snap.agents.count == 1 ? 8 : 6)

                if snap.agents.count == 1, let only = snap.agents.first {
                    smallSingleProvider(only, now: entry.date)
                } else if snap.agents.count == 2 {
                    smallTwoProviders(snap.agents, now: entry.date)
                } else {
                    smallMultiProviders(snap, now: entry.date)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else if let snap = entry.snapshot, !snap.readyProviders.isEmpty {
            ReadyProvidersView(snapshot: snap, compact: true)
        } else {
            EmptyQuotaView(theme: entry.snapshot?.iconTheme ?? .glacier)
        }
    }

    private func smallHeader(_ snap: QuotaSnapshot) -> some View {
        HStack(spacing: 6) {
            IcebowBadgeView(theme: snap.iconTheme, size: 18)
            Text(snap.hostName)
                .font(.system(size: 11.5, weight: .semibold))
                .foregroundStyle(.secondary)
                .lineLimit(1)
            Spacer(minLength: 4)
            if !snap.connected {
                Circle().fill(Color.secondary.opacity(0.6)).frame(width: 6, height: 6)
            } else if snap.waitingSessions > 0 {
                Circle().fill(Color(hex: 0xEFC52E)).frame(width: 6, height: 6)
            } else if snap.activeSessions > 0 {
                Circle().fill(colorScheme == .dark ? Color(hex: 0x5FD0C5) : Color(hex: 0x096D60)).frame(width: 6, height: 6)
            }
        }
    }

    private func smallSingleProvider(_ agent: WidgetAgent, now: Date) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                ProviderIconTile(provider: agent.agentProvider, tileSize: 20)
                Text(agent.name)
                    .font(.system(size: 13, weight: .semibold))
                    .lineLimit(1)
                Spacer(minLength: 2)
                if agent.resetTickets > 0 {
                    TicketPill(count: agent.resetTickets)
                }
            }

            HeroValueTagRow(agent: agent, fontSize: 27)

            QuotaMeterBar(pct: agent.effectivePct, spent: agent.spent, unlimited: agent.unlimited, height: 5.5)

            Spacer(minLength: 2)

            if let left = countdownText(from: now, to: agent.resetDate) {
                HStack(spacing: 3) {
                    Image(systemName: "arrow.clockwise")
                        .font(.system(size: 8.5, weight: .semibold))
                    Text(left == "now" ? "Resetting…" : "Resets in \(left)")
                        .font(.system(size: 10.5, weight: .medium))
                        .monospacedDigit()
                }
                .foregroundStyle(.secondary)
                .lineLimit(1)
            }

            let extraWindows = Array(agent.resolvedWindows.dropFirst().prefix(1))
            if let sec = extraWindows.first {
                Divider()
                    .opacity(0.45)
                HStack(spacing: 4) {
                    Text(sec.shortLabel)
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .minimumScaleFactor(0.82)
                    Spacer(minLength: 4)
                    Text("\(sec.remainingPct)%")
                        .font(.system(size: 10.5, weight: .semibold, design: .rounded))
                        .monospacedDigit()
                        .foregroundStyle(sec.tone.textColor(for: colorScheme))
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                }
            }
        }
    }

    private func smallTwoProviders(_ agents: [WidgetAgent], now: Date) -> some View {
        VStack(spacing: 6) {
            ForEach(agents.prefix(2)) { agent in
                ProviderCardContainer(cornerRadius: 10, paddingH: 8, paddingV: 6.5) {
                    VStack(alignment: .leading, spacing: 4) {
                        HStack(spacing: 0) {
                            HStack(spacing: 4) {
                                ProviderMarkView(provider: agent.agentProvider, size: 12)
                                Text(agent.shortName)
                                    .font(.system(size: 11.5, weight: .semibold))
                                    .lineLimit(1)
                                    .minimumScaleFactor(0.7)
                            }
                            Spacer(minLength: 3)
                            Text(agent.valueText)
                                .font(.system(size: 12, weight: .bold, design: .rounded))
                                .monospacedDigit()
                                .foregroundStyle(agent.tone.textColor(for: colorScheme))
                                .lineLimit(1)
                                .fixedSize(horizontal: true, vertical: false)
                                .widgetAccentable()
                        }
                        QuotaMeterBar(pct: agent.effectivePct, spent: agent.spent, unlimited: agent.unlimited, height: 4)
                        HStack(spacing: 4) {
                            if let left = countdownText(from: now, to: agent.resetDate, compact: true) {
                                Text(left == "now" ? "Resetting" : "\(agent.primaryDurationTag) · \(left)")
                                    .font(.system(size: 9.5, weight: .medium))
                                    .foregroundStyle(.secondary)
                                    .monospacedDigit()
                                    .lineLimit(1)
                                    .minimumScaleFactor(0.85)
                            } else {
                                Text(agent.primaryDurationTag)
                                    .font(.system(size: 9.5, weight: .medium))
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                            }
                            Spacer(minLength: 2)
                            if let sec = agent.secondaryPct, !agent.secondaryDurationTag.isEmpty {
                                Text("\(agent.secondaryDurationTag) \(sec)%")
                                    .font(.system(size: 9.5, weight: .semibold, design: .rounded))
                                    .monospacedDigit()
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                                    .fixedSize(horizontal: true, vertical: false)
                            }
                        }
                    }
                }
            }
        }
    }

    private func smallMultiProviders(_ snap: QuotaSnapshot, now: Date) -> some View {
        let visible = Array(snap.agents.prefix(4))
        let tight = visible.count >= 4
        return VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: tight ? 5.5 : 7.5) {
                ForEach(visible) { agent in
                    VStack(alignment: .leading, spacing: tight ? 2.5 : 3) {
                        HStack(spacing: 5) {
                            ProviderMarkView(provider: agent.agentProvider, size: tight ? 11.5 : 12.5)
                            Text(agent.shortName)
                                .font(.system(size: tight ? 11 : 11.5, weight: .semibold))
                                .lineLimit(1)
                                .minimumScaleFactor(0.8)
                            if !tight, !agent.primaryDurationTag.isEmpty, agent.primaryDurationTag.count <= 4 {
                                Text(agent.primaryDurationTag)
                                    .font(.system(size: 9.5, weight: .medium))
                                    .foregroundStyle(.tertiary)
                                    .lineLimit(1)
                                    .fixedSize(horizontal: true, vertical: false)
                            }
                            Spacer(minLength: 2)
                            Text(agent.valueText)
                                .font(.system(size: tight ? 11 : 12, weight: .bold, design: .rounded))
                                .monospacedDigit()
                                .foregroundStyle(agent.tone.textColor(for: colorScheme))
                                .lineLimit(1)
                                .fixedSize(horizontal: true, vertical: false)
                                .widgetAccentable()
                        }
                        QuotaMeterBar(
                            pct: agent.effectivePct,
                            spent: agent.spent,
                            unlimited: agent.unlimited,
                            height: tight ? 3.2 : 3.8
                        )
                    }
                }
            }

            Spacer(minLength: 3)

            HStack(spacing: 4) {
                if let (agent, resetDate) = soonestReset(visible, now: now),
                   let left = countdownText(from: now, to: resetDate)
                {
                    Image(systemName: "arrow.clockwise")
                        .font(.system(size: 8.5, weight: .semibold))
                        .foregroundStyle(.secondary)
                    Text(left == "now" ? "\(agent.shortName) resetting" : "\(agent.shortName) in \(left)")
                        .font(.system(size: 9.5, weight: .medium))
                        .foregroundStyle(.secondary)
                        .monospacedDigit()
                        .lineLimit(1)
                } else {
                    Text(updatedAgoText(from: now, updatedMs: snap.updatedMs))
                        .font(.system(size: 9.5, weight: .medium))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                Spacer(minLength: 2)
                if snap.agents.count > visible.count {
                    Text("+\(snap.agents.count - visible.count)")
                        .font(.system(size: 9.5, weight: .semibold, design: .rounded))
                        .foregroundStyle(.tertiary)
                }
            }
        }
    }
}

// MARK: - Medium Home Screen Widget (.systemMedium)

struct MediumQuotaView: View {
    @Environment(\.colorScheme) private var colorScheme
    let entry: QuotaEntry

    var body: some View {
        if let snap = entry.snapshot, !snap.agents.isEmpty {
            VStack(alignment: .leading, spacing: 8) {
                mediumHeader(snap)

                if snap.agents.count == 1, let only = snap.agents.first {
                    mediumSingleProvider(only, ready: snap.readyProviders, now: entry.date)
                } else if snap.agents.count == 2 {
                    mediumTwoProviders(snap.agents, now: entry.date)
                } else if snap.agents.count == 3 {
                    mediumThreeProviders(snap.agents, now: entry.date)
                } else {
                    mediumGridProviders(snap.agents, now: entry.date)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else if let snap = entry.snapshot, !snap.readyProviders.isEmpty {
            ReadyProvidersView(snapshot: snap, compact: false)
        } else {
            EmptyQuotaView(theme: entry.snapshot?.iconTheme ?? .glacier)
        }
    }

    private func mediumHeader(_ snap: QuotaSnapshot) -> some View {
        HStack(spacing: 7) {
            IcebowBadgeView(theme: snap.iconTheme, size: 19)
            Text(snap.hostName)
                .font(.system(size: 12.5, weight: .semibold))
                .lineLimit(1)
            if snap.agents.count > 4 {
                WindowTagPill(text: "\(snap.agents.count) providers")
            }
            Spacer(minLength: 6)
            if !snap.connected || snap.waitingSessions > 0 || snap.activeSessions > 0 {
                SessionStatusPill(snapshot: snap)
            }
            Text(updatedAgoText(from: entry.date, updatedMs: snap.updatedMs))
                .font(.system(size: 10.5, weight: .medium))
                .foregroundStyle(.tertiary)
                .lineLimit(1)
                .fixedSize(horizontal: true, vertical: false)
        }
    }

    /// 1 provider: left hero summary + right multi-window/pool breakdown card.
    private func mediumSingleProvider(_ agent: WidgetAgent, ready: [ReadyProvider], now: Date) -> some View {
        let windows = agent.resolvedWindows
        return HStack(spacing: 8) {
            ProviderCardContainer(cornerRadius: 12, paddingH: 11, paddingV: 9) {
                VStack(alignment: .leading, spacing: 5) {
                    HStack(spacing: 6) {
                        ProviderIconTile(provider: agent.agentProvider, tileSize: 22)
                        Text(agent.name)
                            .font(.system(size: 13.5, weight: .semibold))
                            .lineLimit(1)
                        Spacer(minLength: 2)
                        if agent.resetTickets > 0 {
                            TicketPill(count: agent.resetTickets)
                        }
                    }

                    Spacer(minLength: 0)

                    HeroValueTagRow(agent: agent, fontSize: 28)

                    QuotaMeterBar(pct: agent.effectivePct, spent: agent.spent, unlimited: agent.unlimited, height: 5.5)

                    if let left = countdownText(from: now, to: agent.resetDate) {
                        HStack(spacing: 3) {
                            Image(systemName: "arrow.clockwise")
                                .font(.system(size: 9, weight: .semibold))
                            Text(left == "now" ? "Resetting…" : "Resets in \(left)")
                                .font(.system(size: 10.5, weight: .medium))
                                .monospacedDigit()
                        }
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                    } else if !agent.balance.isEmpty {
                        Text("Credits: \(agent.balance)")
                            .font(.system(size: 10.5, weight: .medium))
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                }
            }

            ProviderCardContainer(cornerRadius: 12, paddingH: 10, paddingV: 9) {
                VStack(alignment: .leading, spacing: 6) {
                    let secondaryList = Array(windows.dropFirst().prefix(3))
                    if !secondaryList.isEmpty {
                        Text("WINDOWS & POOLS")
                            .font(.system(size: 9, weight: .bold))
                            .tracking(0.5)
                            .foregroundStyle(.tertiary)
                        ForEach(secondaryList) { win in
                            VStack(alignment: .leading, spacing: 2.5) {
                                HStack(spacing: 4) {
                                    Text(win.shortLabel)
                                        .font(.system(size: 10.5, weight: .medium))
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                        .minimumScaleFactor(0.82)
                                    Spacer(minLength: 2)
                                    if let left = countdownText(from: now, to: win.resetDate, compact: true), left != "now" {
                                        Text(left)
                                            .font(.system(size: 9.5, weight: .medium))
                                            .foregroundStyle(.tertiary)
                                            .monospacedDigit()
                                            .lineLimit(1)
                                            .fixedSize(horizontal: true, vertical: false)
                                    }
                                    Text("\(win.remainingPct)%")
                                        .font(.system(size: 11, weight: .bold, design: .rounded))
                                        .monospacedDigit()
                                        .foregroundStyle(win.tone.textColor(for: colorScheme))
                                        .lineLimit(1)
                                        .fixedSize(horizontal: true, vertical: false)
                                }
                                QuotaMeterBar(pct: win.remainingPct, spent: win.remainingPct == 0, height: 3.5)
                            }
                        }
                    } else if !ready.isEmpty {
                        Text("ALSO READY")
                            .font(.system(size: 9, weight: .bold))
                            .tracking(0.5)
                            .foregroundStyle(.tertiary)
                        ForEach(ready.prefix(3)) { item in
                            HStack(spacing: 6) {
                                ProviderMarkView(provider: item.agentProvider, size: 12)
                                Text(item.shortName)
                                    .font(.system(size: 11.5, weight: .medium))
                                    .lineLimit(1)
                                Spacer(minLength: 2)
                                Text("Ready")
                                    .font(.system(size: 10, weight: .medium))
                                    .foregroundStyle(.secondary)
                            }
                        }
                    } else {
                        Spacer(minLength: 0)
                        Text(agent.windowLabel.isEmpty ? "Active limit" : agent.windowLabel)
                            .font(.system(size: 11.5, weight: .medium))
                            .foregroundStyle(.secondary)
                        Spacer(minLength: 0)
                    }
                    Spacer(minLength: 0)
                }
            }
        }
    }

    /// 2 providers: two spacious side-by-side cards showing both primary & secondary windows.
    private func mediumTwoProviders(_ agents: [WidgetAgent], now: Date) -> some View {
        HStack(spacing: 8) {
            ForEach(agents.prefix(2)) { agent in
                ProviderCardContainer(cornerRadius: 12, paddingH: 9.5, paddingV: 8.5) {
                    VStack(alignment: .leading, spacing: 5) {
                        HStack(spacing: 5) {
                            ProviderIconTile(provider: agent.agentProvider, tileSize: 19)
                            Text(agent.name)
                                .font(.system(size: 12, weight: .semibold))
                                .lineLimit(1)
                                .minimumScaleFactor(0.8)
                            Spacer(minLength: 2)
                            if agent.resetTickets > 0 {
                                TicketPill(count: agent.resetTickets, compact: true)
                            }
                        }

                        mediumTwoProviderHeroRow(agent, now: now)

                        QuotaMeterBar(pct: agent.effectivePct, spent: agent.spent, unlimited: agent.unlimited, height: 4.5)

                        Spacer(minLength: 1)

                        if let secWindow = agent.resolvedWindows.dropFirst().first {
                            VStack(alignment: .leading, spacing: 2.5) {
                                HStack(spacing: 4) {
                                    Text(secWindow.shortLabel)
                                        .font(.system(size: 9.5, weight: .medium))
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                        .minimumScaleFactor(0.82)
                                    Spacer(minLength: 2)
                                    Text("\(secWindow.remainingPct)%")
                                        .font(.system(size: 10, weight: .semibold, design: .rounded))
                                        .monospacedDigit()
                                        .foregroundStyle(secWindow.tone.textColor(for: colorScheme))
                                        .lineLimit(1)
                                        .fixedSize(horizontal: true, vertical: false)
                                }
                                QuotaMeterBar(pct: secWindow.remainingPct, spent: secWindow.remainingPct == 0, height: 3)
                            }
                        } else if !agent.balance.isEmpty {
                            Text("Credits · \(agent.balance)")
                                .font(.system(size: 9.5, weight: .medium))
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                        }
                    }
                }
            }
        }
    }

    private func mediumTwoProviderHeroRow(_ agent: WidgetAgent, now: Date) -> some View {
        let fullLeft = countdownText(from: now, to: agent.resetDate)
        let compactLeft = countdownText(from: now, to: agent.resetDate, compact: true)

        return ViewThatFits(in: .horizontal) {
            mediumTwoProviderHeroCandidate(agent, valueSize: 21, countdownSize: 10, tagGap: 4, left: fullLeft)
            mediumTwoProviderHeroCandidate(agent, valueSize: 19.5, countdownSize: 9.5, tagGap: 3.5, left: fullLeft)
            mediumTwoProviderHeroCandidate(agent, valueSize: 19.5, countdownSize: 9.5, tagGap: 3.5, left: compactLeft)

            // Fallback: keep the hero value legible even for unusually long custom tags or balances.
            HStack(alignment: .firstTextBaseline, spacing: 3) {
                Text(agent.valueText)
                    .font(.system(size: 19.5, weight: .bold, design: .rounded))
                    .monospacedDigit()
                    .foregroundStyle(agent.tone.textColor(for: colorScheme))
                    .lineLimit(1)
                    .minimumScaleFactor(0.72)
                    .layoutPriority(2)
                    .widgetAccentable()
                WindowTagPill(text: agent.primaryDurationTag)
                    .layoutPriority(1)
                Spacer(minLength: 2)
                if let left = compactLeft {
                    Text(left == "now" ? "now" : left)
                        .font(.system(size: 9.5, weight: .medium))
                        .foregroundStyle(.secondary)
                        .monospacedDigit()
                        .lineLimit(1)
                        .minimumScaleFactor(0.8)
                }
            }
        }
        .frame(minHeight: 25, alignment: .bottomLeading)
    }

    private func mediumTwoProviderHeroCandidate(
        _ agent: WidgetAgent,
        valueSize: CGFloat,
        countdownSize: CGFloat,
        tagGap: CGFloat,
        left: String?
    ) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 0) {
            HStack(alignment: .firstTextBaseline, spacing: tagGap) {
                Text(agent.valueText)
                    .font(.system(size: valueSize, weight: .bold, design: .rounded))
                    .monospacedDigit()
                    .foregroundStyle(agent.tone.textColor(for: colorScheme))
                    .lineLimit(1)
                    .fixedSize(horizontal: true, vertical: false)
                    .widgetAccentable()
                WindowTagPill(text: agent.primaryDurationTag)
                    .fixedSize(horizontal: true, vertical: false)
            }
            Spacer(minLength: 3)
            if let left {
                Text(left == "now" ? "now" : left)
                    .font(.system(size: countdownSize, weight: .medium))
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
                    .lineLimit(1)
                    .fixedSize(horizontal: true, vertical: false)
            }
        }
    }

    /// 3 providers: three balanced vertical provider cards with icon, hero %, bar, reset, and secondary metric.
    private func mediumThreeProviders(_ agents: [WidgetAgent], now: Date) -> some View {
        HStack(spacing: 7) {
            ForEach(agents.prefix(3)) { agent in
                ProviderCardContainer(cornerRadius: 12, paddingH: 8, paddingV: 7.5) {
                    VStack(alignment: .leading, spacing: 4) {
                        HStack(spacing: 0) {
                            HStack(spacing: 3.5) {
                                ProviderMarkView(provider: agent.agentProvider, size: 12)
                                Text(agent.compactCardName)
                                    .font(.system(size: 11, weight: .semibold))
                                    .lineLimit(1)
                                    .minimumScaleFactor(0.72)
                            }
                            Spacer(minLength: 2)
                            if agent.resetTickets > 0 {
                                TicketPill(count: agent.resetTickets, compact: true)
                            }
                        }

                        Spacer(minLength: 0)

                        HStack(alignment: .firstTextBaseline, spacing: 0) {
                            Text(agent.valueText)
                                .font(.system(size: 20, weight: .bold, design: .rounded))
                                .monospacedDigit()
                                .foregroundStyle(agent.tone.textColor(for: colorScheme))
                                .lineLimit(1)
                                .minimumScaleFactor(0.72)
                                .layoutPriority(2)
                                .widgetAccentable()
                            Spacer(minLength: 2)
                            if !agent.primaryDurationTag.isEmpty, agent.primaryDurationTag.count <= 4 {
                                Text(agent.primaryDurationTag)
                                    .font(.system(size: 9, weight: .semibold, design: .rounded))
                                    .foregroundStyle(.tertiary)
                                    .lineLimit(1)
                                    .fixedSize(horizontal: true, vertical: false)
                                    .layoutPriority(1)
                            }
                        }

                        QuotaMeterBar(pct: agent.effectivePct, spent: agent.spent, unlimited: agent.unlimited, height: 4.5)

                        if let left = countdownText(from: now, to: agent.resetDate) {
                            HStack(spacing: 2.5) {
                                Image(systemName: "arrow.clockwise")
                                    .font(.system(size: 8, weight: .semibold))
                                Text(left == "now" ? "Resetting" : left)
                                    .font(.system(size: 9.5, weight: .medium))
                                    .monospacedDigit()
                                    .minimumScaleFactor(0.85)
                            }
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                        } else {
                            Text(agent.primaryDurationTag)
                                .font(.system(size: 9.5, weight: .medium))
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                        }

                        Spacer(minLength: 0)

                        HStack(spacing: 3) {
                            if let sec = agent.resolvedWindows.dropFirst().first {
                                let secTag = durationOnlyTag(mins: sec.windowMins, label: sec.shortLabel) ?? sec.shortLabel
                                Text(secTag)
                                    .font(.system(size: 9.5, weight: .medium))
                                    .foregroundStyle(.tertiary)
                                    .lineLimit(1)
                                    .minimumScaleFactor(0.85)
                                Spacer(minLength: 2)
                                Text("\(sec.remainingPct)%")
                                    .font(.system(size: 9.5, weight: .semibold, design: .rounded))
                                    .monospacedDigit()
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                                    .fixedSize(horizontal: true, vertical: false)
                            }
                        }
                        .frame(minHeight: 12)
                    }
                }
            }
        }
    }

    /// 4+ providers: crisp 2x2 grid of compact provider cards.
    private func mediumGridProviders(_ agents: [WidgetAgent], now: Date) -> some View {
        let topRow = Array(agents.prefix(2))
        let bottomRow = Array(agents.dropFirst(2).prefix(2))
        return VStack(spacing: 6) {
            HStack(spacing: 7) {
                ForEach(topRow) { agent in
                    mediumCompactCell(agent, now: now)
                }
            }
            HStack(spacing: 7) {
                ForEach(bottomRow) { agent in
                    mediumCompactCell(agent, now: now)
                }
            }
        }
    }

    private func mediumCompactCell(_ agent: WidgetAgent, now: Date) -> some View {
        ProviderCardContainer(cornerRadius: 10, paddingH: 8.5, paddingV: 6) {
            VStack(alignment: .leading, spacing: 3.5) {
                HStack(spacing: 4.5) {
                    ProviderMarkView(provider: agent.agentProvider, size: 12)
                    Text(agent.shortName)
                        .font(.system(size: 11, weight: .semibold))
                        .lineLimit(1)
                        .minimumScaleFactor(0.8)
                    Spacer(minLength: 2)
                    Text(agent.valueText)
                        .font(.system(size: 12, weight: .bold, design: .rounded))
                        .monospacedDigit()
                        .foregroundStyle(agent.tone.textColor(for: colorScheme))
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                        .widgetAccentable()
                }
                QuotaMeterBar(pct: agent.effectivePct, spent: agent.spent, unlimited: agent.unlimited, height: 3.5)
                HStack(spacing: 4) {
                    if let left = countdownText(from: now, to: agent.resetDate, compact: true) {
                        Text("\(agent.primaryDurationTag) · \(left)")
                            .font(.system(size: 9.5, weight: .medium))
                            .foregroundStyle(.secondary)
                            .monospacedDigit()
                            .lineLimit(1)
                            .minimumScaleFactor(0.85)
                    } else {
                        Text(agent.primaryDurationTag)
                            .font(.system(size: 9.5, weight: .medium))
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                    Spacer(minLength: 2)
                    if let sec = agent.secondaryPct, !agent.secondaryDurationTag.isEmpty {
                        Text("\(agent.secondaryDurationTag) \(sec)%")
                            .font(.system(size: 9.5, weight: .semibold, design: .rounded))
                            .monospacedDigit()
                            .foregroundStyle(.tertiary)
                            .lineLimit(1)
                            .fixedSize(horizontal: true, vertical: false)
                    }
                }
            }
        }
    }
}

// MARK: - Large Home Screen Widget (.systemLarge)

struct LargeQuotaView: View {
    @Environment(\.colorScheme) private var colorScheme
    let entry: QuotaEntry

    var body: some View {
        if let snap = entry.snapshot, !snap.agents.isEmpty {
            let visible = Array(snap.agents.prefix(4))
            let compactCards = visible.count >= 4
            let maxWindowsPerCard = visible.count <= 2 ? 3 : 2

            VStack(alignment: .leading, spacing: 7) {
                largeHeader(snap)

                VStack(spacing: compactCards ? 6.5 : 7) {
                    ForEach(visible) { agent in
                        largeProviderCard(
                            agent,
                            now: entry.date,
                            maxWindows: maxWindowsPerCard,
                            sideBySideWindows: compactCards
                        )
                    }
                }

                Spacer(minLength: 0)

                largeFooter(snap, shownCount: visible.count, now: entry.date)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else if let snap = entry.snapshot, !snap.readyProviders.isEmpty {
            ReadyProvidersView(snapshot: snap, compact: false)
        } else {
            EmptyQuotaView(theme: entry.snapshot?.iconTheme ?? .glacier)
        }
    }

    private func largeHeader(_ snap: QuotaSnapshot) -> some View {
        HStack(spacing: 8) {
            IcebowBadgeView(theme: snap.iconTheme, size: 24)
            VStack(alignment: .leading, spacing: 1) {
                Text(snap.hostName)
                    .font(.system(size: 13.5, weight: .semibold))
                    .lineLimit(1)
                let totalProviders = snap.agents.count + snap.readyProviders.count
                let providerWord = totalProviders == 1 ? "provider" : "providers"
                let ago = updatedAgoText(from: entry.date, updatedMs: snap.updatedMs)
                Text(ago.isEmpty ? "\(totalProviders) \(providerWord)" : "\(totalProviders) \(providerWord) · \(ago)")
                    .font(.system(size: 10.5, weight: .medium))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 6)
            if !snap.connected || snap.waitingSessions > 0 || snap.activeSessions > 0 {
                SessionStatusPill(snapshot: snap)
            }
        }
    }

    private func largeProviderCard(
        _ agent: WidgetAgent,
        now: Date,
        maxWindows: Int,
        sideBySideWindows: Bool
    ) -> some View {
        let windows = Array(agent.resolvedWindows.prefix(maxWindows))
        let altPool = agent.alternatePoolWindow
        let altPoolHidden = altPool.map { alt in !windows.contains(where: { $0.id == alt.id }) } ?? false

        return ProviderCardContainer(
            cornerRadius: 12,
            paddingH: 10.5,
            paddingV: sideBySideWindows ? 6.5 : 7.5,
            expandHeight: false
        ) {
            VStack(alignment: .leading, spacing: sideBySideWindows ? 5 : 5.5) {
                HStack(spacing: 6) {
                    ProviderIconTile(provider: agent.agentProvider, tileSize: sideBySideWindows ? 18 : 19)
                    Text(agent.name)
                        .font(.system(size: sideBySideWindows ? 12 : 12.5, weight: .semibold))
                        .lineLimit(1)
                        .minimumScaleFactor(0.85)
                    Spacer(minLength: 4)
                    if altPoolHidden, let alt = altPool {
                        WindowTagPill(text: "\(alt.pool) \(alt.remainingPct)%")
                            .fixedSize(horizontal: true, vertical: false)
                    }
                    if agent.resetTickets > 0 {
                        TicketPill(count: agent.resetTickets, verbose: !sideBySideWindows)
                    }
                    if agent.unlimited {
                        WindowTagPill(text: "Unlimited")
                            .fixedSize(horizontal: true, vertical: false)
                    } else if !agent.balance.isEmpty {
                        WindowTagPill(text: agent.balance)
                            .fixedSize(horizontal: true, vertical: false)
                    }
                }

                if windows.isEmpty {
                    HStack {
                        Text(agent.valueText)
                            .font(.system(size: 14, weight: .bold, design: .rounded))
                            .foregroundStyle(agent.tone.textColor(for: colorScheme))
                        Spacer()
                    }
                } else if sideBySideWindows && windows.count >= 2 {
                    HStack(spacing: 8) {
                        compactWindowColumn(windows[0], now: now)
                        Rectangle()
                            .fill(Color.secondary.opacity(0.20))
                            .frame(width: 0.5, height: 18)
                        compactWindowColumn(windows[1], now: now)
                    }
                } else {
                    VStack(spacing: 5) {
                        ForEach(windows) { win in
                            fullWindowRow(win, now: now)
                        }
                    }
                }
            }
        }
    }

    private func fullWindowRow(_ win: WidgetWindow, now: Date) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text(win.label.isEmpty ? win.shortLabel : win.label)
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .minimumScaleFactor(0.85)
                Spacer(minLength: 4)
                if let left = countdownText(from: now, to: win.resetDate) {
                    Text(left == "now" ? "Resetting…" : "Resets in \(left)")
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(.tertiary)
                        .monospacedDigit()
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                }
                Text("\(win.remainingPct)%")
                    .font(.system(size: 11.5, weight: .bold, design: .rounded))
                    .monospacedDigit()
                    .foregroundStyle(win.tone.textColor(for: colorScheme))
                    .lineLimit(1)
                    .fixedSize(horizontal: true, vertical: false)
                    .widgetAccentable()
            }
            QuotaMeterBar(pct: win.remainingPct, spent: win.remainingPct == 0, height: 4)
        }
    }

    private func compactWindowColumn(_ win: WidgetWindow, now: Date) -> some View {
        VStack(alignment: .leading, spacing: 2.5) {
            HStack(spacing: 3) {
                Text(win.shortLabel)
                    .font(.system(size: 10, weight: .medium))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
                Spacer(minLength: 2)
                if let left = countdownText(from: now, to: win.resetDate, compact: true), left != "now" {
                    Text(left)
                        .font(.system(size: 9.5, weight: .medium))
                        .foregroundStyle(.tertiary)
                        .monospacedDigit()
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                }
                Text("\(win.remainingPct)%")
                    .font(.system(size: 10.5, weight: .bold, design: .rounded))
                    .monospacedDigit()
                    .foregroundStyle(win.tone.textColor(for: colorScheme))
                    .lineLimit(1)
                    .fixedSize(horizontal: true, vertical: false)
                    .widgetAccentable()
            }
            QuotaMeterBar(pct: win.remainingPct, spent: win.remainingPct == 0, height: 3.5)
        }
        .frame(maxWidth: .infinity)
    }

    private func largeFooter(_ snap: QuotaSnapshot, shownCount: Int, now: Date) -> some View {
        HStack(spacing: 6) {
            if !snap.readyProviders.isEmpty {
                Text("Ready:")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(.tertiary)
                ForEach(snap.readyProviders.prefix(3)) { item in
                    HStack(spacing: 3.5) {
                        ProviderMarkView(provider: item.agentProvider, size: 10.5)
                        Text(item.shortName)
                            .font(.system(size: 10, weight: .medium))
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                    .padding(.horizontal, 5.5)
                    .padding(.vertical, 2)
                    .background(
                        Capsule()
                            .fill(WidgetSurface.pillFill(for: colorScheme, renderingMode: .fullColor))
                    )
                }
                Spacer(minLength: 2)
            } else if let (agent, resetDate) = soonestReset(snap.agents, now: now),
                      let left = countdownText(from: now, to: resetDate)
            {
                Image(systemName: "arrow.clockwise")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(.secondary)
                Text(left == "now" ? "\(agent.shortName) resetting now" : "Next reset · \(agent.shortName) in \(left)")
                    .font(.system(size: 10.5, weight: .medium))
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
                    .lineLimit(1)
                Spacer(minLength: 2)
            } else {
                Spacer(minLength: 0)
            }

            if snap.agents.count > shownCount {
                Text("+\(snap.agents.count - shownCount) more")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(.tertiary)
            }
        }
    }
}

// MARK: - Lock Screen Widgets (.accessoryCircular, .accessoryRectangular, .accessoryInline)

struct CircularQuotaView: View {
    let entry: QuotaEntry

    var body: some View {
        let agent = entry.snapshot.flatMap { bindingAgent($0.agents) }
        let rawPct = agent?.effectivePct ?? (agent?.unlimited == true ? 100 : 0)
        let pct = min(100.0, max(0.0, Double(rawPct)))
        Gauge(value: pct, in: 0 ... 100) {
            if let agent {
                ProviderMarkView(provider: agent.agentProvider, size: 10, monochrome: true)
            } else {
                IcebowGlyphView(agentColor: .primary, bowColor: .primary.opacity(0.6))
                    .frame(width: 12, height: 9)
            }
        } currentValueLabel: {
            Text(agent?.valueText ?? "—")
                .font(.system(size: 15, weight: .bold, design: .rounded))
                .monospacedDigit()
                .minimumScaleFactor(0.75)
        }
        .gaugeStyle(.accessoryCircular)
    }
}

struct RectangularQuotaView: View {
    let entry: QuotaEntry

    var body: some View {
        if let snap = entry.snapshot, !snap.agents.isEmpty {
            let showThree = snap.agents.count >= 3
            let visible = Array(snap.agents.prefix(showThree ? 3 : 2))
            VStack(alignment: .leading, spacing: showThree ? 1.5 : 3) {
                HStack(spacing: 4) {
                    IcebowGlyphView(agentColor: .primary, bowColor: .primary.opacity(0.55))
                        .frame(width: 12, height: 9)
                    Text(snap.hostName.uppercased())
                        .font(.system(size: 9.5, weight: .bold))
                        .tracking(0.4)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                    Spacer(minLength: 2)
                }

                ForEach(visible) { agent in
                    VStack(alignment: .leading, spacing: 2) {
                        HStack(spacing: 4) {
                            ProviderMarkView(provider: agent.agentProvider, size: 10, monochrome: true)
                            Text(agent.shortName)
                                .font(.system(size: showThree ? 11 : 12, weight: .semibold))
                                .lineLimit(1)
                                .minimumScaleFactor(0.82)
                            Spacer(minLength: 3)
                            Text(agent.valueText)
                                .font(.system(size: showThree ? 11 : 12, weight: .bold, design: .rounded))
                                .monospacedDigit()
                                .lineLimit(1)
                                .fixedSize(horizontal: true, vertical: false)
                            if let left = countdownText(from: entry.date, to: agent.resetDate, compact: true),
                               left != "now"
                            {
                                Text("· \(left)")
                                    .font(.system(size: 10, weight: .medium))
                                    .foregroundStyle(.secondary)
                                    .monospacedDigit()
                                    .lineLimit(1)
                                    .fixedSize(horizontal: true, vertical: false)
                            }
                        }
                        if !showThree {
                            QuotaMeterBar(pct: agent.effectivePct, spent: agent.spent, unlimited: agent.unlimited, height: 2.5)
                        }
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        } else {
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 4) {
                    IcebowGlyphView(agentColor: .primary, bowColor: .primary.opacity(0.55))
                        .frame(width: 12, height: 9)
                    Text("ICEBOW")
                        .font(.system(size: 9.5, weight: .bold))
                        .tracking(0.4)
                        .foregroundStyle(.secondary)
                }
                Text("Open Icebow to sync")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

struct InlineQuotaView: View {
    let entry: QuotaEntry

    var body: some View {
        if let snap = entry.snapshot, !snap.agents.isEmpty {
            let sorted = snap.agents.sorted { ($0.effectivePct ?? 101) < ($1.effectivePct ?? 101) }
            if let tightest = sorted.first, (tightest.spent || (tightest.effectivePct ?? 100) <= 25) {
                let suffix = countdownText(from: entry.date, to: tightest.resetDate, compact: true)
                    .map { $0 == "now" ? " · resetting" : " · \($0)" } ?? ""
                Text("\(tightest.shortName) \(tightest.valueText)\(suffix)")
            } else {
                let summary = sorted.prefix(2)
                    .map { "\($0.shortName) \($0.valueText)" }
                    .joined(separator: " · ")
                Text(summary)
            }
        } else {
            Text("Icebow")
        }
    }
}

// MARK: - Empty & Ready-Only States

struct ReadyProvidersView: View {
    let snapshot: QuotaSnapshot
    let compact: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                IcebowBadgeView(theme: snapshot.iconTheme, size: 19)
                Text(snapshot.hostName)
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                Spacer(minLength: 4)
                if !snapshot.connected || snapshot.waitingSessions > 0 || snapshot.activeSessions > 0 {
                    SessionStatusPill(snapshot: snapshot)
                }
            }

            Spacer(minLength: 2)

            VStack(alignment: .leading, spacing: 5) {
                ForEach(snapshot.readyProviders.prefix(compact ? 3 : 4)) { item in
                    HStack(spacing: 6) {
                        ProviderIconTile(provider: item.agentProvider, tileSize: 18)
                        Text(item.name)
                            .font(.system(size: 12, weight: .semibold))
                            .lineLimit(1)
                        Spacer(minLength: 4)
                        Text("Ready")
                            .font(.system(size: 10.5, weight: .medium))
                            .foregroundStyle(.secondary)
                    }
                }
            }

            Spacer(minLength: 0)

            Text("No active quota limits reported")
                .font(.system(size: 10, weight: .medium))
                .foregroundStyle(.tertiary)
                .lineLimit(1)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }
}

struct EmptyQuotaView: View {
    var theme: IcebowTheme = .glacier

    var body: some View {
        VStack(alignment: .leading, spacing: 7) {
            IcebowBadgeView(theme: theme, size: 24)
            Spacer(minLength: 4)
            Text("Icebow")
                .font(.system(size: 14, weight: .semibold))
            Text("Open Icebow to sync provider quotas from your computer.")
                .font(.system(size: 11))
                .foregroundStyle(.secondary)
                .lineLimit(3)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }
}

// MARK: - Root Widget & Bundle

struct QuotaWidgetView: View {
    @Environment(\.widgetFamily) private var family
    let entry: QuotaEntry

    var body: some View {
        Group {
            switch family {
            case .systemMedium:
                MediumQuotaView(entry: entry)
            case .systemLarge:
                LargeQuotaView(entry: entry)
            case .accessoryCircular:
                CircularQuotaView(entry: entry)
            case .accessoryRectangular:
                RectangularQuotaView(entry: entry)
            case .accessoryInline:
                InlineQuotaView(entry: entry)
            default:
                SmallQuotaView(entry: entry)
            }
        }
        .widgetURL(quotaDeepLink)
    }
}

struct IcebowQuotaWidget: Widget {
    let kind = "IcebowQuotaWidget"

    var body: some WidgetConfiguration {
        StaticConfiguration(kind: kind, provider: QuotaProvider()) { entry in
            if #available(iOSApplicationExtension 17.0, *) {
                QuotaWidgetView(entry: entry)
                    .containerBackground(for: .widget) {
                        WidgetCanvasBackground()
                    }
            } else {
                QuotaWidgetView(entry: entry)
                    .padding()
                    .background(WidgetCanvasBackground())
            }
        }
        .configurationDisplayName("Icebow Providers")
        .description("Live remaining quota, reset countdowns, and session status across your coding providers.")
        .supportedFamilies([
            .systemSmall,
            .systemMedium,
            .systemLarge,
            .accessoryCircular,
            .accessoryRectangular,
            .accessoryInline,
        ])
    }
}

@main
struct IcebowWidgetsBundle: WidgetBundle {
    var body: some Widget {
        IcebowQuotaWidget()
    }
}

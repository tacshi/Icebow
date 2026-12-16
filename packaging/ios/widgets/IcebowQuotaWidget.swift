// Icebow's iOS Quota Widget extension. Reads the compact JSON snapshot Icebow writes into the
// shared App Group (`group.dev.icebow.app/quota.json`) and renders Home Screen (Small,
// Medium) and Lock Screen (Circular, Rectangular) widgets with live offline reset countdowns.

import Foundation
import SwiftUI
import WidgetKit

private let appGroupID = "group.dev.icebow.app"
private let snapshotFile = "quota.json"
private let quotaDeepLink = URL(string: "icebow1://quota")!

struct QuotaSnapshot: Codable, Equatable {
    let hostName: String
    let updatedMs: UInt64
    let agents: [WidgetAgent]

    enum CodingKeys: String, CodingKey {
        case hostName = "host_name"
        case updatedMs = "updated_ms"
        case agents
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
            updatedMs: now,
            agents: [
                WidgetAgent(
                    id: "claude",
                    name: "Claude Code",
                    shortName: "Claude",
                    remainingPct: 72,
                    resetsAtMs: now + 2 * 3_600_000 + 14 * 60_000,
                    spent: false,
                    unlimited: false,
                    balance: "",
                    windowLabel: "5-hour",
                    secondaryPct: 64,
                    secondaryLabel: "Weekly"
                ),
                WidgetAgent(
                    id: "codex",
                    name: "Codex",
                    shortName: "Codex",
                    remainingPct: 18,
                    resetsAtMs: now + 42 * 60_000,
                    spent: false,
                    unlimited: false,
                    balance: "",
                    windowLabel: "5-hour",
                    secondaryPct: 81,
                    secondaryLabel: "Weekly"
                ),
                WidgetAgent(
                    id: "antigravity",
                    name: "Antigravity",
                    shortName: "Antigravity",
                    remainingPct: 94,
                    resetsAtMs: now + 4 * 3_600_000 + 5 * 60_000,
                    spent: false,
                    unlimited: false,
                    balance: "",
                    windowLabel: "5-hour",
                    secondaryPct: nil,
                    secondaryLabel: ""
                ),
            ]
        )
    }
}

struct WidgetAgent: Codable, Equatable, Identifiable {
    let id: String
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

    enum CodingKeys: String, CodingKey {
        case id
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
}

enum QuotaTone {
    case healthy
    case low
    case spent
    case unlimited

    var barColor: Color {
        switch self {
        case .healthy: return Color(red: 0.055, green: 0.486, blue: 0.420)
        case .low: return Color(red: 0.937, green: 0.773, blue: 0.180)
        case .spent: return Color(red: 0.706, green: 0.157, blue: 0.118)
        case .unlimited: return .secondary
        }
    }

    var textColor: Color {
        switch self {
        case .healthy: return .primary
        case .low: return Color(red: 0.76, green: 0.45, blue: 0.0)
        case .spent: return .red
        case .unlimited: return .secondary
        }
    }
}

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
            // Schedule exact timeline refreshes when any agent's quota window resets.
            for agent in snap.agents {
                if let reset = agent.resetDate, reset > now, reset < now.addingTimeInterval(6 * 3600) {
                    dates.append(reset)
                }
            }
        }

        let uniqueDates = Array(Set(dates)).sorted()
        let entries = uniqueDates.map { QuotaEntry(date: $0, snapshot: snap) }
        let nextRefresh = now.addingTimeInterval(15 * 60)
        completion(Timeline(entries: entries, policy: .after(nextRefresh)))
    }
}

// MARK: - Formatting helpers

private func countdownText(from now: Date, to target: Date?) -> String? {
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
        return remHours > 0 ? "\(days)d \(remHours)h" : "\(days)d"
    }
    if hours > 0 {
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

private func worstTone(_ agents: [WidgetAgent]) -> QuotaTone {
    if agents.contains(where: { $0.tone == .spent }) { return .spent }
    if agents.contains(where: { $0.tone == .low }) { return .low }
    return .healthy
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

// MARK: - Views

struct HeldMomentMark: View {
    let dotColor: Color

    var body: some View {
        ZStack(alignment: .topLeading) {
            RoundedRectangle(cornerRadius: 1.5, style: .continuous)
                .fill(Color.primary)
                .frame(width: 14, height: 2.8)
                .offset(x: 0, y: 7.2)
            Circle()
                .fill(dotColor)
                .frame(width: 4.8, height: 4.8)
                .offset(x: 8.2, y: 0.4)
        }
        .frame(width: 15, height: 11)
    }
}

struct QuotaProgressBar: View {
    let pct: Int?
    let tone: QuotaTone
    let height: CGFloat

    var body: some View {
        let fraction = CGFloat(max(0, min(100, pct ?? 100))) / 100.0
        GeometryReader { geo in
            ZStack(alignment: .leading) {
                Capsule()
                    .fill(Color.secondary.opacity(0.18))
                Capsule()
                    .fill(tone.barColor)
                    .frame(width: max(fraction > 0 ? height : 0, geo.size.width * fraction))
            }
        }
        .frame(height: height)
    }
}

struct SmallQuotaView: View {
    let entry: QuotaEntry

    var body: some View {
        if let snap = entry.snapshot, !snap.agents.isEmpty {
            let visible = Array(snap.agents.prefix(3))
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 6) {
                    HeldMomentMark(dotColor: worstTone(visible).barColor)
                    Text(snap.hostName)
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }

                Spacer(minLength: 2)

                VStack(alignment: .leading, spacing: 7) {
                    ForEach(visible) { agent in
                        VStack(alignment: .leading, spacing: 3) {
                            HStack(alignment: .firstTextBaseline) {
                                Text(agent.shortName)
                                    .font(.caption.weight(.semibold))
                                    .lineLimit(1)
                                Spacer(minLength: 4)
                                Text(agent.valueText)
                                    .font(.caption.monospacedDigit().weight(.semibold))
                                    .foregroundStyle(agent.tone.textColor)
                            }
                            QuotaProgressBar(pct: agent.effectivePct, tone: agent.tone, height: 3.5)
                            if visible.count == 1, !agent.windowLabel.isEmpty {
                                Text(agent.windowLabel)
                                    .font(.caption2)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                            }
                        }
                    }
                }

                Spacer(minLength: 2)

                if let (agent, resetDate) = soonestReset(visible, now: entry.date),
                   let left = countdownText(from: entry.date, to: resetDate)
                {
                    // One agent needs no name; several name the one whose limit comes back first.
                    let phrase = left == "now"
                        ? "Resetting…"
                        : visible.count == 1 ? "Resets in \(left)" : "\(agent.shortName) back in \(left)"
                    Text(phrase)
                        .minimumScaleFactor(0.85)
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                } else {
                    Text(updatedAgoText(from: entry.date, updatedMs: snap.updatedMs))
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else {
            EmptyQuotaView()
        }
    }
}

struct MediumQuotaView: View {
    let entry: QuotaEntry

    var body: some View {
        if let snap = entry.snapshot, !snap.agents.isEmpty {
            let visible = Array(snap.agents.prefix(3))
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 6) {
                    HeldMomentMark(dotColor: worstTone(visible).barColor)
                    Text("Quota · \(snap.hostName)")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                    Spacer(minLength: 6)
                    Text(updatedAgoText(from: entry.date, updatedMs: snap.updatedMs))
                        .font(.caption2)
                        .foregroundStyle(.tertiary)
                }

                Spacer(minLength: 0)

                VStack(alignment: .leading, spacing: 9) {
                    ForEach(visible) { agent in
                        VStack(alignment: .leading, spacing: 4) {
                            HStack(alignment: .firstTextBaseline, spacing: 6) {
                                Text(agent.name)
                                    .font(.subheadline.weight(.semibold))
                                    .lineLimit(1)
                                Spacer(minLength: 6)
                                HStack(spacing: 4) {
                                    Text(agent.valueText)
                                        .font(.subheadline.monospacedDigit().weight(.semibold))
                                        .foregroundStyle(agent.tone.textColor)
                                    if let left = countdownText(from: entry.date, to: agent.resetDate) {
                                        Text(left == "now" ? "· resetting" : "· resets in \(left)")
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                            .lineLimit(1)
                                    }
                                }
                            }
                            QuotaProgressBar(pct: agent.effectivePct, tone: agent.tone, height: 4.5)
                            if visible.count <= 2 {
                                MediumLimitsLine(agent: agent)
                            }
                        }
                    }
                }

                Spacer(minLength: 0)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else {
            EmptyQuotaView()
        }
    }
}

/// Names the limit a Medium row shows and, beside it, the next tightest one.
struct MediumLimitsLine: View {
    let agent: WidgetAgent

    var body: some View {
        HStack(spacing: 6) {
            Text(agent.windowLabel)
                .lineLimit(1)
            Spacer(minLength: 6)
            if let pct = agent.secondaryPct, !agent.secondaryLabel.isEmpty {
                Text("\(agent.secondaryLabel) \(pct)%")
                    .monospacedDigit()
                    .lineLimit(1)
            }
        }
        .font(.caption2)
        .foregroundStyle(.secondary)
    }
}

struct CircularQuotaView: View {
    let entry: QuotaEntry

    var body: some View {
        let agent = entry.snapshot.flatMap { bindingAgent($0.agents) }
        let rawPct = agent?.effectivePct ?? (agent?.unlimited == true ? 100 : 0)
        let pct = min(100.0, max(0.0, Double(rawPct)))
        Gauge(value: pct, in: 0 ... 100) {
            Text(agent?.shortName.prefix(3) ?? "Alt")
        } currentValueLabel: {
            Text(agent?.valueText ?? "—")
                .font(.system(.body, design: .rounded).monospacedDigit().weight(.bold))
        }
        .gaugeStyle(.accessoryCircular)
    }
}

struct RectangularQuotaView: View {
    let entry: QuotaEntry

    var body: some View {
        if let snap = entry.snapshot, !snap.agents.isEmpty {
            let visible = Array(snap.agents.prefix(2))
            VStack(alignment: .leading, spacing: 2) {
                Text("ICEBOW QUOTA")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(.secondary)
                ForEach(visible) { agent in
                    HStack(spacing: 4) {
                        Text(agent.shortName)
                            .font(.caption.weight(.semibold))
                            .lineLimit(1)
                        Spacer(minLength: 4)
                        Text(agent.valueText)
                            .font(.caption.monospacedDigit().weight(.semibold))
                        if let left = countdownText(from: entry.date, to: agent.resetDate), left != "now" {
                            Text("· \(left)")
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                        }
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        } else {
            VStack(alignment: .leading, spacing: 2) {
                Text("ICEBOW QUOTA")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(.secondary)
                Text("Open Icebow to sync")
                    .font(.caption)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

struct EmptyQuotaView: View {
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HeldMomentMark(dotColor: .secondary)
            Spacer()
            Text("Agent Quota")
                .font(.subheadline.weight(.semibold))
            Text("Open Icebow to sync remaining quota from your computer.")
                .font(.caption)
                .foregroundStyle(.secondary)
                .lineLimit(3)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }
}

struct QuotaWidgetView: View {
    @Environment(\.widgetFamily) private var family
    let entry: QuotaEntry

    var body: some View {
        Group {
            switch family {
            case .systemMedium:
                MediumQuotaView(entry: entry)
            case .accessoryCircular:
                CircularQuotaView(entry: entry)
            case .accessoryRectangular:
                RectangularQuotaView(entry: entry)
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
                    .containerBackground(.fill.tertiary, for: .widget)
            } else {
                QuotaWidgetView(entry: entry)
                    .padding()
                    .background(Color(.systemBackground))
            }
        }
        .configurationDisplayName("Agent Quota")
        .description("Remaining quota and live reset countdowns for your coding agents.")
        .supportedFamilies([.systemSmall, .systemMedium, .accessoryCircular, .accessoryRectangular])
    }
}

@main
struct IcebowWidgetsBundle: WidgetBundle {
    var body: some Widget {
        IcebowQuotaWidget()
    }
}

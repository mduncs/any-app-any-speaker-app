import AppKit
import SwiftUI
import AudioRouteClient

enum MonitorTarget: Hashable, Identifiable {
    case route(String), machine(String)
    var key: String { switch self { case .route(let id): "route:" + id; case .machine(let id): "machine:" + id } }
    var id: String { key }
    var routeID: String? { if case .route(let id) = self { id } else { nil } }
    var machineID: String? { if case .machine(let id) = self { id } else { nil } }
}

/// A route's delay over time, or a machine's ping over time (V6). It reads only what the
/// daemon already keeps; it draws one static line, redrawn when a new sample arrives.
struct HistoryCard: View {
    @ObservedObject var store: Store
    let target: MonitorTarget
    var compact = false
    private var route: Route? { store.state.routes.first { $0.id == target.routeID }.map(store.readings.route) }
    private var machine: Machine? { store.state.machine(target.machineID ?? route?.destinationMachineId ?? "") }
    private var points: [HistorySample] { store.histories[target.key] ?? [] }
    var body: some View {
        let color = machineColor(machine)
        VStack(alignment: .leading, spacing: compact ? 6 : 10) {
            HStack(spacing: 7) {
                Circle().fill(color).frame(width: 7, height: 7)
                Text(title).font(.system(size: 12, weight: .semibold)).lineLimit(1)
                Spacer(minLength: 4)
                pin
            }
            HStack(alignment: .firstTextBaseline, spacing: 4) {
                Text(number(current)).font(.system(size: compact ? 17 : 22, weight: .semibold).monospacedDigit())
                Text(target.routeID == nil ? "ms ping" : "ms delay").font(.system(size: 11)).foregroundStyle(Ink.secondary)
                Spacer(minLength: 6)
                if let route {
                    VStack(alignment: .trailing, spacing: 1) {
                        Text("Jitter \(delayWords(points.last?.jitterMs ?? route.stats.jitterMs))")
                        if !compact { Text(gaps) }
                    }.font(.system(size: 10.5).monospacedDigit()).foregroundStyle(Ink.secondary)
                } else if let machine {
                    Text(SurfaceFacts.networkLabel(machine.network)).font(.system(size: 10.5)).foregroundStyle(Ink.secondary)
                }
            }
            graph(color: color)
            if let route, !compact { breakdown(route) }
            Text(footer).font(.system(size: 10.5)).foregroundStyle(Ink.tertiary).lineLimit(1)
        }
        .padding(compact ? 10 : 12)
        .background(Ink.card, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(Color.white.opacity(0.11), lineWidth: 0.5))
        .foregroundStyle(Ink.primary)
        .transaction { $0.animation = nil }
    }
    private var title: String {
        if let route { return "\(store.state.sourceName(route)) → \(displayName(machine))" }
        return displayName(machine)
    }
    private var current: Double? {
        if target.routeID != nil { return points.last?.delayMs ?? route?.stats.delayMs }
        return points.last?.rttMs ?? store.readings.machineRTT[machine?.id ?? ""]
    }
    private func number(_ value: Double?) -> String {
        guard let value, value.isFinite else { return "—" }
        return value < 10 ? String(format: "%.1f", value) : String(format: "%.0f", value)
    }
    private var gaps: String {
        let values = points.compactMap(\.dropouts)
        return values.isEmpty ? "Gaps not measured" : "\(values.reduce(0, +)) \(values.reduce(0, +) == 1 ? "gap" : "gaps")"
    }
    private var span: String {
        guard let first = points.first?.tMs, let last = points.last?.tMs, last > first else { return "" }
        let seconds = Int((last - first) / 1000) + 1
        return seconds >= 120 ? "last \(seconds / 60) min" : "last \(seconds) s"
    }
    private var footer: String {
        if target.routeID != nil {
            let lost = points.compactMap(\.lost), late = points.compactMap(\.late)
            let counts = lost.isEmpty ? "Loss not measured" : "\(lost.reduce(0, +)) lost · \(late.reduce(0, +)) late"
            return [compact ? gaps : counts, span].filter { !$0.isEmpty }.joined(separator: " · ")
        }
        return ["Network round trip", span].filter { !$0.isEmpty }.joined(separator: " · ")
    }
    private var pin: some View {
        let pinned = store.watching.contains(target)
        return Button { store.pin(target) } label: {
            Image(systemName: pinned ? "pin.fill" : "pin").font(.system(size: 10.5))
                .foregroundStyle(pinned ? Ink.primary : Ink.secondary).frame(width: 18, height: 18).contentShape(Rectangle())
        }.buttonStyle(.plain).disabled(!pinned && store.watching.count >= 4)
            .help(pinned ? "Stop watching" : store.watching.count >= 4 ? "Watching is full (4)" : "Keep watching this")
            .accessibilityLabel(pinned ? "Stop watching" : "Keep watching this")
    }
    @ViewBuilder private func graph(color: Color) -> some View {
        let values = points.compactMap { target.routeID == nil ? $0.rttMs : $0.delayMs }.filter(\.isFinite)
        let scale = HistoryLine.scale(values)
        if points.count > 1 {
            ZStack(alignment: .topLeading) {
                VStack(spacing: 0) {
                    Rectangle().fill(Color.white.opacity(0.06)).frame(height: 0.5)
                    Spacer()
                    Rectangle().fill(Color.white.opacity(0.1)).frame(height: 0.5)
                }
                HistoryLine(samples: points, ping: target.routeID == nil, low: scale.low, high: scale.high)
                    .stroke(color, style: StrokeStyle(lineWidth: 1.4, lineCap: .round, lineJoin: .round))
                    .padding(.trailing, 34)
                VStack(alignment: .trailing, spacing: 0) {
                    Text(number(scale.high) + " ms")
                    Spacer(minLength: 0)
                    Text(number(scale.low) + " ms")
                }.font(.system(size: 9).monospacedDigit()).foregroundStyle(Ink.tertiary)
                    .frame(maxWidth: .infinity, alignment: .trailing).padding(.vertical, -1)
            }.frame(height: compact ? 30 : 62)
        } else {
            Text(store.historyUnavailable.contains(target.key) ? "History isn’t available for this yet." : "Collecting…")
                .font(.system(size: 10.5)).foregroundStyle(Ink.tertiary)
                .frame(maxWidth: .infinity, minHeight: compact ? 30 : 62, alignment: .center)
        }
    }
    /// Where the delay goes right now, as one neutral bar (colour stays for machines).
    private func breakdown(_ route: Route) -> some View {
        let last = points.last
        let parts: [(String, Double?)] = [("Network", last?.networkMs ?? route.stats.networkMs),
                                          ("Buffer", last?.bufferMs ?? route.stats.bufferMs),
                                          ("Output", last?.outputMs ?? route.stats.outputMs)]
        let total = parts.compactMap(\.1).filter(\.isFinite).reduce(0, +)
        let shades = [0.78, 0.5, 0.3]
        return VStack(alignment: .leading, spacing: 5) {
            GeometryReader { proxy in
                HStack(spacing: 1.5) {
                    ForEach(Array(parts.enumerated()), id: \.offset) { index, part in
                        if let value = part.1, value.isFinite, total > 0 {
                            RoundedRectangle(cornerRadius: 1.5).fill(Color.white.opacity(shades[index]))
                                .frame(width: max(2, (proxy.size.width - 3) * value / total))
                        }
                    }
                }
            }.frame(height: 5)
            HStack(spacing: 10) {
                ForEach(Array(parts.enumerated()), id: \.offset) { index, part in
                    HStack(spacing: 4) {
                        RoundedRectangle(cornerRadius: 1).fill(Color.white.opacity(shades[index])).frame(width: 6, height: 6)
                        Text("\(part.0) \(delayWords(part.1))").lineLimit(1)
                    }
                }
            }.font(.system(size: 10).monospacedDigit()).foregroundStyle(Ink.secondary)
        }
    }
}

// One static path per redraw, placed by monotonic sample time; unknown measurements break the line.
struct HistoryLine: Shape {
    let samples: [HistorySample]
    var ping: Bool
    var low: Double
    var high: Double
    /// A range around the samples, on round numbers, so small changes stay visible.
    static func scale(_ values: [Double]) -> (low: Double, high: Double) {
        guard let top = values.max(), let bottom = values.min() else { return (0, 1) }
        let spread = max(top - bottom, top * 0.1, 0.5)
        let step: Double = spread > 100 ? 50 : spread > 20 ? 10 : spread > 5 ? 5 : spread > 1 ? 1 : 0.5
        let low = max(0, ((bottom - spread * 0.3) / step).rounded(.down) * step)
        let high = max(low + step, ((top + spread * 0.3) / step).rounded(.up) * step)
        return (low, high)
    }
    func path(in rect: CGRect) -> Path {
        var path = Path()
        guard samples.count > 1, let start = samples.first?.tMs, let end = samples.last?.tMs, end > start else { return path }
        var connected = false
        for sample in samples {
            guard let value = ping ? sample.rttMs : sample.delayMs, value.isFinite else { connected = false; continue }
            let point = CGPoint(x: rect.minX + rect.width * Double(sample.tMs - start) / Double(end - start),
                                y: rect.maxY - rect.height * min(1, max(0, (value - low) / max(0.001, high - low))))
            if connected { path.addLine(to: point) } else { path.move(to: point); connected = true }
        }
        return path
    }
}

/// Up to four pinned cards, kept while the window is open (V6).
struct WatchingStrip: View {
    @ObservedObject var store: Store
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Image(systemName: "pin.fill").font(.system(size: 9.5)).foregroundStyle(Ink.tertiary)
                Text("Watching").font(.system(size: 12, weight: .semibold))
                Text("\(store.watching.count) of 4").font(.system(size: 11)).foregroundStyle(Ink.tertiary)
            }.padding(.leading, 2)
            HStack(alignment: .top, spacing: 8) {
                ForEach(store.watching) { target in
                    HistoryCard(store: store, target: target, compact: true).frame(maxWidth: 300)
                }
                Spacer(minLength: 0)
            }
        }
    }
}

@MainActor
final class AppIcons: ObservableObject {
    static let shared = AppIcons()
    @Published private var images: [String: NSImage] = [:]
    private var pending = Set<String>()
    private var order: [String] = []
    func image(for app: AudioApp) -> NSImage? { images[app.iconId ?? app.key] ?? images[app.key] }
    func load(_ apps: [AudioApp], client: APIClient, thisMachine: String) {
        for app in apps {
            let key = app.iconId ?? app.key
            guard images[key] == nil, !pending.contains(key) else { continue }
            // This Mac's own apps: the running app's icon, read without any prompt.
            if app.machineId == thisMachine,
               let local = NSRunningApplication.runningApplications(withBundleIdentifier: app.id).first?.icon {
                insert(local, key: key)
                continue
            }
            guard let id = app.iconId else { continue }
            pending.insert(key)
            Task { [weak self] in
                let image = (try? await client.icon(id)).flatMap { NSImage(data: $0) }
                guard let self else { return }
                self.pending.remove(key)
                // A 404 isn't remembered: the next state change tries again.
                if let image { self.insert(image, key: key) }
            }
        }
    }
    private func insert(_ image: NSImage, key: String) {
        order.removeAll { $0 == key }; order.append(key); images[key] = image
        // 64 decoded 128 px icons stay near 4 MB; nothing is written to disk.
        while order.count > 64 { images.removeValue(forKey: order.removeFirst()) }
    }
    /// Snapshot lane only: installed apps' icon files, read directly without launching anything.
    func loadSnapshotIcons(_ apps: [AudioApp], paths: [String: String]) {
        for app in apps {
            guard let path = paths[app.name], FileManager.default.fileExists(atPath: path) else { continue }
            insert(NSWorkspace.shared.icon(forFile: path), key: app.iconId ?? app.key)
        }
    }
}

import SwiftUI
import AudioRouteClient

private struct Stream: Identifiable {
    let app: AudioApp
    let output: Output?
    let machineId: String
    let route: Route?
    var id: String { route?.id ?? "local:" + app.key }
}

struct InspectorView: View {
    @ObservedObject var store: Store
    private var streams: [Stream] {
        // Only what is playing or routed: idle apps have no stream to inspect.
        store.ordered(store.visibleApps.filter { store.playing($0) }).flatMap { app -> [Stream] in
            let routes = store.state.routes(for: app)
            if routes.isEmpty {
                return [Stream(app: app, output: store.localOutput(app), machineId: app.machineId, route: nil)]
            }
            return routes.map { route in
                Stream(app: app, output: store.state.output(machine: route.destinationMachineId, id: route.outputId),
                       machineId: route.destinationMachineId, route: store.readings.route(route))
            }
        }
    }
    var body: some View {
        let selected = streams.first { $0.id == store.selectedRoute } ?? streams.first
        HStack(alignment: .top, spacing: 16) {
            VStack(spacing: 0) {
                HStack {
                    Text("Format").frame(width: 48)
                    Text("Route").frame(maxWidth: .infinity, alignment: .leading)
                    Text("Delay").frame(width: 62, alignment: .trailing)
                    Text("Jitter").frame(width: 64)
                }.font(.system(size: 10.5, weight: .semibold)).foregroundStyle(.secondary).padding(.horizontal, 10).frame(height: 34)
                Divider()
                SurfaceScroll {
                    VStack(spacing: 0) {
                        ForEach(streams) { stream in
                            Button { store.selectedRoute = stream.id } label: {
                                streamRow(stream).padding(.horizontal, 10).frame(height: 44)
                                    .background(selected?.id == stream.id ? Color.white.opacity(0.08) : .clear, in: RoundedRectangle(cornerRadius: 6))
                                    .contentShape(Rectangle())
                            }.buttonStyle(.plain)
                            Rule(inset: 10)
                        }
                    }
                }
            }.frame(width: 440).card(10)
            if let selected {
                InspectorDetail(store: store, stream: selected)
            } else {
                Text("No streams yet. Pick a destination for an app to inspect its sound.")
                    .font(.system(size: 13)).foregroundStyle(.secondary).padding(18).frame(maxWidth: .infinity).card(10)
            }
        }.frame(maxHeight: .infinity)
    }
    private func streamRow(_ stream: Stream) -> some View {
        HStack(spacing: 8) {
            Badge(title: stream.route?.stats.codec ?? "Local", color: .secondary).frame(width: 48)
            HStack(spacing: 6) {
                Tile(app: stream.app, size: 20)
                Text(stream.app.name).fontWeight(.semibold)
                Image(systemName: "arrow.right").foregroundStyle(.secondary).font(.system(size: 9))
                Text(stream.machineId == stream.app.machineId ? stream.output?.name ?? "Original output" : displayName(store.state.machine(stream.machineId)))
                    .foregroundStyle(.secondary)
            }.font(.system(size: 12)).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
            Text(stream.route == nil ? "—" : delayWords(stream.route?.stats.delayMs)).font(.system(size: 11).monospacedDigit())
                .foregroundStyle(stream.route == nil ? Ink.tertiary : Ink.primary).lineLimit(1)
                .frame(width: 62, alignment: .trailing)
            Sparkline(values: stream.route?.stats.jitterHistoryMs ?? []).stroke(machineColor(store.state.machine(stream.machineId)), lineWidth: 1.3).frame(width: 64, height: 20)
        }
    }
}

private struct InspectorDetail: View {
    @ObservedObject var store: Store
    let stream: Stream
    private var stats: Stats? { stream.route?.stats }
    var body: some View {
        SurfaceScroll {
            VStack(alignment: .leading, spacing: 16) {
                HStack(alignment: .top, spacing: 12) {
                    Tile(app: stream.app, size: 40)
                    VStack(alignment: .leading, spacing: 6) {
                        Text("\(stream.app.name) → \(displayName(store.state.machine(stream.machineId))) · \(stream.output?.name ?? "Original output")")
                            .font(.system(size: 15, weight: .bold)).fixedSize(horizontal: false, vertical: true)
                        HStack(spacing: 5) {
                            Badge(title: stats.map { $0.bitExact == false || $0.notBitExact == true || $0.resampling == true ? "Not bit-exact" : $0.bitExact == true ? "Bit-exact" : "Not measured" } ?? "Local", color: .secondary)
                            Badge(title: delayWords(store.state.profiles.first { $0.id == stream.app.profile }?.ceilingMs), color: .secondary)
                            if let route = stream.route {
                                ForEach(SurfaceFacts.badges(route).filter { $0 != "Not bit-exact" }, id: \.self) { fact in
                                    Badge(title: fact, color: .secondary)
                                }
                            }
                        }
                        if stats?.path == "fake" { Badge(title: "Example measurements", color: Ink.warning) }
                    }
                }
                if let route = stream.route {
                    Text(route.state.capitalized).font(.system(size: 11)).foregroundStyle(.secondary)

                }
                if let stats {
                    Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 7) {
                        kv("Required safety buffer", metric(stats.requiredMs ?? stats.engine?.requiredMs, "ms"))
                        kv("Held safety buffer", metric(stats.bufferMs, "ms"))
                        kv("Current buffer depth", metric(stats.engine?.bufferDepthMs, "ms"))
                        if let reason = stats.delayReason ?? stats.engine?.delayReason ?? stats.engine?.ceilingReason, !reason.isEmpty {
                            kv("What limits the delay", problemWords(reason))
                        }
                        kv("Clock difference", (stats.engine?.clockConfidencePpm ?? 1000) >= 1000 && stats.engine?.estimatedClockDifferencePpm == 0 ? "Still measuring" : metric(stats.engine?.estimatedClockDifferencePpm, "ppm"))
                        kv("Clock confidence", (stats.engine?.clockConfidencePpm ?? 0) >= 1000 ? "Still measuring" : metric(stats.engine?.clockConfidencePpm, "ppm"))
                        kv("Lateness p50 / p95", "\(metric(stats.engine?.latenessP50Ms, "ms")) / \(metric(stats.engine?.latenessP95Ms, "ms"))")
                        kv("Lateness p99 / p99.9", "\(metric(stats.engine?.latenessP99Ms, "ms")) / \(metric(stats.engine?.latenessP999Ms, "ms"))")
                        kv("Corrections", "\(count(stats.silenceCorrections)) silence · \(count(stats.quietCorrections)) quiet · \(count(stats.forcedCorrections)) forced")
                    }
                    Text("Capture latency is unmeasured; reported delay is a lower bound.").font(.system(size: 11)).foregroundStyle(.secondary)
                    if (stats.quietCorrections ?? 0) > 0 {
                        Text(stats.quietCorrections == 1 ? "Timing was adjusted once, in a quiet moment." : "Timing was adjusted during quiet passages.")
                            .font(.system(size: 11)).foregroundStyle(.secondary)
                    }
                    lab("Incident log", "")
                    if let incidents = stats.engine?.incidents, !incidents.isEmpty {
                        ForEach(Array(incidents.enumerated()), id: \.offset) { _, incident in
                            Text(incident.words(sampleRate: stats.sampleRate)).font(.system(size: 12)).fixedSize(horizontal: false, vertical: true)
                        }
                    } else { Text("No incidents reported.").font(.system(size: 12)).foregroundStyle(.secondary) }
                    delay(stats)
                    if !stats.jitterHistoryMs.isEmpty {
                        VStack(alignment: .leading, spacing: 8) {
                            lab("Recent jitter", metric(stats.jitterMs, "ms"))
                            Sparkline(values: stats.jitterHistoryMs).stroke(machineColor(store.state.machine(stream.machineId)), lineWidth: 1.4).frame(height: 56)
                        }
                    }
                }
                DisclosureGroup("Transport and device details") {
                  Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 7) {
                    kv("Format", stats.map { "\($0.codec) · \($0.sampleRate) Hz · \($0.channels) ch" } ?? "Native · not measured")
                    kv("Path", stats.map(SurfaceFacts.mediaPath) ?? "Local output")
                    kv("Source", store.state.machine(stream.app.machineId)?.name ?? "Unknown")
                    kv("Rate", stats.map { String(format: "%.2f Mb/s · payload", Double($0.sampleRate) * Double($0.channels) * 24 / 1_000_000) } ?? "—")
                    kv("Packets sent", count(stats?.packetsSent))
                    kv("Required safety buffer", metric(stats?.requiredMs, "ms"))
                    kv("Lost / late", "\(count(stats?.packetsLost)) / \(count(stats?.packetsLate))")
                    kv("Dropouts", count(stats?.dropouts))
                    kv("Concealed", count(stats?.concealedFrames))
                    kv("Clock drift", metric(stats?.driftPpm, "ppm"))
                    kv("Corrections", "\(count(stats?.silenceCorrections)) silence · \(count(stats?.quietCorrections)) quiet · \(count(stats?.forcedCorrections)) forced")
                    kv("Resampling", stats.map { $0.resampling.map { $0 ? "Yes · not bit-exact" : "No" } ?? "—" } ?? "—")
                    kv("Fallback gap", metric(stats?.fallbackGapMs, "ms"))
                    kv("Media port", stats?.mediaPort.map(String.init) ?? "—")
                    kv("L24 quantized / clipped", "\(count(stats?.quantizedSamples)) / \(count(stats?.clippedSamples))")
                    kv("Capture frames", count(stats?.captureFrames))
                    kv("Capture overruns / glitches", "\(count(stats?.captureOverruns)) / \(count(stats?.captureGlitches))")
                    kv("Device frames / underruns", "\(count(stats?.deviceFrames)) / \(count(stats?.deviceUnderruns))")
                    kv("Verified frames / errors", "\(count(stats?.verifierCheckedFrames)) / \(count(stats?.verifierErrors))")
                    kv("Device tap frames / errors", "\(count(stats?.deviceTapFrames)) / \(count(stats?.deviceTapErrors))")
                    kv("Playout restarts", count(stats?.playoutRestarts))
                    kv("Output safety", stats?.backend?.digitalSilence.map { $0 ? "Digital silence" : "Sound enabled" } ?? "Not measured")
                    if let mixer = store.readings.mixers[stream.app.key] {
                        kv("Local mixer conversion", mixer.notBitExact.map { $0 ? "Not bit-exact" : "Native rate" } ?? "Not measured")
                        kv("Local mixer output", mixer.output ?? "Not measured")
                        if let error = mixer.error { kv("Local mixer problem", problemWords(error)) }
                    }
                    kv("Volume", SurfaceFacts.gain(stream.app.volume, decimals: 1))
                    kv("App mute", stream.app.muted ? "Muted" : "Unmuted")
                    kv("Clock samples", count(stats?.transport?.clockSamples))
                    kv("Send / receive errors", "\(count(stats?.transport?.sendErrors)) / \(count(stats?.transport?.recvErrors))")
                    kv("Send would block", count(stats?.transport?.sendWouldBlock))
                    kv("Token drops", count(stats?.transport?.tokenDrops))
                    kv("Socket reopens / errors", "\(count(stats?.transport?.socketReopens)) / \(count(stats?.transport?.socketReopenErrors))")
                  }
                }
                VStack(alignment: .leading, spacing: 8) {
                    lab("Events", "")
                    if let events = stats?.events, !events.isEmpty {
                        ForEach(Array(events.enumerated()), id: \.offset) { _, event in
                            HStack(alignment: .top, spacing: 8) {
                                Text(String(format: "%.1f s", Double(event.timeMs) / 1000)).foregroundStyle(.tertiary)
                                Text(event.message).foregroundStyle(.secondary)
                            }.font(.system(size: 11, design: .monospaced))
                        }
                    } else { Text("No events reported.").font(.system(size: 12)).foregroundStyle(.secondary) }
                }

            }.padding(18).frame(maxWidth: .infinity, alignment: .leading)
        }.card(10)
    }
    private func delay(_ stats: Stats) -> some View {
        // Neutral shades: colour on this window always means a machine.
        let parts: [(String, Double?, Color)] = [("Capture", stats.captureMs, .white.opacity(0.9)), ("Network", stats.networkMs, .white.opacity(0.66)),
                                                ("Safety buffer", stats.bufferMs, .white.opacity(0.44)), ("Output", stats.outputMs, .white.opacity(0.26))]
        return VStack(alignment: .leading, spacing: 8) {
            lab("Where the delay goes", metric(stats.delayMs, "ms"))
            GeometryReader { proxy in
                let total = parts.compactMap { $0.1 }.reduce(0, +)
                HStack(spacing: 2) {
                    ForEach(parts.indices.filter { parts[$0].1 != nil }, id: \.self) { index in
                        RoundedRectangle(cornerRadius: 4).fill(parts[index].2)
                            .frame(width: total > 0 ? max(0, (proxy.size.width - 6) * (parts[index].1 ?? 0) / total) : 0)
                    }
                }
            }.frame(height: 12)
            ForEach(parts.indices, id: \.self) { index in
                HStack(spacing: 5) {
                    RoundedRectangle(cornerRadius: 2).fill(parts[index].2).frame(width: 8, height: 8)
                    Text(parts[index].0).foregroundStyle(.secondary)
                    Spacer()
                    Text(metric(parts[index].1, "ms")).foregroundStyle(.secondary).monospaced()
                }.font(.system(size: 11))
            }
            lab("Profile ceiling", metric(stats.ceilingMs, "ms"))
        }
    }
    private func lab(_ title: String, _ value: String) -> some View {
        HStack { Text(title).foregroundStyle(.secondary); Spacer(); Text(value).monospaced() }
            .font(.system(size: 11.5, weight: .semibold))
    }
    private func kv(_ title: String, _ value: String) -> some View {
        GridRow {
            Text(title).font(.system(size: 11.5)).foregroundStyle(.secondary)
            Text(value).font(.system(size: 11, design: .monospaced)).fixedSize(horizontal: false, vertical: true)
        }
    }
}

private func count(_ value: UInt64?) -> String { value.map { $0.formatted() } ?? "—" }
private func metric(_ value: Double?, _ unit: String) -> String {
    SurfaceFacts.measurement(value, unit: unit)
}
struct Sparkline: Shape {
    let values: [Double]
    func path(in rect: CGRect) -> Path {
        var path = Path()
        guard values.count > 1 else { return path }
        let maximum = max(1, values.filter(\.isFinite).max() ?? 1)
        for (index, value) in values.enumerated() {
            let point = CGPoint(x: rect.minX + rect.width * Double(index) / Double(values.count - 1),
                                y: rect.maxY - rect.height * min(1, max(0, (value.isFinite ? value : 0) / maximum)))
            if index == 0 { path.move(to: point) } else { path.addLine(to: point) }
        }
        return path
    }
}

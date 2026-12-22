import AudioRouteClient
import Observation

/// /levels arrives ten times a second. Track each kind of reading independently,
/// outside Store.objectWillChange: a meter tick must not rebuild a native Menu
/// or remeasure the panel. A fresh /state remains the structural source of truth.
@MainActor @Observable
final class LiveReadings {
    struct Stereo: Equatable {
        let left: Double
        let right: Double
        var peak: Double { max(left, right) }
    }
    private struct RouteSample: Equatable {
        let state: String
        let stats: Stats
        let retryAfterMs: Double?
    }
    private var apps: [String: Stereo] = [:]
    private var outputs: [String: Stereo] = [:]
    private var routes: [String: RouteSample] = [:]
    private(set) var mixers: [String: MixerDiagnostics] = [:]
    var inputPeaks: [String: Double] = [:]
    var machineRTT: [String: Double] = [:]

    func meter(_ app: AudioApp) -> Stereo {
        apps[app.key] ?? Stereo(left: app.levelLeft, right: app.levelRight)
    }
    func meter(_ output: Output) -> Stereo {
        outputs[output.key] ?? Stereo(left: output.levelLeft, right: output.levelRight)
    }
    func route(_ route: Route) -> Route {
        guard let reading = routes[route.id], route.state == reading.state else { return route }
        var current = route
        current.stats = reading.stats
        current.retryAfterMs = reading.retryAfterMs
        return current
    }

    func clear() {
        if !apps.isEmpty { apps = [:] }
        if !outputs.isEmpty { outputs = [:] }
        if !routes.isEmpty { routes = [:] }
        if !mixers.isEmpty { mixers = [:] }
        if !inputPeaks.isEmpty { inputPeaks = [:] }
        if !machineRTT.isEmpty { machineRTT = [:] }
    }

    /// Replace rather than accumulate. Removed devices, apps and streams leave with the sample.
    func update(_ levels: Levels) {
        let apps = Dictionary(levels.apps.map { ($0.key, Stereo(left: $0.levelLeft, right: $0.levelRight)) }, uniquingKeysWith: { $1 })
        let outputs = Dictionary(levels.outputs.map { ($0.key, Stereo(left: $0.levelLeft, right: $0.levelRight)) }, uniquingKeysWith: { $1 })
        let routes = Dictionary(levels.routes.map { ($0.id, RouteSample(state: $0.state, stats: $0.stats, retryAfterMs: $0.retryAfterMs)) }, uniquingKeysWith: { $1 })
        let mixers = Dictionary(levels.apps.compactMap { meter in meter.mixer.map { (meter.key, $0) } }, uniquingKeysWith: { $1 })
        let peaks = Dictionary(levels.inputs.map { ($0.id, max($0.levelLeft, $0.levelRight)) }, uniquingKeysWith: max)
        let rtt = Dictionary(levels.machines.compactMap { ping in ping.rttMs.map { (ping.id, $0) } }, uniquingKeysWith: { $1 })
        if self.apps != apps { self.apps = apps }
        if self.outputs != outputs { self.outputs = outputs }
        if self.routes != routes { self.routes = routes }
        if self.mixers != mixers { self.mixers = mixers }
        if inputPeaks != peaks { inputPeaks = peaks }
        if machineRTT != rtt { machineRTT = rtt }
    }
}

import Foundation

// Pure presentation rules shared by every Mac surface; unknown codes stay visible.
public enum SurfaceFacts {
    public static func measurement(_ value: Double?, unit: String = "ms") -> String {
        guard let value, value.isFinite else { return "Not measured" }
        if unit == "ms" {
            if abs(value) < 1 { return "under 1 ms" }
            return String(format: abs(value) >= 10 ? "%.0f ms" : "%.1f ms", value)
        }
        return String(format: "%.0f %@", value, unit)
    }
    /// An app's gain as a label (V14): a true minus, and −∞ dB at or below −60 dB or when muted.
    /// Rounding never shows a negative zero.
    public static func gain(_ volume: Double, muted: Bool = false, decimals: Int = 0) -> String {
        guard !muted, volume.isFinite, volume > 0.001 else { return "\u{2212}∞ dB" }
        let text = String(format: "%.\(max(0, decimals))f", 20 * log10(volume))
        let zero = text.allSatisfy { "-0.".contains($0) }
        return (zero ? text.replacingOccurrences(of: "-", with: "") : text.replacingOccurrences(of: "-", with: "\u{2212}")) + " dB"
    }
    /// The platform a machine reports, once it is known ("macOS" from Tailscale reads as macos).
    public static func platform(_ machine: Machine) -> String? {
        switch machine.platform.lowercased() {
        case "macos", "darwin": "macos"
        case "windows": "windows"
        case "linux": "linux"
        default: nil
        }
    }
    /// Machine colours by name, shared rule with the tray (V18): this machine always has its
    /// own colour, and a stored other colour for it is repaired (a machine holding that colour
    /// gives it up and is given another). Other machines are given a colour only once their
    /// platform is known: the first of each platform its platform colour, then the sequence in
    /// order of first sight. Colours already given stay.
    public static func machineColorNames(_ machines: [Machine], assigned: [String: String], selfColor: String,
                                         sequence: [String]) -> [String: String] {
        var assigned = assigned
        let own = ["windows": "purple", "macos": "blue"]
        if let me = machines.first(where: \.isSelf), assigned[me.id] != selfColor {
            for (id, name) in assigned where name == selfColor && id != me.id { assigned[id] = nil }
            assigned[me.id] = selfColor
        }
        for machine in machines where !machine.isSelf && assigned[machine.id] == nil {
            guard let platform = platform(machine) else { continue }
            let used = Set(assigned.values)
            if let color = own[platform], !used.contains(color) { assigned[machine.id] = color }
            else { assigned[machine.id] = sequence.first { !used.contains($0) } ?? sequence[assigned.count % sequence.count] }
        }
        return assigned
    }
    /// Where the app played before it was moved (V16's "original output"): the output its route
    /// recorded, or its computer's default output when it followed the default or hasn't moved.
    public static func originalOutput(_ app: AudioApp, in state: State) -> Output? {
        if let route = state.routes(for: app).first(where: { $0.homeOutputId != nil && $0.homeFollowsDefault != true }),
           let id = route.homeOutputId, let output = state.output(machine: app.machineId, id: id) { return output }
        return state.outputs.first { $0.machineId == app.machineId && $0.isDefault }
    }
    public static func playsHome(_ app: AudioApp, in state: State) -> Bool {
        app.playsHome ?? state.routes(for: app).isEmpty
    }
    public static func destinations(_ app: AudioApp, in state: State) -> [PlaceDestination] {
        var result: [PlaceDestination] = []
        for route in state.routes(for: app) {
            let place = PlaceDestination(machineId: route.destinationMachineId,
                                         outputId: route.outputId.isEmpty ? nil : route.outputId)
            if !result.contains(place) { result.append(place) }
        }
        return result
    }
    /// An empty selection is represented as native home playback, as /places specifies.
    public static func normalizedHome(_ home: Bool, destinations: [PlaceDestination]) -> Bool {
        home || destinations.isEmpty
    }
    /// What a click on one place does (V4). `outputId` nil means the machine as a whole
    /// (a panel pill); otherwise one output of it (a window cell). With one place, a click
    /// moves the app and the place it already plays is left alone (nil: nothing to send).
    /// With several, clicks add and remove places, and removing the last brings it home.
    public static func choosePlace(home: Bool, destinations: [PlaceDestination], appMachineId: String,
                                   machineId: String, outputId: String?, outputIsDefault: Bool,
                                   multiple: Bool) -> (home: Bool, destinations: [PlaceDestination])? {
        var home = home, destinations = destinations
        let homeTarget = machineId == appMachineId && (outputId == nil || outputIsDefault)
        func matches(_ place: PlaceDestination) -> Bool {
            guard place.machineId == machineId else { return false }
            guard let outputId else { return true }
            return place.outputId == outputId || (place.outputId == nil && outputIsDefault)
        }
        let selected = homeTarget ? home || (outputId != nil && destinations.contains(where: matches))
                                  : destinations.contains(where: matches)
        if !multiple {
            if selected { return nil }
            return homeTarget ? (true, []) : (false, [PlaceDestination(machineId: machineId, outputId: outputId)])
        }
        if selected {
            if homeTarget { home = false }
            destinations.removeAll(where: matches)
            if destinations.isEmpty { home = true }
        } else if homeTarget {
            home = true
        } else {
            destinations.append(PlaceDestination(machineId: machineId, outputId: outputId))
        }
        return (home, destinations)
    }
    public static func networkLabel(_ network: NetworkLink?, rttMs: Double? = nil) -> String {
        let link: String
        switch network?.kind {
        case "ethernet": link = "Ethernet"
        case "wifi":
            if let band = network?.bandGhz, band.isFinite {
                link = "Wi-Fi \(String(format: band.rounded() == band ? "%.0f" : "%.1f", band)) GHz"
            } else { link = "Wi-Fi" }
        default: link = "Link"
        }
        if let rttMs, rttMs.isFinite { return link + " · " + measurement(rttMs) }
        return link
    }
    public static func ownPlayback(_ app: AudioApp) -> Bool {
        [app.id, app.name].contains { value in
            let name = value.replacingOccurrences(of: "\\", with: "/").lowercased().split(separator: "/").last.map(String.init) ?? ""
            return name == "audio-routed" || name == "audio-routed.exe" || name.hasSuffix(".audio-routed")
        }
    }
    public static func mediaPath(_ stats: Stats) -> String {
        switch stats.path {
        case "wireguard-cable": return "WireGuard cable"
        case "wireguard-nearby": return "Nearby · WireGuard"
        case "tailnet": return "Tailscale" + (stats.direct.map { $0 ? " · direct" : " · relayed" } ?? "")
        case "local": return "Local output"
        case "": return "Not measured"
        default: return stats.path
        }
    }
    public static func overWatchTarget(_ route: Route) -> Bool {
        guard route.state == "active", route.profile == "watch",
              let delay = route.stats.delayMs, delay.isFinite else { return false }
        return delay > (route.stats.ceilingMs ?? 100)
    }
    public static func actionable(_ problem: Problem, route: Route?) -> Bool {
        if ["not_bit_exact", "forced_correction"].contains(problem.code) { return false }
        // Levels can recover before the next full state. Keep real fallback
        // warnings, but never report "playing here" over an active destination.
        if let route, route.state == "active",
           route.effectiveMachineId == route.destinationMachineId || (route.stats.deviceFrames ?? 0) > 0 {
            if ["peer_unavailable", "route_media_unavailable", "retry_backoff"].contains(problem.code) { return false }
            // Watch delay is visible at the route itself. A changing duration
            // isn't a playback failure. Actual gaps keep their own warning.
            if problem.code == "delay_ceiling", route.profile == "watch",
               route.stats.delayMs?.isFinite == true { return false }
        }
        if problem.code == "delay_ceiling", let route, route.profile == "listen", route.state == "active",
           let required = route.stats.requiredMs ?? route.stats.engine?.requiredMs, required.isFinite {
            return required > (route.stats.ceilingMs ?? 500)
        }
        return true
    }
    public static func retry(_ milliseconds: Double?) -> String? {
        guard let milliseconds, milliseconds.isFinite else { return nil }
        return "Trying again in \(Int(ceil(max(0, milliseconds) / 1000))) seconds"
    }
    public static func words(_ problem: Problem, route: Route?) -> String {
        switch problem.code {
        case "not_bit_exact": return "Playback includes sample conversion, mixing or timing adjustments."
        case "forced_correction": return route?.stats.forcedCorrections == 1 ? "Timing was adjusted once to keep playback in step." : "Timing was adjusted to keep playback in step."
        case "delay_ceiling" where route?.profile == "watch" && !actionable(problem, route: route):
            return route.map(overWatchTarget) == true ? "Above the Watch delay target." : "Within the Watch delay target."
        case "delay_ceiling" where !actionable(problem, route: route): return "Extra delay is held until it can settle in a quiet moment."
        case "capture_permission": return "Allow system audio recording on the source Mac so the sound service can capture its apps."
        case "retry_backoff":
            return problem.message + (retry(problem.retryAfterMs ?? route?.retryAfterMs).map { " \($0)." } ?? "")
        default: return problem.message
        }
    }
    public static func badges(_ route: Route) -> [String] {
        var result: [String] = []
        let stats = route.stats
        if stats.bitExact == false || stats.notBitExact == true || stats.resampling == true || route.problems.contains(where: { $0.code == "not_bit_exact" }) { result.append("Not bit-exact") }
        if [stats.silenceCorrections, stats.quietCorrections, stats.forcedCorrections].contains(where: { ($0 ?? 0) > 0 }) || route.problems.contains(where: { $0.code == "forced_correction" }) { result.append("Timing adjusted") }
        if overWatchTarget(route) { result.append("Above Watch target") }
        if route.profile == "listen", route.problems.contains(where: { $0.code == "delay_ceiling" && !actionable($0, route: route) }) { result.append("Delay held") }
        return result
    }
}

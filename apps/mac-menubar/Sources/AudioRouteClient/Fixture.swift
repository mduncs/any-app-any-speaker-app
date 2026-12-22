import Foundation

/// Deterministic, silent data for offscreen snapshots and the tiny HTTP test server.
public enum Fixture {
    public static var state: State {
        // Captured from two real Windows daemons, with every output digitally silent.
        // This is API compatibility data, not evidence of native Mac audio.
        let url = Bundle.module.url(forResource: "state", withExtension: "json", subdirectory: "RealData")!
        return try! Wire.decode(State.self, from: Data(contentsOf: url))
    }
    public static var levels: Levels {
        let url = Bundle.module.url(forResource: "levels", withExtension: "json", subdirectory: "RealData")!
        return try! Wire.decode(Levels.self, from: Data(contentsOf: url))
    }
    // Controlled legacy identities only for fake-server mutation scenarios.
    public static var contractState: State {
        let machines = [
            Machine(id: "mac", name: "Mac mini", platform: "macos", address: "100.64.0.31", online: true,
                    connected: true, isSelf: true, userId: "example", macAddress: nil, link: "local", network: NetworkLink(kind: "ethernet")),
            Machine(id: "pc", name: "Desk PC", platform: "windows", address: "100.64.0.170", online: true,
                    connected: true, isSelf: false, userId: "example", macAddress: nil, link: "tailnet", network: NetworkLink(kind: "wifi", bandGhz: 5))
        ]
        func app(_ machine: String, _ id: String, _ name: String, _ category: String,
                 _ profile: String, _ volume: Double) -> AudioApp {
            AudioApp(machineId: machine, id: id, name: name, category: category, profile: profile,
                     volume: volume, muted: false, private: false, isPlaying: true,
                     levelLeft: volume * 0.72, levelRight: volume * 0.64,
                     iconId: "0123456789abcdef", playsHome: !["music", "game"].contains(id))
        }
        let apps = [app("mac", "music", "Music", "music", "listen", 0.82),
                    app("mac", "safari", "Safari", "browser", "watch", 0.64),
                    app("mac", "discord", "Discord", "call", "live", 0.7),
                    app("pc", "game", "Steam", "game", "live", 0.9),
                    app("pc", "feishin", "Feishin", "music", "listen", 0.75),
                    app("pc", "chrome", "Chrome", "browser", "watch", 0.6)]
        let outputs = [
            Output(machineId: "mac", id: "headphones", name: "Headphones", isDefault: true,
                   isVirtual: false, sampleRate: 48000, levelLeft: 0.51, levelRight: 0.48),
            Output(machineId: "mac", id: "airpods", name: "AirPods Pro", isDefault: false,
                   isVirtual: false, sampleRate: 48000, levelLeft: 0, levelRight: 0),
            Output(machineId: "pc", id: "speakers", name: "Speakers", isDefault: true,
                   isVirtual: false, sampleRate: 48000, levelLeft: 0.78, levelRight: 0.72)
        ]
        let stats = Stats(codec: "L24", sampleRate: 48000, channels: 2, path: "fake", direct: true,
                          mediaPort: 47311, delayMs: 143, ceilingMs: 500, captureMs: 5, networkMs: 3,
                          bufferMs: 125, outputMs: 10, jitterMs: 2.4,
                          jitterHistoryMs: [2, 3, 2.5, 2, 3.5, 2, 4, 2.5, 3, 14, 3, 2, 2.7, 3.2, 2, 3, 2.8, 3, 2, 2.4],
                          packetsSent: 192840, packetsLost: 0, packetsLate: 3, dropouts: 0,
                          concealedFrames: 0, driftPpm: 11, silenceCorrections: 1, quietCorrections: 0,
                          forcedCorrections: 0, resampling: false, bitExact: true, fallbackGapMs: nil,
                          events: [RouteEvent(timeMs: 0, message: "Example route connected over the tailnet."),
                                   RouteEvent(timeMs: 91000, message: "Safety buffer grew after a late packet."),
                                   RouteEvent(timeMs: 190000, message: "Clock correction landed in digital silence.")])
        let route = Route(id: "music-pc", sourceMachineId: "mac", appId: "music", destinationMachineId: "pc",
                          outputId: "speakers", profile: "listen", state: "active", effectiveMachineId: "pc",
                          effectiveOutputId: "speakers", stats: stats, problems: [])
        var liveStats = stats
        liveStats.delayMs = 18
        liveStats.ceilingMs = 25
        liveStats.captureMs = 3
        liveStats.bufferMs = 9
        liveStats.outputMs = 3
        liveStats.resampling = true
        liveStats.bitExact = false
        let incoming = Route(id: "steam-mac", sourceMachineId: "pc", appId: "game", destinationMachineId: "mac",
                             outputId: "headphones", profile: "live", state: "active", effectiveMachineId: "mac",
                             effectiveOutputId: "headphones", stats: liveStats, problems: [])
        return State(revision: 1, thisMachineId: "mac", machines: machines, apps: apps, outputs: outputs,
                     routes: [route, incoming], rules: State.empty.rules, settings: Settings(enabled: true), problems: [],
                     profiles: [DelayProfile(id: "listen", ceilingMs: 500), DelayProfile(id: "watch", ceilingMs: 100),
                                DelayProfile(id: "live", ceilingMs: 25)])
    }
}

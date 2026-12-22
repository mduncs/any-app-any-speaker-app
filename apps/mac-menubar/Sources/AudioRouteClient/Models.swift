import Foundation

public struct State: Codable, Sendable {
    public var revision: UInt64
    public var thisMachineId: String
    public var machines: [Machine]
    public var apps: [AudioApp]
    public var outputs: [Output]
    public var routes: [Route]
    public var rules: Rules
    public var settings: Settings
    public var problems: [Problem]
    public var notice: String? = nil
    public var profiles: [DelayProfile] = []
    public var inputs: [AudioInput] = []
    public var inputReceivers: Set<String> = []
    public var inputFeeds: [Output] = []
    public var nearby: Nearby?

    public func machine(_ id: String) -> Machine? { machines.first { $0.id == id } }
    public func app(machine: String, id: String) -> AudioApp? {
        apps.first { $0.machineId == machine && $0.id == id }
    }
    public func output(machine: String, id: String) -> Output? {
        outputs.first { $0.machineId == machine && $0.id == id }
            ?? inputFeeds.first { $0.machineId == machine && $0.id == id }
    }
    public func routes(for app: AudioApp) -> [Route] {
        routes.filter { $0.sourceMachineId == app.machineId && $0.appId == app.id }
    }
    public func sourceName(_ route: Route) -> String {
        if route.isInput {
            return inputs.first { $0.machineId == route.sourceMachineId && $0.id == route.appId }?.name ?? "Audio input"
        }
        return app(machine: route.sourceMachineId, id: route.appId)?.name ?? "This app"
    }
    public static var empty: State {
        State(revision: 0, thisMachineId: "", machines: [], apps: [], outputs: [], routes: [],
              rules: Rules(profileByApp: true, fallbackHome: true, wake: true,
                           feedbackGuard: true, ducking: false, followMe: false),
              settings: Settings(enabled: true), problems: [])
    }
}

public struct Machine: Codable, Identifiable, Sendable {
    public var id: String
    public var name: String
    public var platform: String
    public var address: String
    public var online: Bool
    public var connected: Bool
    public var mediaAvailable: Bool? = nil
    public var enabled: Bool? = nil
    public var consoleLocked: Bool? = nil
    public var isSelf: Bool
    public var userId: String
    public var macAddress: String?
    public var link: String
    public var network: NetworkLink? = nil
}

public struct AudioApp: Codable, Identifiable, Sendable {
    public var machineId: String
    public var id: String
    public var name: String
    public var category: String
    public var profile: String
    public var volume: Double
    public var muted: Bool
    public var `private`: Bool
    public var isPlaying: Bool
    public var levelLeft: Double
    public var levelRight: Double
    public var iconId: String? = nil
    public var playsHome: Bool? = nil
    /// An unbundled process known only by its process id: its routes end when it quits.
    public var temporary: Bool? = nil
    // App ids and output ids are scoped by machine, not globally unique.
    public var key: String { machineId + "\u{1f}" + id }
}

public struct AudioInput: Codable, Identifiable, Sendable {
    public var machineId: String
    public var id: String
    public var name: String
    public var isDefault: Bool
    public var sampleRate: UInt32
    public var channels: UInt16
}

public struct Output: Codable, Identifiable, Sendable {
    public var machineId: String
    public var id: String
    public var name: String
    public var isDefault: Bool
    public var isVirtual: Bool
    public var sampleRate: UInt32
    public var levelLeft: Double
    public var levelRight: Double
    public var key: String { machineId + "\u{1f}" + id }
}

public struct Route: Codable, Identifiable, Sendable {
    public var isInput: Bool { appId.hasPrefix("input:") }
    public var id: String
    public var sourceMachineId: String
    public var appId: String
    public var destinationMachineId: String
    public var outputId: String
    public var profile: String
    public var state: String
    public var effectiveMachineId: String
    public var effectiveOutputId: String
    public var stats: Stats
    public var problems: [Problem]
    public var retryAfterMs: Double? = nil
    /// The output the app played on before it was moved (V16's "original output").
    public var homeOutputId: String? = nil
    public var homeFollowsDefault: Bool? = nil
}

public struct Rules: Codable, Sendable {
    public var profileByApp: Bool
    public var fallbackHome: Bool
    public var wake: Bool
    public var feedbackGuard: Bool
    public var ducking: Bool
    public var followMe: Bool
}
public struct Settings: Codable, Sendable {
    public var enabled: Bool
    public var allowMultiplePlaces: Bool = false
}
public struct DelayProfile: Codable, Identifiable, Sendable {
    public var id: String
    public var ceilingMs: Double
    public init(id: String, ceilingMs: Double) { self.id = id; self.ceilingMs = ceilingMs }
}
public struct NetworkLink: Codable, Sendable {
    public var kind: String
    public var bandGhz: Double?
    public init(kind: String, bandGhz: Double? = nil) { self.kind = kind; self.bandGhz = bandGhz }
}
public struct PlaceDestination: Codable, Equatable, Sendable {
    public var machineId: String
    public var outputId: String?
    public init(machineId: String, outputId: String? = nil) { self.machineId = machineId; self.outputId = outputId }
}
public struct History: Codable, Sendable {
    public var intervalMs: UInt64
    public var capacity: Int
    public var samples: [HistorySample]
}
public struct HistorySample: Codable, Sendable {
    public var tMs: UInt64
    public var delayMs: Double?
    public var networkMs: Double?
    public var bufferMs: Double?
    public var outputMs: Double?
    public var jitterMs: Double?
    public var rttMs: Double?
    public var lost: UInt64?
    public var late: UInt64?
    public var dropouts: UInt64?
}
public struct Problem: Codable, Sendable {
    public var code: String
    public var message: String
    public var routeId: String?
    public var machineId: String?
    public var retryAfterMs: Double? = nil
}
public struct RouteEvent: Codable, Equatable, Sendable {
    public var timeMs: UInt64
    public var message: String
}
public struct Stats: Codable, Equatable, Sendable {
    public var codec: String
    public var sampleRate: UInt32
    public var channels: UInt32
    public var path: String
    public var direct: Bool?
    public var mediaPort: UInt16?
    public var delayMs: Double?
    public var ceilingMs: Double?
    public var captureMs: Double?
    public var networkMs: Double?
    public var bufferMs: Double?
    public var outputMs: Double?
    public var jitterMs: Double?
    public var jitterHistoryMs: [Double]
    public var packetsSent: UInt64?
    public var packetsLost: UInt64?
    public var packetsLate: UInt64?
    public var dropouts: UInt64?
    public var concealedFrames: UInt64?
    public var driftPpm: Double?
    public var silenceCorrections: UInt64?
    public var quietCorrections: UInt64?
    public var forcedCorrections: UInt64?
    public var resampling: Bool?
    public var bitExact: Bool?
    public var fallbackGapMs: Double?
    public var events: [RouteEvent]
    public var quantizedSamples: UInt64? = nil
    public var clippedSamples: UInt64? = nil
    public var captureFrames: UInt64? = nil
    public var captureOverruns: UInt64? = nil
    public var captureGlitches: UInt64? = nil
    public var deviceFrames: UInt64? = nil
    public var deviceUnderruns: UInt64? = nil
    public var verifierCheckedFrames: UInt64? = nil
    public var verifierErrors: UInt64? = nil
    public var deviceTapFrames: UInt64? = nil
    public var deviceTapErrors: UInt64? = nil
    public var playoutRestarts: UInt64? = nil
    public var backend: BackendDiagnostics? = nil
    public var requiredMs: Double? = nil
    public var engine: EngineDiagnostics? = nil
    public var transport: TransportDiagnostics? = nil
    public var delayReason: String? = nil
    public var notBitExact: Bool? = nil
}

public struct EngineDiagnostics: Codable, Equatable, Sendable {
    public var bufferDepthMs: Double?
    public var targetMs: Double?
    public var requiredMs: Double?
    public var ceilingReason: String?
    public var delayReason: String? = nil
    public var estimatedClockDifferencePpm: Double?
    public var clockConfidencePpm: Double?
    public var latenessP50Ms: Double?
    public var latenessP95Ms: Double?
    public var latenessP99Ms: Double?
    public var latenessP999Ms: Double?
    public var incidents: [EngineIncident]?
}
public struct EngineIncident: Codable, Equatable, Sendable {
    public var outputTimeNs: UInt64?
    public var frames: UInt64?
    public var arrivalLatenessMs: Double?
    public var targetMs: Double?
    public func words(sampleRate: UInt32) -> String {
        let seconds = outputTimeNs.map { $0 / 1_000_000_000 }
        let time = seconds.map { String(format: "%d:%02d into this stream", Int($0 / 60), Int($0 % 60)) } ?? "Time unmeasured"
        let gap = frames.flatMap { sampleRate > 0 ? Double($0) * 1000 / Double(sampleRate) : nil }
        let duration = gap.map { "\(SurfaceFacts.measurement($0)) gap" } ?? "Gap duration unmeasured"
        let arrival = arrivalLatenessMs.map { "the packet arrived \(SurfaceFacts.measurement($0)) after its playback deadline" } ?? "no later packet arrival was reported"
        let target = targetMs.map { SurfaceFacts.measurement($0) } ?? "unmeasured"
        return "\(time): \(duration); \(arrival). Safety target then \(target)."
    }
}
public struct TransportDiagnostics: Codable, Equatable, Sendable {
    public var clockSamples: UInt64?
    public var sendErrors: UInt64?
    public var recvErrors: UInt64?
    public var tokenDrops: UInt64?
    public var sendWouldBlock: UInt64?
    public var socketReopens: UInt64?
    public var socketReopenErrors: UInt64?
}

public struct MixerDiagnostics: Codable, Equatable, Sendable {
    public var output: String?
    public var notBitExact: Bool?
    public var error: String?
}
public struct BackendDiagnostics: Codable, Equatable, Sendable {
    public var digitalSilence: Bool?
    public var realtimeThread: Bool?
    public var localMixer: MixerDiagnostics?
}

public struct Levels: Decodable, Sendable {
    public struct Meter: Decodable, Sendable {
        public var machineId: String
        public var id: String
        public var levelLeft: Double
        public var levelRight: Double
        public var mixer: MixerDiagnostics?
        public var isPlaying: Bool?
        public var key: String { machineId + "\u{1f}" + id }
    }
    public struct Stream: Decodable, Sendable {
        public var id: String
        public var state: String
        public var stats: Stats
        public var retryAfterMs: Double?
    }
    public var apps: [Meter]
    public var inputs: [Meter] = []
    public var outputs: [Meter]
    public var routes: [Stream]
    public struct MachinePing: Decodable, Sendable {
        public var id: String
        public var rttMs: Double?
    }
    public var machines: [MachinePing] = []
}

public enum Wire {
    public static func decode<T: Decodable>(_ type: T.Type, from data: Data) throws -> T {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(type, from: data)
    }
}

// Default only additions to the visual contract; a malformed existing field still fails.
extension State {
    enum CodingKeys: String, CodingKey {
        case revision, thisMachineId, machines, apps, inputs, inputReceivers, inputFeeds, outputs, routes, rules, settings, problems, notice, profiles, nearby
    }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        // An older service or an incompatible setup payload must not disable the local mixer.
        nearby = try? c.decode(Nearby.self, forKey: .nearby)
        revision = try c.decode(UInt64.self, forKey: .revision)
        thisMachineId = try c.decode(String.self, forKey: .thisMachineId)
        machines = try c.decode([Machine].self, forKey: .machines)
        apps = try c.decode([AudioApp].self, forKey: .apps)
        inputs = try c.decodeIfPresent([AudioInput].self, forKey: .inputs) ?? []
        inputReceivers = try c.decodeIfPresent(Set<String>.self, forKey: .inputReceivers) ?? []
        inputFeeds = try c.decodeIfPresent([Output].self, forKey: .inputFeeds) ?? []
        outputs = try c.decode([Output].self, forKey: .outputs)
        routes = try c.decode([Route].self, forKey: .routes)
        rules = try c.decode(Rules.self, forKey: .rules)
        settings = try c.decode(Settings.self, forKey: .settings)
        problems = try c.decode([Problem].self, forKey: .problems)
        notice = try c.decodeIfPresent(String.self, forKey: .notice)
        profiles = try c.decodeIfPresent([DelayProfile].self, forKey: .profiles) ?? []
    }
}
extension Settings {
    enum CodingKeys: String, CodingKey { case enabled, allowMultiplePlaces }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        enabled = try c.decode(Bool.self, forKey: .enabled)
        allowMultiplePlaces = try c.decodeIfPresent(Bool.self, forKey: .allowMultiplePlaces) ?? false
    }
}
extension Levels {
    enum CodingKeys: String, CodingKey { case apps, inputs, outputs, routes, machines }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        apps = try c.decode([Meter].self, forKey: .apps)
        inputs = try c.decodeIfPresent([Meter].self, forKey: .inputs) ?? []
        outputs = try c.decode([Meter].self, forKey: .outputs)
        routes = try c.decode([Stream].self, forKey: .routes)
        machines = try c.decodeIfPresent([MachinePing].self, forKey: .machines) ?? []
    }
}

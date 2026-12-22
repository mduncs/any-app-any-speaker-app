import Foundation
import AudioRouteClient

@main
struct ClientChecks {
    static func main() async throws {
        try testNearby()
        if CommandLine.arguments.contains("--nearby-only") {
            print("Passed: Nearby compatibility, comparison and approval payloads.")
            return
        }
        if CommandLine.arguments.contains("--visual-only") {
            try testMissingVisualFields()
            try testPlaceChoices()
            try testGainLabels()
            try testDefaultOutputClicks()
            try testMachineColorsAndOriginalOutput()
            try await testVisualEndpoints()
            print("Passed: visual endpoints, place choices, gain labels, default-output clicks and older-daemon compatibility.")
            return
        }
        let real = Fixture.state
        let levels = Fixture.levels
        try equal(real.thisMachineId, "surface-source")
        try equal(real.routes.first?.state, "active")
        try equal(levels.routes.first?.stats.backend?.digitalSilence, true)
        try equal(levels.routes.first?.stats.engine?.clockConfidencePpm, 1000)
        try equal(levels.routes.first?.stats.engine?.incidents?.count, 0)
        try expectNil(levels.routes.first?.stats.captureMs)
        try equal(SurfaceFacts.measurement(812.71105), "813 ms")
        try equal(SurfaceFacts.measurement(0.71105), "under 1 ms")
        try equal(SurfaceFacts.measurement(9.34), "9.3 ms")
        try equal(SurfaceFacts.measurement(19.7, unit: "ppm"), "20 ppm")
        var route = real.routes[0]
        route.retryAfterMs = 40000
        try equal(SurfaceFacts.retry(route.retryAfterMs), "Trying again in 40 seconds")
        let fact = try Wire.decode(Problem.self, from: Data(#"{"code":"not_bit_exact","message":"conversion","route_id":null,"machine_id":null}"#.utf8))
        try expectFalse(SurfaceFacts.actionable(fact, route: route))
        var unknown = fact
        unknown.code = "future_code"
        try equal(SurfaceFacts.actionable(unknown, route: route), true)
        var ceiling = fact
        ceiling.code = "delay_ceiling"
        route.profile = "listen"
        route.stats.requiredMs = 81
        try expectFalse(SurfaceFacts.actionable(ceiling, route: route))
        route.stats.requiredMs = 501
        try equal(SurfaceFacts.actionable(ceiling, route: route), true)
        route.stats.path = "wireguard-cable"
        try equal(SurfaceFacts.mediaPath(route.stats), "WireGuard cable")
        route.profile = "watch"; route.stats.ceilingMs = 100; route.stats.delayMs = 112
        route.effectiveMachineId = route.destinationMachineId
        try equal(SurfaceFacts.overWatchTarget(route), true)
        try expectFalse(SurfaceFacts.actionable(ceiling, route: route))
        var fallback = fact
        fallback.code = "peer_unavailable"
        try expectFalse(SurfaceFacts.actionable(fallback, route: route))
        route.state = "fallback"
        try equal(SurfaceFacts.actionable(fallback, route: route), true)
        try expectFalse(SurfaceFacts.overWatchTarget(route))
        var daemon = real.apps[0]
        daemon.id = "com.any-app-any-speaker.audio-routed"
        daemon.name = "Sound service"
        try equal(SurfaceFacts.ownPlayback(daemon), true)
        let reason = try Wire.decode(Stats.self, from: Data(#"{"codec":"L24","sample_rate":48000,"channels":2,"path":"local","jitter_history_ms":[],"events":[],"delay_reason":"Waiting for a quiet moment."}"#.utf8))
        try equal(reason.delayReason, "Waiting for a quiet moment.")
        let runtime = try Wire.decode(Levels.self, from: Data(#"{"apps":[{"machine_id":"pc","id":"app","level_left":0,"level_right":0,"is_playing":true}],"outputs":[],"routes":[]}"#.utf8))
        try equal(runtime.apps.first?.isPlaying, true)
        try expectNil(levels.apps.first?.isPlaying)
        try testMissingVisualFields()
        try testPlaceChoices()
        try testGainLabels()
        try testDefaultOutputClicks()
        try testMachineColorsAndOriginalOutput()
        try await testVisualEndpoints()
        try await testStateWritesErrorsAndScopedIdentifiers()
        try await testAuthenticatedEventSnapshotsAndEOF()
        print("Passed: authenticated state/writes, places, place choices, gain labels, default-output clicks, machine colours, original outputs, history/incremental queries, cached PNG icons, missing visual fields, nullable metrics, SSE snapshots and EOF.")
    }
    static func testNearby() throws {
        let data = try JSONEncoder().encode(Fixture.contractState)
        try expectNil(Wire.decode(State.self, from: data).nearby)
        var fixture = try JSONSerialization.jsonObject(with: data) as! [String: Any]
        func snapshot(_ phase: String, _ code: Any, paired: Bool = false, available: Bool = true) throws -> Nearby {
            fixture["nearby"] = [
                "phase": phase, "paired": paired, "available": available, "tailscale": false,
                "peer": "Studio PC", "code": code, "message": ""
            ]
            let state = try Wire.decode(State.self, from: JSONSerialization.data(withJSONObject: fixture))
            guard let nearby = state.nearby else { throw CheckFailure(message: "Missing Nearby snapshot.") }
            return nearby
        }

        let digits = "01234567"
        let confirm = try snapshot("confirm", digits)
        guard confirm.comparison == digits, confirm.request(.approve) == ["action": "approve", "code": digits],
              confirm.request(.cancel) == ["action": "cancel"] else {
            throw CheckFailure(message: "Approval must carry exactly the displayed code, cancellation none.")
        }
        for invalid in ["", "1234567", "123456789", "1234567 ", "1234567a", "１２３４５６７８"] {
            try expectNil(snapshot("confirm", invalid).request(.approve))
        }
        let numeric = try snapshot("confirm", 12345678)
        try expectNil(numeric.request(.approve))
        try equal(numeric.request(.cancel), ["action": "cancel"])
        try expectNil(snapshot("confirm", digits, paired: true).request(.approve))
        try expectNil(snapshot("confirm", digits, available: false).request(.approve))
        try expectNil(snapshot("waiting", digits).request(.approve))
        try expectNil(snapshot("searching", digits).request(.approve))
        let paired = try snapshot("off", "", paired: true)
        try equal(paired.request(.resume), ["action": "resume"])
        try equal(paired.request(.forget), ["action": "forget"])
        try equal(snapshot("off", "").request(.start), ["action": "start"])
    }

    static func testMissingVisualFields() throws {
        let real = Fixture.state
        let levels = Fixture.levels
        try equal(real.profiles.count, 0)
        try expectFalse(real.settings.allowMultiplePlaces)
        try expectNil(real.apps.first?.iconId)
        try expectNil(real.apps.first?.playsHome)
        try expectNil(real.machines.first?.network)
        try equal(levels.machines.count, 0)
        try equal(SurfaceFacts.playsHome(real.apps[0], in: real), real.routes(for: real.apps[0]).isEmpty)
        try equal(SurfaceFacts.normalizedHome(false, destinations: []), true)
        try equal(SurfaceFacts.networkLabel(NetworkLink(kind: "wifi", bandGhz: 2.4), rttMs: 2.1), "Wi-Fi 2.4 GHz · 2.1 ms")
    }

    /// What a click on a pill or cell sends (V4): moves with one place, adds and removes with several.
    static func testPlaceChoices() throws {
        let pc = PlaceDestination(machineId: "pc"), air = PlaceDestination(machineId: "air")
        func choose(home: Bool, _ places: [PlaceDestination], _ machine: String, output: String? = nil,
                    isDefault: Bool = true, multiple: Bool) -> (home: Bool, destinations: [PlaceDestination])? {
            SurfaceFacts.choosePlace(home: home, destinations: places, appMachineId: "mac", machineId: machine,
                                     outputId: output, outputIsDefault: isDefault, multiple: multiple)
        }
        // One place: a pill moves the app; its current place sends nothing.
        let moved = try unwrap(choose(home: true, [], "pc", multiple: false))
        try expectFalse(moved.home); try equal(moved.destinations, [pc])
        try expectNil(choose(home: false, [pc], "pc", multiple: false))
        try expectNil(choose(home: true, [], "mac", multiple: false))
        let back = try unwrap(choose(home: false, [pc], "mac", multiple: false))
        try equal(back.home, true); try equal(back.destinations, [])
        // A window cell for a non-default output on the app's own machine is a destination, not home.
        let local = try unwrap(choose(home: true, [], "mac", output: "airpods", isDefault: false, multiple: false))
        try expectFalse(local.home); try equal(local.destinations, [PlaceDestination(machineId: "mac", outputId: "airpods")])
        // Several places: clicks add and remove; removing the last brings the app home.
        let added = try unwrap(choose(home: true, [pc], "air", multiple: true))
        try equal(added.home, true); try equal(added.destinations, [pc, air])
        let removed = try unwrap(choose(home: false, [pc], "pc", multiple: true))
        try equal(removed.home, true); try equal(removed.destinations, [])
        let homeOff = try unwrap(choose(home: true, [pc], "mac", multiple: true))
        try expectFalse(homeOff.home); try equal(homeOff.destinations, [pc])
        // A route that follows the default output matches the default output's cell.
        let followed = try unwrap(choose(home: false, [pc, air], "pc", output: "speakers", isDefault: true, multiple: true))
        try equal(followed.destinations, [air])
    }

    /// V14: a true minus, whole decibels on the grid, −∞ dB for silence and mute, never "−0".
    static func testGainLabels() throws {
        try equal(SurfaceFacts.gain(0.2512), "\u{2212}12 dB")
        try equal(SurfaceFacts.gain(0.01), "\u{2212}40 dB")
        try equal(SurfaceFacts.gain(0), "\u{2212}∞ dB")
        try equal(SurfaceFacts.gain(0.8, muted: true), "\u{2212}∞ dB")
        try equal(SurfaceFacts.gain(0.999), "0 dB")
        try equal(SurfaceFacts.gain(1), "0 dB")
        try equal(SurfaceFacts.gain(0.5, decimals: 1), "\u{2212}6.0 dB")
        try expectFalse(SurfaceFacts.gain(0.7).contains("-"))
    }

    /// V13: only this machine's outputs call the setter, the current default doesn't, and the mark
    /// moves only when the setter succeeds. The setter here is the recording fake, never CoreAudio.
    static func testDefaultOutputClicks() throws {
        var state = Fixture.contractState
        state.thisMachineId = "mac"
        let template = state.outputs[0]
        func output(_ machine: String, _ id: String, isDefault: Bool) -> Output {
            var o = template
            o.machineId = machine; o.id = id; o.name = id; o.isDefault = isDefault
            return o
        }
        state.outputs = [output("mac", "headphones", isDefault: true), output("mac", "speakers", isDefault: false),
                         output("pc", "speakers", isDefault: true), output("pc", "headset", isDefault: false)]
        let setter = RecordingDefaultOutput()
        try expectNil(try SurfaceFacts.chooseDefault(state.outputs[3], in: state, using: setter))
        try expectNil(try SurfaceFacts.chooseDefault(state.outputs[0], in: state, using: setter))
        try equal(setter.requests, [])
        let next = try unwrap(try SurfaceFacts.chooseDefault(state.outputs[1], in: state, using: setter))
        try equal(setter.requests, ["speakers"])
        try equal(next.outputs.map(\.isDefault), [false, true, true, false])
        setter.failure = CheckFailure(message: "refused")
        var refused = false
        do { _ = try SurfaceFacts.chooseDefault(next.outputs[0], in: next, using: setter) } catch { refused = true }
        try equal(refused, true)
        try equal(setter.requests, ["speakers", "headphones"])
    }

    /// V18: this machine is always its own colour and a wrong stored colour is repaired; others
    /// wait for their platform. V16: the original output is the recorded one, else the default.
    static func testMachineColorsAndOriginalOutput() throws {
        var state = Fixture.contractState
        let template = state.machines[0]
        func machine(_ id: String, _ platform: String, isSelf: Bool = false) -> Machine {
            var m = template; m.id = id; m.platform = platform; m.isSelf = isSelf; return m
        }
        let sequence = ["orange", "pink", "teal", "sand"]
        // md's Mac: stored orange for itself, given before its platform was known.
        let repaired = SurfaceFacts.machineColorNames([machine("me", "macOS", isSelf: true), machine("pc", "windows")],
                                                      assigned: ["me": "orange"], selfColor: "blue", sequence: sequence)
        try equal(repaired, ["me": "blue", "pc": "purple"])
        // A machine whose platform isn't known yet gets nothing, then its platform colour.
        let waiting = SurfaceFacts.machineColorNames([machine("me", "", isSelf: true), machine("air", "unknown")],
                                                     assigned: [:], selfColor: "blue", sequence: sequence)
        try equal(waiting, ["me": "blue"])
        try equal(SurfaceFacts.machineColorNames([machine("me", "", isSelf: true), machine("air", "macOS")],
                                                 assigned: waiting, selfColor: "blue", sequence: sequence), ["me": "blue", "air": "orange"])
        // Another machine that held this machine's colour gives it up.
        try equal(SurfaceFacts.machineColorNames([machine("me", "macos", isSelf: true), machine("air", "macos")],
                                                 assigned: ["me": "orange", "air": "blue"], selfColor: "blue", sequence: sequence),
                  ["me": "blue", "air": "orange"])
        // Original output: the route's recorded output, else the app's default.
        let app = state.apps[0]
        try equal(SurfaceFacts.originalOutput(app, in: state)?.isDefault, true)
        if let index = state.routes.firstIndex(where: { $0.sourceMachineId == app.machineId && $0.appId == app.id }),
           let other = state.outputs.first(where: { $0.machineId == app.machineId && !$0.isDefault }) {
            state.routes[index].homeOutputId = other.id
            try equal(SurfaceFacts.originalOutput(app, in: state)?.id, other.id)
            state.routes[index].homeFollowsDefault = true
            try equal(SurfaceFacts.originalOutput(app, in: state)?.isDefault, true)
        } else { throw CheckFailure(message: "The contract fixture needs a routed app with a second output.") }
    }

    static func testVisualEndpoints() async throws {
        let server = try FakeServer()
        defer { server.stop() }
        let client = server.client()
        let initial = try await client.state()
        try equal(initial.profiles.map(\.ceilingMs), [500, 100, 25])
        try equal(initial.machines.last?.network?.bandGhz, 5)
        try equal(initial.apps.first?.iconId, "0123456789abcdef")
        let levels = try await client.levels()
        try equal(levels.machines.first?.rttMs, 2.1)
        try expectNil(levels.machines.last?.rttMs)
        let destination = PlaceDestination(machineId: "pc")
        let moved = try await client.places(machineId: "mac", appId: "safari", home: false,
                                             destinations: [destination], profile: "live")
        let safari = moved.app(machine: "mac", id: "safari")!
        try equal(moved.routes(for: safari).count, 1)
        try equal(moved.routes(for: safari).first?.outputId, "speakers")
        try equal(moved.routes(for: safari).first?.profile, "live")
        try expectFalse(SurfaceFacts.playsHome(safari, in: moved))
        do {
            _ = try await client.places(machineId: "mac", appId: "safari", home: true, destinations: [destination])
            throw CheckFailure(message: "Multiple places must be refused while disabled")
        } catch { try equal((error as? ClientError)?.localizedDescription, "Turn on playing in more than one place first.") }
        let enabled = try await client.update(path: "settings", fields: ["allow_multiple_places": .bool(true)])
        try equal(enabled.settings.allowMultiplePlaces, true)
        let added = try await client.places(machineId: "mac", appId: "safari", home: true, destinations: [destination])
        try equal(added.app(machine: "mac", id: "safari")?.playsHome, true)
        try equal(added.routes(for: added.app(machine: "mac", id: "safari")!).count, 1)
        let home = try await client.places(machineId: "mac", appId: "safari", home: false, destinations: [])
        try equal(home.app(machine: "mac", id: "safari")?.playsHome, true)
        try equal(home.routes(for: home.app(machine: "mac", id: "safari")!).count, 0)
        let history = try await client.history(routeId: "route / &?")
        try equal(history.capacity, 600)
        try equal(history.intervalMs, 1000)
        try equal(history.samples.count, 2)
        try equal(history.samples.first?.delayMs, 61.2)
        try equal(history.samples.first?.late, 1)
        try expectNil(history.samples.first?.jitterMs)
        try expectNil(history.samples.first?.rttMs)
        let next = try await client.history(routeId: "route / &?", sinceTMs: 120000)
        try equal(next.samples.map(\.tMs), [121000])
        let ping = try await client.history(machineId: "pc")
        try expectNil(ping.samples.first?.rttMs)
        try equal(ping.samples.last?.rttMs, 2.1)
        try expectNil(ping.samples.last?.delayMs)
        let icon = try await client.icon("0123456789abcdef")
        try equal(icon.starts(with: [137, 80, 78, 71]), true)
        let cached = try await client.icon("0123456789abcdef")
        try equal(cached, icon) // Fake refuses any duplicate request for this immutable icon.
        do {
            _ = try await client.icon("ffffffffffffffff")
            throw CheckFailure(message: "Missing icon should fail")
        } catch { try equal((error as? ClientError)?.localizedDescription, "This icon is not ready yet.") }
        let retried = try await client.icon("ffffffffffffffff")
        try equal(retried, icon) // A 404 must not be cached across later state changes.
        do {
            _ = try await client.history(machineId: "missing")
            throw CheckFailure(message: "Missing history should fail")
        } catch { try equal((error as? ClientError)?.localizedDescription, "That history is no longer available.") }
    }

    static func testStateWritesErrorsAndScopedIdentifiers() async throws {
        let server = try FakeServer()
        defer { server.stop() }
        let client = server.client()
        try await client.perform("permission")
        try await client.perform("shutdown")
        let state = try await client.state()
        try equal(state.thisMachineId, "mac")
        try equal(state.apps.count, 6)
        try expectNil(state.routes.first?.stats.fallbackGapMs)
        try equal(state.routes.first?.stats.path, "fake")
        let changed = try await client.update(path: "app", fields: [
            "machine_id": .string("pc"), "app_id": .string("music"), "volume": .number(0.25), "muted": .bool(true)])
        try equal(changed.app(machine: "pc", id: "music")?.volume, 0.25)
        try equal(changed.app(machine: "pc", id: "music")?.muted, true)
        try equal(changed.app(machine: "mac", id: "music")?.volume, 0.82)
        try equal(changed.revision, state.revision + 1)
        let routeFields: [String: JSONValue] = ["machine_id": .string("mac"), "app_id": .string("safari"),
            "destination_machine_id": .string("pc"), "output_id": .string("speakers")]
        let routed = try await client.update(path: "route", fields: routeFields)
        try equal(routed.routes.count, 3)
        try equal(routed.routes.last?.sourceMachineId, "mac")
        try equal(routed.routes.last?.appId, "safari")
        let restored = try await client.update(path: "unroute", fields: routeFields)
        try equal(restored.routes.count, 2)
        let paused = try await client.update(path: "settings", fields: ["enabled": .bool(false)])
        try expectFalse(paused.settings.enabled)
        let rules = try await client.update(path: "rules", fields: ["wake": .bool(false)])
        try expectFalse(rules.rules.wake)
        let brought = try await client.update(path: "bring-here", fields: ["machine_id": .string("mac")])
        try equal(brought.notice, "Moved 1 app here. Music is private and stayed.")
        try equal(brought.routes.count, 1)
        try equal(brought.routes.first?.sourceMachineId, "pc")
        try equal(brought.routes.first?.effectiveMachineId, "mac")
        try equal(brought.app(machine: "pc", id: "music")?.volume, 0.25)
        do {
            _ = try await client.update(path: "app", fields: ["machine_id": .string("mac"),
                "app_id": .string("music"), "volume": .number(2)])
            throw CheckFailure(message: "Expected a plain-language API refusal")
        } catch { try equal((error as? ClientError)?.localizedDescription ?? "Unexpected check failure", "Choose a quieter app level.") }
        do {
            _ = try await server.client(token: "wrong").state()
            throw CheckFailure(message: "A missing bearer token must be rejected")
        } catch { try equal((error as? ClientError)?.localizedDescription ?? "Unexpected check failure", "Reconnect to the sound service.") }
    }

    static func testAuthenticatedEventSnapshotsAndEOF() async throws {
        let server = try FakeServer()
        defer { server.stop() }
        let received = ReceivedStates()
        try await server.client().events { state in await received.append(state.revision) }
        let revisions = await received.values
        try equal(revisions, [1, 2])
        // EOF returns to the Store, which reconnects and replaces its complete model.
    }
}

private actor ReceivedStates {
    var values: [UInt64] = []
    func append(_ value: UInt64) { values.append(value) }
}

private final class FakeServer {
    private let process = Process()
    private let session: URLSession
    private let directory: URL
    private let port: Int

    init() throws {
        let target = ProcessInfo.processInfo.environment["CARGO_TARGET_DIR"]
            ?? NSTemporaryDirectory()
        directory = URL(fileURLWithPath: target).appending(path: "menubar-tests-" + UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let fixtureURL = directory.appending(path: "state.json")
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        var fixture = Fixture.contractState
        // Two apps with the same id on different machines exercise opaque/scoped IDs.
        fixture.apps[3].id = "music"
        fixture.routes[1].appId = "music"
        fixture.apps[0].private = true
        try encoder.encode(fixture).write(to: fixtureURL)
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 3
        config.timeoutIntervalForResource = 5
        session = URLSession(configuration: config)
        process.executableURL = URL(fileURLWithPath: "/usr/bin/env")
        process.arguments = ["python3", "-u", Bundle.module.url(forResource: "fake_server", withExtension: "py")!.path, fixtureURL.path]
        let pipe = Pipe()
        process.standardOutput = pipe
        process.standardError = FileHandle.nullDevice
        try process.run()
        var line = Data()
        while let byte = try pipe.fileHandleForReading.read(upToCount: 1), !byte.isEmpty, byte[0] != 10 {
            line.append(byte)
            if line.count > 10 { break }
        }
        guard let text = String(data: line, encoding: .utf8), let parsed = Int(text) else {
            if process.isRunning { process.terminate(); process.waitUntilExit() }
            throw ClientError.unavailable
        }
        port = parsed
    }
    func client(token: String = "test-local-token") -> APIClient {
        APIClient(baseURL: URL(string: "http://127.0.0.1:\(port)/v1")!, token: token, session: session)
    }
    func stop() {
        session.invalidateAndCancel()
        if process.isRunning { process.terminate(); process.waitUntilExit() }
        try? FileManager.default.removeItem(at: directory)
    }
}

private struct CheckFailure: Error { let message: String }
private func equal<T: Equatable>(_ actual: T, _ expected: T) throws {
    guard actual == expected else { throw CheckFailure(message: "Expected \(expected), received \(actual).") }
}
private func expectNil<T>(_ actual: T?) throws {
    guard actual == nil else { throw CheckFailure(message: "Expected an unknown measurement.") }
}
private func unwrap<T>(_ value: T?) throws -> T {
    guard let value else { throw CheckFailure(message: "Expected a change to send.") }
    return value
}
private func expectFalse(_ actual: Bool) throws {
    guard !actual else { throw CheckFailure(message: "Expected false.") }
}

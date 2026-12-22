import AppKit
import AVFoundation
import SwiftUI
import AudioRouteClient

@MainActor
final class Store: ObservableObject {
    @Published var state = AudioRouteClient.State.empty { didSet { MachinePalette.register(state.machines) } }
    @Published var connected = false
    @Published var busy = false
    @Published private(set) var nearbyRequest: Task<Void, Never>?
    @Published private(set) var nearbyError: String?
    @Published var starting = false
    @Published var notice: String?
    @Published var permissionAttempted = false
    @Published var inputMessage: String?
    @Published var inputNeedsSettings = false
    let readings = LiveReadings()
    @Published private(set) var requestingInput = false
    @Published var message: String?
    @Published var selectedView: Surface = .routes
    @Published var selectedAppKey: String?
    @Published var hovered: MonitorTarget?
    @Published var hoverAnchor: CGPoint = .zero
    @Published var watching: [MonitorTarget] = []
    @Published var histories: [String: [HistorySample]] = [:]
    @Published var historyUnavailable: Set<String> = []
    /// Window chrome measured by the AppDelegate, so the toolbar row can share the title bar.
    @Published var chromeHeight: CGFloat = 28
    @Published var chromeLeading: CGFloat = 77
    @Published var recentMachines = UserDefaults.standard.stringArray(forKey: "recentMachines") ?? []
    @Published var selectedRoute: String?
    @Published var showVirtualOutputs = UserDefaults.standard.bool(forKey: "showVirtualOutputs") {
        didSet { UserDefaults.standard.set(showVirtualOutputs, forKey: "showVirtualOutputs") }
    }
    /// Rows present when the panel opened stay put while it is open, so a pill never moves under the pointer.
    private(set) var panelOpen = false
    private var stickyRows = Set<String>()
    private var historyTasks: [String: Task<Void, Never>] = [:]
    private var hoverDismissal: Task<Void, Never>?
    private var windowVisible = false
    let snapshot: Bool
    /// V13: the system default output's setter. Only the live app passes the CoreAudio one.
    let defaultOutput: any DefaultOutputSetting
    /// V17: "Open at login". Only the live app passes the system's login item.
    let loginItem: any LoginItemSetting
    @Published private(set) var opensAtLogin = false
    @Published private(set) var loginNeedsApproval = false
    /// While a surface is open, outputs keep the order they opened with, so making one the
    /// default never moves the tile or column that was just clicked.
    private var outputOrder: [String: Int] = [:]
    private var noticeDismissal: Task<Void, Never>?
    private var connection: Task<Void, Never>?
    private var client: APIClient?
    private var service: Process?
    private var startupFailure: String?
    private var startTimeout: Task<Void, Never>?
    /// Set when Quit asked the service to stop, so its exit isn't reported as a failure.
    private var stopRequested = false
    private(set) var shutdownComplete = false
    private var meters: Task<Void, Never>?
    private var volumeDrafts: [String: (machine: String, app: String, value: Double)] = [:]
    private var volumeSending = Set<String>()
    /// V15: the service runs whenever the app is open. Launch connects to a service that is
    /// already answering, and otherwise starts one; only tests and checks pass --no-autostart.
    /// The old `startServiceWithApp` default is no longer read.
    private var autostartPending = false

    init(snapshot: Bool = false, down: Bool = false, starting: Bool = false, failure: String? = nil,
         defaultOutput: any DefaultOutputSetting = RecordingDefaultOutput(),
         loginItem: any LoginItemSetting = RecordingLoginItem()) {
        self.snapshot = snapshot
        self.defaultOutput = defaultOutput
        self.loginItem = loginItem
        if snapshot {
            MachinePalette.persist = false
            if down { self.starting = starting; message = failure ?? ClientError.unavailable.localizedDescription }
            else { state = Fixture.state; connected = true; selectedRoute = state.routes.first?.id }
        }
    }

    // MARK: Connection and the service
    func launch(autostart: Bool) {
        autostartPending = autostart
        starting = autostart
        connect()
    }
    func connect() {
        guard !snapshot else { return }
        connection?.cancel()
        connection = Task { [weak self] in
            while !Task.isCancelled {
                guard let self else { return }
                do {
                    let client = try APIClient.local()
                    self.client = client
                    // A fresh bootstrap may have a lower revision after a daemon restart.
                    self.state = try await client.state()
                    self.historyTasks.values.forEach { $0.cancel() }; self.historyTasks.removeAll()
                    self.histories.removeAll(); self.readings.clear(); self.historyUnavailable.removeAll()
                    self.reconcileHistory()
                    self.loadIcons()
                    self.connected = true
                    self.starting = false
                    self.autostartPending = false
                    self.message = self.startupFailure
                    try await client.events { [weak self] state in
                        await self?.accept(state)
                    }
                    if !Task.isCancelled { self.markDisconnected(ClientError.unavailable) }
                } catch {
                    if Task.isCancelled { return }
                    self.markDisconnected(error)
                    if self.autostartPending {
                        self.autostartPending = false
                        self.startService()
                        return
                    }
                }
                do { try await Task.sleep(for: .seconds(3)) } catch { return }
            }
        }
    }
    private func markDisconnected(_ error: Error) {
        // While this app's own service still runs, losing it reads as starting again, not stopped;
        // its exit (the termination handler) or the start timeout says stopped.
        if connected, service?.isRunning == true, !stopRequested {
            starting = true
            armStartTimeout()
        }
        if let nearbyRequest { nearbyRequest.cancel(); self.nearbyRequest = nil }
        if nearbyError != nil { nearbyError = nil }
        connected = false
        client = nil
        hovered = nil
        message = startupFailure ?? (error as? ClientError)?.localizedDescription ?? ClientError.unavailable.localizedDescription
    }
    private func armStartTimeout() {
        startTimeout?.cancel()
        startTimeout = Task { [weak self] in
            do { try await Task.sleep(for: .seconds(20)) } catch { return }
            guard let self, !self.connected else { return }
            self.starting = false
            self.message = self.startupFailure ?? "The sound service is running but isn’t answering."
        }
    }
    private func accept(_ next: AudioRouteClient.State) {
        guard next.revision >= state.revision else { return }
        // Without a live sample, use the new bootstrap values the next time a surface opens.
        if meters == nil { readings.clear() }
        if nearbyError != nil && state.nearby != next.nearby { nearbyError = nil }
        state = next
        loadIcons()
    }
    /// Launch and Restart both come here. No shell, install, LaunchAgent or permission request.
    func startService() {
        guard !snapshot else { return }
        stopRequested = false
        if service?.isRunning == true {
            starting = true
            connect()
            armStartTimeout()
            return
        }
        let executable = URL(fileURLWithPath: CommandLine.arguments[0]).standardizedFileURL
        let paths = [Bundle.main.bundleURL.appending(path: "Contents/MacOS/audio-routed").path,
                     ProcessInfo.processInfo.environment["AUDIO_ROUTED_PATH"],
                     executable.deletingLastPathComponent().appending(path: "audio-routed").path,
                     Bundle.main.bundleURL.deletingLastPathComponent().appending(path: "audio-routed").path,
                     URL.homeDirectory.appending(path: ".local/bin/audio-routed").path,
                     "/usr/local/bin/audio-routed"].compactMap { $0 }
        guard let path = paths.first(where: { $0.hasPrefix("/") && FileManager.default.isExecutableFile(atPath: $0) }) else {
            starting = false
            message = "The sound service isn’t installed beside this app. Put audio-routed beside the app, then Restart."
            return
        }
        let process = Process()
        process.executableURL = URL(fileURLWithPath: path)
        process.arguments = ["--audible"]
        process.standardOutput = FileHandle.nullDevice
        let pipe = Pipe()
        let log = StartupLog()
        process.standardError = pipe
        pipe.fileHandleForReading.readabilityHandler = { handle in
            let data = handle.availableData
            if data.isEmpty { handle.readabilityHandler = nil }
            else { log.append(data) }
        }
        process.terminationHandler = { [weak self] child in
            let pid = child.processIdentifier
            Task { @MainActor [weak self] in
                // Let the pipe reader collect the final error before translating it.
                try? await Task.sleep(for: .milliseconds(100))
                guard let self, self.service?.processIdentifier == pid, !self.shutdownComplete, !self.stopRequested else { return }
                self.starting = false
                self.startupFailure = log.words()
                self.message = self.startupFailure
            }
        }
        do {
            try process.run()
            service = process
            startupFailure = nil
            starting = true
            message = nil
            connect()
            armStartTimeout()
        } catch {
            pipe.fileHandleForReading.readabilityHandler = nil
            starting = false
            message = "The sound service couldn’t start. Check that audio-routed is built for this Mac."
        }
    }
    var permissionMissing: Bool { problems.contains { isLocalPermission($0) } }
    func isLocalPermission(_ problem: Problem) -> Bool {
        problem.code == "capture_permission" && (problem.machineId == nil || problem.machineId == state.thisMachineId)
    }
    func allowCapture() {
        guard !snapshot, !busy, connected, let client else { return }
        busy = true
        message = "Checking System Audio Recording access…"
        Task { [self] in
            defer { busy = false }
            do {
                try await client.perform("permission")
                permissionAttempted = true
                state = try await client.state()
                if permissionMissing {
                    openCaptureSettings()
                    message = "Still not allowed. System Settings is open: turn on Any App, Any Speaker under System Audio Recording, then click Allow again."
                } else {
                    message = "System Audio Recording is allowed. Sharing tries again now."
                }
            } catch {
                permissionAttempted = true
                openCaptureSettings()
                let reason = (error as? ClientError)?.localizedDescription ?? "Permission couldn’t be requested."
                message = "\(reason) System Settings is open: turn on System Audio Recording there, then click Allow again."
            }
        }
    }
    func openCaptureSettings() {
        guard !snapshot, let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture") else { return }
        NSWorkspace.shared.open(url)
    }
    func quit() {
        guard !snapshot, !busy else { return }
        guard connected else {
            // Quit stops everything, including a service of ours that hasn't answered yet.
            stopRequested = true
            if service?.isRunning == true { service?.terminate() }
            shutdownComplete = true; NSApp.terminate(nil); return
        }
        busy = true
        Task { [self] in
            defer { busy = false }
            do {
                let client = try APIClient.local()
                stopRequested = true
                try await client.perform("shutdown")
                shutdownComplete = true
                NSApp.terminate(nil)
            } catch {
                message = (error as? ClientError)?.localizedDescription ?? "The sound service couldn’t stop. Try Quit again."
            }
        }
    }

    // MARK: Writes
    func sendInput(_ input: AudioInput, to output: Output, profile: String) {
        guard !snapshot, !busy, !requestingInput, connected, state.settings.enabled,
              input.machineId == state.thisMachineId, output.machineId != input.machineId else { return }
        inputMessage = nil
        inputNeedsSettings = false
        requestingInput = true
        Task { [self] in
            defer { requestingInput = false }
            let status = AVCaptureDevice.authorizationStatus(for: .audio)
            let allowed = status == .notDetermined ? await AVCaptureDevice.requestAccess(for: .audio) : status == .authorized
            guard allowed else {
                inputNeedsSettings = true
                inputMessage = "Allow Microphone access in Privacy & Security, then send again."
                return
            }
            guard connected, !busy, state.settings.enabled, state.thisMachineId == input.machineId, let client else {
                inputMessage = "Check the connection and click Send again."
                return
            }
            do {
                let next = try await client.update(path: "input", fields: [
                    "action": .string("send"), "machine_id": .string(input.machineId),
                    "input_id": .string(input.id), "destination_machine_id": .string(output.machineId),
                    "output_id": .string(output.id), "profile": .string(profile)])
                accept(next)
            } catch {
                inputMessage = (error as? ClientError)?.localizedDescription ?? "The input couldn’t start."
            }
        }
    }
    func stopInput(_ route: Route) {
        guard route.isInput else { return }
        inputMessage = nil
        if route.sourceMachineId == state.thisMachineId {
            write("input", ["action": .string("stop"), "machine_id": .string(route.sourceMachineId),
                            "input_id": .string(route.appId)])
        } else {
            write("unroute", ["machine_id": .string(route.sourceMachineId), "app_id": .string(route.appId),
                              "destination_machine_id": .string(state.thisMachineId), "output_id": .string(route.outputId)])
        }
    }
    func openInputSettings() {
        guard !snapshot, let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone") else { return }
        NSWorkspace.shared.open(url)
    }
    // The button captures the snapshot that drew the code, not a fresh code at click time.
    // Never retry an approval after a disconnect or send it for a replacement peer.
    func changeNearby(_ action: Nearby.Action, from displayed: Nearby) {
        guard !snapshot, connected, let client, nearbyRequest == nil, displayed == state.nearby else { return }
        nearbyError = nil
        nearbyRequest = Task { [self] in
            defer { if !Task.isCancelled { nearbyRequest = nil } }
            do {
                let next = try await client.changeNearby(action, from: displayed)
                guard !Task.isCancelled else { return }
                accept(next)
            } catch {
                guard !Task.isCancelled, state.nearby == displayed else { return }
                nearbyError = (error as? ClientError)?.localizedDescription ?? "The sound service didn’t respond. Try again."
            }
        }
    }

    func write(_ path: String, _ fields: [String: JSONValue]) {
        writeSequence([(path, fields)])
    }
    /// Writes run one after another; a refusal stops the rest.
    private func writeSequence(_ steps: [(String, [String: JSONValue])]) {
        guard !snapshot, !busy, let client, connected, !steps.isEmpty else { return }
        busy = true
        Task { [self] in
            defer { busy = false }
            do {
                var last: AudioRouteClient.State?
                for (path, fields) in steps { last = try await client.update(path: path, fields: fields) }
                if let last { accept(last); show(notice: last.notice) }
                message = nil
            }
            catch { message = (error as? ClientError)?.localizedDescription ?? "The change didn’t reach the sound service. Try again." }
        }
    }
    private func show(notice words: String?) {
        guard let words else { return }
        noticeDismissal?.cancel()
        notice = words
        noticeDismissal = Task { [weak self] in
            do { try await Task.sleep(for: .seconds(6)) } catch { return }
            self?.notice = nil
        }
    }
    func app(_ app: AudioApp, _ fields: [String: JSONValue]) {
        var fields = fields
        fields["machine_id"] = .string(app.machineId)
        fields["app_id"] = .string(app.id)
        write("app", fields)
    }
    /// Volume follows the slider while it moves: one request in flight per app, the newest value next.
    func setVolume(_ app: AudioApp, _ value: Double) {
        guard !snapshot, connected, client != nil else { return }
        volumeDrafts[app.key] = (app.machineId, app.id, value)
        if let index = state.apps.firstIndex(where: { $0.key == app.key }) { state.apps[index].volume = value }
        sendVolume(app.key)
    }
    private func sendVolume(_ key: String) {
        guard !volumeSending.contains(key), let draft = volumeDrafts.removeValue(forKey: key), let client else { return }
        volumeSending.insert(key)
        Task { [self] in
            do {
                let next = try await client.update(path: "app", fields: ["machine_id": .string(draft.machine),
                                                                         "app_id": .string(draft.app), "volume": .number(draft.value)])
                if volumeDrafts[key] == nil { accept(next) }
            } catch {
                message = (error as? ClientError)?.localizedDescription ?? "The volume change didn’t reach the sound service."
            }
            volumeSending.remove(key)
            if volumeDrafts[key] != nil { sendVolume(key) }
        }
    }

    // MARK: Places (V1, V4)
    enum Place {
        case off, home, away(Route)
        var words: String {
            switch self { case .off: "Off"; case .home: "Original output"; case .away(let route): route.state == "active" ? "Playing" : "Waiting" }
        }
    }
    var supportsPlaces: Bool { !state.profiles.isEmpty }
    func playsHome(_ app: AudioApp) -> Bool { SurfaceFacts.playsHome(app, in: state) }
    func place(_ app: AudioApp, machine: Machine, output: Output?) -> Place {
        let routes = state.routes(for: app)
        if let output {
            if let route = routes.first(where: { $0.destinationMachineId == machine.id && ($0.outputId == output.id || ($0.outputId.isEmpty && output.isDefault)) }) {
                return .away(readings.route(route))
            }
            return app.machineId == machine.id && output.isDefault && playsHome(app) ? .home : .off
        }
        if app.machineId == machine.id && playsHome(app) { return .home }
        if let route = routes.first(where: { $0.destinationMachineId == machine.id }) { return .away(readings.route(route)) }
        return .off
    }
    var audioUnavailable: Bool {
        state.machines.contains { ($0.isSelf || $0.connected) && $0.mediaAvailable == false }
    }
    func reachable(_ machine: Machine) -> Bool { machine.isSelf || (machine.online && machine.connected) }
    func blockedReason(_ app: AudioApp, machine: Machine, output: Output?) -> String? {
        guard machine.id != app.machineId else { return nil }
        if app.private { return "\(app.name) is kept on \(displayName(state.machine(app.machineId)))" }
        if machine.mediaAvailable == false || state.machine(app.machineId)?.mediaAvailable == false {
            // Leave a waiting destination removable from a group of outputs.
            if case .off = place(app, machine: machine, output: output) {
                return "Audio connection unavailable · retrying"
            }
        }
        if !reachable(machine) { return "\(displayName(machine)) · \(linkSummary(machine))" }
        if !state.settings.enabled { return "Sharing is paused, so every app plays on its original output" }
        return nil
    }
    func choosePlace(_ app: AudioApp, machine: Machine, output: Output?) {
        guard connected, !busy, blockedReason(app, machine: machine, output: output) == nil else { return }
        noteRecent(machine.id)
        guard let next = SurfaceFacts.choosePlace(
            home: playsHome(app), destinations: SurfaceFacts.destinations(app, in: state), appMachineId: app.machineId,
            machineId: machine.id, outputId: output?.id, outputIsDefault: output?.isDefault ?? true,
            multiple: state.settings.allowMultiplePlaces && supportsPlaces) else { return }
        setPlaces(app, home: next.home, destinations: next.destinations)
    }
    private func noteRecent(_ machine: String) {
        guard machine != state.thisMachineId else { return }
        recentMachines.removeAll { $0 == machine }; recentMachines.insert(machine, at: 0)
        recentMachines = Array(recentMachines.prefix(12))
        UserDefaults.standard.set(recentMachines, forKey: "recentMachines")
    }
    private func setPlaces(_ app: AudioApp, home: Bool, destinations: [PlaceDestination], profile: String? = nil) {
        let ids: [String: JSONValue] = ["machine_id": .string(app.machineId), "app_id": .string(app.id)]
        guard supportsPlaces else {
            // An older daemon without /places: one place, through its route and unroute calls.
            if let profile { self.app(app, ["profile": .string(profile)]); return }
            var steps: [(String, [String: JSONValue])] = []
            if !state.routes(for: app).isEmpty { steps.append(("unroute", ids)) }
            if !home, let place = destinations.first {
                steps.append(("route", ids.merging(["destination_machine_id": .string(place.machineId),
                                                    "output_id": place.outputId.map(JSONValue.string) ?? .null]) { $1 }))
            }
            writeSequence(steps)
            return
        }
        write("places", ids.merging([
            "home": .bool(SurfaceFacts.normalizedHome(home, destinations: destinations)),
            "destinations": .array(destinations.map { .object(["machine_id": .string($0.machineId),
                                                                "output_id": $0.outputId.map(JSONValue.string) ?? .null]) }),
            "profile": profile.map(JSONValue.string) ?? .null]) { $1 })
    }
    func bringHome(_ app: AudioApp) { setPlaces(app, home: true, destinations: []) }
    func setProfile(_ app: AudioApp, _ profile: String) {
        guard app.profile != profile else { return }
        setPlaces(app, home: playsHome(app), destinations: SurfaceFacts.destinations(app, in: state), profile: profile)
    }
    func bringHere() { write("bring-here", ["machine_id": .string(state.thisMachineId)]) }

    // MARK: Open at login (V17)
    /// Reads the system's own record, so a change in System Settings shows up next time.
    func refreshLoginItem() {
        let status = loginItem.status
        if opensAtLogin != (status != .off) { opensAtLogin = status != .off }
        if loginNeedsApproval != (status == .needsApproval) { loginNeedsApproval = status == .needsApproval }
    }
    func setOpenAtLogin(_ on: Bool) {
        do { try loginItem.set(on) }
        catch { message = on ? "This Mac didn’t add the app to its login items. Try again, or add it in System Settings › General › Login Items." : "This Mac didn’t remove the app from its login items. Remove it in System Settings › General › Login Items." }
        refreshLoginItem()
    }

    // MARK: This Mac's output (V13)
    func canMakeDefault(_ output: Output) -> Bool { SurfaceFacts.canMakeDefault(output, in: state) }
    func isThisMac(_ output: Output) -> Bool { output.machineId == state.thisMachineId }
    /// Plays this Mac's sound through the output, as the Sound menu does. The daemon notices the
    /// change and confirms it; the mark moves now so the click answers at once.
    func makeDefault(_ output: Output) {
        do {
            guard let next = try SurfaceFacts.chooseDefault(output, in: state, using: defaultOutput) else { return }
            state = next
        } catch {
            message = (error as? LocalizedError)?.errorDescription ?? "This Mac’s output didn’t change. Try again, or choose it in the Sound menu."
        }
    }

    // MARK: What the surfaces show
    var visibleApps: [AudioApp] { state.apps.filter { !SurfaceFacts.ownPlayback($0) } }
    func playing(_ app: AudioApp) -> Bool { app.isPlaying || !state.routes(for: app).isEmpty }
    var visibleOutputs: [Output] {
        let outputs = state.outputs.filter { output in
            showVirtualOutputs || !output.isVirtual || state.routes.contains {
                ($0.destinationMachineId == output.machineId && ($0.outputId == output.id || ($0.outputId.isEmpty && output.isDefault))) ||
                ($0.effectiveMachineId == output.machineId && $0.effectiveOutputId == output.id)
            }
        }
        return outputs.sorted { (rank($0.machineId), orderIndex($0)) < (rank($1.machineId), orderIndex($1)) }
    }
    /// Default first when a surface opens; after that each output keeps its place until all close.
    private func orderIndex(_ output: Output) -> Int { outputOrder[output.key] ?? (output.isDefault ? 1_000 : 1_001) }
    private func rank(_ machine: String) -> Int {
        machine == state.thisMachineId ? -1 : state.machines.firstIndex { $0.id == machine } ?? 999
    }
    func ordered(_ apps: [AudioApp]) -> [AudioApp] {
        apps.sorted { (rank($0.machineId), $0.name.lowercased(), $0.id) < (rank($1.machineId), $1.name.lowercased(), $1.id) }
    }
    /// This Mac, then the three most recently used other machines (V2), in a stable order.
    var panelMachines: [Machine] {
        let peers = state.machines.filter { !$0.isSelf }
        let chosen = Set((recentMachines.filter { id in peers.contains { $0.id == id } } + peers.map(\.id)).prefix(3))
        return state.machines.filter { $0.isSelf } + peers.filter { chosen.contains($0.id) }
    }
    var panelApps: [AudioApp] { ordered(visibleApps.filter { playing($0) || stickyRows.contains($0.key) }) }
    var idleApps: [AudioApp] { ordered(visibleApps.filter { !playing($0) && !stickyRows.contains($0.key) }) }
    var panelOutputs: [Output] {
        let shown = Set(panelMachines.map(\.id))
        return visibleOutputs.filter { shown.contains($0.machineId) }
    }
    func windowApps(machine: String, search: String) -> [AudioApp] {
        ordered(visibleApps.filter { $0.machineId == machine && playing($0) && (search.isEmpty || $0.name.localizedCaseInsensitiveContains(search)) })
    }
    var selectedApp: AudioApp? {
        if let key = selectedAppKey, let app = visibleApps.first(where: { $0.key == key }) { return app }
        return ordered(visibleApps.filter { playing($0) }).first
    }
    func duplicateName(_ app: AudioApp) -> Bool {
        visibleApps.contains { $0.key != app.key && $0.name.caseInsensitiveCompare(app.name) == .orderedSame && playing($0) == playing(app) }
    }
    /// "Mac" or "PC", or the machine's own name when two machines would share that word.
    func sourceTag(_ app: AudioApp) -> String {
        func word(_ machine: Machine?) -> String {
            switch machine?.platform { case "windows": "PC"; case "linux": "Linux"; default: "Mac" }
        }
        let machine = state.machine(app.machineId)
        let others = visibleApps.filter { $0.key != app.key && $0.name.caseInsensitiveCompare(app.name) == .orderedSame }
        if others.contains(where: { word(state.machine($0.machineId)) == word(machine) }) { return machine?.name ?? word(machine) }
        return word(machine)
    }
    func placeSummary(_ app: AudioApp) -> String {
        // A machine tag already names the source of a duplicate.
        let source = duplicateName(app) ? "" : displayName(state.machine(app.machineId)) + " · "
        func sentence(_ words: String) -> String { source.isEmpty ? words.prefix(1).uppercased() + words.dropFirst() : source + words }
        let routes = state.routes(for: app)
        let count = routes.count + (playsHome(app) ? 1 : 0)
        if routes.isEmpty { return sentence("plays on \(originalOutputName(app) ?? "its original output")") }
        if count == 1, let route = routes.first { return sentence("plays on \(displayName(state.machine(route.destinationMachineId)))") }
        return sentence("plays on \(count) outputs")
    }
    func routeWords(_ route: Route) -> String {
        let app = state.sourceName(route)
        let destination = displayName(state.machine(route.destinationMachineId))
        switch route.state {
        case "active":
            let detail = ["\(app) → \(destination)", SurfaceFacts.mediaPath(route.stats), "\(delayWords(route.stats.delayMs)) estimated delay"]
            return (detail + SurfaceFacts.badges(route)).joined(separator: " · ")
        case "fallback":
            return "\(destination) isn’t reachable, so \(app) plays on its original output until it’s back" + (SurfaceFacts.retry(route.retryAfterMs).map { ". \($0)" } ?? "")
        case "paused": return "Sharing is paused, so \(app) plays on its original output"
        case "waking": return "Waking \(destination)…"
        default: return "\(app) can’t play on \(destination) right now"
        }
    }
    func routeFacts(_ route: Route) -> String {
        guard route.state == "active" else {
            return route.state == "fallback" ? "On its original output for now" : route.state == "paused" ? "Paused" : "Not playing"
        }
        let quality = SurfaceFacts.badges(route).first ?? (route.stats.bitExact == true ? "Bit-exact" : route.stats.codec)
        let gaps = route.stats.dropouts.map { "\($0) \($0 == 1 ? "gap" : "gaps")" }
        return [SurfaceFacts.mediaPath(route.stats), quality, gaps].compactMap { $0 }.joined(separator: " · ")
    }
    func linkSummary(_ machine: Machine) -> String {
        if machine.mediaAvailable == false { return "Audio unavailable · retrying" }
        if machine.isSelf { return SurfaceFacts.networkLabel(machine.network) }
        guard machine.connected else { return machine.online ? "Waiting to connect" : "Offline" }
        // Ping is labelled wherever it is shown, so it never reads as a delay (same as the tray).
        return SurfaceFacts.networkLabel(machine.network, rttMs: readings.machineRTT[machine.id]) + (readings.machineRTT[machine.id] == nil ? "" : " ping")
    }
    /// Where the app played before it was moved (V16): the output its route recorded, or its
    /// computer's default output when it followed the default or hasn't moved.
    func originalOutput(_ app: AudioApp) -> Output? { SurfaceFacts.originalOutput(app, in: state) }
    func originalOutputName(_ app: AudioApp) -> String? { originalOutput(app)?.name }
    /// "Back to External Headphones", or the plain words when the output isn't known.
    func backWords(_ app: AudioApp) -> String { "Back to \(originalOutputName(app) ?? "original output")" }
    func localOutput(_ app: AudioApp) -> Output? {
        guard state.routes(for: app).isEmpty else { return nil }
        return state.outputs.first { $0.machineId == app.machineId && $0.isDefault }
    }
    var problems: [Problem] {
        var seen = Set<String>()
        return (state.problems + state.routes.flatMap(\.problems)).filter { problem in
            let route = route(for: problem)
            guard SurfaceFacts.actionable(problem, route: route) else { return false }
            if let route, let app = state.app(machine: route.sourceMachineId, id: route.appId), !playing(app) { return false }
            // Another machine's permission is that machine's to fix; this Mac shows only its own.
            if problem.code == "capture_permission" && !isLocalPermission(problem) { return false }
            let key = problem.code == "capture_permission" ? "capture_permission" : words(problem)
            return seen.insert(key).inserted
        }
    }
    func route(for problem: Problem) -> Route? {
        if let id = problem.routeId { return state.routes.first { $0.id == id }.map(readings.route) }
        return state.routes.first { $0.problems.contains(where: { $0.code == problem.code && $0.message == problem.message }) }.map(readings.route)
    }
    func words(_ problem: Problem) -> String {
        let route = route(for: problem)
        let words = problemWords(SurfaceFacts.words(problem, route: route))
        if let route, let app = state.app(machine: route.sourceMachineId, id: route.appId), !words.localizedCaseInsensitiveContains(app.name) {
            return app.name + ": " + words
        }
        return words
    }

    // MARK: Visibility: meters only while a surface is visible, history only while a card is
    func surfaces(panel: Bool? = nil, window: Bool? = nil) {
        let wasOpen = panelOpen || windowVisible
        let opening = panel == true && !panelOpen
        if let panel { panelOpen = panel }
        if let window {
            windowVisible = window
            if !window, hovered != nil { hovered = nil }
        }
        // Leave the last layout intact during a fade and while hidden. Rebase on
        // opening, publishing only if the visible rows or output order actually change.
        if opening {
            let playing = Set(visibleApps.filter { self.playing($0) }.map(\.key))
            if !stickyRows.isSubset(of: playing) { objectWillChange.send() }
            stickyRows = playing
        }
        if !wasOpen && (panelOpen || windowVisible) {
            let previous = visibleOutputs.map(\.key)
            outputOrder = [:]
            let current = visibleOutputs.map(\.key)
            if current != previous { objectWillChange.send() }
            outputOrder = Dictionary(current.enumerated().map { ($1, $0) }) { first, _ in first }
        }
        reconcileHistory()
        guard !snapshot else { return }
        let visible = panelOpen || windowVisible
        if !visible { meters?.cancel(); meters = nil; return }
        guard meters == nil else { return }
        meters = Task { [weak self] in
            while !Task.isCancelled {
                if let self, let client = self.client, self.connected,
                   let levels = try? await client.levels(), !Task.isCancelled {
                    self.apply(levels)
                }
                do { try await Task.sleep(for: .milliseconds(100)) } catch { return }
            }
        }
    }
    func apply(_ levels: Levels) {
        readings.update(levels)
        // Only playback and route state can change the structure of the menu.
        var next = state
        var changed = false
        for meter in levels.apps {
            if let playing = meter.isPlaying,
               let i = next.apps.firstIndex(where: { $0.id == meter.id && $0.machineId == meter.machineId }),
               next.apps[i].isPlaying != playing {
                next.apps[i].isPlaying = playing
                changed = true
            }
        }
        for stream in levels.routes {
            if let i = next.routes.firstIndex(where: { $0.id == stream.id }),
               next.routes[i].state != stream.state {
                next.routes[i].state = stream.state
                changed = true
            }
        }
        if changed { state = next }
    }
    func stopObserving() {
        connection?.cancel(); noticeDismissal?.cancel(); meters?.cancel(); hoverDismissal?.cancel(); startTimeout?.cancel()
        historyTasks.values.forEach { $0.cancel() }; historyTasks.removeAll()
    }
    func hover(_ target: MonitorTarget?, at point: CGPoint? = nil) {
        hoverDismissal?.cancel()
        if let target {
            if let point, hovered != target { hoverAnchor = point }
            if hovered != target { hovered = target; reconcileHistory() }
        } else {
            hoverDismissal = Task { [weak self] in
                do { try await Task.sleep(for: .milliseconds(350)) } catch { return }
                self?.hovered = nil; self?.reconcileHistory()
            }
        }
    }
    func pin(_ target: MonitorTarget) {
        if let i = watching.firstIndex(of: target) { watching.remove(at: i) }
        else if watching.count < 4 { watching.append(target) }
        reconcileHistory()
    }
    private func reconcileHistory() {
        guard !snapshot else { return }
        let targets = windowVisible ? Set(watching + (hovered.map { [$0] } ?? [])) : []
        let keys = Set(targets.map(\.key))
        for key in Array(historyTasks.keys) where !keys.contains(key) { historyTasks.removeValue(forKey: key)?.cancel() }
        for target in targets where historyTasks[target.key] == nil {
            historyTasks[target.key] = Task { [weak self] in
                var since: UInt64?
                while !Task.isCancelled {
                    guard let self else { return }
                    if let client = self.client, self.connected {
                        do {
                            // The whole ring once when the card appears, then only newer samples.
                            let history = try await client.history(routeId: target.routeID, machineId: target.machineID, sinceTMs: since)
                            guard !Task.isCancelled else { return }
                            let previous = since == nil ? [] : self.histories[target.key] ?? []
                            let newer = history.samples.filter { $0.tMs > (previous.last?.tMs ?? 0) }
                            if since == nil || !newer.isEmpty {
                                self.histories[target.key] = Array((previous + newer).suffix(max(1, min(600, history.capacity))))
                            }
                            since = self.histories[target.key]?.last?.tMs ?? since
                            self.historyUnavailable.remove(target.key)
                        } catch {
                            guard !Task.isCancelled else { return }
                            self.historyUnavailable.insert(target.key)
                        }
                    }
                    do { try await Task.sleep(for: .seconds(1)) } catch { return }
                }
            }
        }
        // Only visible cards keep history in the surface's bounded working set.
        let kept = histories.filter { keys.contains($0.key) }
        if kept.count != histories.count { histories = kept }
        if !historyUnavailable.isSubset(of: keys) { historyUnavailable.formIntersection(keys) }
    }
    private func loadIcons() {
        guard let client else { return }
        AppIcons.shared.load(state.apps, client: client, thisMachine: state.thisMachineId)
    }

    func hasMeter(_ app: AudioApp) -> Bool {
        state.machine(app.machineId)?.platform == "windows" ||
        readings.mixers[app.key]?.output != nil ||
        state.routes(for: app).contains { $0.state == "active" }
    }
}

enum Surface: String, CaseIterable {
    case routes = "Routes", inspector = "Levels", computers = "Computers"
}

func delayWords(_ value: Double?, short: Bool = false) -> String {
    guard let value, value.isFinite else { return "—" }
    if short && abs(value) < 1 { return "<1 ms" }
    return SurfaceFacts.measurement(value)
}

// The pipe callback runs outside the main actor; keep only a bounded diagnostic tail.
private final class StartupLog: @unchecked Sendable {
    private let lock = NSLock()
    private var data = Data()
    func append(_ chunk: Data) {
        lock.lock()
        defer { lock.unlock() }
        data.append(chunk)
        if data.count > 8192 { data = Data(data.suffix(8192)) }
    }
    func words() -> String {
        lock.lock()
        defer { lock.unlock() }
        let text = String(decoding: data, as: UTF8.self).lowercased()
        if ["address already in use", "os error 48", "os error 98"].contains(where: { text.contains($0) }) {
            return "The sound service stopped because another program is using a port it needs. Close the other sound service or free that port, then Restart."
        }
        if text.contains("permission denied") {
            return "The sound service stopped because it couldn’t access its files or open a connection. Check its folder permissions, then Restart."
        }
        if text.contains("space") || text.contains("disk full") {
            return "The sound service stopped because it couldn’t save its files. Free some disk space, then Restart."
        }
        return "The sound service exited before it could stay connected. Check that audio-routed is installed correctly and its data folder is writable, then Restart."
    }
}

import SwiftUI
import AudioRouteClient

enum PanelMetrics {
    static let pad: CGFloat = 14
    static let row: CGFloat = 40
    static let column: CGFloat = 78
    static let source: CGFloat = 150
    static let volume: CGFloat = 92
    static let gutter: CGFloat = 8
    static let maxRows = 6
    static func width(columns: Int) -> CGFloat {
        max(392, pad + source + volume + gutter + CGFloat(columns) * column + 12)
    }
}

/// The menu bar panel (renders 18 and 19, rulings V1 and V2). Rows are playing apps,
/// columns are machines; read a row from its source rail to the pill where it plays.
struct MenuPanel: View {
    @ObservedObject var store: Store
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    private let outputsOpen: Bool
    private let inputsOpen: Bool
    var showWindow: (Surface) -> Void
    var quit: () -> Void
    init(store: Store, outputsOpen: Bool = false, inputsOpen: Bool = false, showWindow: @escaping (Surface) -> Void = { _ in }, quit: @escaping () -> Void = {}) {
        self.store = store
        self.inputsOpen = inputsOpen
        self.outputsOpen = outputsOpen
        self.showWindow = showWindow
        self.quit = quit
    }
    private var machines: [Machine] { store.panelMachines }
    var body: some View {
        VStack(spacing: 0) {
            header
            Rule()
            if store.connected {
                if !store.state.machines.contains(where: { !$0.isSelf && $0.connected }) {
                    addComputer
                }
                StatusMessage(store: store).padding(.horizontal, 10).padding(.top, 8)
                if store.state.machines.count > 0 {
                    columnHeader
                    grid
                    idle
                    if store.state.inputReceivers.contains(store.state.thisMachineId) {
                        Rule(inset: PanelMetrics.pad)
                        InputStrip(store: store, expanded: inputsOpen).padding(.horizontal, PanelMetrics.pad)
                    }
                    PanelOutputs(store: store, outputsOpen: outputsOpen)
                }
            } else {
                DaemonDown(store: store, compact: true)
            }
            Rule()
            footer
        }
        .frame(width: PanelMetrics.width(columns: max(1, machines.count)))
        .panelSurface(12)
        .focusEffectDisabled()
    }

    // MARK: Header
    private var header: some View {
        HStack(alignment: .top, spacing: 8) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Any App, Any Speaker").font(.system(size: 15, weight: .semibold)).foregroundStyle(Ink.primary)
                HStack(spacing: 6) {
                    Circle().fill(statusColor).frame(width: 7, height: 7)
                    Text(statusWords).font(.system(size: 11.5)).foregroundStyle(Ink.secondary).lineLimit(1)
                }
            }
            Spacer(minLength: 8)
            VStack(alignment: .trailing, spacing: 5) {
                SharingSwitch(on: store.state.settings.enabled, available: store.connected) {
                    store.write("settings", ["enabled": .bool($0)])
                }
                Button("Play everything on this Mac") { store.bringHere() }
                    .buttonStyle(QuietButtonStyle(size: 12))
                    .disabled(!store.connected || store.busy || !store.state.settings.enabled)
                    .help("Play every app from your other computers on this Mac")
            }
        }
        .padding(.horizontal, PanelMetrics.pad).padding(.top, 12).padding(.bottom, 11)
    }
    private var statusColor: Color {
        guard store.connected else { return Ink.quaternary }
        guard store.state.settings.enabled else { return Ink.tertiary }
        return store.audioUnavailable ? Ink.warning : Ink.connected
    }
    private var statusWords: String {
        if !store.connected { return store.starting ? "Starting…" : "Sound service stopped" }
        if !store.state.settings.enabled { return "Paused · apps play on their original outputs" }
        if store.audioUnavailable { return "Audio unavailable · retrying" }
        let count = store.state.machines.filter { $0.isSelf || $0.connected }.count
        if count < 2 {
            return store.state.nearby?.paired == true ? "Waiting for the other computer" : "This Mac only"
        }
        return "Connected · \(count) computers"
    }

    private var addComputer: some View {
        let nearby = store.state.nearby
        let paired = nearby?.paired == true
        return HStack(spacing: 8) {
            Button { showWindow(.computers) } label: {
                Label(paired ? "Nearby" : "Add a computer", systemImage: paired ? "network" : "plus")
            }.buttonStyle(MatteButtonStyle(prominent: true, height: 26))
            Text(paired ? "Manage pairing" : "Wi-Fi, Ethernet or Tailscale")
                .font(.system(size: 11.5)).foregroundStyle(Ink.secondary).lineLimit(1)
            Spacer(minLength: 0)
        }.padding(.horizontal, PanelMetrics.pad).padding(.top, 10)
    }

    // MARK: Grid
    private var columnHeader: some View {
        HStack(spacing: 0) {
            HStack(spacing: 6) {
                if store.state.settings.allowMultiplePlaces {
                    Image(systemName: "square.on.square").font(.system(size: 11))
                    Text("More than one output per app is on").lineLimit(1)
                }
            }.font(.system(size: 11)).foregroundStyle(Ink.secondary)
                .frame(width: PanelMetrics.source + PanelMetrics.volume + PanelMetrics.gutter, alignment: .leading)
            ForEach(machines) { machine in
                HStack(spacing: 5) {
                    Circle().fill(machineColor(machine)).frame(width: 7, height: 7)
                    Text(displayName(machine)).lineLimit(1).truncationMode(.tail)
                }.font(.system(size: 11, weight: .medium)).foregroundStyle(Ink.primary)
                    .opacity(store.reachable(machine) ? 1 : 0.4)
                    .frame(width: PanelMetrics.column)
                    .help(store.reachable(machine) ? displayName(machine) : "\(displayName(machine)) · \(store.linkSummary(machine))")
            }
        }.padding(.leading, PanelMetrics.pad).frame(maxWidth: .infinity, alignment: .leading).frame(height: 30)
    }

    @ViewBuilder private var grid: some View {
        let apps = store.panelApps
        Rule()
        if apps.isEmpty {
            VStack(spacing: 4) {
                Text("Nothing is playing").font(.system(size: 12.5, weight: .medium)).foregroundStyle(Ink.secondary)
                Text("Apps show up in this list when they play on any of your computers.")
                    .font(.system(size: 11)).foregroundStyle(Ink.tertiary)
            }.frame(maxWidth: .infinity).frame(height: 76)
        } else {
            ScrollViewReader { scroller in
                SurfaceScroll(indicators: apps.count > PanelMetrics.maxRows) {
                    VStack(spacing: 0) {
                        ForEach(Array(apps.enumerated()), id: \.element.key) { index, app in
                            if index > 0 { Rule(inset: PanelMetrics.pad) }
                            PanelRow(store: store, app: app, machines: machines).id(app.key)
                        }
                    }
                }
                .frame(height: CGFloat(min(apps.count, PanelMetrics.maxRows)) * PanelMetrics.row
                       + CGFloat(min(apps.count, PanelMetrics.maxRows) - 1) * 0.5)
                if apps.count > PanelMetrics.maxRows {
                    HStack {
                        Button {
                            withAnimation(reduceMotion ? nil : .easeOut(duration: 0.2)) { scroller.scrollTo(apps.last?.key, anchor: .bottom) }
                        } label: {
                            HStack(spacing: 4) {
                                Text("\(apps.count - PanelMetrics.maxRows) more")
                                Image(systemName: "chevron.down").font(.system(size: 8.5, weight: .semibold))
                            }
                        }.buttonStyle(QuietButtonStyle(size: 11.5))
                        Spacer()
                    }.padding(.horizontal, PanelMetrics.pad + 2).frame(height: 26)
                        .overlay(alignment: .top) { Rule(inset: PanelMetrics.pad) }
                }
            }
        }
    }

    @ViewBuilder private var idle: some View {
        let apps = store.idleApps
        if !apps.isEmpty {
            Rule(inset: PanelMetrics.pad)
            HStack(spacing: 8) {
                Text("Not playing · \(apps.count)").font(.system(size: 12)).foregroundStyle(Ink.secondary)
                Spacer(minLength: 12)
                ForEach(Array(apps.prefix(8)), id: \.key) { app in
                    Tile(app: app, size: 20).saturation(0).opacity(0.5)
                        .help("\(app.name) · \(displayName(store.state.machine(app.machineId)))")
                        .contextMenu { AppControls(store: store, app: app) }
                }
            }.padding(.horizontal, PanelMetrics.pad).frame(height: 38)
        }
    }

    // MARK: Footer
    private var footer: some View {
        HStack(spacing: 0) {
            // The panel never takes keyboard focus (V9), so it shows no key hints.
            Button { showWindow(.routes) } label: { Text("Show everything") }
                .buttonStyle(QuietButtonStyle(size: 12.5))
            Rectangle().fill(Ink.hairline).frame(width: 1, height: 16).padding(.horizontal, 18)
            Button { showWindow(.inspector) } label: { Text("Levels") }
                .buttonStyle(QuietButtonStyle(size: 12.5))
            Spacer()
            SurfaceMenu {
                Button("Computers…") { showWindow(.computers) }
                Divider()
                GearMenu(store: store, quit: quit)
            } label: {
                Image(systemName: "gearshape").font(.system(size: 14)).foregroundStyle(Ink.secondary)
                    .frame(width: 26, height: 22).contentShape(Rectangle())
            }.accessibilityLabel("Settings")
        }.padding(.leading, PanelMetrics.pad + 2).padding(.trailing, 10).frame(height: 38)
    }
}

/// Disclosure state belongs here, so folding the outputs leaves the grid and gear alone.
private struct PanelOutputs: View {
    @ObservedObject var store: Store
    @State var outputsOpen: Bool
    private var machines: [Machine] { store.panelMachines }

    var body: some View {
        let outputs = store.panelOutputs
        if !outputs.isEmpty {
            Rule(inset: PanelMetrics.pad)
            if outputs.count <= 4 {
                tiles(outputs, columns: outputs.count, title: "Outputs")
            } else {
                Button { outputsOpen.toggle() } label: {
                    HStack(spacing: 6) {
                        Text("Outputs · \(outputs.count)").font(.system(size: 12.5, weight: .semibold)).foregroundStyle(Ink.primary)
                        Spacer()
                        DisclosureChevron(expanded: outputsOpen)
                    }.contentShape(Rectangle()).padding(.horizontal, PanelMetrics.pad).frame(height: 36)
                }.buttonStyle(.plain).accessibilityLabel(outputsOpen ? "Hide outputs" : "Show \(outputs.count) outputs")
                MenuDisclosure(expanded: outputsOpen) {
                    tiles(outputs, columns: machines.count >= 3 ? 3 : 2, title: nil)
                }
            }
        }
    }
    private func tiles(_ outputs: [Output], columns: Int, title: String?) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            if let title { Text(title).font(.system(size: 12.5, weight: .semibold)).foregroundStyle(Ink.primary).padding(.leading, 2) }
            LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 7), count: max(1, columns)), spacing: 7) {
                ForEach(outputs, id: \.key) { output in
                    OutputTile(store: store, output: output, compact: (PanelMetrics.width(columns: machines.count) - 20) / CGFloat(columns) < 112)
                }
            }
        }.padding(.horizontal, 10).padding(.top, title == nil ? 0 : 10).padding(.bottom, 10)
    }
}

/// A hairline separator, optionally inset on both sides.
struct Rule: View {
    var inset: CGFloat = 0
    var body: some View { Rectangle().fill(Ink.hairline).frame(height: 0.5).padding(.horizontal, inset) }
}

struct PanelRow: View {
    @ObservedObject var store: Store
    let app: AudioApp
    let machines: [Machine]
    var body: some View {
        HStack(spacing: 0) {
            SourceLabel(store: store, app: app).frame(width: PanelMetrics.source, alignment: .leading)
            AppVolume(store: store, app: app).frame(width: PanelMetrics.volume, alignment: .leading)
            Color.clear.frame(width: PanelMetrics.gutter)
            ForEach(machines) { machine in
                PlacePill(store: store, app: app, machine: machine).frame(width: PanelMetrics.column)
            }
        }.padding(.leading, PanelMetrics.pad).frame(maxWidth: .infinity, alignment: .leading).frame(height: PanelMetrics.row)
            .opacity(store.playing(app) ? 1 : 0.55)
    }
}

/// The source rail, the app's icon and name; a machine tag only when two machines run an app of the same name.
struct SourceLabel: View {
    @ObservedObject var store: Store
    let app: AudioApp
    var compact = false
    var body: some View {
        let source = store.state.machine(app.machineId)
        HStack(spacing: 0) {
            RoundedRectangle(cornerRadius: 1.5).fill(machineColor(source)).frame(width: 3, height: compact ? 18 : 26)
            Tile(app: app, size: compact ? 20 : 28).padding(.leading, compact ? 7 : 8)
            if compact {
                HStack(spacing: 6) {
                    Text(app.name).font(.system(size: 12.5, weight: .medium)).lineLimit(1)
                    if app.temporary == true { TemporaryMark() }
                    if store.duplicateName(app) { MachineTag(store: store, app: app) }
                }.padding(.leading, 8)
            } else {
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 5) {
                        Text(app.name).font(.system(size: 13, weight: .semibold)).lineLimit(1)
                        if app.temporary == true { TemporaryMark() }
                    }
                    if store.duplicateName(app) { MachineTag(store: store, app: app) }
                    else { Text(displayName(source)).font(.system(size: 11)).foregroundStyle(Ink.secondary).lineLimit(1) }
                }.padding(.leading, 8)
            }
            Spacer(minLength: 0)
        }
        .foregroundStyle(app.muted ? Ink.secondary : Ink.primary)
        .contentShape(Rectangle())
        .contextMenu { AppControls(store: store, app: app) }
        .help("\(app.name) on \(displayName(source))")
    }
}
/// A process without an app bundle: its routes end when it quits (V18). Quiet, never part of the name.
struct TemporaryMark: View {
    var body: some View {
        Image(systemName: "clock").font(.system(size: 9.5, weight: .medium)).foregroundStyle(Ink.tertiary)
            .help("A process without an app bundle. Where it plays isn’t remembered after it quits.")
            .accessibilityLabel("Not remembered after it quits")
    }
}
struct MachineTag: View {
    @ObservedObject var store: Store
    let app: AudioApp
    var body: some View {
        let source = store.state.machine(app.machineId)
        Text(store.sourceTag(app)).font(.system(size: 9.5, weight: .semibold)).foregroundStyle(ink(on: source))
            .padding(.horizontal, 5).frame(height: 14)
            .background(machineColor(source).opacity(0.9), in: RoundedRectangle(cornerRadius: 4, style: .continuous))
            .fixedSize()
    }
}

struct AppVolume: View {
    @ObservedObject var store: Store
    let app: AudioApp
    var width: CGFloat = 70
    var body: some View {
        HStack(spacing: 5) {
            Button { store.app(app, ["muted": .bool(!app.muted)]) } label: {
                Image(systemName: app.muted ? "speaker.slash.fill" : "speaker.wave.2.fill")
                    .font(.system(size: 10.5)).foregroundStyle(Ink.secondary).frame(width: 15, height: 18).contentShape(Rectangle())
            }.buttonStyle(.plain).accessibilityLabel(app.muted ? "Unmute \(app.name)" : "Mute \(app.name)")
            Fader(value: app.muted ? 0 : app.volume, width: width) { store.setVolume(app, $0) }
                .accessibilityLabel("\(app.name) volume")
        }.disabled(!store.connected)
    }
}

/// One place for one app. Off is an empty outline, at home a soft tint, away a bright
/// pill in the destination's colour with the delay inside (V1, V5).
struct PlacePill: View {
    @ObservedObject var store: Store
    let app: AudioApp
    let machine: Machine
    var output: Output? = nil
    var grid = false
    @State private var hovering = false
    var body: some View {
        let place = store.place(app, machine: machine, output: output)
        let blocked = store.blockedReason(app, machine: machine, output: output)
        let color = machineColor(machine)
        Button { store.choosePlace(app, machine: machine, output: output) } label: {
            ZStack {
                switch place {
                case .off:
                    if grid {
                        Circle().strokeBorder(Color.white.opacity(blocked != nil ? 0.1 : hovering ? 0.55 : 0.26), lineWidth: 1.2)
                            .background(Circle().fill(hovering && blocked == nil ? Color.white.opacity(0.08) : .clear))
                            .frame(width: 12, height: 12)
                    } else {
                        Capsule().strokeBorder(Color.white.opacity(blocked != nil ? 0.1 : hovering ? 0.5 : 0.28), lineWidth: 1.2)
                            .background(Capsule().fill(hovering && blocked == nil ? Color.white.opacity(0.06) : .clear))
                    }
                case .home:
                    // A soft tint: the machine's colour over a light grey, matte and clearly quieter than away.
                    Capsule().fill(Color.white.opacity(0.34)).overlay(Capsule().fill(color.opacity(hovering ? 0.62 : 0.55)))
                case .away(let route):
                    awayPill(route, color: color)
                }
            }
            .frame(width: size(place).width, height: size(place).height)
            .frame(maxWidth: .infinity, maxHeight: .infinity).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!store.connected || blocked != nil)
        .onContinuousHover(coordinateSpace: .named("everything")) { phase in
            switch phase {
            case .active(let point):
                guard !hovering else { return }
                hovering = true
                // The panel never draws graphs (V6): only the window's cells open a card.
                if grid, case .away(let route) = place, route.state == "active" { store.hover(.route(route.id), at: point) }
            case .ended:
                hovering = false
                if grid { store.hover(nil) }
            }
        }
        .help(blocked ?? help(place))
        .accessibilityLabel("\(app.name) on \(displayName(machine))\(output.map { ", " + $0.name } ?? "")")
        .accessibilityValue(place.words)
    }
    private func size(_ place: Store.Place) -> CGSize {
        switch place {
        case .off: grid ? CGSize(width: 12, height: 12) : CGSize(width: 52, height: 20)
        case .home: grid ? CGSize(width: 44, height: 17) : CGSize(width: 52, height: 20)
        case .away: grid ? CGSize(width: 54, height: 18) : CGSize(width: 52, height: 20)
        }
    }
    @ViewBuilder private func awayPill(_ route: Route, color: Color) -> some View {
        let text = ink(on: machine)
        switch route.state {
        case "active":
            Capsule().fill(color.opacity(hovering ? 1 : 0.94))
                .overlay {
                    if SurfaceFacts.overWatchTarget(route) {
                        Capsule().strokeBorder(Ink.warning, lineWidth: 1.5)
                    }
                }
                .overlay(Text(delayWords(route.stats.delayMs, short: true))
                    .font(.system(size: 10.5, weight: .semibold, design: .monospaced)).foregroundStyle(text).lineLimit(1))
        default:
            // Asked for, but not playing there right now: outlined in the destination's colour.
            Capsule().fill(color.opacity(0.16)).overlay(Capsule().strokeBorder(color.opacity(0.85), style: StrokeStyle(lineWidth: 1.2, dash: [3, 2])))
                .overlay(Image(systemName: route.state == "waking" ? "moon.zzz.fill" : route.state == "paused" ? "pause.fill" : "arrow.uturn.backward")
                    .font(.system(size: 9, weight: .bold)).foregroundStyle(color))
        }
    }
    private func help(_ place: Store.Place) -> String {
        switch place {
        case .off: return store.state.settings.allowMultiplePlaces ? "Also play \(app.name) on \(displayName(machine))" : "Play \(app.name) on \(displayName(machine))"
        case .home: return "\(app.name) plays on its original output\(store.originalOutputName(app).map { ", \($0)" } ?? "")"
        case .away(let route): return store.routeWords(route)
        }
    }
}

/// An output in the panel. This Mac's tiles are buttons that make the output this Mac's sound,
/// as the Sound menu does, and the current one carries a check (V13). Other machines' tiles only show.
struct OutputTile: View {
    @ObservedObject var store: Store
    let output: Output
    var compact = false
    @State private var hovering = false
    var body: some View {
        if store.isThisMac(output) {
            Button { store.makeDefault(output) } label: {
                tile(current: output.isDefault).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .onHover { hovering = $0 }
            .help(defaultOutputHelp(output))
            .accessibilityLabel(output.name)
            .accessibilityValue(output.isDefault ? "This Mac’s output" : "")
            .accessibilityAddTraits(output.isDefault ? .isSelected : [])
        } else {
            tile(current: false)
                .help("\(output.name) on \(displayName(store.state.machine(output.machineId)))\(output.isDefault ? ", its default output" : "")")
        }
    }
    private func tile(current: Bool) -> some View {
        let machine = store.state.machine(output.machineId)
        return Group {
            if compact {
                // Narrow tiles stack the icon over the name; the dot says which machine.
                VStack(alignment: .leading, spacing: 5) {
                    HStack(spacing: 5) {
                        Image(systemName: outputSymbol(output)).font(.system(size: 15)).foregroundStyle(Ink.secondary)
                        Spacer(minLength: 2)
                        if current { DefaultMark() }
                        Circle().fill(machineColor(machine)).frame(width: 6, height: 6)
                    }.frame(height: 17)
                    Text(output.name).font(.system(size: 11, weight: .medium)).foregroundStyle(Ink.primary)
                        .lineLimit(2).frame(maxWidth: .infinity, minHeight: 28, alignment: .topLeading)
                    Spacer(minLength: 0)
                    Readout { SegmentMeter(level: store.readings.meter(output).peak, color: machineColor(machine), segments: 12) }
                }
            } else {
                VStack(alignment: .leading, spacing: 7) {
                    HStack(alignment: .center, spacing: 8) {
                        Image(systemName: outputSymbol(output)).font(.system(size: 19)).foregroundStyle(Ink.secondary).frame(width: 24)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(output.name).font(.system(size: 11.5, weight: .medium)).foregroundStyle(Ink.primary)
                                .lineLimit(2).fixedSize(horizontal: false, vertical: true)
                            HStack(spacing: 4) {
                                Circle().fill(machineColor(machine)).frame(width: 6, height: 6)
                                Text(displayName(machine)).font(.system(size: 10.5)).foregroundStyle(Ink.secondary).lineLimit(1)
                            }
                        }
                        Spacer(minLength: 0)
                        if current { DefaultMark() }
                    }.frame(minHeight: 30)
                    Spacer(minLength: 0)
                    Readout { SegmentMeter(level: store.readings.meter(output).peak, color: machineColor(machine)) }
                }
            }
        }
        .padding(.horizontal, 9).padding(.vertical, 8)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .well(8, fill: hovering && !current ? Color.white.opacity(0.075) : Ink.well)
    }
}

/// The Sound menu's check, in the surfaces' neutral ink: marks the output this Mac plays through.
struct DefaultMark: View {
    var body: some View {
        Image(systemName: "checkmark").font(.system(size: 10, weight: .bold)).foregroundStyle(Ink.primary)
            .accessibilityHidden(true)
    }
}
@MainActor
func defaultOutputHelp(_ output: Output) -> String {
    output.isDefault ? "This Mac’s sound plays through \(output.name)" : "Play this Mac’s sound through \(output.name)"
}

/// The gear menu: settings that change behaviour, then Quit.
struct GearMenu: View {
    @ObservedObject var store: Store
    var quit: () -> Void
    var body: some View {
        if store.supportsPlaces {
            Toggle("Allow more than one output per app", isOn: Binding(get: { store.state.settings.allowMultiplePlaces }, set: {
                store.write("settings", ["allow_multiple_places": .bool($0)])
            })).disabled(!store.connected)
            Text("Outputs aren’t synchronized yet, so two in the same room will echo.")
            Divider()
        }
        Toggle("If an output disconnects, go back to the original output", isOn: rule("fallback_home", store.state.rules.fallbackHome)).disabled(!store.connected)
        Toggle("Wake sleeping computers", isOn: rule("wake", store.state.rules.wake)).disabled(!store.connected)
        Toggle("Show virtual outputs", isOn: $store.showVirtualOutputs)
        Divider()
        // V17: off until the person turns it on; reflects the system's own record.
        Toggle("Open at login", isOn: Binding(get: { store.opensAtLogin }, set: { store.setOpenAtLogin($0) }))
        if store.loginNeedsApproval { Text("Allow it in System Settings › General › Login Items") }
        Divider()
        Button("Quit Any App, Any Speaker", action: quit).keyboardShortcut("q")
    }
    private func rule(_ field: String, _ value: Bool) -> Binding<Bool> {
        Binding(get: { value }, set: { store.write("rules", [field: .bool($0)]) })
    }
}

struct AppControls: View {
    @ObservedObject var store: Store
    let app: AudioApp
    var body: some View {
        Button(app.muted ? "Unmute \(app.name)" : "Mute \(app.name)") { store.app(app, ["muted": .bool(!app.muted)]) }
        if app.machineId == store.state.thisMachineId {
            Toggle("Keep on this Mac", isOn: Binding(get: { app.private }, set: { store.app(app, ["private": .bool($0)]) }))
        }
        if !store.state.profiles.isEmpty {
            Menu("Delay") {
                ForEach(store.state.profiles) { profile in
                    Toggle(delayWords(profile.ceilingMs), isOn: Binding(get: { app.profile == profile.id }, set: { _ in store.setProfile(app, profile.id) }))
                }
            }
        }
        if !store.state.routes(for: app).isEmpty { Button(store.backWords(app)) { store.bringHome(app) } }
    }
}

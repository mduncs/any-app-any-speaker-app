import SwiftUI
import AudioRouteClient

enum GridMetrics {
    static let source: CGFloat = 336
    /// Room for "−40 dB" and "−∞ dB", and the clear space between the volume label and the first column (V14).
    static let gainLabel: CGFloat = 40
    static let sourceTrailing: CGFloat = 14
    static let minColumn: CGFloat = 92
    static let groupGap: CGFloat = 8
    static let machineHeader: CGFloat = 30
    static let outputHeader: CGFloat = 66
    static let groupRow: CGFloat = 28
    static let row: CGFloat = 30
    static let idleRow: CGFloat = 26
    static let strip: CGFloat = 66
    static let watching: CGFloat = 132
    static let pad: CGFloat = 12
    /// Size that shows every row and column without scrolling.
    @MainActor static func idealSize(_ store: Store) -> CGSize {
        let outputs = store.visibleOutputs.count
        let machines = store.state.machines.filter { m in store.visibleOutputs.contains { $0.machineId == m.id } }.count
        let width = pad * 2 + source + CGFloat(max(outputs, 2)) * 92 + CGFloat(max(0, machines - 1)) * groupGap + 16
        var body: CGFloat = 0
        for machine in store.state.machines {
            let apps = store.windowApps(machine: machine.id, search: "").count
            let idle = store.idleApps.filter { $0.machineId == machine.id }.count
            body += groupRow + CGFloat(apps) * row + (idle > 0 ? idleRow : 0)
        }
        let height = store.chromeHeight + 6 + machineHeader + outputHeader + body + strip + pad * 3 + 26
        // Wide enough for the bottom strip with three outputs, the delay choice and "Back to …".
        return CGSize(width: max(1160, width), height: max(560, height))
    }
}

/// Show everything (render 23, V3): the panel's grid expanded to every output, grouped by machine.
struct WindowView: View {
    @ObservedObject var store: Store
    @State private var search = ""
    var body: some View {
        VStack(spacing: 0) {
            WindowToolbar(store: store, search: $search)
            if store.selectedView == .computers {
                ComputerSetup(store: store)
            } else if store.connected {
                VStack(spacing: 10) {
                    StatusMessage(store: store)
                    if store.selectedView == .inspector {
                        InspectorView(store: store)
                    } else {
                        EverythingGrid(store: store, search: search)
                        InputStrip(store: store)
                        if !store.watching.isEmpty { WatchingStrip(store: store) }
                        SelectionStrip(store: store)
                    }
                }.padding(.horizontal, GridMetrics.pad).padding(.bottom, GridMetrics.pad).padding(.top, 8)
            } else {
                DaemonDown(store: store).frame(maxHeight: .infinity)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .background(Ink.window)
        .coordinateSpace(name: "everything")
        .overlay(alignment: .topLeading) {
            if store.selectedView != .computers { HoverLayer(store: store).allowsHitTesting(store.hovered != nil) }
        }
        .foregroundStyle(Ink.primary)
        .focusEffectDisabled()
    }
}

/// One slim row that shares the title bar with the window buttons (no roof above it).
struct WindowToolbar: View {
    @ObservedObject var store: Store
    @Binding var search: String
    @Environment(\.snapshotRendering) private var snapshot
    @FocusState private var searching: Bool
    var body: some View {
        HStack(spacing: 10) {
            if snapshot {
                // Stand-ins for the window buttons, where AppKit draws them.
                HStack(spacing: 8) {
                    ForEach([Color(red: 1, green: 0.37, blue: 0.34), Color(red: 1, green: 0.74, blue: 0.18), Color(red: 0.16, green: 0.79, blue: 0.25)], id: \.self) {
                        Circle().fill($0).frame(width: 12, height: 12)
                    }
                }.padding(.leading, 13).frame(width: store.chromeLeading - 10, alignment: .leading)
            } else {
                Color.clear.frame(width: store.chromeLeading - 10)
            }
            Text("Any App, Any Speaker").font(.system(size: 13, weight: .semibold)).foregroundStyle(Ink.primary).lineLimit(1).fixedSize()
                .padding(.trailing, 4)
            Segmented(selection: Surface.allCases.firstIndex(of: store.selectedView) ?? 0,
                      titles: Surface.allCases.map(\.rawValue), height: 22) {
                store.selectedView = Surface.allCases[$0]
            }.fixedSize()
            if store.selectedView == .routes {
                HStack(spacing: 5) {
                    Image(systemName: "magnifyingglass").font(.system(size: 11)).foregroundStyle(Ink.tertiary)
                    if snapshot { Text("Search apps").font(.system(size: 12)).foregroundStyle(Ink.tertiary) }
                    else {
                        TextField("Search apps", text: $search).textFieldStyle(.plain).font(.system(size: 12)).focused($searching)
                    }
                    Spacer(minLength: 0)
                    if !search.isEmpty {
                        Button { search = "" } label: { Image(systemName: "xmark.circle.fill").font(.system(size: 11)) }
                            .buttonStyle(QuietButtonStyle()).accessibilityLabel("Clear search")
                    }
                }.padding(.horizontal, 8).frame(minWidth: 120, idealWidth: 200, maxWidth: 220).frame(height: 22).well(6)
                    .layoutPriority(-1)
            }
            Spacer(minLength: 8)
            if store.selectedView != .computers {
                routingControls
            }
        }
        .padding(.trailing, GridMetrics.pad)
        // Exactly the title bar's height, so the controls sit level with the window buttons.
        .frame(height: store.chromeHeight)
        .background {
            // Keyboard routes that only work while this window is key.
            Group {
                Button("") { store.selectedView = .routes }.keyboardShortcut("d")
                Button("") { store.selectedView = .inspector }.keyboardShortcut("l")
                Button("") { store.selectedView = .routes; searching = true }.keyboardShortcut("f")
            }.focusable(false).opacity(0).accessibilityHidden(true)
        }
    }

    // Leave room for the Computers tab at the minimum window width.
    @ViewBuilder private var routingControls: some View {
        if store.supportsPlaces {
            Button { store.write("settings", ["allow_multiple_places": .bool(!store.state.settings.allowMultiplePlaces)]) } label: {
                HStack(spacing: 6) {
                    Image(systemName: "square.on.square").font(.system(size: 11))
                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: 6) {
                            Text("More than one output per app")
                            Text(store.state.settings.allowMultiplePlaces ? "On" : "Off").foregroundStyle(Ink.secondary)
                        }.fixedSize()
                        Text(store.state.settings.allowMultiplePlaces ? "On" : "Off").fixedSize()
                    }
                }
            }.buttonStyle(MatteButtonStyle(height: 22)).disabled(!store.connected || store.busy)
                .accessibilityLabel("More than one output per app")
                .accessibilityValue(store.state.settings.allowMultiplePlaces ? "On" : "Off")
                .help("More than one output per app. Outputs aren’t synchronized yet, so two in the same room will echo.")
        }
        Button { store.bringHere() } label: {
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 7) { Text("Play everything on this Mac"); Text("⌘B").foregroundStyle(Ink.tertiary) }.fixedSize()
                Image(systemName: "speaker.wave.2")
            }
        }.buttonStyle(MatteButtonStyle(height: 22)).keyboardShortcut("b").disabled(!store.connected || store.busy || !store.state.settings.enabled)
            .accessibilityLabel("Play everything on this Mac")
            .help("Play everything on this Mac (⌘B)")
    }
}

/// A matte segmented choice; drawn by hand so it matches in snapshots and live.
struct Segmented: View {
    let selection: Int
    let titles: [String]
    var height: CGFloat = 24
    let choose: (Int) -> Void
    var body: some View {
        HStack(spacing: 2) {
            ForEach(Array(titles.enumerated()), id: \.offset) { index, title in
                Button { choose(index) } label: {
                    Text(title).font(.system(size: 12, weight: index == selection ? .semibold : .regular))
                        .foregroundStyle(index == selection ? Ink.primary : Ink.secondary)
                        .padding(.horizontal, 11).frame(height: height - 4)
                        .background(index == selection ? Color.white.opacity(0.13) : .clear, in: RoundedRectangle(cornerRadius: 5, style: .continuous))
                        .contentShape(Rectangle())
                }.buttonStyle(.plain).accessibilityAddTraits(index == selection ? .isSelected : [])
            }
        }.padding(2).well(7)
    }
}

struct EverythingGrid: View {
    @ObservedObject var store: Store
    let search: String
    private var groups: [(machine: Machine, outputs: [Output])] {
        store.state.machines.compactMap { machine in
            let outputs = store.visibleOutputs.filter { $0.machineId == machine.id }
            return outputs.isEmpty ? nil : (machine, outputs)
        }
    }
    var body: some View {
        GeometryReader { proxy in
            let count = groups.reduce(0) { $0 + $1.outputs.count }
            let gaps = CGFloat(max(0, groups.count - 1)) * GridMetrics.groupGap
            let column = max(GridMetrics.minColumn, (proxy.size.width - GridMetrics.source - gaps - 12) / CGFloat(max(1, count)))
            SurfaceScroll([.horizontal, .vertical]) {
                VStack(alignment: .leading, spacing: 0) {
                    header(column: column)
                    ForEach(store.state.machines) { machine in body(machine, column: column) }
                }
                .padding(.bottom, 6)
                .background(alignment: .topLeading) { columnWells(column: column) }
                .frame(width: max(proxy.size.width - 2, GridMetrics.source + CGFloat(count) * column + gaps + 8), alignment: .topLeading)
            }
        }
        .padding(.vertical, 6).padding(.horizontal, 4)
        .well(10, fill: Color.white.opacity(0.025))
    }

    /// No grid lines (V3): each machine's columns sit on one quiet well instead.
    private func columnWells(column: CGFloat) -> some View {
        HStack(spacing: GridMetrics.groupGap) {
            ForEach(groups, id: \.machine.id) { group in
                RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Color.white.opacity(0.028))
                    .frame(width: CGFloat(group.outputs.count) * column)
            }
        }.padding(.leading, GridMetrics.source).padding(.vertical, 2)
    }

    private func header(column: CGFloat) -> some View {
        HStack(alignment: .top, spacing: 0) {
            Text("Sources").font(.system(size: 17, weight: .semibold)).foregroundStyle(Ink.primary)
                .padding(.leading, 14).padding(.top, 10)
                .frame(width: GridMetrics.source, alignment: .leading)
            HStack(alignment: .top, spacing: GridMetrics.groupGap) {
                ForEach(groups, id: \.machine.id) { group in
                    VStack(alignment: .leading, spacing: 0) {
                        MachineHeader(store: store, machine: group.machine)
                            .frame(width: CGFloat(group.outputs.count) * column, height: GridMetrics.machineHeader, alignment: .leading)
                        HStack(spacing: 0) {
                            ForEach(group.outputs, id: \.key) { output in
                                OutputHeader(store: store, output: output).frame(width: column, height: GridMetrics.outputHeader)
                            }
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder private func body(_ machine: Machine, column: CGFloat) -> some View {
        let apps = store.windowApps(machine: machine.id, search: search)
        let idle = search.isEmpty ? store.idleApps.filter { $0.machineId == machine.id } : []
        if !apps.isEmpty || !idle.isEmpty || search.isEmpty {
            HStack(spacing: 8) {
                RoundedRectangle(cornerRadius: 1.5).fill(machineColor(machine)).frame(width: 3, height: 15)
                Text(displayName(machine)).font(.system(size: 13, weight: .semibold)).foregroundStyle(Ink.primary)
                if !store.reachable(machine) { Text(store.linkSummary(machine)).font(.system(size: 11)).foregroundStyle(Ink.tertiary) }
            }.padding(.leading, 14).frame(height: GridMetrics.groupRow)
            ForEach(apps, id: \.key) { app in EverythingRow(store: store, app: app, groups: groups, column: column) }
            if apps.isEmpty && idle.isEmpty {
                Text("Nothing playing").font(.system(size: 11.5)).foregroundStyle(Ink.tertiary)
                    .padding(.leading, 25).frame(height: GridMetrics.idleRow)
            }
            if !idle.isEmpty {
                HStack(spacing: 5) {
                    ForEach(Array(idle.prefix(5)), id: \.key) { app in
                        Tile(app: app, size: 16).saturation(0).opacity(0.5).help(app.name)
                            .contextMenu { AppControls(store: store, app: app) }
                    }
                    Text("Not playing · \(idle.count)").font(.system(size: 11.5)).foregroundStyle(Ink.tertiary).padding(.leading, 6)
                }.padding(.leading, 25).frame(height: GridMetrics.idleRow)
            }
        }
    }
}

struct MachineHeader: View {
    @ObservedObject var store: Store
    let machine: Machine
    @State private var hovering = false
    var body: some View {
        HStack(spacing: 6) {
            RoundedRectangle(cornerRadius: 1.5).fill(machineColor(machine)).frame(width: 3, height: 15)
            Text(displayName(machine)).font(.system(size: 13, weight: .semibold)).foregroundStyle(Ink.primary).lineLimit(1).layoutPriority(1)
            Text(store.linkSummary(machine)).font(.system(size: 11).monospacedDigit())
                .foregroundStyle(hovering ? Ink.primary : Ink.secondary).lineLimit(1).minimumScaleFactor(0.8).truncationMode(.tail)
                .underline(hovering, color: Ink.tertiary)
        }
        .padding(.leading, 9).frame(maxHeight: .infinity).contentShape(Rectangle())
        .onContinuousHover(coordinateSpace: .named("everything")) { phase in
            guard store.reachable(machine), !machine.isSelf else { return }
            switch phase {
            case .active(let point):
                if !hovering { hovering = true; store.hover(.machine(machine.id), at: point) }
            case .ended:
                hovering = false; store.hover(nil)
            }
        }
        .help(machine.isSelf ? "This Mac" : "Hover for \(displayName(machine))’s ping over time")
    }
}

/// An output's column header. This Mac's headers are buttons that make the output this Mac's
/// sound, with a check on the current one (V13); other machines' headers only show.
struct OutputHeader: View {
    @ObservedObject var store: Store
    let output: Output
    @State private var hovering = false
    var body: some View {
        if store.isThisMac(output) {
            Button { store.makeDefault(output) } label: {
                content(current: output.isDefault)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(RoundedRectangle(cornerRadius: 7, style: .continuous)
                        .fill(hovering && !output.isDefault ? Color.white.opacity(0.055) : .clear).padding(.horizontal, 4).padding(.vertical, 2))
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .onHover { hovering = $0 }
            .help(defaultOutputHelp(output))
            .accessibilityLabel(output.name)
            .accessibilityValue(output.isDefault ? "This Mac’s output" : "")
            .accessibilityAddTraits(output.isDefault ? .isSelected : [])
        } else {
            content(current: false).help(output.isDefault ? "\(output.name) · default output" : output.name)
        }
    }
    private func content(current: Bool) -> some View {
        VStack(spacing: 5) {
            // The check sits beside the icon, so the icon stays centred over its column.
            Image(systemName: outputSymbol(output)).font(.system(size: 14)).foregroundStyle(current ? Ink.primary : Ink.secondary).frame(height: 17)
                .overlay(alignment: .leading) { if current { DefaultMark().fixedSize().offset(x: -15) } }
            Text(output.name).font(.system(size: 10.5, weight: .medium)).foregroundStyle(Ink.primary)
                .lineLimit(2).multilineTextAlignment(.center).frame(height: 26, alignment: .top)
            Readout {
                let level = store.readings.meter(output)
                StereoMeter(left: level.left, right: level.right, segments: 14, segment: 2.4)
            }
        }.padding(.horizontal, 6)
    }
}

struct EverythingRow: View {
    @ObservedObject var store: Store
    let app: AudioApp
    let groups: [(machine: Machine, outputs: [Output])]
    let column: CGFloat
    @State private var hovering = false
    var body: some View {
        let selected = store.selectedApp?.key == app.key
        HStack(spacing: 0) {
            // The name gives way first; the meter, volume and its label keep their size, and the
            // label ends a fixed gap before the first column at every value (V14).
            HStack(spacing: 0) {
                SourceLabel(store: store, app: app, compact: true).frame(maxWidth: .infinity, alignment: .leading)
                Readout {
                    let level = store.readings.meter(app)
                    StereoMeter(left: app.muted ? 0 : level.left, right: app.muted ? 0 : level.right, segments: 12, segment: 2.2)
                }.padding(.trailing, 10)
                AppVolume(store: store, app: app, width: 58)
                Text(SurfaceFacts.gain(app.volume, muted: app.muted))
                    .font(.system(size: 10.5).monospacedDigit()).foregroundStyle(Ink.tertiary)
                    .lineLimit(1).fixedSize()
                    .frame(minWidth: GridMetrics.gainLabel, alignment: .trailing)
                    .padding(.leading, 4)
            }.padding(.leading, 11).padding(.trailing, GridMetrics.sourceTrailing).frame(width: GridMetrics.source, alignment: .leading)
            HStack(spacing: GridMetrics.groupGap) {
                ForEach(groups, id: \.machine.id) { group in
                    HStack(spacing: 0) {
                        ForEach(group.outputs, id: \.key) { output in
                            PlacePill(store: store, app: app, machine: group.machine, output: output, grid: true)
                                .frame(width: column, height: GridMetrics.row)
                        }
                    }
                }
            }
        }
        .frame(height: GridMetrics.row)
        .background(RoundedRectangle(cornerRadius: 6, style: .continuous)
            .fill(selected ? Color.white.opacity(0.07) : hovering ? Color.white.opacity(0.03) : .clear).padding(.horizontal, 2))
        .contentShape(Rectangle())
        .onTapGesture { store.selectedAppKey = app.key }
        .onHover { hovering = $0 }
        .opacity(store.playing(app) ? 1 : 0.55)
    }
}

/// The selected app's places, its delay choice and Bring home (V3, V5).
struct SelectionStrip: View {
    @ObservedObject var store: Store
    var body: some View {
        HStack(spacing: 12) {
            if let app = store.selectedApp {
                let source = store.state.machine(app.machineId)
                Tile(app: app, size: 34)
                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(app.name).font(.system(size: 14, weight: .semibold)).lineLimit(1)
                        if store.duplicateName(app) { MachineTag(store: store, app: app) }
                    }
                    Text(store.placeSummary(app)).font(.system(size: 11.5)).foregroundStyle(Ink.secondary).lineLimit(1)
                }.fixedSize()
                Spacer(minLength: 6)
                // Every output with its facts when there is room, then without, then names only, then just the count.
                ViewThatFits(in: .horizontal) {
                    places(app, source: source, details: true)
                    places(app, source: source, details: false)
                    places(app, source: source, details: false, delays: false)
                    Color.clear.frame(width: 0, height: 0)
                }.layoutPriority(1)
                if !store.state.profiles.isEmpty {
                    Rectangle().fill(Ink.hairline).frame(width: 1, height: 30)
                    Text("Delay").font(.system(size: 12)).foregroundStyle(Ink.secondary).fixedSize()
                    Segmented(selection: store.state.profiles.firstIndex { $0.id == app.profile } ?? -1,
                              titles: store.state.profiles.map { delayWords($0.ceilingMs) }, height: 26) {
                        store.setProfile(app, store.state.profiles[$0].id)
                    }.fixedSize().disabled(!store.connected || store.busy)
                        .help("Delay target, not a limit. A shorter delay responds faster. A longer one helps prevent gaps.")
                }
                Rectangle().fill(Ink.hairline).frame(width: 1, height: 30)
                Button(store.backWords(app)) { store.bringHome(app) }.buttonStyle(MatteButtonStyle(height: 26)).fixedSize()
                    .disabled(!store.connected || store.busy || store.state.routes(for: app).isEmpty)
            } else {
                Text("Select an app to see where it plays.").font(.system(size: 12)).foregroundStyle(Ink.secondary)
                Spacer()
            }
        }.padding(.horizontal, 14).frame(height: GridMetrics.strip).well(10)
    }
    private func places(_ app: AudioApp, source: Machine?, details: Bool, delays: Bool = true) -> some View {
        HStack(spacing: 6) {
            if store.playsHome(app) {
                PlaceChip(store: store, machine: source, title: displayName(source), detail: details ? "Original output" : nil, target: nil)
            }
            ForEach(store.state.routes(for: app)) { item in
                let route = store.readings.route(item)
                let machine = store.state.machine(route.destinationMachineId)
                PlaceChip(store: store, machine: machine, title: displayName(machine), suffix: delays ? delayWords(route.stats.delayMs) : nil,
                          detail: details ? store.routeFacts(route) : nil, target: .route(route.id))
            }
        }
    }
}
struct PlaceChip: View {
    @ObservedObject var store: Store
    let machine: Machine?
    let title: String
    var suffix: String? = nil
    let detail: String?
    let target: MonitorTarget?
    @State private var hovering = false
    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 6) {
                Circle().fill(machineColor(machine)).frame(width: 7, height: 7)
                // A long computer name ends in "…" so every output still fits (V18); hover for it whole.
                Text((title.count > 16 ? title.prefix(15) + "…" : title) + (suffix.map { " · \($0)" } ?? ""))
                    .font(.system(size: 12, weight: .medium).monospacedDigit()).lineLimit(1)
            }.help(title)
            if let detail { Text(detail).font(.system(size: 10.5)).foregroundStyle(Ink.secondary).lineLimit(1).padding(.leading, 13) }
        }.fixedSize().padding(.horizontal, 10).frame(height: 42)
            .well(8, fill: hovering ? Color.white.opacity(0.07) : Ink.well)
            .onContinuousHover(coordinateSpace: .named("everything")) { phase in
                guard let target else { return }
                switch phase {
                case .active(let point): if !hovering { hovering = true; store.hover(target, at: point) }
                case .ended: hovering = false; store.hover(nil)
                }
            }
    }
}

/// The hover card floats near the cell or header that opened it and stays while the pointer is on it.
struct HoverLayer: View {
    @ObservedObject var store: Store
    var body: some View {
        GeometryReader { proxy in
            if let target = store.hovered {
                let size = CGSize(width: 292, height: target.routeID == nil ? 168 : 214)
                // Hangs below the row it came from, like a tooltip, so it never covers its own cell.
                let anchor = store.hoverAnchor
                let below = anchor.y + 22 + size.height < proxy.size.height - 8
                let x = min(max(8, anchor.x - 30), proxy.size.width - size.width - 8)
                let y = below ? anchor.y + 22 : max(8, anchor.y - size.height - 22)
                HistoryCard(store: store, target: target)
                    .frame(width: size.width)
                    .shadow(color: .black.opacity(0.45), radius: 18, y: 8)
                    .offset(x: x, y: y)
                    .onHover { store.hover($0 ? target : nil) }
                    .transition(.identity)
            }
        }
    }
}

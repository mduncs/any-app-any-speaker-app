import SwiftUI
import AudioRouteClient

/// A choice is just a draft. Opening the menus, changing defaults and showing
/// levels never activate an input. Stop stays visible when the chooser folds.
struct InputStrip: View {
    @ObservedObject var store: Store
    @State private var expanded: Bool
    @State private var inputID = ""
    @State private var outputKey = ""
    @State private var profile = "live"

    init(store: Store, expanded: Bool = false) {
        self.store = store
        _expanded = State(initialValue: expanded)
    }

    private var own: String { store.state.thisMachineId }
    private var sessions: [Route] {
        store.state.routes.filter { $0.isInput && ($0.sourceMachineId == own || $0.destinationMachineId == own) }
    }
    private var available: [AudioInput] {
        store.state.inputs.filter { input in
            input.machineId == own && !sessions.contains { $0.sourceMachineId == own && $0.appId == input.id }
        }
    }
    private var destinations: [Output] {
        (store.state.inputFeeds + store.visibleOutputs).filter { output in
            if output.id.hasPrefix("input-feed:"), sessions.contains(where: { $0.outputId == output.id }) { return false }
            guard let machine = store.state.machine(output.machineId) else { return false }
            return !machine.isSelf && store.reachable(machine) && machine.enabled != false &&
                machine.mediaAvailable != false && machine.consoleLocked != true &&
                store.state.inputReceivers.contains(machine.id)
        }
    }
    private func outputName(_ output: Output) -> String {
        "\(displayName(store.state.machine(output.machineId))) · \(output.name)"
    }

    var body: some View {
        if store.state.inputReceivers.contains(own) {
            VStack(alignment: .leading, spacing: 0) {
                Button { expanded.toggle() } label: {
                    HStack(spacing: 7) {
                        Image(systemName: sessions.isEmpty ? "mic" : "mic.fill")
                        Text("Inputs").fontWeight(.semibold)
                        Text(sessions.isEmpty ? "Off" : "\(sessions.count) active").foregroundStyle(Ink.secondary)
                        Spacer()
                        DisclosureChevron(expanded: expanded)
                    }.font(.system(size: 12.5)).foregroundStyle(Ink.primary)
                        .contentShape(Rectangle()).frame(height: 34)
                }.buttonStyle(.plain).accessibilityLabel(expanded ? "Hide input choices" : "Show input choices")
                ForEach(sessions) { route in Readout { session(store.readings.route(route)) } }
                MenuDisclosure(expanded: expanded) { controls.padding(.bottom, 10) }
                if let message = store.inputMessage {
                    HStack {
                        Text(message).fixedSize(horizontal: false, vertical: true)
                        if store.inputNeedsSettings {
                            Button("Settings") { store.openInputSettings() }.buttonStyle(MatteButtonStyle())
                        }
                        Spacer(minLength: 0)
                        Button { store.inputMessage = nil } label: { Image(systemName: "xmark") }
                            .buttonStyle(QuietButtonStyle()).accessibilityLabel("Dismiss")
                    }.font(.system(size: 11.5)).foregroundStyle(Ink.warning).padding(.bottom, 8)
                }
            }
        }
    }

    private func session(_ route: Route) -> some View {
        let outgoing = route.sourceMachineId == own
        let other = store.state.machine(outgoing ? route.destinationMachineId : route.sourceMachineId)
        let output = store.state.output(machine: route.destinationMachineId, id: route.outputId)
        let detail = outgoing ? "To \(displayName(other))" : "From \(displayName(other))"
        return HStack(spacing: 8) {
            Circle().fill(machineColor(other)).frame(width: 7, height: 7)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(store.state.sourceName(route)).font(.system(size: 12, weight: .medium)).foregroundStyle(Ink.primary)
                    Text(route.profile.capitalized).font(.system(size: 10.5)).foregroundStyle(Ink.secondary).fixedSize()
                }
                Text("\(detail) · \(output?.name ?? "Output unavailable")")
                    .font(.system(size: 11)).foregroundStyle(Ink.secondary).truncationMode(.middle)
            }.lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
            if route.state == "active" {
                Text(delayWords(route.stats.delayMs, short: true))
                    .font(.system(size: 11, weight: .medium).monospacedDigit()).fixedSize()
                    .foregroundStyle(SurfaceFacts.overWatchTarget(route) ? Ink.warning : Ink.primary)
                    .help(store.routeWords(route))
                    .accessibilityLabel("Estimated delay: \(SurfaceFacts.measurement(route.stats.delayMs))")
            }
            if outgoing {
                SegmentMeter(level: store.readings.inputPeaks[route.appId] ?? 0, color: machineColor(other), segments: 10)
                    .frame(width: 48).accessibilityLabel("Input level")
            }
            Button("Stop") { store.stopInput(route) }.buttonStyle(MatteButtonStyle())
                .disabled(store.busy).accessibilityLabel("Stop sharing \(store.state.sourceName(route))")
        }.padding(.bottom, 8)
    }

    @ViewBuilder private var controls: some View {
        let input = available.first { $0.id == inputID }
        let output = destinations.first { $0.key == outputKey }
        if available.isEmpty {
            hint(sessions.contains { $0.sourceMachineId == own } ? "All connected inputs are in use." : "Connect a microphone or audio input to this Mac.")
        } else if !store.state.settings.enabled {
            hint("Turn on sharing to send an input.")
        } else if destinations.isEmpty {
            hint("Connect another computer with input sharing and an available output.")
        } else {
            VStack(alignment: .leading, spacing: 7) {
                GeometryReader { box in
                    let width = max(80, (box.size.width - 26) / 2)
                    HStack(spacing: 6) {
                        SurfaceMenu {
                            ForEach(available) { item in
                                Button("\(item.name) · \(item.channels) ch · \(item.sampleRate) Hz") { inputID = item.id }
                            }
                        } label: { menuLabel(input?.name ?? "Choose input", width: width) }
                        Image(systemName: "arrow.right").font(.system(size: 11)).foregroundStyle(Ink.secondary).frame(width: 14)
                        SurfaceMenu {
                            ForEach(destinations, id: \.key) { item in
                                Button(outputName(item)) { outputKey = item.key }
                            }
                        } label: { menuLabel(output.map(outputName) ?? "Choose output", width: width) }
                    }
                }.frame(height: 25)
                HStack(spacing: 9) {
                    SurfaceMenu {
                        ForEach(store.state.profiles.reversed()) { item in
                            Button("\(item.id.capitalized) · \(delayWords(item.ceilingMs))") { profile = item.id }
                        }
                    } label: { menuLabel(profile.capitalized, width: 77) }
                    hint("Use headphones nearby to avoid feedback.")
                    Spacer(minLength: 0)
                    Button(store.requestingInput ? "Starting…" : "Send") {
                        if let input, let output { store.sendInput(input, to: output, profile: profile) }
                    }.buttonStyle(MatteButtonStyle())
                        .disabled(input == nil || output == nil || store.busy || store.requestingInput)
                }
            }.frame(maxWidth: 620)
        }
    }

    private func hint(_ text: String) -> some View {
        Text(text).font(.system(size: 11)).foregroundStyle(Ink.secondary).fixedSize(horizontal: false, vertical: true)
    }
    private func menuLabel(_ text: String, width: CGFloat) -> some View {
        HStack(spacing: 4) {
            Text(text).lineLimit(1).truncationMode(.middle)
            Spacer(minLength: 0)
            Image(systemName: "chevron.up.chevron.down").font(.system(size: 9)).foregroundStyle(Ink.secondary)
        }.font(.system(size: 11.5)).foregroundStyle(Ink.primary).padding(.horizontal, 8)
            .frame(width: width, height: 25).well(6).contentShape(Rectangle()).help(text)
    }
}

import AppKit
import SwiftUI
import AudioRouteClient

// Dark only for now (DIRECTION.md). Colour means a machine and nothing else: every
// control, slider and separator is neutral grey, so a coloured mark is always a device.
enum Ink {
    static let primary = Color.white.opacity(0.92)
    static let secondary = Color.white.opacity(0.58)
    static let tertiary = Color.white.opacity(0.36)
    static let quaternary = Color.white.opacity(0.22)
    static let hairline = Color.white.opacity(0.085)
    static let well = Color.white.opacity(0.045)
    static let wellEdge = Color.white.opacity(0.075)
    static let hover = Color.white.opacity(0.06)
    // Stand-ins for the live materials in offscreen snapshots, sampled from the dark menu material.
    static let panel = Color(red: 0.163, green: 0.166, blue: 0.180)
    static let window = Color(red: 0.118, green: 0.121, blue: 0.133)
    static let card = Color(red: 0.170, green: 0.173, blue: 0.188)
    static let warning = Color(red: 1.0, green: 0.70, blue: 0.25)
    static let connected = Color(red: 0.19, green: 0.82, blue: 0.35)
}

// Machine colours, the same rule as the Windows tray: this Mac is always blue, and the first
// other machine of each platform takes its platform colour (Mac blue, PC purple); others take the
// next of orange, pink, teal and sand in order of first sight. A machine is only given a colour
// once its platform is known, and keeps it after that, so nothing recolours when a machine joins.
// A stored colour other than blue for this Mac (given before its platform was known, V18) is
// repaired on sight. Fixed dark-appearance values.
@MainActor
enum MachinePalette {
    static let blue = Color(red: 0.039, green: 0.518, blue: 1.0)
    static let purple = Color(red: 0.69, green: 0.39, blue: 0.98)
    /// A machine whose platform isn't known yet: no colour of its own.
    static let unknown = Color(white: 0.55)
    static let named: [String: Color] = [
        "blue": blue, "purple": purple,
        "orange": Color(red: 1.0, green: 0.624, blue: 0.039),
        "pink": Color(red: 1.0, green: 0.30, blue: 0.47),
        "teal": Color(red: 0.36, green: 0.78, blue: 0.92),
        "sand": Color(red: 0.86, green: 0.74, blue: 0.54)]
    static let sequence = ["orange", "pink", "teal", "sand"]
    /// Names whose fill is light enough to need dark text on a bright pill.
    static let light: Set<String> = ["orange", "teal", "sand"]
    static var persist = true
    static var assigned: [String: String] = UserDefaults.standard.dictionary(forKey: "machineColors") as? [String: String] ?? [:]
    static var colors: [String: Color] { assigned.compactMapValues { named[$0] } }
    static func register(_ machines: [Machine]) {
        let next = SurfaceFacts.machineColorNames(machines, assigned: assigned, selfColor: "blue", sequence: sequence)
        if next != assigned {
            assigned = next
            if persist { UserDefaults.standard.set(assigned, forKey: "machineColors") }
        }
    }
    static func reset() { assigned = [:] }
}
@MainActor
func machineColor(_ machine: Machine?) -> Color {
    guard let machine else { return .gray }
    if machine.isSelf { return MachinePalette.blue }
    if let name = MachinePalette.assigned[machine.id], let color = MachinePalette.named[name] { return color }
    return MachinePalette.unknown
}
/// Text on a bright machine fill: dark on the light colours, white on the deep ones.
@MainActor
func ink(on machine: Machine?) -> Color {
    guard let machine, let name = MachinePalette.assigned[machine.id] else { return .white }
    return MachinePalette.light.contains(name) ? Color.black.opacity(0.82) : .white
}
/// This Mac is always called "This Mac" on its own surfaces; other machines keep their names.
func displayName(_ machine: Machine?) -> String {
    guard let machine else { return "Another computer" }
    return machine.isSelf ? "This Mac" : machine.name
}

private struct SnapshotRenderingKey: EnvironmentKey { static let defaultValue = false }
extension EnvironmentValues {
    var snapshotRendering: Bool {
        get { self[SnapshotRenderingKey.self] }
        set { self[SnapshotRenderingKey.self] = newValue }
    }
}

// The live panel sits on the system's dark menu material, with a matte tint so it never
// reads as glass. ImageRenderer can't draw compositor materials, so snapshots use the tint.
struct PanelSurface: ViewModifier {
    let radius: CGFloat
    @Environment(\.snapshotRendering) private var snapshot
    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
        content
            .background {
                if snapshot { shape.fill(Ink.panel) }
                else { VisualEffect(material: .menu).clipShape(shape).overlay(shape.fill(Ink.panel.opacity(0.55))) }
            }
            .clipShape(shape)
            .overlay(shape.strokeBorder(Color.white.opacity(0.13), lineWidth: 0.5))
            .overlay(shape.inset(by: -0.5).stroke(Color.black.opacity(0.55), lineWidth: 0.5))
    }
}
struct VisualEffect: NSViewRepresentable {
    var material: NSVisualEffectView.Material
    func makeNSView(context: Context) -> NSVisualEffectView {
        let view = NSVisualEffectView()
        view.material = material
        view.blendingMode = .behindWindow
        view.state = .active
        return view
    }
    func updateNSView(_ view: NSVisualEffectView, context: Context) {
        if view.material != material { view.material = material }
    }
}
extension View {
    func panelSurface(_ radius: CGFloat = 12) -> some View { modifier(PanelSurface(radius: radius)) }
    /// A quiet well: tiles, cards and grouped controls.
    func well(_ radius: CGFloat = 8, fill: Color = Ink.well) -> some View {
        background(fill, in: RoundedRectangle(cornerRadius: radius, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: radius, style: .continuous).strokeBorder(Ink.wellEdge, lineWidth: 0.5))
    }
    func card(_ radius: CGFloat = 12) -> some View { well(radius) }
}

// Native NSScrollView and NSMenu don't draw in ImageRenderer. Snapshots draw the same
// content clipped to the same viewport, and a menu's label instead of the menu.
struct SurfaceScroll<Content: View>: View {
    var axes: Axis.Set = .vertical
    var indicators = true
    @ViewBuilder let content: () -> Content
    @Environment(\.snapshotRendering) private var snapshot
    init(_ axes: Axis.Set = .vertical, indicators: Bool = true, @ViewBuilder content: @escaping () -> Content) {
        self.axes = axes
        self.indicators = indicators
        self.content = content
    }
    var body: some View {
        if snapshot {
            GeometryReader { viewport in
                VStack(alignment: .leading, spacing: 0) { content() }
                    .frame(width: axes.contains(.horizontal) ? nil : viewport.size.width, alignment: .topLeading)
                    .fixedSize(horizontal: axes.contains(.horizontal), vertical: true)
                    .frame(width: viewport.size.width, height: viewport.size.height, alignment: .topLeading)
                    .clipped()
            }
        } else { ScrollView(axes, showsIndicators: indicators) { content() } }
    }
}
/// Track the label, not the mouse or a previously selected menu item. AppKit
/// still handles edge avoidance, keyboard navigation and menu tracking.
@MainActor
final class SurfaceMenuAnchor {
    final class LabelView: NSView {
        override func hitTest(_ point: NSPoint) -> NSView? { nil }
        var menuPoint: CGPoint {
            SurfaceMenuAnchor.corner(bounds, flipped: isFlipped, rtl: userInterfaceLayoutDirection == .rightToLeft)
        }
    }
    weak var view: LabelView?

    static func corner(_ bounds: CGRect, flipped: Bool, rtl: Bool) -> CGPoint {
        CGPoint(x: rtl ? bounds.maxX : bounds.minX, y: flipped ? bounds.maxY + 3 : bounds.minY - 3)
    }

    @available(macOS 14.4, *)
    func show(_ content: some View) {
        guard let view, view.window != nil else { return }
        let menu = NSHostingMenu(rootView: content)
        menu.appearance = view.effectiveAppearance
        menu.popUp(positioning: nil, at: view.menuPoint, in: view)
    }
}

private struct SurfaceMenuPosition: NSViewRepresentable {
    let anchor: SurfaceMenuAnchor
    func makeNSView(context: Context) -> SurfaceMenuAnchor.LabelView {
        let view = SurfaceMenuAnchor.LabelView()
        anchor.view = view
        return view
    }
    func updateNSView(_ view: SurfaceMenuAnchor.LabelView, context: Context) { anchor.view = view }
}

struct SurfaceMenu<Content: View, Label: View>: View {
    @ViewBuilder let content: () -> Content
    @ViewBuilder let label: () -> Label
    @Environment(\.snapshotRendering) private var snapshot
    @State private var anchor = SurfaceMenuAnchor()
    var body: some View {
        if snapshot { label() }
        else if #available(macOS 14.4, *) {
            Button { anchor.show(content()) } label: {
                label().background {
                    SurfaceMenuPosition(anchor: anchor).allowsHitTesting(false).accessibilityHidden(true)
                }
            }.buttonStyle(.plain).fixedSize().accessibilityHint("Opens a menu")
        } else {
            Menu(content: content, label: label).menuStyle(.button).buttonStyle(.plain)
                .menuIndicator(.hidden).fixedSize()
        }
    }
}

/// Plain text that brightens on hover, for header and footer actions.
struct QuietButtonStyle: ButtonStyle {
    var size: CGFloat = 12
    var weight: Font.Weight = .regular
    func makeBody(configuration: Configuration) -> some View { QuietLabel(configuration: configuration, size: size, weight: weight) }
    private struct QuietLabel: View {
        let configuration: Configuration
        let size: CGFloat
        let weight: Font.Weight
        @State private var hovering = false
        @Environment(\.isEnabled) private var enabled
        var body: some View {
            configuration.label.font(.system(size: size, weight: weight))
                .foregroundStyle(!enabled ? Ink.quaternary : configuration.isPressed ? Ink.primary : hovering ? Ink.primary : Ink.secondary)
                .contentShape(Rectangle())
                .onHover { hovering = $0 }
        }
    }
}
/// A matte bordered button; `prominent` is the one action that matters on a surface.
struct MatteButtonStyle: ButtonStyle {
    var prominent = false
    var height: CGFloat = 24
    func makeBody(configuration: Configuration) -> some View { MatteLabel(configuration: configuration, prominent: prominent, height: height) }
    private struct MatteLabel: View {
        let configuration: Configuration
        let prominent: Bool
        let height: CGFloat
        @State private var hovering = false
        @Environment(\.isEnabled) private var enabled
        var body: some View {
            let fill: Color = prominent ? MachinePalette.blue.opacity(configuration.isPressed ? 0.75 : 0.92)
                : Color.white.opacity(configuration.isPressed ? 0.16 : hovering ? 0.11 : 0.075)
            configuration.label.font(.system(size: 12, weight: prominent ? .semibold : .medium))
                .foregroundStyle(prominent ? Color.white : Ink.primary)
                .padding(.horizontal, 11).frame(height: height)
                .background(fill, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 6, style: .continuous).strokeBorder(Color.white.opacity(prominent ? 0.16 : 0.09), lineWidth: 0.5))
                .opacity(enabled ? 1 : 0.45)
                .contentShape(Rectangle())
                .onHover { hovering = $0 }
        }
    }
}

/// The sharing switch. While the service is unavailable it is greyed and shows nothing as on (V12).
struct SharingSwitch: View {
    let on: Bool
    let available: Bool
    let set: (Bool) -> Void
    var body: some View {
        let lit = on && available
        Button { if available { set(!on) } } label: {
            Capsule().fill(lit ? Ink.connected.opacity(0.9) : Color.white.opacity(available ? 0.16 : 0.08))
                .overlay(alignment: lit ? .trailing : .leading) {
                    Circle().fill(Color.white.opacity(available ? 0.96 : 0.35))
                        .shadow(color: .black.opacity(available ? 0.25 : 0), radius: 1, y: 0.5).padding(2)
                }
                .overlay(Capsule().strokeBorder(Color.white.opacity(0.08), lineWidth: 0.5))
                .frame(width: 32, height: 18)
        }.buttonStyle(.plain).disabled(!available)
            .accessibilityLabel("Share sound with other computers")
            .accessibilityValue(lit ? "On" : "Off")
            .help(available ? (on ? "Sharing is on. Turn it off to play every app on its original output." : "Sharing is paused. Every app plays on its original output.") : "The sound service isn’t running.")
    }
}

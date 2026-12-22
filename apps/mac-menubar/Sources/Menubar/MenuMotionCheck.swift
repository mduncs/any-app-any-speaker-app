import AppKit
import AudioRouteClient
import Combine
import SwiftUI

/// Silent fixture. Never instantiate an app delegate, install monitors or order a window in.
@MainActor
enum MenuMotionCheck {
    private final class Probe: RoutingPanel {
        var orders: [Bool] = []
        override var isVisible: Bool { orders.last == true }
        var reallyVisible: Bool { super.isVisible }
        override func orderFrontRegardless() { orders.append(true) }
        override func orderOut(_ sender: Any?) { orders.append(false) }
    }

    @MainActor
    private final class Fold: ObservableObject {
        @Published var expanded = false
        weak var header: NSView?
        weak var footer: NSView?
    }
    /// Inspect committed AppKit positions after layout, not SwiftUI's
    /// provisional end-state measurements while resolving a transaction.
    private struct Marker: NSViewRepresentable {
        let save: (NSView) -> Void
        func makeNSView(context: Context) -> NSView {
            let view = NSView()
            save(view)
            return view
        }
        func updateNSView(_ view: NSView, context: Context) {}
    }
    private struct FoldView: View {
        @ObservedObject var fold: Fold
        var body: some View {
            VStack(spacing: 0) {
                Color.clear.frame(width: 200, height: 40)
                    .background { Marker { fold.header = $0 } }
                MenuDisclosure(expanded: fold.expanded) { Color.clear.frame(width: 200, height: 120) }
                Color.clear.frame(width: 200, height: 22)
                    .background { Marker { fold.footer = $0 } }
            }
        }
    }

    static func run(capture: URL?) throws -> Bool {
        let store = Store(snapshot: true, down: true)
        MachinePalette.reset()
        var sample = Fixture.contractState
        sample.inputReceivers = ["mac", "pc"]
        sample.inputs = try Wire.decode([AudioInput].self, from: Data("""
            [{"machine_id":"mac","id":"input:usb","name":"USB Mic","is_default":true,"sample_rate":48000,"channels":1}]
            """.utf8))
        for n in 1...2 {
            var output = sample.outputs[0]
            output.id = "extra-\(n)"
            output.name = "Output \(n)"
            output.isDefault = false
            sample.outputs.append(output)
        }
        store.state = sample
        store.message = nil
        store.connected = true
        let panel = Probe(contentRect: CGRect(x: 0, y: 0, width: 480, height: 400),
                          styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
        panel.animationBehavior = .none
        let host = PanelHostingView(panel: MenuPanel(store: store))
        panel.contentView = host
        let expanded = MenuPanel(store: store, outputsOpen: true, inputsOpen: true)
        let closedSize = host.fittingSize
        let expandedHost = PanelHostingView(panel: expanded)
        let openSize = expandedHost.fittingSize
        print("Panel size: \(closedSize) → \(openSize)")
        let anchor = CGRect(x: -60, y: 880, width: 24, height: 24)
        let screen = CGRect(x: -1440, y: 0, width: 1440, height: 880)
        let frames = [closedSize, openSize].map { RoutingPanel.frame(fitting: $0, anchor: anchor, screen: screen) }
        guard !panel.canBecomeKey, !panel.canBecomeMain, host.acceptsFirstMouse(for: nil),
              closedSize.width > 300, openSize.width == closedSize.width, openSize.height > closedSize.height + 100,
              frames.allSatisfy({ $0.maxY == 876 && $0.maxX == -8 && screen.contains($0) }) else { return false }
        if let capture { try Snapshots.savePanel(expanded, to: capture) }

        var placements = [CGSize]()
        panel.setFrame(frames[0], display: false)
        host.onSizeChange = {
            placements.append($0)
            panel.setFrame(RoutingPanel.frame(fitting: $0, anchor: anchor, screen: screen), display: false)
        }
        host.trackingSize = true
        host.layoutSubtreeIfNeeded()
        panel.present(true, reduceMotion: false)
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.06))
        let opening = panel.alphaValue
        panel.present(false, reduceMotion: false)
        guard !panel.presented, panel.ignoresMouseEvents else { return false }
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.03))
        let closing = panel.alphaValue
        panel.present(true, reduceMotion: false)
        print("Fade samples: \(opening) → \(closing) → \(panel.alphaValue)")
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.2))
        print("Rapid reopen: \(panel.orders), opacity \(panel.alphaValue), placements \(placements.count)")
        guard panel.presented, !panel.ignoresMouseEvents, panel.orders == [true], panel.alphaValue == 1,
              !panel.reallyVisible else { return false }
        placements = []
        store.connected = false
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.05))
        print("Live resize: \(placements), fitting: \(host.fittingSize)")
        guard let downsized = placements.last, downsized.height < closedSize.height else { return false }
        store.connected = true
        host.trackingSize = false
        placements = []
        host.sizeChanged(openSize)
        panel.present(false, reduceMotion: false)
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.2))
        guard panel.orders.last == false, panel.alphaValue == 0, placements.isEmpty else { return false }
        if #available(macOS 14.4, *) {
            panel.contentView = expandedHost
            panel.setFrame(frames[1], display: false)
            expandedHost.layoutSubtreeIfNeeded()
            func labels(_ view: NSView) -> [SurfaceMenuAnchor.LabelView] {
                if let label = view as? SurfaceMenuAnchor.LabelView { return [label] }
                return view.subviews.flatMap { labels($0) }
            }
            let controls = labels(expandedHost)
            print("Input, output, delay and settings label sizes: \(controls.map { $0.bounds.size })")
            guard controls.count == 4, !panel.reallyVisible else { return false }
            for control in controls {
                let rect = control.convert(control.bounds, to: nil)
                let point = control.convert(control.menuPoint, to: nil)
                guard rect.width >= 20, rect.height >= 18, point.y == rect.minY - 3,
                      point.x == rect.minX || point.x == rect.maxX else { return false }
            }
        }
        let fold = Fold()
        let disclosure = PanelHostingView(panel: FoldView(fold: fold))
        panel.contentView = disclosure
        panel.setFrame(RoutingPanel.frame(fitting: disclosure.fittingSize, anchor: anchor, screen: screen), display: false)
        disclosure.onSizeChange = {
            let frame = RoutingPanel.frame(fitting: $0, anchor: anchor, screen: screen)
            guard frame != panel.frame else { return }
            panel.setFrame(frame, display: false)
            placements.append(frame.size)
        }
        disclosure.trackingSize = true
        panel.present(true, reduceMotion: true)
        guard panel.presented, !panel.ignoresMouseEvents, panel.alphaValue == 1 else { return false }
        disclosure.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.04))
        guard let header = fold.header, let footer = fold.footer else { return false }
        func top(_ view: NSView) -> CGFloat {
            panel.convertToScreen(view.convert(view.bounds, to: nil)).maxY
        }
        for expand in [true, false] {
            placements = []
            var headerY = [top(header)]
            var footerY = [876 - top(footer)]
            fold.expanded = expand
            let end = Date(timeIntervalSinceNow: 0.25)
            repeat {
                RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.01))
                disclosure.layoutSubtreeIfNeeded()
                headerY.append(top(header))
                footerY.append(876 - top(footer))
            } while Date() < end
            let target: CGFloat = expand ? 182 : 62
            print("Disclosure: native \(placements.map(\.height)), header \(Set(headerY)), footer \(footerY.map { Int($0) })")
            guard disclosure.fittingSize.height == target, placements.map(\.height) == [target],
                  panel.frame.maxY == 876, Set(headerY) == [876], footerY.last == target - 22,
                  zip(footerY, footerY.dropFirst()).allSatisfy({ expand ? $0 <= $1 : $0 >= $1 }) else { return false }
        }
        let bounds = CGRect(x: 5, y: 8, width: 42, height: 25)
        guard SurfaceMenuAnchor.corner(bounds, flipped: true, rtl: false) == CGPoint(x: 5, y: 36),
              SurfaceMenuAnchor.corner(bounds, flipped: false, rtl: false) == CGPoint(x: 5, y: 5),
              SurfaceMenuAnchor.corner(bounds, flipped: true, rtl: true) == CGPoint(x: 47, y: 36) else { return false }
        if #available(macOS 14.4, *) {
            let menu = NSHostingMenu(rootView: GearMenu(store: store, quit: {}))
            menu.update()
            print("Anchored settings: \(menu.numberOfItems) items")
            guard menu.items.contains(where: { $0.title.hasPrefix("Quit ") }) else { return false }
        }
        panel.present(false, reduceMotion: true)
        guard !panel.presented, panel.orders.last == false, panel.alphaValue == 0 else { return false }

        // Same-state levels and opening/closing must not invalidate the whole menu.
        var broadcasts = 0
        let token = store.objectWillChange.sink { broadcasts += 1 }
        defer { token.cancel() }
        store.surfaces(panel: true)
        store.refreshLoginItem()
        var route = sample.routes[0]
        route.stats.delayMs = 32
        let encoded = String(decoding: try JSONEncoder().encode(route), as: UTF8.self)
        var levels = try Wire.decode(Levels.self, from: Data("""
            {"apps":[{"machineId":"mac","id":"safari","levelLeft":0.1,"levelRight":0.2}],
             "outputs":[{"machineId":"mac","id":"headphones","levelLeft":0.7,"levelRight":0.3}],
             "routes":[\(encoded)],"machines":[{"id":"pc","rttMs":2.5}]}
            """.utf8))
        store.apply(levels)
        store.surfaces(panel: false)
        print("Menu broadcasts for open, refresh, levels and close: \(broadcasts)")
        guard broadcasts == 0, store.readings.meter(sample.outputs[0]).peak == 0.7,
              store.readings.route(sample.routes[0]).stats.delayMs == 32 else { return false }
        store.surfaces(panel: true)
        levels.apps[0].isPlaying = false
        store.apply(levels)
        guard broadcasts == 1, store.panelApps.count == 6 else { return false }
        store.surfaces(panel: false)
        store.surfaces(panel: true)
        guard store.panelApps.count == 5, store.idleApps.count == 1 else { return false }
        print("PASS: pinned disclosures, first mouse, rapid reopen, reduced motion, silent levels and sticky rows")
        return true
    }
}

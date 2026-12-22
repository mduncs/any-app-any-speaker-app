import AppKit
import AudioRouteClient
import Combine
import SwiftUI
import Darwin

@main
struct Main {
    @MainActor static func main() {
        if CommandLine.arguments.contains("--grant-and-prove") {
            let proof = URL(fileURLWithPath: CommandLine.arguments[0]).standardizedFileURL
                .deletingLastPathComponent().appendingPathComponent("backend-mac-proof").path
            _ = proof.withCString { execv($0, CommandLine.unsafeArgv) }
            perror("Cannot launch bundled backend-mac-proof")
            exit(1)
        }
        if let index = CommandLine.arguments.firstIndex(of: "--snapshot") {
            guard CommandLine.arguments.indices.contains(index + 1) else {
                fputs("Use --snapshot <directory>.\n", stderr)
                exit(2)
            }
            do {
                try Snapshots.render(to: URL(fileURLWithPath: CommandLine.arguments[index + 1], isDirectory: true))
            } catch {
                fputs("Offscreen snapshots failed: \(error.localizedDescription)\n", stderr)
                exit(1)
            }
            return
        }
        if let check = CommandLine.arguments.firstIndex(of: "--check-menu-motion") {
            NSApplication.shared.setActivationPolicy(.prohibited)
            let capture = CommandLine.arguments.dropFirst(check + 1).first.map { URL(fileURLWithPath: $0) }
            do { exit(try MenuMotionCheck.run(capture: capture) ? 0 : 1) }
            catch { fputs("Menu fixture failed.\n", stderr); exit(1) }
        }
        if CommandLine.arguments.contains("--check-chrome") {
            // Builds the window offscreen (never ordered in, no activation) and checks that
            // clicks in the shared title-bar row reach the toolbar's controls.
            NSApplication.shared.setActivationPolicy(.prohibited)
            exit(WindowChrome.check() ? 0 : 1)
        }
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        let delegate = AppDelegate()
        app.delegate = delegate
        withExtendedLifetime(delegate) { app.run() }
    }
}

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSWindowDelegate {
    private let store = Store(defaultOutput: CoreAudioDefaultOutput(), loginItem: MainAppLoginItem())
    private var statusItem: NSStatusItem?
    private var inputBadge: AnyCancellable?
    private var panel: RoutingPanel?
    private var host: PanelHostingView?
    private var monitors: [Any] = []
    private var anchorChanges: AnyCancellable?
    private var window: NSWindow?

    func applicationDidFinishLaunching(_ notification: Notification) {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        item.button?.image = jackImage()
        item.button?.target = self
        item.button?.action = #selector(togglePanel)
        item.button?.sendAction(on: [.leftMouseDown, .rightMouseDown])
        statusItem = item
        inputBadge = store.$state.map { state in
            state.routes.contains { $0.isInput && $0.sourceMachineId == state.thisMachineId && $0.state == "active" }
        }.removeDuplicates().sink { [weak item] sending in
            item?.length = sending ? NSStatusItem.variableLength : NSStatusItem.squareLength
            item?.button?.imagePosition = sending ? .imageLeading : .imageOnly
            item?.button?.title = sending ? " Mic" : ""
            item?.button?.toolTip = sending ? "Sharing an audio input · open to stop" : "Any App, Any Speaker"
        }
        let panel = RoutingPanel(contentRect: NSRect(x: 0, y: 0, width: 480, height: 400),
                                 styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
        panel.isFloatingPanel = true
        panel.animationBehavior = .none
        panel.level = .popUpMenu
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.hidesOnDeactivate = false
        panel.becomesKeyOnlyIfNeeded = true
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient, .ignoresCycle]
        panel.appearance = NSAppearance(named: .darkAqua)
        let host = PanelHostingView(panel: MenuPanel(store: store,
            showWindow: { [weak self] in self?.showWindow($0) }, quit: { [weak self] in self?.store.quit() }))
        host.onSizeChange = { [weak self] in self?.placePanel($0) }
        panel.contentView = host
        self.panel = panel
        self.host = host
        let autostart = !CommandLine.arguments.contains("--no-autostart")
        // Check before starting the service; it creates the state file.
        // Existing installations and login launches stay quietly in the menu bar.
        let saved = APIClient.tokenURL.deletingLastPathComponent().appending(path: "state.json")
        let firstRun = autostart && !FileManager.default.fileExists(atPath: saved.path)
        store.launch(autostart: autostart)
        if firstRun || CommandLine.arguments.contains("--setup") { showWindow(.computers) }
    }
    private func installMonitors() {
        guard monitors.isEmpty else { return }
        if let anchor = statusItem?.button?.window {
            let center = NotificationCenter.default
            anchorChanges = Publishers.Merge3(
                center.publisher(for: NSWindow.didMoveNotification, object: anchor),
                center.publisher(for: NSWindow.didResizeNotification, object: anchor),
                center.publisher(for: NSApplication.didChangeScreenParametersNotification)
            ).sink { [weak self] _ in self?.placePanel() }
        }
        // Any click outside the panel closes it, as a menu would.
        if let global = NSEvent.addGlobalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown], handler: { [weak self] _ in
            Task { @MainActor in self?.closePanel() }
        }) {
            monitors.append(global)
        }
        if let local = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown], handler: { [weak self] event in
            // Only a click in this app's own window; menus opened from the panel keep it open.
            if let self, let window = self.window, event.window === window { self.closePanel() }
            return event
        }) {
            monitors.append(local)
        }
    }
    private func removeMonitors() {
        anchorChanges = nil
        monitors.forEach { NSEvent.removeMonitor($0) }
        monitors.removeAll()
    }
    @objc private func togglePanel() {
        guard let panel, let host else { return }
        if panel.presented { closePanel(); return }
        store.surfaces(panel: true)
        // Lay out once at the final anchor, before ordering in. Subsequent changes
        // come from actual content geometry, not every SwiftUI invalidation.
        host.trackingSize = true
        placePanel()
        panel.present(true)
        installMonitors()
        DispatchQueue.main.async { [weak self] in
            guard let self, self.panel?.presented == true else { return }
            self.statusItem?.button?.highlight(true)
            self.store.refreshLoginItem()
        }
    }
    private func closePanel(immediate: Bool = false) {
        guard let panel, panel.presented || immediate else { return }
        removeMonitors()
        host?.trackingSize = false
        statusItem?.button?.highlight(false)
        panel.present(false, reduceMotion: immediate || NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
        store.surfaces(panel: false)
    }
    /// Pinned under the menu bar glyph, top edge fixed, kept on screen.
    private func placePanel(_ fitting: CGSize? = nil) {
        guard let panel, let host, host.trackingSize, let button = statusItem?.button,
              let statusWindow = button.window,
              let screen = statusWindow.screen?.visibleFrame ?? NSScreen.main?.visibleFrame else { return }
        let anchor = statusWindow.convertToScreen(button.convert(button.bounds, to: nil))
        let frame = RoutingPanel.frame(fitting: fitting ?? host.fittingSize, anchor: anchor, screen: screen)
        if panel.frame != frame { panel.setFrame(frame, display: false) }
    }
    private func showWindow(_ surface: Surface) {
        store.selectedView = surface
        closePanel()
        if window == nil {
            let window = WindowChrome.make(store: store)
            window.delegate = self
            self.window = window
        }
        // Only this explicit action opens a window or activates the app. Nothing starts with
        // keyboard focus, so no focus ring is drawn until the person presses Tab (V11).
        NSApp.activate(ignoringOtherApps: true)
        window?.makeKeyAndOrderFront(nil)
        window?.makeFirstResponder(nil)
        DispatchQueue.main.async { [weak self] in self?.window?.makeFirstResponder(nil) }
        updateWindowVisibility()
    }
    private func updateWindowVisibility() {
        store.surfaces(window: window?.isVisible == true && window?.isMiniaturized == false && window?.occlusionState.contains(.visible) == true)
    }
    func windowWillClose(_ notification: Notification) {
        store.surfaces(window: false)
        // Hand keyboard focus back to the app the person was using.
        DispatchQueue.main.async { if self.panel?.presented != true { NSApp.deactivate() } }
    }
    func windowDidMiniaturize(_ notification: Notification) { store.surfaces(window: false) }
    func windowDidDeminiaturize(_ notification: Notification) { updateWindowVisibility() }
    func windowDidChangeOcclusionState(_ notification: Notification) { updateWindowVisibility() }
    func applicationDidHide(_ notification: Notification) {
        closePanel(immediate: true)
        store.surfaces(window: false)
    }
    func applicationDidUnhide(_ notification: Notification) { updateWindowVisibility() }
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        if store.shutdownComplete { return .terminateNow }
        store.quit()
        return .terminateCancel
    }
    func applicationWillTerminate(_ notification: Notification) {
        store.stopObserving()
        removeMonitors()
    }
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }
}

/// The panel never becomes key, so it never takes keyboard focus from the frontmost app (V1, V9).
class RoutingPanel: NSPanel {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }

    // A closing panel is still ordered in. Treat the next click as an open,
    // retarget the same window's opacity and retire the obsolete completion.
    private(set) var presented = false
    private var transition = 0
    func present(_ showing: Bool, reduceMotion: Bool = NSWorkspace.shared.accessibilityDisplayShouldReduceMotion) {
        transition += 1
        let ticket = transition
        presented = showing
        ignoresMouseEvents = !showing
        if showing, !isVisible {
            alphaValue = reduceMotion ? 1 : 0
            orderFrontRegardless()
        }
        let target: CGFloat = showing ? 1 : 0
        if reduceMotion {
            alphaValue = target
            if !showing { orderOut(nil) }
            return
        }
        NSAnimationContext.runAnimationGroup { context in
            context.duration = showing ? 0.12 : 0.09
            context.timingFunction = CAMediaTimingFunction(name: showing ? .easeOut : .easeIn)
            animator().alphaValue = target
        } completionHandler: { [weak self] in
            Task { @MainActor in
                guard let self, self.transition == ticket, !showing else { return }
                self.orderOut(nil)
            }
        }
    }

    static func frame(fitting: CGSize, anchor: CGRect, screen: CGRect) -> CGRect {
        let top = min(screen.maxY, (anchor.minY - 4).rounded())
        let width = min(ceil(fitting.width), screen.width - 16)
        let height = min(ceil(fitting.height), top - screen.minY - 8)
        let left = max(screen.minX + 8, min(anchor.midX - width / 2, screen.maxX - width - 8))
        return CGRect(x: left.rounded(), y: top - height, width: width, height: height)
    }
}

/// Controls in a panel that is never key still act on the first click.
final class PanelHostingView: NSHostingView<AnyView> {
    convenience init(panel: some View) {
        self.init(rootView: AnyView(EmptyView()))
        rootView = AnyView(panel.fixedSize()
            .background {
                GeometryReader { panel in
                    Color.clear.preference(key: PanelFootprint.self, value: panel.size)
                }
            }
            .onPreferenceChange(PanelFootprint.self) { [weak self] size in
                MainActor.assumeIsolated { self?.sizeChanged(size) }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            .environment(\.colorScheme, .dark))
        sizingOptions = [.intrinsicContentSize]
    }

    var onSizeChange: ((CGSize) -> Void)?
    var trackingSize = false {
        didSet { if !trackingSize { pendingSize = nil } }
    }
    private var pendingSize: CGSize?
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    func sizeChanged(_ size: CGSize) {
        guard trackingSize, size.width > 0, size.height > 0 else { return }
        let queued = pendingSize != nil
        pendingSize = size
        guard !queued else { return }
        DispatchQueue.main.async { [weak self] in
            guard let self, let size = self.pendingSize else { return }
            self.pendingSize = nil
            self.onSizeChange?(size)
        }
    }
}

@MainActor
enum WindowChrome {
    static func make(store: Store, remember: Bool = true) -> NSWindow {
        let ideal = GridMetrics.idealSize(store)
        let available = NSScreen.main?.visibleFrame.size ?? NSSize(width: 1280, height: 800)
        let size = NSSize(width: min(ideal.width, available.width - 40), height: min(ideal.height, available.height - 40))
        let window = NSWindow(contentRect: NSRect(origin: .zero, size: size),
                              styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
                              backing: .buffered, defer: true)
        window.title = "Any App, Any Speaker"
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.titlebarSeparatorStyle = .none
        window.isReleasedWhenClosed = false
        window.appearance = NSAppearance(named: .darkAqua)
        window.backgroundColor = NSColor(red: 0.118, green: 0.121, blue: 0.133, alpha: 1)
        window.minSize = NSSize(width: 760, height: 480)
        window.tabbingMode = .disallowed
        let controller = NSHostingController(rootView: WindowView(store: store).environment(\.colorScheme, .dark))
        controller.sizingOptions = []
        window.contentViewController = controller
        window.setContentSize(size)
        // The toolbar row shares the title bar with the window buttons.
        let buttons = [NSWindow.ButtonType.closeButton, .miniaturizeButton, .zoomButton].compactMap { window.standardWindowButton($0) }
        store.chromeLeading = (buttons.map(\.frame.maxX).max() ?? 68) + 14
        store.chromeHeight = max(28, window.frame.height - window.contentLayoutRect.height)
        if remember {
            window.setFrameAutosaveName("ShowEverything")
            if !window.setFrameUsingName("ShowEverything") { window.center() }
        }
        return window
    }
    /// Offscreen hit test of the toolbar row, for the build check. Prints what a click would reach.
    static func check() -> Bool {
        let store = Store(snapshot: false)
        store.connected = false
        let window = make(store: store, remember: false)
        window.contentView?.layoutSubtreeIfNeeded()
        guard let frame = window.contentView?.superview else { print("No frame view"); return false }
        let y = window.frame.height - store.chromeHeight / 2
        var ok = true
        for x in [store.chromeLeading + 40, window.frame.width / 2, window.frame.width - 60] {
            let hit = frame.hitTest(NSPoint(x: x, y: y))
            var chain: [String] = []
            var view = hit
            while let current = view { chain.append(String(describing: type(of: current))); view = current.superview }
            let reachesContent = chain.contains { $0.contains("Hosting") }
            ok = ok && reachesContent
            print(String(format: "x=%.0f y=%.0f → %@", x, y, chain.prefix(4).joined(separator: " < ")))
        }
        print("titlebar height \(store.chromeHeight), leading inset \(store.chromeLeading): \(ok ? "clicks reach the toolbar row" : "the title bar takes the clicks")")
        return ok
    }
}

/// One jack plug with its cable, as a template image (V1).
@MainActor
func jackImage(size: CGFloat = 18) -> NSImage {
    let image = NSImage(size: NSSize(width: size, height: size), flipped: false) { rect in
        NSGraphicsContext.current?.cgContext.scaleBy(x: rect.width / 18, y: rect.height / 18)
        NSColor.black.set()
        // The plug, drawn upright around its centre, then turned so the tip points up and right.
        let plug = NSBezierPath()
        // Tip, a thin insulating gap, the sleeve, a flange, a grooved barrel and the strain relief.
        let tip = NSBezierPath(roundedRect: NSRect(x: -0.8, y: 6.9, width: 1.6, height: 2.2), xRadius: 0.8, yRadius: 0.8)
        let sleeve = NSBezierPath(rect: NSRect(x: -1.05, y: 1.1, width: 2.1, height: 5.1))
        let collar = NSBezierPath(roundedRect: NSRect(x: -1.75, y: 0.15, width: 3.5, height: 0.95), xRadius: 0.3, yRadius: 0.3)
        let grip = NSBezierPath(roundedRect: NSRect(x: -2.15, y: -1.25, width: 4.3, height: 1.4), xRadius: 0.5, yRadius: 0.5)
        let barrel = NSBezierPath(roundedRect: NSRect(x: -2.15, y: -5.9, width: 4.3, height: 4.15), xRadius: 1.0, yRadius: 1.0)
        let relief = NSBezierPath()
        relief.move(to: NSPoint(x: -1.4, y: -6.1)); relief.line(to: NSPoint(x: 1.4, y: -6.1))
        relief.line(to: NSPoint(x: 0.9, y: -7.7)); relief.line(to: NSPoint(x: -0.9, y: -7.7)); relief.close()
        [tip, sleeve, collar, grip, barrel, relief].forEach { plug.append($0) }
        var turn = AffineTransform(translationByX: 9.7, byY: 9.7)
        turn.rotate(byDegrees: -45)
        plug.transform(using: turn)
        plug.fill()
        // The cable leaves the plug and runs off along the bottom.
        let end = turn.transform(NSPoint(x: 0, y: -7.5))
        let cable = NSBezierPath()
        cable.lineWidth = 1.45
        cable.lineCapStyle = .round
        cable.move(to: end)
        cable.curve(to: NSPoint(x: 8.2, y: 1.5), controlPoint1: NSPoint(x: end.x - 2.3, y: end.y - 2.3), controlPoint2: NSPoint(x: 3.6, y: 1.2))
        cable.curve(to: NSPoint(x: 14.2, y: 2.2), controlPoint1: NSPoint(x: 10.6, y: 1.65), controlPoint2: NSPoint(x: 12.4, y: 1.5))
        cable.stroke()
        return true
    }
    image.isTemplate = true
    image.accessibilityDescription = "Any App, Any Speaker"
    return image
}

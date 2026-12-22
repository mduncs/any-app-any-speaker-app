import AppKit
import SwiftUI
import AudioRouteClient

/// Offscreen renders of the shared SwiftUI views with sample data. ImageRenderer only: no
/// application, status item, window, network, permission, daemon or sound.
@MainActor
enum Snapshots {
    static func render(to directory: URL) throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        func out(_ name: String) -> URL { directory.appending(path: name) }

        if CommandLine.arguments.contains("--setup-only") {
            let store = Store(snapshot: true, down: true)
            store.state = Fixture.contractState
            store.state.machines.removeAll { !$0.isSelf }
            store.state.apps.removeAll { $0.machineId != "mac" }
            store.state.outputs.removeAll { $0.machineId != "mac" }
            store.state.routes = []
            store.connected = true
            store.message = nil
            let small = CGSize(width: 760, height: 480)
            try savePanel(MenuPanel(store: store), to: out("panel-alone.png"))
            try saveWindow(WindowView(store: store), size: small, to: out("routes-small.png"))
            store.selectedView = .computers
            for phase in ["off", "confirm", "connected"] {
                let data: [String: Any] = [
                    "phase": phase, "paired": phase == "connected", "available": true, "tailscale": false,
                    "peer": "Studio PC", "code": phase == "confirm" ? "01234567" : "", "message": ""
                ]
                store.state.nearby = try Wire.decode(Nearby.self, from: JSONSerialization.data(withJSONObject: data))
                try saveWindow(WindowView(store: store), size: small, to: out("setup-\(phase).png"))
            }
            return
        }

        let inputPanel = try sample(machines: 2, inputs: true)
        try savePanel(MenuPanel(store: inputPanel, inputsOpen: true), to: out("panel-inputs-dark.png"))
        if CommandLine.arguments.contains("--inputs-only") { return }

        try savePanel(MenuPanel(store: try sample(machines: 2)), to: out("panel-two-machines-dark.png"))
        try savePanel(MenuPanel(store: try sample(machines: 3)), to: out("panel-three-machines-nine-apps-dark.png"))
        try savePanel(MenuPanel(store: try sample(machines: 3, multiple: true), outputsOpen: true), to: out("panel-multiple-places-dark.png"))
        // V15: the service coming up (nothing to press), then stopped with one Restart.
        try savePanel(MenuPanel(store: Store(snapshot: true, down: true, starting: true)), to: out("panel-starting-dark.png"))
        try savePanel(MenuPanel(store: Store(snapshot: true, down: true,
            failure: "The sound service stopped because another program is using a port it needs. Close the other sound service or free that port, then Restart.")),
            to: out("panel-stopped-dark.png"))
        try savePanel(MenuPanel(store: try sample(machines: 2, trouble: true)), to: out("panel-problems-dark.png"))
        // V13: a click on This Mac's speakers, through the recording setter. The check moves; the tiles stay put.
        let switched = try sample(machines: 2)
        let recorder = switched.defaultOutput as! RecordingDefaultOutput
        switched.surfaces(panel: true)
        guard let speakers = switched.state.output(machine: "mac", id: "speakers") else { throw CocoaError(.featureUnsupported) }
        switched.makeDefault(speakers)
        guard recorder.requests == ["speakers"], switched.state.output(machine: "mac", id: "speakers")?.isDefault == true,
              switched.panelOutputs.first?.id == "airpods" else { throw CocoaError(.validationMultipleErrors) }
        try savePanel(MenuPanel(store: switched), to: out("panel-output-switched-dark.png"))

        let window = try sample(machines: 3, multiple: true)
        let size = GridMetrics.idealSize(window)
        try saveWindow(WindowView(store: window), size: size, to: out("show-everything-dark.png"))
        window.hovered = .route("firefox-pc")
        window.hoverAnchor = cellCenter(window, size: size, row: 1, column: 2)
        try saveWindow(WindowView(store: window), size: size, to: out("hover-card-dark.png"))
        window.hovered = nil
        window.watching = [.route("firefox-pc"), .machine("pc"), .route("spotify-mac")]
        try saveWindow(WindowView(store: window), size: CGSize(width: size.width, height: size.height + GridMetrics.watching),
                       to: out("watching-strip-dark.png"))
        window.watching = []
        window.selectedView = .inspector
        window.selectedRoute = "firefox-pc"
        try saveWindow(WindowView(store: window), size: size, to: out("levels-dark.png"))
        try saveGlyph(to: out("menu-bar-glyph.png"))
    }

    /// Where a grid cell sits, using the same metrics as the grid itself.
    private static func cellCenter(_ store: Store, size: CGSize, row: Int, column: Int) -> CGPoint {
        let outputs = CGFloat(store.visibleOutputs.count)
        let gaps = 2 * GridMetrics.groupGap
        let inner = size.width - 2 * GridMetrics.pad - 8
        let width = max(GridMetrics.minColumn, (inner - GridMetrics.source - gaps - 12) / outputs)
        let x = GridMetrics.pad + 4 + GridMetrics.source + CGFloat(column) * width + GridMetrics.groupGap + width / 2
        let y = store.chromeHeight + 8 + 6 + GridMetrics.machineHeader + GridMetrics.outputHeader
            + GridMetrics.groupRow + CGFloat(row) * GridMetrics.row + GridMetrics.row / 2
        return CGPoint(x: x, y: y)
    }

    // MARK: Sample data, built through the wire format so it decodes like a daemon's State.
    private static let iconPaths: [String: String] = [
        "Firefox": "/Applications/Firefox.app", "Discord": "/Applications/Discord.app", "Steam": "/Applications/Steam.app",
        "Safari": "/Applications/Safari.app", "Chrome": "/Applications/Google Chrome.app",
        "Music": "/System/Applications/Music.app", "Podcasts": "/System/Applications/Podcasts.app",
        "FaceTime": "/System/Applications/FaceTime.app", "Mail": "/System/Applications/Mail.app",
        "Messages": "/System/Applications/Messages.app", "Photos": "/System/Applications/Photos.app",
        "Notes": "/System/Applications/Notes.app", "Calendar": "/System/Applications/Calendar.app",
        "App Store": "/System/Applications/App Store.app", "TV": "/System/Applications/TV.app",
        "Maps": "/System/Applications/Maps.app"]

    private static func sample(machines count: Int, multiple: Bool = false, trouble: Bool = false, inputs: Bool = false) throws -> Store {
        let store = Store(snapshot: true)
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase
        let base = try JSONSerialization.jsonObject(with: encoder.encode(Fixture.contractState)) as! [String: Any]
        let machineTemplate = (base["machines"] as! [[String: Any]])[0]
        func machine(_ id: String, _ name: String, _ platform: String, self isSelf: Bool, _ network: [String: Any]) -> [String: Any] {
            var m = machineTemplate
            m["id"] = id; m["name"] = name; m["platform"] = platform; m["is_self"] = isSelf; m["network"] = network
            m["online"] = true; m["connected"] = true
            return m
        }
        var machines = [machine("mac", "Mac mini", "macos", self: true, ["kind": "ethernet"]),
                        // A long invented Windows hostname, which must end in "…", never be cut in the middle (V18).
                        machine("pc", "STUDIO-PC-4K7Q2ZM", "windows", self: false, ["kind": "wifi", "band_ghz": 5])]
        if count == 3 { machines.append(machine("air", "Studio MacBook Air", "macos", self: false, ["kind": "wifi", "band_ghz": NSNull()])) }

        let appTemplate = (base["apps"] as! [[String: Any]])[0]
        var levelSeed = 0.0
        func app(_ machine: String, _ id: String, _ name: String, _ category: String, playing: Bool = true, volume: Double = 0.7, muted: Bool = false, temporary: Bool = false) -> [String: Any] {
            var a = appTemplate
            a.removeValue(forKey: "icon_id")
            levelSeed += 0.37
            a["machine_id"] = machine; a["id"] = id; a["name"] = name; a["category"] = category
            a["is_playing"] = playing; a["plays_home"] = playing
            a["volume"] = volume; a["muted"] = muted; a["private"] = false; a["temporary"] = temporary
            a["level_left"] = playing ? 0.18 + 0.3 * abs(sin(levelSeed)) : 0
            a["level_right"] = playing ? 0.15 + 0.28 * abs(cos(levelSeed)) : 0
            a["profile"] = ["browser": "watch", "game": "live", "call": "live"][category] ?? "listen"
            return a
        }
        // Music, Spotify and Safari read −12 dB, −40 dB and −∞ dB (muted), the widest volume labels (V14).
        var apps = [app("mac", "org.mozilla.firefox", "Firefox", "browser", volume: 0.72),
                    app("mac", "com.apple.Music", "Music", "music", volume: 0.2512),
                    app("mac", "com.hnc.Discord", "Discord", "call", volume: 0.8),
                    // An unbundled process, named by its executable, with the quiet temporary mark (V18).
                    app("mac", "pid:37937", "mpv", "other", volume: 0.63, temporary: true),
                    app("pc", "steam.exe", "Steam", "game", volume: 0.66),
                    app("pc", "spotify.exe", "Spotify", "music", volume: 0.01)]
        if count == 3 {
            apps += [app("pc", "firefox.exe", "Firefox", "browser", volume: 0.74),
                     app("air", "com.apple.podcasts", "Podcasts", "podcast", volume: 0.77),
                     app("air", "com.apple.FaceTime", "FaceTime", "call", volume: 0.7),
                     app("air", "com.apple.Safari", "Safari", "browser", volume: 0.6, muted: true)]
        }
        for (name, id) in [("Mail", "mail"), ("Messages", "messages"), ("Photos", "photos"), ("Notes", "notes"),
                           ("Calendar", "calendar"), ("App Store", "appstore"), ("Maps", "maps"), ("TV", "tv")] {
            apps.append(app("mac", "com.apple." + id, name, "other", playing: false))
        }
        apps.append(app("pc", "chrome.exe", "Chrome", "browser", playing: false))
        if count == 3 { apps.append(app("air", "com.apple.Music", "Music", "music", playing: false)) }

        let outputTemplate = (base["outputs"] as! [[String: Any]])[0]
        func output(_ machine: String, _ id: String, _ name: String, isDefault: Bool, level: Double) -> [String: Any] {
            var o = outputTemplate
            o["machine_id"] = machine; o["id"] = id; o["name"] = name; o["is_default"] = isDefault
            o["level_left"] = level; o["level_right"] = level * 0.9
            return o
        }
        // AirPods are this Mac's default output, as when md saw the glitches (V18).
        var outputs = [output("mac", "airpods", "AirPods Pro", isDefault: true, level: 0.42),
                       output("mac", "speakers", "Mac mini Speakers", isDefault: false, level: 0),
                       output("pc", "speakers", "Speakers", isDefault: true, level: 0.36),
                       output("pc", "headphones", "Headphones", isDefault: false, level: 0)]
        if count == 3 {
            outputs += [output("air", "speakers", "MacBook Air Speakers", isDefault: true, level: 0.3),
                        output("air", "airpods", "AirPods Pro", isDefault: false, level: 0)]
        }

        var routeTemplate = (base["routes"] as! [[String: Any]])[0]
        func route(_ id: String, _ source: String, _ appID: String, _ destination: String, _ output: String, delay: Double, profile: String) -> [String: Any] {
            routeTemplate["id"] = id; routeTemplate["source_machine_id"] = source; routeTemplate["app_id"] = appID
            routeTemplate["destination_machine_id"] = destination; routeTemplate["effective_machine_id"] = destination
            routeTemplate["output_id"] = output; routeTemplate["effective_output_id"] = output
            routeTemplate["profile"] = profile; routeTemplate["state"] = "active"
            var stats = routeTemplate["stats"] as! [String: Any]
            stats["delay_ms"] = delay; stats["network_ms"] = 2.1; stats["buffer_ms"] = delay - 19.0; stats["output_ms"] = 16.9
            stats["jitter_ms"] = 1.2; stats["dropouts"] = 0; stats["silence_corrections"] = 0
            routeTemplate["stats"] = stats
            return routeTemplate
        }
        var routes = [route("firefox-pc", "mac", "org.mozilla.firefox", "pc", "speakers", delay: 61, profile: "watch"),
                      route("spotify-mac", "pc", "spotify.exe", "mac", "airpods", delay: 212, profile: "listen")]
        if count == 3 {
            routes.append(route("podcasts-mac", "air", "com.apple.podcasts", "mac", "airpods", delay: 48, profile: "listen"))
            if multiple { routes.append(route("firefox-air", "mac", "org.mozilla.firefox", "air", "speakers", delay: 48, profile: "watch")) }
        }
        // Moving an app away stops it at home; with more than one place on, Firefox and Spotify also stay home.
        for index in apps.indices {
            let key = (apps[index]["machine_id"] as! String, apps[index]["id"] as! String)
            if routes.contains(where: { ($0["source_machine_id"] as! String) == key.0 && ($0["app_id"] as! String) == key.1 }) {
                apps[index]["plays_home"] = multiple && key.1 != "com.apple.podcasts"
            }
        }

        var json = base
        json["this_machine_id"] = "mac"
        json["machines"] = machines; json["apps"] = apps; json["outputs"] = outputs; json["routes"] = routes
        json["settings"] = ["enabled": true, "allow_multiple_places": multiple]
        json["profiles"] = [["id": "listen", "ceiling_ms": 500], ["id": "watch", "ceiling_ms": 100], ["id": "live", "ceiling_ms": 25]]
        json["problems"] = []
        if inputs {
            json["input_receivers"] = ["mac", "pc"]
            json["inputs"] = [
                ["machine_id": "mac", "id": "input:usb", "name": "USB Microphone", "is_default": true, "sample_rate": 48000, "channels": 1],
                ["machine_id": "mac", "id": "input:line", "name": "Line In", "is_default": false, "sample_rate": 48000, "channels": 2]]
            routes.append(route("mic-pc", "mac", "input:usb", "pc", "headphones", delay: 21, profile: "live"))
            json["routes"] = routes
            store.readings.inputPeaks["input:usb"] = 0.13
        }
        if trouble {
            // The permission arrives twice and must show once; the PC has dropped, so Firefox waits at home.
            let permission: [String: Any] = ["code": "capture_permission", "message": "System audio recording is not allowed.", "route_id": NSNull(), "machine_id": "mac"]
            var again = permission; again["message"] = "Capture failed: permission denied (os error 1)."
            json["problems"] = [permission, again]
            routes[0]["state"] = "fallback"; routes[0]["retry_after_ms"] = 12000
            routes[0]["problems"] = [["code": "retry_backoff", "message": "STUDIO-PC-4K7Q2ZM stopped answering.", "route_id": "firefox-pc", "machine_id": "pc"]]
            json["routes"] = routes
            for index in apps.indices where apps[index]["id"] as? String == "org.mozilla.firefox" { apps[index]["plays_home"] = true }
            json["apps"] = apps
        }
        MachinePalette.persist = false
        MachinePalette.reset()
        store.state = try Wire.decode(AudioRouteClient.State.self, from: JSONSerialization.data(withJSONObject: json))
        store.selectedView = .routes
        store.selectedAppKey = store.state.apps.first?.key
        store.readings.machineRTT = ["pc": 2.1, "air": 6.0]
        store.chromeHeight = 28   // as measured offscreen by --check-chrome
        store.chromeLeading = 77
        AppIcons.shared.loadSnapshotIcons(store.state.apps, paths: iconPaths)
        // Five minutes of one-second history, shaped like a settled route and a Wi-Fi link.
        func samples(_ base: Double, wobble: Double, ping: Bool) throws -> [HistorySample] {
            let points = (0..<300).map { index -> [String: Any] in
                let t = Double(index)
                let value = base + wobble * (sin(t * 0.21) * 0.6 + sin(t * 0.047) * 0.9) + (index % 53 == 0 ? wobble * 3 : 0)
                return ["t_ms": 1000 * (index + 1), "delay_ms": ping ? NSNull() : value, "network_ms": 2.1,
                        "buffer_ms": value - 19, "output_ms": 16.9, "jitter_ms": 1.2, "rtt_ms": ping ? value : NSNull(),
                        "lost": 0, "late": index % 97 == 0 ? 1 : 0, "dropouts": 0]
            }
            return try Wire.decode(History.self, from: JSONSerialization.data(withJSONObject: ["interval_ms": 1000, "capacity": 600, "samples": points])).samples
        }
        store.histories["route:firefox-pc"] = try samples(61, wobble: 2.2, ping: false)
        store.histories["route:spotify-mac"] = try samples(212, wobble: 4, ping: false)
        store.histories["machine:pc"] = try samples(2.4, wobble: 0.5, ping: true)
        return store
    }

    // MARK: Rendering
    /// The panel hangs under a strip of menu bar, as it does on screen.
    static func savePanel(_ panel: MenuPanel, to url: URL) throws {
        let content = VStack(alignment: .trailing, spacing: 6) {
            HStack(spacing: 18) {
                Spacer()
                Image(nsImage: jackImage()).renderingMode(.template).foregroundStyle(Color.white.opacity(0.95))
                    .frame(width: 30, height: 22).background(Color.white.opacity(0.18), in: RoundedRectangle(cornerRadius: 5))
                Text("Mon 9 Nov  00:30").font(.system(size: 13, weight: .medium)).foregroundStyle(Color.white.opacity(0.9))
            }.padding(.horizontal, 14).frame(height: 30).background(Color.black.opacity(0.35))
            panel.fixedSize()
                .compositingGroup().shadow(color: .black.opacity(0.5), radius: 18, y: 10)
                .padding(.horizontal, 22).padding(.bottom, 30)
        }
        try save(content, size: nil, background: desktop, to: url)
    }
    private static func saveWindow<V: View>(_ view: V, size: CGSize, to url: URL) throws {
        let window = view.frame(width: size.width, height: size.height)
            .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(Color.white.opacity(0.12), lineWidth: 0.5))
            .compositingGroup().shadow(color: .black.opacity(0.5), radius: 24, y: 12)
            .padding(28)
        try save(window, size: nil, background: desktop, to: url)
    }
    private static func saveGlyph(to url: URL) throws {
        let content = HStack(spacing: 28) {
            ForEach([18.0, 36.0, 108.0], id: \.self) { size in
                Image(nsImage: jackImage(size: size)).renderingMode(.template).foregroundStyle(Color.white)
            }
            Image(nsImage: jackImage()).renderingMode(.template).foregroundStyle(Color.black)
                .frame(width: 30, height: 22).background(Color.white.opacity(0.85), in: RoundedRectangle(cornerRadius: 5))
        }.padding(24)
        try save(content, size: nil, background: Color(white: 0.16), to: url)
    }
    private static let desktop = Color(red: 0.085, green: 0.09, blue: 0.105)
    private static func save<V: View, B: ShapeStyle>(_ view: V, size: CGSize?, background: B, to url: URL) throws {
        let content = view.background(background)
            .environment(\.colorScheme, .dark).environment(\.snapshotRendering, true)
            .foregroundStyle(Ink.primary)
        let renderer = ImageRenderer(content: content)
        if let size { renderer.proposedSize = ProposedViewSize(size) }
        renderer.scale = 2
        renderer.colorMode = .nonLinear
        // The renderer may hand back an extended-range image; flatten it to 8-bit sRGB so
        // the PNG looks the same in every viewer.
        guard let image = renderer.cgImage, let space = CGColorSpace(name: CGColorSpace.sRGB),
              let context = CGContext(data: nil, width: image.width, height: image.height, bitsPerComponent: 8, bytesPerRow: 0,
                                      space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { throw CocoaError(.fileWriteUnknown) }
        context.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        guard let flat = context.makeImage(),
              let data = NSBitmapImageRep(cgImage: flat).representation(using: .png, properties: [:]) else { throw CocoaError(.fileWriteUnknown) }
        try data.write(to: url, options: .atomic)
    }
}

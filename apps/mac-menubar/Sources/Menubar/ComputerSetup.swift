import AppKit
import AudioRouteClient
import SwiftUI

/// The first-run window and the Computers tab are the same surface. Neither
/// opening it nor receiving a new snapshot starts or approves a pairing.
struct ComputerSetup: View {
    @ObservedObject var store: Store
    @State private var forgetting: Nearby?
    @State private var downloadFailed = false
    private static let download = URL(string: "https://tailscale.com/download/mac")!

    private var nearby: Nearby? { store.connected ? store.state.nearby : nil }
    private var remote: Machine? {
        store.state.machines.first { !$0.isSelf && $0.connected && $0.link == "tailnet" }
    }

    var body: some View {
        SurfaceScroll {
            VStack(alignment: .leading, spacing: 14) {
                Text(nearby?.paired == true || (store.connected && remote != nil) ? "Your computers" : "Add a computer")
                    .font(.system(size: 22, weight: .semibold)).accessibilityAddTraits(.isHeader)
                if !store.connected {
                    DaemonDown(store: store, compact: true).well(12)
                } else {
                    choice("wifi") {
                        if let nearby {
                            nearbyControls(nearby)
                                .disabled(store.nearbyRequest != nil)
                            if let error = store.nearbyError {
                                Text(problemWords(error)).foregroundStyle(Ink.warning)
                            }
                        } else {
                            heading("Nearby needs an update")
                            detail("Update Any App, Any Speaker on both computers to pair over Wi-Fi or Ethernet.")
                        }
                    }
                }
                choice("globe") { tailscale }
            }
            .frame(maxWidth: 580, alignment: .leading)
            .padding(.horizontal, 24).padding(.vertical, 26)
            .frame(maxWidth: .infinity)
        }
        .onChange(of: nearby) { forgetting = nil }
        .onDisappear { forgetting = nil }
    }

    private func choice<Content: View>(_ symbol: String, @ViewBuilder content: () -> Content) -> some View {
        HStack(alignment: .top, spacing: 14) {
            Image(systemName: symbol).font(.system(size: 18, weight: .medium))
                .frame(width: 24, height: 20).foregroundStyle(Ink.secondary).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 9) { content() }
                .font(.system(size: 13))
                .frame(maxWidth: .infinity, alignment: .leading)
        }.padding(18).well(12)
    }

    private func heading(_ title: String) -> some View {
        Text(verbatim: title).font(.system(size: 15, weight: .semibold))
            .lineLimit(2).accessibilityAddTraits(.isHeader)
    }
    private func detail(_ words: String) -> some View {
        Text(verbatim: words).foregroundStyle(Ink.secondary).lineSpacing(2).fixedSize(horizontal: false, vertical: true)
    }

    @ViewBuilder private func nearbyControls(_ n: Nearby) -> some View {
        let peer = displayPeer(n.peer)
        let cancel = button("Cancel", .cancel, n)
        let forget = Button("Forget…") { forgetting = n }.buttonStyle(QuietButtonStyle())
        if n.paired && forgetting == n {
            heading("Forget \(peer)?")
            detail("This removes the pairing from this Mac. To pair again, forget this Mac on the other computer too.")
            HStack(spacing: 12) {
                Button("Keep pairing") { forgetting = nil }.buttonStyle(MatteButtonStyle(height: 28))
                button("Forget pairing", .forget, n)
            }
        } else if !n.available {
            heading("Nearby unavailable")
            if !n.message.isEmpty { detail(problemWords(n.message)) }
            if !n.message.localizedCaseInsensitiveContains("reinstall") {
                detail("Reinstall Any App, Any Speaker on this Mac to restore the Nearby helper.")
            }
            if n.paired { forget }
        } else {
            switch n.phase {
            case "off" where !n.paired:
                heading("Nearby · Wi-Fi or Ethernet")
                detail("Join the same Wi-Fi or connect the computers with an Ethernet cable. Open Any App, Any Speaker and start Nearby on both computers.")
                HStack(spacing: 12) {
                    button("Start Nearby", .start, n, primary: true)
                    detail("No account or internet needed.")
                }
            case "searching":
                heading("Searching nearby…")
                detail("Open Any App, Any Speaker on the other computer and choose Start Nearby there too.")
                NetworkHelp()
                cancel
            case "confirm", "waiting":
                if let code = n.comparison {
                    let approved = n.phase == "waiting"
                    heading(approved ? "Waiting for \(peer)" : "Compare with \(peer)")
                    Text(verbatim: "\(code.prefix(4)) \(code.suffix(4))")
                        .font(.system(size: 30, weight: .medium, design: .monospaced))
                        .tracking(2).privacySensitive()
                        .accessibilityLabel("Pairing code: " + code.map(String.init).joined(separator: ", "))
                    detail(approved
                        ? "You approved on this Mac. Approve on the other computer only if all eight digits match. Otherwise, cancel."
                        : "Compare all eight digits on both computers. If they match, approve on both. If they differ, cancel.")
                    HStack(spacing: 12) {
                        if !approved {
                            // Replace the button if a new comparison arrives during a press.
                            button("Codes match · Approve", .approve, n, primary: true).id(code)
                        }
                        cancel
                    }
                } else {
                    heading("No code to compare")
                    detail("Cancel and start Nearby again on both computers.")
                    cancel
                }
            case "connecting":
                heading("Connecting to \(peer)…")
                detail("Keep Any App, Any Speaker open on both computers.")
                cancel
            case "connected":
                heading("Nearby · Connected to \(peer)")
                detail("Choose an app and where to play it in Routes.")
                HStack(spacing: 12) {
                    routes
                    button("Disconnect", .cancel, n)
                    if n.paired { forget }
                }
            case "reconnecting":
                heading("Reconnecting to \(peer)…")
                detail(reason(n, fallback: "Open the app on both computers and check the Wi-Fi or Ethernet cable."))
                NetworkHelp()
                HStack(spacing: 12) { cancel; if n.paired { forget } }
            case "error":
                heading("Nearby couldn’t connect")
                detail(reason(n, fallback: "Open the app on both computers and check the Wi-Fi or Ethernet cable."))
                NetworkHelp()
                HStack(spacing: 12) {
                    if n.paired { button("Reconnect", .resume, n); forget }
                    else { button("Try again", .start, n); cancel }
                }
            case "off":
                heading("Nearby · Paired with \(peer)")
                detail("Disconnected. You can reconnect without comparing codes again.")
                HStack(spacing: 12) { button("Reconnect", .resume, n, primary: true); forget }
            default:
                heading("Nearby needs an update")
                detail("Update Any App, Any Speaker on both computers to manage this pairing.")
            }
        }
    }

    private func reason(_ n: Nearby, fallback: String) -> String {
        n.message.isEmpty ? fallback : problemWords(n.message)
    }

    // Keep peer-supplied names on one line and separate from the code.
    private func displayPeer(_ name: String?) -> String {
        let words = (name ?? "").unicodeScalars.filter {
            !$0.properties.isBidiControl && !CharacterSet.controlCharacters.contains($0) && !CharacterSet.newlines.contains($0)
        }
        let label = String(words).trimmingCharacters(in: .whitespaces)
        return label.isEmpty ? "the other computer" : label
    }

    private func button(_ title: String, _ action: Nearby.Action, _ n: Nearby, primary: Bool = false) -> some View {
        Button(title) {
            // Never count a second click on the previous control as consent.
            if action == .approve || action == .forget,
               let event = NSApp.currentEvent, event.type == .leftMouseUp, event.clickCount > 1 { return }
            forgetting = nil
            store.changeNearby(action, from: n)
        }.buttonStyle(MatteButtonStyle(prominent: primary, height: 28))
    }

    private var routes: some View {
        Button("Show routes") { store.selectedView = .routes }
            .buttonStyle(MatteButtonStyle(prominent: true, height: 28))
    }

    @ViewBuilder private var tailscale: some View {
        if nearby?.tailscale == true {
            if let remote {
                heading("Tailscale · Connected to \(displayPeer(remote.name))")
                detail("Your computers found each other automatically. Choose where to play each app in Routes.")
                routes
            } else {
                heading("Tailscale · Signed in")
                detail("Sign in to Tailscale with the same account on the other computer. Open Any App, Any Speaker there and it will appear automatically.")
            }
        } else {
            heading("On different networks? Use Tailscale")
            detail("Install Tailscale if needed and sign in with the same account on both computers. Open Any App, Any Speaker on both and they’ll connect automatically.")
            Button {
                downloadFailed = !NSWorkspace.shared.open(Self.download)
            } label: {
                HStack { Text("Download Tailscale for Mac"); Image(systemName: "arrow.up.right") }
            }.buttonStyle(MatteButtonStyle(height: 28)).help(Self.download.absoluteString)
            if downloadFailed { detail("Open \(Self.download.absoluteString) in your browser.").textSelection(.enabled) }
        }
    }
}

private struct NetworkHelp: View {
    @State private var open = false
    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button { open.toggle() } label: {
                HStack(spacing: 6) {
                    Text("Can’t find the other computer?")
                    DisclosureChevron(expanded: open)
                }.frame(height: 20)
            }.buttonStyle(QuietButtonStyle(weight: .medium))
            MenuDisclosure(expanded: open) {
                Text("Check the Ethernet cable or use the same Wi-Fi, not a guest network. Allow the app through the firewall on your private network. On this Mac, check System Settings › Privacy & Security › Local Network.")
                    .font(.system(size: 12)).foregroundStyle(Ink.secondary)
                    .fixedSize(horizontal: false, vertical: true).padding(.top, 4)
            }
        }
    }
}

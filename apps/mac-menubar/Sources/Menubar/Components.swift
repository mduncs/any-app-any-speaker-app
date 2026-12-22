import AppKit
import SwiftUI
import AudioRouteClient

/// An app's own icon, or a neutral glyph while the daemon has none yet.
struct Tile: View {
    let app: AudioApp
    var size: CGFloat = 26
    @ObservedObject private var icons = AppIcons.shared
    private var symbol: String {
        switch app.category {
        case "music": "music.note"
        case "browser": "globe"
        case "game": "gamecontroller.fill"
        case "call": "phone.fill"
        case "instrument": "pianokeys"
        case "video": "play.rectangle.fill"
        default: "waveform"
        }
    }
    var body: some View {
        if let image = icons.image(for: app) {
            Image(nsImage: image).resizable().interpolation(.high).aspectRatio(contentMode: .fit)
                .frame(width: size, height: size).accessibilityHidden(true)
        } else {
            // Inset like a real macOS icon, which has transparent margins around its squircle.
            let inner = size * 0.82
            Image(systemName: symbol).font(.system(size: inner * 0.46, weight: .semibold))
                .foregroundStyle(Color.white.opacity(0.82)).frame(width: inner, height: inner)
                .background(LinearGradient(colors: [Color(white: 0.36), Color(white: 0.26)], startPoint: .top, endPoint: .bottom),
                            in: RoundedRectangle(cornerRadius: inner * 0.23, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: inner * 0.23, style: .continuous).strokeBorder(Color.white.opacity(0.12), lineWidth: 0.5))
                .frame(width: size, height: size).accessibilityHidden(true)
        }
    }
}

/// A classic Mac volume slider, neutral so colour only ever means a machine.
/// Sends while dragging (the Store coalesces) and commits the last value on release.
struct Fader: View {
    let value: Double
    var width: CGFloat = 72
    let change: (Double) -> Void
    @State private var draft: Double?
    @Environment(\.isEnabled) private var enabled
    private let knob: CGFloat = 13
    var body: some View {
        let current = min(1, max(0, draft ?? value))
        let travel = width - knob
        ZStack(alignment: .leading) {
            Capsule().fill(Color.white.opacity(0.15)).frame(width: width, height: 3.5)
            Capsule().fill(Color.white.opacity(enabled ? 0.62 : 0.25)).frame(width: knob / 2 + travel * current, height: 3.5)
            Circle().fill(Color(white: enabled ? 0.93 : 0.55))
                .overlay(Circle().strokeBorder(Color.black.opacity(0.18), lineWidth: 0.5))
                .shadow(color: .black.opacity(0.35), radius: 1, y: 0.5)
                .frame(width: knob, height: knob).offset(x: travel * current)
        }
        .frame(width: width, height: 18).contentShape(Rectangle())
        .gesture(DragGesture(minimumDistance: 0)
            .onChanged { event in
                guard enabled else { return }
                let next = min(1, max(0, (event.location.x - knob / 2) / travel))
                draft = next
                change(next)
            }
            .onEnded { _ in
                if let draft, enabled { change(draft) }
                Task { @MainActor in try? await Task.sleep(for: .milliseconds(700)); draft = nil }
            })
        .onChange(of: value) { _, _ in if draft != nil { draft = nil } }
        .accessibilityElement().accessibilityLabel("Volume")
        .accessibilityValue("\(Int((value * 100).rounded())) percent")
        .accessibilityAdjustableAction { direction in
            guard enabled else { return }
            change(min(1, max(0, value + (direction == .increment ? 0.05 : -0.05))))
        }
    }
}

/// Read observable levels in a leaf body, not the enclosing row or chooser.
struct Readout<Content: View>: View {
    @ViewBuilder let content: () -> Content
    var body: some View { content() }
}

/// Meter position on a 60 dB scale: linear sample levels read too low to be useful.
func meterFraction(_ level: Double) -> Double {
    guard level.isFinite, level > 0.001 else { return 0 }
    return min(1, max(0, (20 * log10(level) + 60) / 60))
}

/// Stereo level meter for Show everything: two segmented rows, green rising to amber.
struct StereoMeter: View {
    let left: Double
    let right: Double
    var segments = 14
    var segment: CGFloat = 2.2
    var body: some View {
        VStack(spacing: 1.5) { row(left); row(right) }
            .accessibilityElement().accessibilityLabel("Stereo level")
            .accessibilityValue(max(left, right) > 0.001 ? "Playing" : "Silent")
    }
    private func row(_ level: Double) -> some View {
        let lit = Int((meterFraction(level) * Double(segments)).rounded())
        return HStack(spacing: 1) {
            ForEach(0..<segments, id: \.self) { index in
                RoundedRectangle(cornerRadius: 0.6)
                    .fill(index < lit ? (index >= segments - 2 ? Color(red: 1, green: 0.78, blue: 0.2) : Color(red: 0.25, green: 0.84, blue: 0.42)) : Color.white.opacity(0.1))
                    .frame(width: segment, height: 3)
            }
        }
    }
}

/// One-row segmented meter in a machine's colour, for the panel's output tiles (render 18).
struct SegmentMeter: View {
    let level: Double
    let color: Color
    var segments = 16
    var body: some View {
        let lit = Int((meterFraction(level) * Double(segments)).rounded())
        HStack(spacing: 1.5) {
            ForEach(0..<segments, id: \.self) { index in
                RoundedRectangle(cornerRadius: 0.8).fill(index < lit ? color.opacity(0.92) : Color.white.opacity(0.1))
                    .frame(height: 5)
            }
        }.accessibilityElement().accessibilityLabel("Output level").accessibilityValue(level > 0.001 ? "Playing" : "Silent")
    }
}

struct Badge: View {
    let title: String
    var color: Color = .secondary
    var body: some View {
        Text(title).font(.system(size: 10.5, weight: .semibold)).lineLimit(1).fixedSize()
            .foregroundStyle(color).padding(.horizontal, 7).padding(.vertical, 3)
            .background(color.opacity(0.12), in: Capsule())
    }
}

func outputSymbol(_ output: Output) -> String {
    let name = output.name.lowercased()
    if name.contains("airpods max") { return "airpodsmax" }
    if name.contains("airpods pro") { return "airpodspro" }
    if name.contains("airpod") { return "airpods" }
    if name.contains("head") || name.contains("phone") { return "headphones" }
    if name.contains("macbook") || name.contains("built-in") || name.contains("laptop") { return "laptopcomputer" }
    if name.contains("display") || name.contains("monitor") || name.contains("hdmi") || name.contains("tv") { return "tv" }
    if name.contains("homepod") { return "homepod.fill" }
    if output.isVirtual { return "waveform" }
    return "hifispeaker"
}

func problemWords(_ message: String) -> String {
    if message.range(of: "os error|HRESULT|0x[0-9a-f]{6,}|forcibly closed|connection reset", options: [.regularExpression, .caseInsensitive]) != nil {
        return "The connection to the sound service or destination was interrupted. Apps play on their original outputs while it reconnects."
    }
    return message
}

/// Problems, notices and messages, each shown once, in plain words (V9). The permission
/// problem has exactly one surface: the Allow card.
struct StatusMessage: View {
    @ObservedObject var store: Store
    var body: some View {
        let problems = store.problems
        if !problems.isEmpty || store.notice != nil || (store.message != nil && !store.permissionMissing) {
            VStack(spacing: 6) {
                ForEach(Array(problems.enumerated()), id: \.offset) { _, problem in
                    if store.isLocalPermission(problem) { CapturePermission(store: store) }
                    else { line(store.words(problem), symbol: "exclamationmark.triangle.fill", tint: Ink.warning) }
                }
                if let notice = store.notice { line(notice, symbol: "checkmark.circle.fill", tint: Ink.secondary) }
                if let message = store.message, !store.permissionMissing {
                    line(problemWords(message), symbol: "info.circle.fill", tint: Ink.secondary, dismiss: store.connected ? { store.message = nil } : nil)
                }
            }
        }
    }
    private func line(_ words: String, symbol: String, tint: Color, dismiss: (() -> Void)? = nil) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Image(systemName: symbol).font(.system(size: 11)).foregroundStyle(tint)
            Text(words).font(.system(size: 12)).foregroundStyle(Ink.primary).fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
            if let dismiss {
                Button(action: dismiss) { Image(systemName: "xmark").font(.system(size: 9, weight: .semibold)) }
                    .buttonStyle(QuietButtonStyle()).accessibilityLabel("Dismiss")
            }
        }.padding(.horizontal, 10).padding(.vertical, 8).frame(maxWidth: .infinity, alignment: .leading).well(8)
    }
}

struct CapturePermission: View {
    @ObservedObject var store: Store
    var body: some View {
        HStack(alignment: .center, spacing: 10) {
            Image(systemName: "waveform.badge.exclamationmark").font(.system(size: 16)).foregroundStyle(Ink.warning)
            VStack(alignment: .leading, spacing: 3) {
                Text("Allow system audio recording").font(.system(size: 12, weight: .semibold))
                Text(store.permissionAttempted || store.busy ? problemWords(store.message ?? "Checking access…")
                     : "This Mac’s apps can play on your other computers once the sound service may record them.")
                    .font(.system(size: 11)).foregroundStyle(Ink.secondary).fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 4)
            Button("Allow") { store.allowCapture() }.buttonStyle(MatteButtonStyle(prominent: true))
                .disabled(store.busy || !store.connected)
        }.padding(10).frame(maxWidth: .infinity, alignment: .leading).well(8)
    }
}

/// The service is coming up, or has stopped (V15). Starting is quiet and has nothing to press;
/// stopped says why when there is more to say, and offers one plain Restart.
struct DaemonDown: View {
    @ObservedObject var store: Store
    var compact = false
    /// The heading already says it stopped; only say more when there is more to say.
    private var detail: String? {
        guard let message = store.message,
              ![ClientError.unavailable, ClientError.tokenMissing].contains(where: { $0.localizedDescription == message }) else { return nil }
        return problemWords(message)
    }
    var body: some View {
        VStack(spacing: compact ? 8 : 12) {
            if store.starting {
                Text("Starting…").font(.system(size: compact ? 13 : 16, weight: .medium)).foregroundStyle(Ink.secondary)
                Text("Your apps and speakers appear in a moment.")
                    .font(.system(size: compact ? 11.5 : 13)).foregroundStyle(Ink.tertiary).multilineTextAlignment(.center)
            } else {
                Image(systemName: "speaker.slash").font(.system(size: compact ? 22 : 30, weight: .light)).foregroundStyle(Ink.tertiary)
                Text("Sound service stopped").font(.system(size: compact ? 14 : 18, weight: .semibold))
                if let detail {
                    Text(detail).font(.system(size: compact ? 11.5 : 13)).foregroundStyle(Ink.secondary).multilineTextAlignment(.center)
                        .fixedSize(horizontal: false, vertical: true).frame(maxWidth: 320)
                }
                Button("Restart") { store.startService() }.buttonStyle(MatteButtonStyle(height: 26)).padding(.top, 2)
            }
        }
        .padding(.horizontal, compact ? 18 : 30).padding(.vertical, compact ? 22 : 30)
        .frame(maxWidth: .infinity, maxHeight: compact ? nil : .infinity)
        .accessibilityElement(children: .contain)
    }
}

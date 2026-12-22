import SwiftUI

/// The backing window needs room for the whole reveal, even while SwiftUI
/// only shows part of it. Sum the panel and each section's clipped remainder
/// in one layout pass. No state changes or extra copies of the controls.
struct PanelFootprint: PreferenceKey {
    static let defaultValue = CGSize.zero
    static func reduce(value: inout CGSize, nextValue: () -> CGSize) {
        let next = nextValue()
        value.width = max(value.width, next.width)
        value.height += next.height
    }
}

/// Reserve the full height on the first frame and release it on the last
/// frame of collapse. Only the content below the header moves in between.
struct MenuDisclosure<Section: View>: View {
    let expanded: Bool
    @ViewBuilder let content: () -> Section
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        content()
            .modifier(Reveal(progress: expanded ? 1 : 0))
            .animation(reduceMotion ? nil : .easeInOut(duration: 0.16), value: expanded)
            .allowsHitTesting(expanded)
            .accessibilityHidden(!expanded)
    }

    private struct Reveal: Animatable, ViewModifier {
        var progress: CGFloat
        nonisolated var animatableData: CGFloat {
            get { progress }
            set { progress = newValue }
        }
        @ViewBuilder func body(content: Content) -> some View {
            if progress > 0 {
                RevealLayout(progress: progress) {
                    content.background {
                        GeometryReader { full in
                            Color.clear.preference(key: PanelFootprint.self, value: CGSize(width: 0, height: full.size.height))
                        }
                    }
                }
                .background {
                    GeometryReader { visible in
                        Color.clear.preference(key: PanelFootprint.self, value: CGSize(width: 0, height: -visible.size.height))
                    }
                }
                .clipped()
                .transition(.identity)
            }
        }
    }
}

struct RevealLayout: Layout {
    let progress: CGFloat
    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let child = subviews.first else { return .zero }
        let full = child.sizeThatFits(ProposedViewSize(width: proposal.width, height: nil))
        return CGSize(width: full.width, height: full.height * progress)
    }
    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews.first?.place(at: bounds.origin, anchor: .topLeading, proposal: ProposedViewSize(width: bounds.width, height: nil))
    }
}

struct DisclosureChevron: View {
    let expanded: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    var body: some View {
        Image(systemName: "chevron.down").font(.system(size: 9.5, weight: .semibold)).foregroundStyle(Ink.secondary)
            .rotationEffect(.degrees(expanded ? 180 : 0))
            .animation(reduceMotion ? nil : .easeInOut(duration: 0.16), value: expanded)
    }
}

import PitonKit
import SwiftUI

extension View {
    /// The store's link over every screen this view holds (`LinkNotice`): a line along its top edge, under the status
    /// bar, and a chip under it with the words. Both float over the content and take no room, so nothing moves when
    /// they come and go. An app's root applies it once per window.
    public func linkNotice(_ store: Store) -> some View {
        // Another store's link starts over: a notice is never about the one before.
        overlay(alignment: .top) { LinkNoticeView(store: store).id(ObjectIdentifier(store)) }
    }
}

/// The line, the chip, and the details the chip opens. The decisions are `LinkNotice`'s: this view draws its state and
/// sends it events.
struct LinkNoticeView: View {
    let store: Store
    @State private var notice: LinkNotice = .hidden
    @State private var details = false
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(spacing: theme.space.s) {
            line
            chip
        }
        .frame(maxWidth: .infinity)
        .animation(.easeInOut(duration: 0.2), value: notice)
        .onChange(of: store.link, initial: true) { _, link in
            notice = notice.next(.link(link, now: .now))
        }
        // The details go with the chip, so the next problem's chip doesn't come with them open.
        .onChange(of: notice.label == nil) { _, gone in
            if gone { details = false }
        }
        // The notice changes by itself at its deadline (connecting's grace, recovery's end). The countdown to the next
        // try redraws each second without one: the chip's words read the clock.
        .task(id: notice.deadline) {
            guard let deadline = notice.deadline else { return }
            try? await Task.sleep(until: deadline, clock: .continuous)
            guard !Task.isCancelled else { return }
            notice = notice.next(.tick(now: .now))
        }
    }

    @ViewBuilder private var line: some View {
        switch notice {
        case .hidden, .pending, .recovered:
            Color.clear.frame(height: theme.markerWidth)
        case .showing(let problem, _):
            Group {
                // A sweep while a connection is being opened; a pulse while waiting (on the daemon, or for the next try).
                switch problem {
                case .connecting: PitonEdgeLight(role: .accent, height: theme.markerWidth)
                case .retrying: PitonEdgeLight(role: .warning, height: theme.markerWidth)
                case .unresponsive, .waiting: Pulse(color: theme.warning.fg)
                case .offline: Rectangle().fill(theme.danger.fg)
                }
            }
            .frame(height: theme.markerWidth)
            // A taller target than the line itself: the chip comes back.
            .contentShape(Rectangle().inset(by: -theme.space.m))
            .onTapGesture { notice = notice.next(.tapLine) }
            .accessibilityElement()
            .accessibilityLabel(problem.title(for: store.endpoint))
            .accessibilityAddTraits(.isButton)
            .accessibilityHint("Shows the connection's details")
            .transition(.opacity)
        }
    }

    /// One view for every label, so the chip stays in place and only its content changes, from a problem to "Connected"
    /// included: a `switch` with a chip per case would replace it.
    @ViewBuilder private var chip: some View {
        if let label = notice.label {
            LinkChip(
                label: label, endpoint: store.endpoint,
                open: { details = true }, retry: { store.wake(.user) },
                close: { notice = notice.next(.closeChip) }
            )
            .popover(isPresented: $details) {
                LinkDetails(store: store, label: label) { details = false }
                    .presentationCompactAdaptation(.popover)
            }
            .transition(.opacity.combined(with: .move(edge: .top)))
        }
    }
}

extension LinkNotice.Label {
    /// The color of the chip's and the details' dot.
    fileprivate var role: Role {
        switch self {
        case .problem(.connecting): .accent
        case .problem(.unresponsive), .problem(.waiting), .problem(.retrying): .warning
        case .problem(.offline): .danger
        case .connected: .success
        }
    }
}

/// The chip: a dot in the state's color, the words, Retry while they count down to the next try, and on the Mac ✕; on
/// touch a swipe up hides it instead. Every chip has the same height: the buttons' hit room reaches past the chip's
/// edges instead of setting it. A tap on a problem's chip opens the details.
private struct LinkChip: View {
    let label: LinkNotice.Label
    let endpoint: Endpoint
    let open: () -> Void
    let retry: () -> Void
    let close: () -> Void
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: theme.space.s) {
            PitonStatusDot(color: label.role.colors(theme).fg, label: label.title(for: endpoint))
            switch label {
            case .problem(.waiting(.counted)):
                TimelineView(.periodic(from: .now, by: 1)) { _ in words(label.title(for: endpoint)) }
                retryButton
            case .problem(.waiting(.short)), .problem(.connecting), .problem(.unresponsive), .problem(.retrying),
                .problem(.offline), .connected:
                words(label.title(for: endpoint))
            }
            #if os(macOS)
                Button("Close", systemImage: "xmark", action: close)
                    .buttonStyle(PitonButton(.glyph, role: .quiet, size: .s))
                    .labelStyle(.iconOnly)
                    // The system's tooltip: Piton's needs the window's `ActionHandler`, which this overlay is outside of.
                    .help("Hide until the connection changes")
                    .glyphEdge([.leading, .trailing, .vertical])
            #endif
        }
        .padding(.horizontal, theme.space.m)
        .padding(.vertical, theme.space.s)
        .pitonShape(.l, fill: theme.color("overlay.background"), border: theme.color("overlay.border.color"))
        .shadow(color: .black.opacity(0.2), radius: 12, y: 4)
        .contentShape(Rectangle())
        .onTapGesture { tap?() }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(tap == nil ? [] : .isButton)
        .accessibilityHint(tap == nil ? "" : "Shows the connection's details")
        .pitonSwipeAway(close)
    }
}

extension LinkChip {
    /// What a tap does: "Connected" has nothing more to say, and goes in a moment.
    private var tap: (() -> Void)? {
        switch label {
        case .problem: open
        case .connected: nil
        }
    }

    /// Text alone, so it adds no height: the room around it that takes a tap reaches over the chip's padding.
    private var retryButton: some View {
        Button(action: retry) {
            Text("Retry").padding(.vertical, theme.space.s)
        }
        .buttonStyle(PitonButton(.ghost, size: .s))
        .padding(.vertical, -(theme.space.s + theme.length("control.small.padding.vertical")))
        .padding(.horizontal, -theme.length("control.small.padding.horizontal") / 2)
    }

    /// Digits keep their width, so a countdown doesn't make the chip jitter.
    fileprivate func words(_ text: String) -> some View {
        Text(text).font(theme.typography.content(.footnote)).foregroundStyle(theme.text).monospacedDigit()
    }
}

/// The line while waiting (on the daemon, or for the next try): steady, fading in and out.
private struct Pulse: View {
    let color: Color
    @State private var dim = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Rectangle().fill(color)
            .opacity(dim ? 0.35 : 1)
            .onAppear {
                guard !reduceMotion else { return }
                withAnimation(.easeInOut(duration: 0.6).repeatForever(autoreverses: true)) { dim = true }
            }
    }
}

/// What the chip opens: the state in a sentence, where the app connects, the attempt and the last error, what waits on
/// this device, and Reconnect now.
private struct LinkDetails: View {
    let store: Store
    let label: LinkNotice.Label
    let close: () -> Void
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: theme.space.s) {
            HStack(spacing: theme.space.s) {
                PitonStatusDot(color: label.role.colors(theme).fg, label: heading)
                Text(heading).font(theme.typography.content(.headline)).foregroundStyle(theme.text)
            }
            Text(label.explanation(for: store.endpoint))
                .font(theme.typography.content(.callout)).foregroundStyle(theme.secondary)
                .fixedSize(horizontal: false, vertical: true)
            VStack(alignment: .leading, spacing: theme.space.xs) {
                ForEach(facts, id: \.self) { fact in
                    Text(fact).font(theme.typography.data(.caption)).foregroundStyle(theme.dim)
                }
            }
            // Only where `wake` acts: waiting to retry (retries now) or a quiet connection (probes, and replaces it when
            // slow). An attempt already running, no network, or a connection that's back has nothing to hurry.
            switch store.link {
            case .retrying, .unresponsive:
                Button("Reconnect now") {
                    store.wake(.user)
                    close()
                }
                .buttonStyle(PitonButton(.outline, size: .s))
            case .connecting, .connected, .offline:
                EmptyView()
            }
        }
        .padding(theme.space.l)
        .frame(width: 300, alignment: .leading)
        .background(theme.color("menu.background"))
    }

    /// The heading names the state without a countdown: the time of the next try is a fact below it.
    private var heading: String {
        switch label {
        case .problem(.waiting): LinkNotice.Problem.retrying.title(for: store.endpoint)
        case .problem(.connecting), .problem(.unresponsive), .problem(.retrying), .problem(.offline), .connected:
            label.title(for: store.endpoint)
        }
    }

    private var facts: [String] {
        var facts = ["Host: \(store.endpoint.label)"]
        switch store.link {
        case .retrying(let error, let attempt, let at):
            facts.append("Attempt \(attempt) failed: \(error)")
            let left = Int((ContinuousClock.now.duration(to: at) / .seconds(1)).rounded(.up))
            facts.append(left > 0 ? "Next try in \(left) s" : "Next try now")
        case .connecting(let attempt) where attempt > 1:
            facts.append("Attempt \(attempt)")
        case .connecting, .connected, .unresponsive, .offline:
            break
        }
        let messages = store.outbox.count
        let images = store.unsentWork.imageCount
        var waiting: [String] = []
        if messages > 0 { waiting.append(messages == 1 ? "1 message" : "\(messages) messages") }
        if images > 0 { waiting.append(images == 1 ? "1 image" : "\(images) images") }
        facts.append(
            waiting.isEmpty
                ? "Nothing waiting on this device" : "Waiting on this device: \(waiting.joined(separator: ", "))")
        return facts
    }
}

import SwiftUI

enum OfflineService: CaseIterable {
    case tidal, listenTogether, lastFm, listenBrainz

    var label: String {
        switch self {
        case .tidal: "TIDAL"
        case .listenTogether: "Listen Together"
        case .lastFm: "Last.fm"
        case .listenBrainz: "ListenBrainz"
        }
    }
}

/// The services SDAT can't reach right now, docked at the left edge; gone while everything is online.
struct OfflinePill: View {
    @Environment(Preferences.self) private var prefs
    @Environment(Chrome.self) private var chrome

    private var offline: [OfflineService] {
        let c = Connectivity.shared
        let h = c.health
        // Each check reads the Keychain only while that service could be shown.
        return OfflineService.allCases.filter {
            switch $0 {
            case .tidal: !c.online || h.tidalOffline
            case .listenTogether: Live.shared.peerOffline
            case .lastFm: prefs.scrobbleLastFm && (!c.online || h.lastfmOffline) && LastFmAccount.shared.hasSession
            case .listenBrainz: prefs.scrobbleListenBrainz && (!c.online || h.listenbrainzOffline) && Keychain.get("listenbrainz.token") != nil
            }
        }
    }

    var body: some View {
        let services = offline
        let names = services.map(\.label).joined(separator: ", ")
        ZStack {
            if !services.isEmpty {
                Button { chrome.flash("Offline: \(names)") } label: {
                    VStack(spacing: 14) {
                        ForEach(services, id: \.self) { ServiceGlyph(service: $0).frame(width: 20, height: 20).slashed(true).blinking(true) }
                    }
                    .padding(.leading, 8).padding(.trailing, 10).padding(.vertical, 12)
                    .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .glassEffect(.regular.interactive(), in: UnevenRoundedRectangle(bottomTrailingRadius: 18, topTrailingRadius: 18))
                .accessibilityLabel("Offline: \(names)")
                .transition(.move(edge: .leading).combined(with: .opacity))
            }
        }
        .animation(.smooth, value: services)
    }
}

/// A service's mark in red: custom vectors for the brands, the radio waves for Listen Together.
struct ServiceGlyph: View {
    let service: OfflineService

    var body: some View {
        switch service {
        case .tidal: TidalMark().fill(.red)
        case .lastFm: SVGShape(d: SVGShape.lastFm).fill(.red)
        case .listenBrainz: ListenBrainzMark().fill(.red)
        case .listenTogether: Image(systemName: "dot.radiowaves.left.and.right").font(.system(size: 15, weight: .semibold)).foregroundStyle(.red)
        }
    }
}

/// TIDAL's four diamonds: three across, one under the middle.
struct TidalMark: Shape {
    func path(in rect: CGRect) -> Path {
        let u = min(rect.width, rect.height) / 24
        let o = CGPoint(x: rect.midX - 12 * u, y: rect.midY - 12 * u)
        var p = Path()
        for (x, y) in [(4.0, 8.0), (12.0, 8.0), (20.0, 8.0), (12.0, 16.0)] {
            let c = CGPoint(x: o.x + x * u, y: o.y + y * u)
            let r = 4 * u
            p.move(to: CGPoint(x: c.x, y: c.y - r))
            p.addLine(to: CGPoint(x: c.x + r, y: c.y))
            p.addLine(to: CGPoint(x: c.x, y: c.y + r))
            p.addLine(to: CGPoint(x: c.x - r, y: c.y))
            p.closeSubpath()
        }
        return p
    }
}

/// ListenBrainz's split hexagon, simplified to stay crisp at icon size.
struct ListenBrainzMark: Shape {
    func path(in rect: CGRect) -> Path {
        SVGShape(d: "M11 2.5L2.5 7.4v9.2l8.5 4.9zM13 2.5l8.5 4.9v9.2L13 21.5z").path(in: rect)
    }
}

/// A filled SVG path in a 24×24 view box, centred and scaled into the rect. Reads the commands
/// the brand marks use: M L H V C S Z, absolute and relative.
struct SVGShape: Shape {
    let d: String

    static let lastFm = "M10.584 17.21l-.88-2.392s-1.43 1.594-3.573 1.594c-1.897 0-3.244-1.649-3.244-4.288 0-3.382 1.704-4.591 3.381-4.591 2.42 0 3.189 1.567 3.849 3.574l.88 2.749c.88 2.666 2.529 4.81 7.285 4.81 3.409 0 5.718-1.044 5.718-3.793 0-2.227-1.265-3.381-3.63-3.931l-1.758-.385c-1.21-.275-1.567-.77-1.567-1.595 0-.934.742-1.484 1.952-1.484 1.32 0 2.034.495 2.144 1.677l2.749-.33c-.22-2.474-1.924-3.492-4.729-3.492-2.474 0-4.893.935-4.893 3.932 0 1.87.907 3.051 3.189 3.601l1.87.44c1.402.33 1.869.907 1.869 1.704 0 1.017-.99 1.43-2.86 1.43-2.776 0-3.93-1.457-4.59-3.464l-.907-2.75c-1.155-3.573-2.997-4.893-6.653-4.893C2.144 5.333 0 7.89 0 12.233c0 4.18 2.144 6.434 5.993 6.434 3.106 0 4.591-1.457 4.591-1.457z"

    func path(in rect: CGRect) -> Path {
        let s = min(rect.width, rect.height) / 24
        let t = CGAffineTransform(a: s, b: 0, c: 0, d: s, tx: rect.midX - 12 * s, ty: rect.midY - 12 * s)
        return Self.parse(d).applying(t)
    }

    private enum Token { case command(Character), number(CGFloat) }

    private static func scan(_ d: String) -> [Token] {
        var out: [Token] = []
        let chars = Array(d)
        var i = 0
        while i < chars.count {
            let c = chars[i]
            if c.isLetter {
                out.append(.command(c)); i += 1
            } else if c == "-" || c == "." || c.isNumber {
                // A second dot or a minus starts the next number: "2.034.495" is 2.034, 0.495.
                var j = i + (c == "-" ? 1 : 0)
                var dot = false
                while j < chars.count, chars[j].isNumber || (chars[j] == "." && !dot) {
                    if chars[j] == "." { dot = true }
                    j += 1
                }
                var text = String(chars[i..<j])
                if text.hasPrefix(".") { text = "0" + text } else if text.hasPrefix("-.") { text = "-0" + text.dropFirst() }
                out.append(.number(CGFloat(Double(text) ?? 0)))
                i = j
            } else {
                i += 1
            }
        }
        return out
    }

    private static func parse(_ d: String) -> Path {
        var path = Path()
        var tokens = scan(d)[...]
        var command: Character = "M"
        var current = CGPoint.zero, start = CGPoint.zero
        var lastControl: CGPoint?
        func number() -> CGFloat? {
            guard case .number(let v)? = tokens.first else { return nil }
            tokens.removeFirst()
            return v
        }
        while let token = tokens.first {
            if case .command(let c) = token {
                tokens.removeFirst()
                command = c
                if c == "z" || c == "Z" {
                    path.closeSubpath(); current = start; lastControl = nil
                    continue
                }
            }
            let relative = command.isLowercase
            let origin = current
            func point() -> CGPoint? {
                guard let x = number(), let y = number() else { return nil }
                return relative ? CGPoint(x: origin.x + x, y: origin.y + y) : CGPoint(x: x, y: y)
            }
            switch command {
            case "M", "m":
                guard let p = point() else { return path }
                path.move(to: p); current = p; start = p; lastControl = nil
                command = relative ? "l" : "L"
            case "L", "l":
                guard let p = point() else { return path }
                path.addLine(to: p); current = p; lastControl = nil
            case "H", "h":
                guard let x = number() else { return path }
                current = CGPoint(x: relative ? origin.x + x : x, y: origin.y); path.addLine(to: current); lastControl = nil
            case "V", "v":
                guard let y = number() else { return path }
                current = CGPoint(x: origin.x, y: relative ? origin.y + y : y); path.addLine(to: current); lastControl = nil
            case "C", "c":
                guard let c1 = point(), let c2 = point(), let p = point() else { return path }
                path.addCurve(to: p, control1: c1, control2: c2); current = p; lastControl = c2
            case "S", "s":
                let c1 = lastControl.map { CGPoint(x: 2 * origin.x - $0.x, y: 2 * origin.y - $0.y) } ?? origin
                guard let c2 = point(), let p = point() else { return path }
                path.addCurve(to: p, control1: c1, control2: c2); current = p; lastControl = c2
            default:
                return path
            }
        }
        return path
    }
}

/// A diagonal slash, top left to bottom right.
private struct SlashLine: Shape {
    func path(in rect: CGRect) -> Path {
        let e = min(rect.width, rect.height) * 0.36
        var p = Path()
        p.move(to: CGPoint(x: rect.midX - e, y: rect.midY - e))
        p.addLine(to: CGPoint(x: rect.midX + e, y: rect.midY + e))
        return p
    }
}

private struct Slashed: ViewModifier {
    let on: Bool
    let width: CGFloat

    @ViewBuilder func body(content: Content) -> some View {
        if on {
            // Cut out of the content first, so the red line reads on any colour, also on red.
            content
                .overlay { SlashLine().stroke(style: StrokeStyle(lineWidth: width * 2.2, lineCap: .round)).blendMode(.destinationOut) }
                .compositingGroup()
                .overlay { SlashLine().stroke(Color.red, style: StrokeStyle(lineWidth: width, lineCap: .round)) }
        } else {
            content
        }
    }
}

private struct Blinking: ViewModifier {
    let on: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    @ViewBuilder func body(content: Content) -> some View {
        if on, !reduceMotion {
            content.phaseAnimator([1.0, 0.35]) { view, alpha in view.opacity(alpha) } animation: { _ in .easeInOut(duration: 0.9) }
        } else {
            content
        }
    }
}

extension View {
    /// A red diagonal slash over a control or service that can't be used right now.
    func slashed(_ on: Bool, width: CGFloat = 2) -> some View { modifier(Slashed(on: on, width: width)) }

    /// A gentle red-alert pulse; steady with Reduce Motion on.
    func blinking(_ on: Bool) -> some View { modifier(Blinking(on: on)) }
}

/// Opens the Listen Together sheet; struck through and pulsing in red while the peer is out of reach.
struct LiveButton: View {
    var tint: Color

    var body: some View {
        let live = Live.shared
        let offline = live.peerOffline
        Button { live.showSheet = true } label: {
            Image(systemName: "dot.radiowaves.left.and.right").font(.title3)
                .foregroundStyle(offline ? Color.red : tint)
                .slashed(offline)
                .blinking(offline)
                .frame(width: 44, height: 44).contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(offline ? "Listen Together, reconnecting" : "Listen Together")
    }
}

/// The Listen Together sheet's notice while the peer is out of reach.
struct LiveOfflineNotice: View {
    var body: some View {
        let live = Live.shared
        Section {
            HStack {
                Text(live.mode == .hosting ? "A guest can't be reached" : live.reconnecting ? "Reconnecting…" : "Waiting for the network…")
                    .foregroundStyle(.red)
                Spacer()
                ProgressView()
            }
        } footer: {
            Text("Playback controls are paused until both devices reconnect.")
        }
    }
}

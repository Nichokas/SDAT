import SwiftUI

/// Onboarding / TIDAL device linking: centred title, blue Liquid Glass sign-in
/// button at the bottom. The flow itself lives in Session.
struct LoginView: View {
    @Environment(Session.self) private var session
    @Environment(\.openURL) private var openURL
    @State private var appeared = false

    var body: some View {
        ZStack {
            Color(.systemBackground).ignoresSafeArea()
            GeometryReader { g in
                ScrollView {
                    hero
                        .padding(.vertical, 24)
                        .frame(maxWidth: .infinity, minHeight: g.size.height)
                }
                .scrollBounceBehavior(.basedOnSize)
            }
        }
        .safeAreaInset(edge: .bottom) { bottom }
        .onAppear { withAnimation(.spring(duration: 0.8, bounce: 0.25).delay(0.05)) { appeared = true } }
        .animation(.spring(duration: 0.45), value: session.pending == nil)
    }

    @ViewBuilder private var hero: some View {
        VStack(spacing: 24) {
            Text("SDAT")
                .font(.system(size: 48, weight: .heavy, design: .rounded))
                .tracking(4)
                .foregroundStyle(.primary)
                .lineLimit(1).minimumScaleFactor(0.5)
                .offset(y: appeared ? 0 : 12)
                .opacity(appeared ? 1 : 0)
            if let login = session.pending {
                DeviceCode(service: "TIDAL", code: login.userCode())
                    .transition(.opacity.combined(with: .scale(scale: 0.95)))
            }
            if let error = session.error {
                Label(error, systemImage: "exclamationmark.triangle.fill")
                    .font(.footnote).foregroundStyle(.orange)
                    .multilineTextAlignment(.center)
            }
        }
        .padding(.horizontal, 32)
        .foregroundStyle(.primary)
    }

    private var bottom: some View {
        GlassEffectContainer(spacing: 12) {
            VStack(spacing: 12) {
                if let login = session.pending {
                    GlassWideButton(title: "Open TIDAL", systemImage: "arrow.up.right") {
                        if let url = URL(string: login.verificationUrl()) { openURL(url) }
                    }
                    Button("Cancel") { session.cancelLogin() }
                        .font(.subheadline).foregroundStyle(.secondary)
                } else {
                    GlassWideButton(title: "Sign in with TIDAL", tidalMark: true, loading: session.startingLogin) {
                        Task { await session.beginLogin() }
                    }
                    .disabled(session.startingLogin)
                }
            }
        }
        .padding(.horizontal, 24)
        .padding(.bottom, 12)
        .offset(y: appeared ? 0 : 40)
        .opacity(appeared ? 1 : 0)
    }
}

/// The code to enter on a sign-in page, while its login waits for approval.
struct DeviceCode: View {
    let service: String
    let code: String
    var body: some View {
        VStack(spacing: 10) {
            Text("Enter this code on \(service)").font(.subheadline).foregroundStyle(.secondary)
            Text(code)
                .font(.system(.largeTitle, design: .monospaced).bold())
                .minimumScaleFactor(0.6).lineLimit(1)
                .textSelection(.enabled)
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text("Waiting for approval…").font(.footnote).foregroundStyle(.secondary)
            }
        }
    }
}

/// Full-width interactive Liquid Glass button; shows a spinner while `loading`.
struct GlassWideButton: View {
    let title: String
    var systemImage: String? = nil
    var tidalMark = false
    var loading = false
    let action: () -> Void
    var body: some View {
        Button(action: action) {
            ZStack {
                if loading { ProgressView().tint(.white) }
                else {
                    HStack(spacing: 8) {
                        if tidalMark { TidalMark().frame(width: 22, height: 22) }
                        Text(title)
                        if let systemImage { Image(systemName: systemImage) }
                    }
                }
            }
            .font(.headline).foregroundStyle(.white)
            .frame(maxWidth: .infinity, minHeight: 56)
            .contentShape(.capsule)
        }
        .buttonStyle(.plain)
        // Same blue as the download progress ring.
        .glassEffect(.regular.tint(.blue).interactive(), in: .capsule)
        .animation(.easeInOut(duration: 0.2), value: loading)
    }
}

/// TIDAL's flat mark (Simple Icons "tidal", 24×24 viewBox) as a Shape: crisp at any
/// size, tinted by foregroundStyle.
struct TidalMark: Shape {
    func path(in r: CGRect) -> Path {
        let k = min(r.width, r.height) / 24
        let o = CGPoint(x: r.midX - 12 * k, y: r.midY - 12 * k)
        func p(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: o.x + x * k, y: o.y + y * k) }
        var path = Path()
        path.addLines([p(12.012, 3.992), p(8.008, 7.996), p(4.004, 3.992), p(0, 7.996), p(4.004, 12),
                       p(8.008, 7.996), p(12.012, 12), p(8.008, 16.004), p(12.012, 20.008), p(16.016, 16.004),
                       p(12.012, 12), p(16.016, 7.996)])
        path.closeSubpath()
        path.addLines([p(16.042, 7.996), p(20.021, 4.017), p(24, 7.996), p(20.021, 11.975)])
        path.closeSubpath()
        return path
    }
}

import AVFoundation
import CoreImage.CIFilterBuiltins
import SwiftUI

/// Listen Together panel: start / share QR / listeners / leave.
struct LiveSheet: View {
    @State private var live = Live.shared
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            List { content }
                .navigationTitle("Listen Together")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button("Done") { live.dismissEnded(); dismiss() }
                    }
                }
        }
        .sheet(isPresented: $live.showScanner) { LiveScannerSheet() }
    }

    @ViewBuilder private var content: some View {
        switch live.mode {
        case .idle:
            Section {
                Button { Task { await live.startHosting() } } label: {
                    Label("Start a session", systemImage: "dot.radiowaves.left.and.right")
                }
                Button { live.showScanner = true } label: {
                    Label("Scan an invitation", systemImage: "qrcode.viewfinder")
                }
            } footer: {
                Text("Everyone listens with their own TIDAL account. The host controls playback and can let guests help.")
            }
        case .starting, .joining:
            HStack { ProgressView(); Text(live.mode == .starting ? "Starting…" : "Joining…").padding(.leading, 8) }
            Button("Cancel", role: .destructive) { live.leave() }
        case .hosting:
            if live.peerOffline { LiveOfflineNotice() }
            if let invite = live.invite {
                Section {
                    QRCode(text: invite).frame(maxWidth: .infinity).padding(.vertical, 8)
                    ShareLink(item: invite) { Label("Share link", systemImage: "square.and.arrow.up") }
                } footer: { Text("Friends scan this with the Camera app.") }
            }
            Section {
                Toggle("Allow guests to control playback", isOn: Binding(
                    get: { live.guestControl }, set: { live.setGuestControl($0) }))
            } footer: { Text("Play, pause, skip, and add, reorder or remove songs in the queue.") }
            Section("Listening (\(live.guests.count))") {
                if live.guests.isEmpty { Text("Nobody yet").foregroundStyle(.secondary) }
                ForEach(live.guests, id: \.peer) { Text($0.name) }
            }
            LiveConnectionSection(live: live)
            Button("End session", role: .destructive) { live.leave() }
        case .joined:
            if live.peerOffline { LiveOfflineNotice() }
            Section {
                LabeledContent("Host", value: live.hostName)
                Text(!live.guestControl ? "The host controls playback."
                     : live.canEditQueue ? "The host lets you play, pause, skip, and add, reorder or remove songs."
                     : "The host lets you play, pause, skip and add songs.")
                    .font(.footnote).foregroundStyle(.secondary)
            }
            Section {
                Stepper("Output delay: \(live.extraLatencyMs) ms", value: $live.extraLatencyMs, in: 0...500, step: 10)
            } footer: { Text("Raise this if your speakers or headphones sound behind.") }
            LiveConnectionSection(live: live)
            Button("Leave", role: .destructive) { live.leave() }
        case .ended(let msg):
            Text(msg)
            Button("OK") { live.dismissEnded() }
        }
    }
}

/// What the Listen Together link is doing, refreshed every second while the
/// sheet is open, so a tester sees drops without reading logs.
struct LiveConnectionSection: View {
    let live: Live

    var body: some View {
        Section("Connection") {
            TimelineView(.periodic(from: .now, by: 1)) { _ in
                Grid(alignment: .leading, horizontalSpacing: 16, verticalSpacing: 4) {
                    if let d = live.connection() {
                        guestRows(d)
                    } else {
                        hostRows(live.guestLinks())
                    }
                }
                .font(.footnote)
                .monospacedDigit()
            }
        }
    }

    @ViewBuilder private func guestRows(_ d: LiveDiagnostics) -> some View {
        row(Text("State"), state(d.link))
        row(Text("Path"), path(d))
        row(Text("Last heard"), "\(Self.secs(d.heardAgoMs)) ago")
        if let rtt = d.clockRttMs, let offset = d.clockOffsetMs {
            row(Text("Clock"), "RTT \(rtt) ms, offset \(offset) ms")
        } else {
            row(Text("Clock"), "Calibrating")
        }
        row(Text("Sync"), d.driftMs.map(Self.signedMs) ?? "–")
        row(Text("Reconnects"), "\(d.reconnects)")
    }

    @ViewBuilder private func hostRows(_ links: [LiveGuestLink]) -> some View {
        if links.isEmpty {
            Text("Nobody yet").foregroundStyle(.secondary)
        }
        ForEach(links, id: \.peer) { g in
            row(Text(verbatim: g.name), "\(g.reachable ? "Reachable" : "Unreachable"), heard \(Self.secs(g.heardAgoMs)) ago")
        }
    }

    private func row(_ label: Text, _ value: String) -> some View {
        GridRow {
            label.foregroundStyle(.secondary).lineLimit(1)
            Text(value)
        }
    }

    private func state(_ s: LiveLinkState) -> String {
        switch s {
        case .joining: "Joining"
        case .connected: "Connected"
        case .rejoining: "Rejoining"
        case .reconnecting(let downMs): "Reconnecting for \(Self.secs(downMs))"
        case .ended: "Ended"
        }
    }

    private func path(_ d: LiveDiagnostics) -> String {
        let rtt = d.pathRttMs.map { ", RTT \($0) ms" } ?? ""
        switch d.path {
        case .direct: return "Direct" + rtt
        case .relay: return "Relay" + rtt
        case .unknown: return "–"
        }
    }

    /// "0.4 s" under 10 s, then whole seconds, then minutes.
    static func secs(_ ms: Int64) -> String {
        let ms = max(ms, 0)
        if ms < 10_000 { return String(format: "%.1f s", Double(ms) / 1000) }
        if ms < 60_000 { return "\(ms / 1000) s" }
        return "\(ms / 60_000) min \(ms / 1000 % 60) s"
    }

    static func signedMs(_ ms: Int64) -> String {
        ms > 0 ? "+\(ms) ms ahead" : ms < 0 ? "\(ms) ms behind" : "0 ms"
    }
}

struct QRCode: View {
    let text: String
    var body: some View {
        if let img = Self.image(text) {
            Image(uiImage: img).interpolation(.none).resizable().scaledToFit()
                .frame(width: 240, height: 240)
                .padding(12).background(.white, in: .rect(cornerRadius: 12))
        }
    }

    static func image(_ s: String) -> UIImage? {
        let f = CIFilter.qrCodeGenerator()
        f.message = Data(s.utf8)
        f.correctionLevel = "M"
        guard let out = f.outputImage?.transformed(by: .init(scaleX: 8, y: 8)),
              let cg = CIContext().createCGImage(out, from: out.extent) else { return nil }
        return UIImage(cgImage: cg)
    }
}

struct LiveScannerSheet: View {
    private enum CameraAccess { case checking, authorized, denied }
    @Environment(\.dismiss) private var dismiss
    @State private var access: CameraAccess = .checking
    @State private var playlistLink: String?

    var body: some View {
        // A root sheet can't present over this one, so a playlist invitation turns it into the join sheet.
        if let playlistLink {
            JoinPlaylistSheet(link: playlistLink, onJoined: { Live.shared.showSheet = false })
        } else {
            scanner
        }
    }

    private var scanner: some View {
        NavigationStack {
            Group {
                switch access {
                case .checking:
                    ProgressView()
                case .authorized:
                    QRScanner { code in
                        if let link = playlistInviteLink(scanned: code) { playlistLink = link } else { Live.shared.open(code) }
                    }
                    .ignoresSafeArea()
                case .denied:
                    ContentUnavailableView("Camera access needed", systemImage: "camera",
                        description: Text("Allow camera access for SDAT in Settings to scan invitations."))
                }
            }
            .navigationTitle("Scan invitation")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .topBarTrailing) { Button("Cancel") { dismiss() } } }
        }
        .task {
            switch AVCaptureDevice.authorizationStatus(for: .video) {
            case .notDetermined: access = await AVCaptureDevice.requestAccess(for: .video) ? .authorized : .denied
            case .authorized: access = .authorized
            default: access = .denied
            }
        }
    }
}

/// The TIDAL link of a scanned collaborative playlist invitation, nil for anything else.
func playlistInviteLink(scanned text: String) -> String? {
    if case .playlistInvite(let link)? = try? parseLink(text: text) { return link }
    return nil
}

/// Minimal AVFoundation QR reader; reports only SDAT invitations.
struct QRScanner: UIViewControllerRepresentable {
    let onCode: (String) -> Void

    func makeUIViewController(context: Context) -> Controller { Controller(onCode: onCode) }
    func updateUIViewController(_ vc: Controller, context: Context) {}

    final class Controller: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
        private let session = AVCaptureSession()
        private let sessionQueue = DispatchQueue(label: "com.nichokas.sdat.qr-scanner")
        private let onCode: (String) -> Void
        private var preview: AVCaptureVideoPreviewLayer?
        private var done = false

        init(onCode: @escaping (String) -> Void) { self.onCode = onCode; super.init(nibName: nil, bundle: nil) }
        required init?(coder: NSCoder) { nil }

        override func viewDidLoad() {
            super.viewDidLoad()
            view.backgroundColor = .black
            guard let dev = AVCaptureDevice.default(for: .video),
                  let input = try? AVCaptureDeviceInput(device: dev), session.canAddInput(input) else { return }
            session.addInput(input)
            let out = AVCaptureMetadataOutput()
            guard session.canAddOutput(out) else { return }
            session.addOutput(out)
            out.setMetadataObjectsDelegate(self, queue: .main)
            guard out.availableMetadataObjectTypes.contains(.qr) else { return }
            out.metadataObjectTypes = [.qr]
            let p = AVCaptureVideoPreviewLayer(session: session)
            p.videoGravity = .resizeAspectFill
            view.layer.addSublayer(p)
            preview = p
            let s = session
            sessionQueue.async { s.startRunning() }
        }

        override func viewDidLayoutSubviews() { super.viewDidLayoutSubviews(); preview?.frame = view.bounds }

        override func viewWillDisappear(_ animated: Bool) {
            super.viewWillDisappear(animated)
            let s = session
            sessionQueue.async { s.stopRunning() }
        }

        func metadataOutput(_ output: AVCaptureMetadataOutput, didOutput objs: [AVMetadataObject], from c: AVCaptureConnection) {
            guard !done, let code = (objs.first as? AVMetadataMachineReadableCodeObject)?.stringValue,
                  liveIsInvite(text: code) || playlistInviteLink(scanned: code) != nil else { return }
            done = true
            UINotificationFeedbackGenerator().notificationOccurred(.success)
            onCode(code)
        }
    }
}

import SwiftUI
import UIKit

/// Copies favourites and playlists between the signed-in TIDAL account and another one.
struct TransferLibrarySheet: View {
    @Environment(\.dismiss) private var dismiss
    @State private var transfer = AccountTransfer.shared
    @State private var safariURL: IdentURL?

    var body: some View {
        NavigationStack {
            Group {
                switch transfer.state {
                case .idle: choice(error: nil)
                case .failed(let message): choice(error: message)
                case .signingIn(let direction, let login): signIn(direction, login)
                case .running(let direction, let progress): running(direction, progress)
                case .done(let direction, let report): summary(direction, report)
                }
            }
            .navigationTitle("Transfer Library")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Close") { dismiss() } }
        }
        .sheet(item: $safariURL) { u in SafariView(url: u.url).ignoresSafeArea() }
        .onChange(of: signingIn) { if !signingIn { safariURL = nil } }
    }

    private var signingIn: Bool {
        if case .signingIn = transfer.state { true } else { false }
    }

    private func choice(error: String?) -> some View {
        List {
            Section {
                Button { transfer.start(.import) } label: {
                    Label("Import from another account", systemImage: "square.and.arrow.down")
                }
                Button { transfer.start(.export) } label: {
                    Label("Export to another account", systemImage: "square.and.arrow.up")
                }
                if let error { ErrorBanner(text: error) }
            } footer: {
                Text("Copies favourite tracks, albums, artists and playlists, and your own playlists, between this account and another TIDAL account. Nothing is deleted, and items already there are skipped.")
            }
        }
    }

    private func signIn(_ direction: TransferDirection, _ login: DeviceLogin?) -> some View {
        ScrollView {
            VStack(spacing: 24) {
                VStack(spacing: 8) {
                    Text(direction == .import ? "Sign in to the account to import from" : "Sign in to the account to export to")
                        .font(.title3.bold())
                    Text("Use your other TIDAL account, not the one you are signed in with in SDAT.")
                        .foregroundStyle(.secondary)
                }
                .multilineTextAlignment(.center)
                if let login {
                    DeviceCode(service: "TIDAL", code: login.userCode())
                    GlassWideButton(title: "Open TIDAL", systemImage: "arrow.up.right") {
                        if let url = URL(string: login.verificationUrl()) { safariURL = IdentURL(url: url) }
                    }
                    // The link opens in SDAT's own browser, which shares no sign-in with Safari or the TIDAL app,
                    // but it may still remember an account from an earlier transfer.
                    Text("If TIDAL shows the account you use in SDAT, sign out on that page first, or copy the link into a private Safari tab.")
                        .font(.footnote).foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                    Button("Copy link") { UIPasteboard.general.string = login.verificationUrl() }
                } else {
                    ProgressView()
                }
                Button("Cancel") { transfer.cancel() }
                    .foregroundStyle(.secondary)
            }
            .padding(24)
        }
    }

    private func running(_ direction: TransferDirection, _ progress: TransferProgress?) -> some View {
        List {
            Section {
                if let progress, progress.stage == .saving, progress.total > 0 {
                    ProgressView(value: Double(progress.done), total: Double(progress.total)) {
                        Text(direction == .import ? "Saving to this account" : "Saving to the other account")
                    } currentValueLabel: {
                        Text("\(progress.done) of \(progress.total)")
                    }
                } else {
                    HStack {
                        Text(label(progress))
                        Spacer()
                        ProgressView()
                    }
                }
                Button("Cancel", role: .destructive) {
                    transfer.cancel()
                    dismiss()
                }
            } footer: {
                Text("Cancelling keeps what was already copied. Run the transfer again later and it continues with what is still missing.")
            }
        }
    }

    private func summary(_ direction: TransferDirection, _ report: TransferReport) -> some View {
        List {
            Section {
                LabeledContent("Tracks", value: "\(report.tracks)")
                LabeledContent("Albums", value: "\(report.albums)")
                LabeledContent("Artists", value: "\(report.artists)")
                LabeledContent("Playlists", value: "\(report.playlists)")
                LabeledContent("Tracks added to playlists", value: "\(report.playlistTracks)")
            } header: {
                Text(direction == .import ? "Added to this account" : "Added to the other account")
            } footer: {
                if report.already > 0 { Text("\(report.already) items were already there and were skipped.") }
            }
            if !report.failed.isEmpty {
                Section {
                    ForEach(Array(report.failed.enumerated()), id: \.offset) { Text($0.element) }
                } header: {
                    Text("Not transferred (\(report.failed.count))")
                } footer: {
                    Text("TIDAL refused these, for example because they are not available in the receiving account's country.")
                }
            }
            Section {
                Button("Done") {
                    transfer.reset()
                    dismiss()
                }
            }
        }
    }

    private func label(_ progress: TransferProgress?) -> String {
        switch progress?.stage {
        case .saving?: return "Saving…"
        case .reading?, nil:
            guard let progress, progress.done > 0 else { return "Reading both libraries…" }
            return "Reading both libraries… \(progress.done) read"
        }
    }
}

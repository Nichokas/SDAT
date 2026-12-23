import SwiftUI
import SafariServices
import PhotosUI

struct SettingsView: View {
    @Environment(Session.self) private var session
    @Environment(Preferences.self) private var prefs
    @Environment(Player.self) private var player
    @Environment(\.openURL) private var openURL
    @State private var confirmLogout = false
    @State private var showTransfer = false
    @State private var listenBrainzToken = ""
    @State private var confirmErase = false
    @State private var confirmClearCache = false
    @State private var hasListenBrainz = Keychain.get("listenbrainz.token") != nil
    @State private var country = preferredCountry()
    @State private var automatic: Country?
    @State private var profile = Profile.shared
    @State private var pickedPicture: PhotosPickerItem?

    var body: some View {
        @Bindable var prefs = prefs
        let cache = AudioCache.shared
        List {
            Section("Account") {
                PhotosPicker(selection: $pickedPicture, matching: .images) {
                    HStack(spacing: 12) {
                        Avatar(url: profile.pictureURL).frame(width: 40, height: 40)
                        Text("Change profile picture")
                        Spacer()
                        if profile.uploading { ProgressView() }
                    }
                }
                .disabled(profile.uploading)
                .onChange(of: pickedPicture) { _, item in
                    guard let item else { return }
                    pickedPicture = nil
                    Task { await profile.change(to: item) }
                }
                Button("Sessions and devices") { openURL(URL(string: "https://account.tidal.com/")!) }
                Button("Log out", role: .destructive) { confirmLogout = true }
            }

            Section {
                qualityRow("Streaming quality", selection: Binding(
                    get: { prefs.streamingQuality },
                    set: { prefs.streamingQuality = $0; player.reloadQuality() }
                ))
                Toggle(isOn: Binding(
                    get: { prefs.dolbyAtmos && !prefs.bitPerfect },
                    set: { prefs.dolbyAtmos = $0; player.reloadQuality() }
                )) {
                    Text("Dolby Atmos")
                    Text(prefs.bitPerfect ? "Off while bit-perfect is on." : "Play the Atmos mix of tracks that have one.")
                }
                .disabled(prefs.bitPerfect)
                Toggle("Preload next tracks", isOn: $prefs.preloadNext)
                Toggle("Autoplay similar music", isOn: $prefs.autoplay)
                Picker("Normalize volume", selection: Binding(
                    get: { prefs.normalization },
                    set: { player.setVolumeNormalization($0) }
                )) {
                    ForEach(VolumeNormalization.allCases) { Text($0.label).tag($0) }
                }
                .disabled(prefs.bitPerfect)
                Toggle(isOn: Binding(
                    get: { prefs.bitPerfect },
                    set: { player.setBitPerfect($0) }
                )) {
                    Text("Bit-perfect")
                    Text("SDAT sends lossless tracks untouched and asks iOS to run a USB DAC at each track's own sample rate.")
                }
            } header: { Text("Playback") } footer: {
                Text("Normalize volume evens out loudness between tracks with TIDAL's loudness data. Automatic keeps an album's own balance while you play the album. Tracks are only turned down, never up.\n\nBit-perfect turns off normalization and Dolby Atmos. iOS has no exclusive mode: it still mixes other apps' sounds into the output, and below full system volume it may scale the samples unless your DAC handles the volume itself. Bluetooth and the built-in speaker convert the audio anyway.")
            }

            Section("Downloads") {
                LabeledContent("Download quality", value: "Highest available")
                Toggle("Download over cellular", isOn: $prefs.downloadOverCellular)
                NavigationLink(value: Route.downloads) {
                    LabeledContent("Manage downloads", value: Fmt.bytes(Downloads.shared.totalSize))
                }
            }

            Section {
                let u = cache.usage
                LabeledContent("Cached songs", value: u.limitBytes == 0 ? "Off"
                    : "\(Fmt.cacheBytes(u.bytes)) of \(Fmt.cacheBytes(u.limitBytes)) · \(u.tracks) tracks")
                Picker("Cache size", selection: Binding(
                    get: { prefs.audioCacheLimit },
                    set: { prefs.audioCacheLimit = $0; cache.refresh() }
                )) {
                    ForEach(audioCacheLimitPresets(), id: \.self) { b in
                        Text(b == 0 ? "Off" : Fmt.cacheBytes(b)).tag(b)
                    }
                }
                Button("Clear Cache", role: .destructive) { confirmClearCache = true }
                    .disabled(u.tracks == 0)
            } header: { Text("Cache") } footer: {
                Text("Songs you play are kept so they start instantly next time; the oldest go when the cache is full. Downloads do not count toward it and are never removed.")
            }

            Section("Scrobbling") {
                Toggle("Last.fm", isOn: $prefs.scrobbleLastFm)
                if prefs.scrobbleLastFm { lastFmRow }
                // Outside `lastFmRow`, so it stays visible, and can be turned off, while scrobbling is off.
                if LastFmAccount.shared.name != nil {
                    Toggle(isOn: $prefs.statsFromLastFm) {
                        Text("Stats from Last.fm")
                        Text("Off: stats count the plays recorded by SDAT")
                    }
                }
                driveRow
                Toggle("ListenBrainz", isOn: $prefs.scrobbleListenBrainz)
                if prefs.scrobbleListenBrainz { listenBrainzRow }
            }

            Section {
                Button("Import Spotify playlist") { SpotifyImporter.shared.sheet = .playlist }
                Button("Import Spotify Liked Songs") { SpotifyImporter.shared.sheet = .likedSongs }
                Button("Transfer Library") { showTransfer = true }
            } header: { Text("Library") } footer: {
                Text("Liked Songs come from the file Spotify sends with your account data.")
            }

            Section {
                Picker("Country / Region", selection: Binding(
                    get: { country },
                    set: { setPreferredCountry(code: $0); country = preferredCountry() }
                )) {
                    Text(automatic.map { "Automatic (\($0.name))" } ?? "Automatic").tag(String?.none)
                    ForEach(countries(), id: \.code) { c in Text("\(c.name) (\(c.code))").tag(Optional(c.code)) }
                }
                .pickerStyle(.navigationLink)
            } header: { Text("TIDAL") } footer: {
                Text("Catalogue region for TIDAL requests. Automatic uses your account's country, or your location's when signed out. Applies to pages you open next.")
            }

            Section("Diagnostics") {
                NavigationLink(value: Route.diagnostics) { Text("Diagnostics") }
            }

            Section {
                Button("Erase all app data", role: .destructive) { confirmErase = true }
            } header: { Text("Developer") } footer: {
                Text("Signs out and deletes the TIDAL session, Last.fm and ListenBrainz tokens, the Google Drive connection, settings, caches and stored files. Plays already in Google Drive stay there.")
            }

            Section("About") {
                LabeledContent("Version", value: Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "dev")
                Link("Source code", destination: URL(string: "https://github.com/nichokas/Tonearm")!)
            }
        }
        .navigationTitle("Settings")
        .navigationBarTitleDisplayMode(.inline)
        .task { automatic = await automaticCountry() }
        .onAppear { cache.refresh() }
        .sheet(isPresented: $showTransfer) { TransferLibrarySheet() }
        .sheet(isPresented: Binding(get: { DriveAccount.shared.login != nil }, set: { if !$0 { DriveAccount.shared.cancel() } })) {
            DriveCodeSheet()
        }
        .confirmationDialog("Erase all app data?", isPresented: $confirmErase, titleVisibility: .visible) {
            Button("Erase everything", role: .destructive) { session.eraseAll() }
        } message: { Text("This cannot be undone.") }
        .confirmationDialog("Clear the cache?", isPresented: $confirmClearCache, titleVisibility: .visible) {
            Button("Clear \(Fmt.cacheBytes(cache.usage.bytes))", role: .destructive) { cache.purge(keepPlaying: true) }
        } message: { Text("Downloads stay.") }
        .confirmationDialog("Log out of TIDAL?", isPresented: $confirmLogout, titleVisibility: .visible) {
            Button("Log out", role: .destructive) { session.logOut() }
        }
    }

    private func qualityRow(_ title: String, selection: Binding<Quality>) -> some View {
        HStack {
            Text(title)
            Spacer()
            QualityMenu(selection: selection) {
                HStack(spacing: 4) {
                    QualityLogo(quality: selection.wrappedValue, height: 15)
                    Image(systemName: "chevron.up.chevron.down").font(.caption2)
                }
                .foregroundStyle(.secondary)
            }
        }
    }

    @ViewBuilder
    private var lastFmRow: some View {
        let lastFm = LastFmAccount.shared
        if let user = lastFm.name {
            LabeledContent("Connected as", value: user)
        } else {
            Button(lastFm.connecting ? "Connecting…" : (lastFm.hasSession ? "Reconnect Last.fm" : "Connect Last.fm")) {
                lastFm.connect()
            }
            .disabled(lastFm.connecting)
            if let error = lastFm.error { ErrorBanner(text: error) }
        }
        if lastFm.hasSession {
            Button("Disconnect Last.fm", role: .destructive) { lastFm.disconnect() }
        }
    }

    @ViewBuilder
    private var driveRow: some View {
        let drive = DriveAccount.shared
        if drive.connected {
            Button("Disconnect Google Drive", role: .destructive) { drive.disconnect() }
        } else if statsDriveAvailable() {
            Button { drive.connect() } label: {
                VStack(alignment: .leading) {
                    Text(drive.connecting ? "Connecting…" : "Connect Google Drive")
                    Text("Stats count the plays on all your connected devices").font(.subheadline).foregroundStyle(.secondary)
                }
            }
            .disabled(drive.connecting)
            if let error = drive.error { ErrorBanner(text: error) }
        }
    }

    @ViewBuilder
    private var listenBrainzRow: some View {
        if hasListenBrainz {
            Button("Remove ListenBrainz token", role: .destructive) {
                Keychain.set("listenbrainz.token", nil)
                hasListenBrainz = false
            }
        } else {
            SecureField("ListenBrainz user token", text: $listenBrainzToken)
                .onSubmit {
                    let t = listenBrainzToken.trimmingCharacters(in: .whitespaces)
                    guard !t.isEmpty else { return }
                    Keychain.set("listenbrainz.token", t)
                    listenBrainzToken = ""
                    hasListenBrainz = true
                }
        }
    }
}

/// The code to type at Google. It closes when Google approves.
private struct DriveCodeSheet: View {
    @Environment(\.openURL) private var openURL

    var body: some View {
        VStack(spacing: 24) {
            Text("Connect Google Drive").font(.title3.bold())
            if let login = DriveAccount.shared.login {
                DeviceCode(service: "Google", code: login.userCode())
                GlassWideButton(title: "Copy code and open Google", systemImage: "arrow.up.right") {
                    UIPasteboard.general.string = login.userCode()
                    if let url = URL(string: login.verificationUrl()) { openURL(url) }
                }
            }
            Button("Cancel") { DriveAccount.shared.cancel() }.foregroundStyle(.secondary)
        }
        .padding(24)
        .presentationDetents([.medium])
    }
}

struct IdentURL: Identifiable { let url: URL; var id: String { url.absoluteString } }

struct SafariView: UIViewControllerRepresentable {
    let url: URL
    func makeUIViewController(context: Context) -> SFSafariViewController {
        let vc = SFSafariViewController(url: url)
        vc.dismissButtonStyle = .done
        return vc
    }
    func updateUIViewController(_ vc: SFSafariViewController, context: Context) {}
}

# sdat-desktop.spec — Fedora/COPR packaging for the SDAT desktop app
# (formerly tonearm-rs, the Rust port of Tonearm), https://github.com/Nichokas/SDAT
#
# Sources:
#   Source0: GitHub tag tarball of the SDAT monorepo (desktop-v%%{version}).
#   Source1: `cargo vendor` archive for the same tag, produced by
#            sdat-desktop/packaging/fedora/make-vendor.sh and attached to GitHub
#            release desktop-v%%{version}. The RPM build runs fully offline. It also holds `sentry-dsn`,
#            the Sentry DSN for crash reports (empty, or missing in a hand-made archive: reports are off),
#            and `lastfm-api-key` / `lastfm-secret` (likewise: without them Last.fm is off)
#            and `google-client-id` / `google-client-secret` (without them stats do not sync through Google Drive).
#
# Replaces the old tonearm-rs package; still conflicts with nichokas/tonearm (Go),
# which ships the legacy dev.dergs.Tonearm schema we also install for migration.

%global appid com.nichokas.SDAT.Desktop
%global legacy_appid dev.dergs.Tonearm

Name:           sdat-desktop
Version:        2.10.0
Release:        1%{?dist}
Summary:        Native GTK4/libadwaita TIDAL client (Rust port)

License:        GPL-3.0-or-later
URL:            https://github.com/Nichokas/SDAT
Source0:        %{url}/archive/desktop-v%{version}/SDAT-desktop-v%{version}.tar.gz
Source1:        %{url}/releases/download/desktop-v%{version}/%{name}-%{version}-vendor.tar.xz

ExclusiveArch:  x86_64 aarch64

BuildRequires:  cargo >= 1.85
BuildRequires:  rust >= 1.85
BuildRequires:  gcc
BuildRequires:  pkgconfig(gtk4) >= 4.20
BuildRequires:  pkgconfig(libadwaita-1) >= 1.8
BuildRequires:  pkgconfig(gstreamer-1.0)
BuildRequires:  pkgconfig(gstreamer-audio-1.0)
BuildRequires:  pkgconfig(gstreamer-base-1.0)
BuildRequires:  pkgconfig(libsecret-1)
BuildRequires:  pkgconfig(openssl)
BuildRequires:  pkgconfig(dbus-1)
BuildRequires:  glib2-devel
BuildRequires:  desktop-file-utils
BuildRequires:  libappstream-glib

Requires:       hicolor-icon-theme
# Playback (HTTPS streaming, decoding, DASH/HLS)
Requires:       gstreamer1-plugins-base%{?_isa}
Requires:       gstreamer1-plugins-good%{?_isa}
Requires:       gstreamer1-plugins-bad-free%{?_isa}
Requires:       glib-networking%{?_isa}
Recommends:     (gnome-keyring or kwallet or keepassxc)
# pipewiresink, for bit-perfect playback; without it that setting falls back to the default output
Recommends:     pipewire-gstreamer%{?_isa}
Suggests:       gstreamer1-libav

Conflicts:      tonearm
Provides:       tonearm-app = %{version}-%{release}
Obsoletes:      tonearm-rs < 1.2.0-1
Provides:       tonearm-rs = %{version}-%{release}

%description
SDAT is a native GTK4/libadwaita client for the TIDAL music streaming
service. This is the Rust port (gtk4-rs, libadwaita-rs, gstreamer-rs) of the
original Go application, with the same interface.

%prep
%autosetup -n SDAT-desktop-v%{version}
tar -xf %{SOURCE1}
mkdir -p .cargo
cat > .cargo/config.toml <<'CFG'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
CFG

%build
export TONEARM_VERSION=%{version}
export TONEARM_COMMIT=v%{version}
# Repo-relative paths in panic messages and stack traces, not the build directory of this machine.
export RUSTFLAGS="%{?build_rustflags} --remap-path-prefix=$PWD="
if [ -s sentry-dsn ]; then
    export SENTRY_DSN="$(cat sentry-dsn)"
fi
if [ -s lastfm-api-key ] && [ -s lastfm-secret ]; then
    export SDAT_LASTFM_API_KEY="$(cat lastfm-api-key)" SDAT_LASTFM_SECRET="$(cat lastfm-secret)"
fi
if [ -s google-client-id ] && [ -s google-client-secret ]; then
    export SDAT_GOOGLE_CLIENT_ID="$(cat google-client-id)" SDAT_GOOGLE_CLIENT_SECRET="$(cat google-client-secret)"
fi
# A developer-wide Cargo target-dir (scripts/setup-sccache.sh) must not move the output %install reads.
export CARGO_TARGET_DIR=target
cargo build --release --offline --frozen -p sdat-desktop

%install
install -Dm0755 target/release/sdat-desktop %{buildroot}%{_bindir}/sdat-desktop
install -Dm0644 sdat-desktop/internal/icons/hicolor/scalable/apps/%{appid}.svg \
    %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/%{appid}.svg
install -Dm0644 sdat-desktop/internal/icons/hicolor/symbolic/apps/%{appid}-symbolic.svg \
    %{buildroot}%{_datadir}/icons/hicolor/symbolic/apps/%{appid}-symbolic.svg
install -Dm0644 sdat-desktop/internal/icons/hicolor/128x128/apps/%{appid}.png \
    %{buildroot}%{_datadir}/icons/hicolor/128x128/apps/%{appid}.png
install -Dm0644 sdat-desktop/build/%{appid}.desktop %{buildroot}%{_datadir}/applications/%{appid}.desktop
install -Dm0644 sdat-desktop/build/%{appid}.metainfo.xml %{buildroot}%{_metainfodir}/%{appid}.metainfo.xml
install -Dm0644 sdat-desktop/internal/settings/%{appid}.gschema.xml \
    %{buildroot}%{_datadir}/glib-2.0/schemas/%{appid}.gschema.xml
# Legacy schema, read once by the settings migration from Tonearm.
install -Dm0644 sdat-desktop/internal/settings/%{legacy_appid}.gschema.xml \
    %{buildroot}%{_datadir}/glib-2.0/schemas/%{legacy_appid}.gschema.xml

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/%{appid}.desktop
appstream-util validate-relax --nonet %{buildroot}%{_metainfodir}/%{appid}.metainfo.xml || :
glib-compile-schemas --strict --dry-run %{buildroot}%{_datadir}/glib-2.0/schemas

%files
%license sdat-desktop/LICENSE
%doc sdat-desktop/README.md
%{_bindir}/sdat-desktop
%{_datadir}/applications/%{appid}.desktop
%{_metainfodir}/%{appid}.metainfo.xml
%{_datadir}/glib-2.0/schemas/%{appid}.gschema.xml
%{_datadir}/glib-2.0/schemas/%{legacy_appid}.gschema.xml
%{_datadir}/icons/hicolor/scalable/apps/%{appid}.svg
%{_datadir}/icons/hicolor/symbolic/apps/%{appid}-symbolic.svg
%{_datadir}/icons/hicolor/128x128/apps/%{appid}.png

%changelog
* Thu Dec 10 2026 sdat-desktop CI <noreply@github.com> - 2.10.0-1
- Update to 2.10.0

* Sun Dec 06 2026 sdat-desktop CI <noreply@github.com> - 2.9.0-1
- Update to 2.9.0

* Sat Dec 05 2026 sdat-desktop CI <noreply@github.com> - 2.8.0-1
- Update to 2.8.0

* Thu Dec 03 2026 sdat-desktop CI <noreply@github.com> - 2.7.1-1
- Update to 2.7.1

* Thu Dec 03 2026 sdat-desktop CI <noreply@github.com> - 2.7.0-1
- Update to 2.7.0

* Sun Nov 29 2026 sdat-desktop CI <noreply@github.com> - 2.6.0-1
- Update to 2.6.0

* Sat Nov 28 2026 sdat-desktop CI <noreply@github.com> - 2.5.0-1
- Update to 2.5.0

* Sat Nov 28 2026 sdat-desktop CI <noreply@github.com> - 2.4.1-1
- Update to 2.4.1

* Sun Nov 22 2026 sdat-desktop CI <noreply@github.com> - 2.4.0-1
- Update to 2.4.0

* Thu Nov 19 2026 sdat-desktop CI <noreply@github.com> - 2.3.0-1
- Update to 2.3.0

* Tue Nov 17 2026 sdat-desktop CI <noreply@github.com> - 2.2.2-1
- Update to 2.2.2

* Tue Nov 17 2026 sdat-desktop CI <noreply@github.com> - 2.2.1-1
- Update to 2.2.1

* Tue Nov 17 2026 sdat-desktop CI <noreply@github.com> - 2.2.0-1
- Update to 2.2.0

* Tue Nov 17 2026 sdat-desktop CI <noreply@github.com> - 2.1.0-1
- Update to 2.1.0

* Sun Nov 15 2026 sdat-desktop CI <noreply@github.com> - 2.0.0-1
- Update to 2.0.0

* Sun Nov 15 2026 sdat-desktop CI <noreply@github.com> - 1.4.0-1
- Update to 1.4.0

* Sat Nov 14 2026 sdat-desktop CI <noreply@github.com> - 1.3.0-1
- Update to 1.3.0

* Mon Nov 02 2026 Nicolas Rodriguez-Alvarez <me@nichokas.eu> - 1.2.3-1
- Listen Together: guests start new tracks at the right position
- Listen Together: guests start aligned with the host position
- Listen Together: host seeks reach guests faster, guests can seek

* Mon Nov 02 2026 Nicolas Rodriguez-Alvarez <me@nichokas.eu> - 1.2.2-1
- Listen Together: guests can control playback when the host allows it
- Add Play Next to queue menus
- Listen Together sync no longer changes the playback speed
- More stable guest playback start in Listen Together

* Mon Nov 02 2026 Nicolas Rodriguez-Alvarez <me@nichokas.eu> - 1.2.0-1
- Rename to sdat-desktop, build from the SDAT monorepo, migrate Tonearm settings

* Sat Oct 31 2026 tonearm-rs CI <noreply@github.com> - 1.1.0-1
- Update to 1.1.0

* Sat Oct 31 2026 Nicolas Rodriguez-Alvarez <me@nichokas.eu> - 1.0.0-1
- Initial package of the Rust port, 1.0.0

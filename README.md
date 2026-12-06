<p align="center">
  <img src="sdat-mobile/Resources/AppIcon.png" width="128" alt="SDAT logo">
</p>

<h1 align="center">SDAT</h1>

<p align="center">
  Unofficial TIDAL player for iPhone, Android and the Linux desktop, built on one shared Rust core.
</p>

<p align="center">
  <a href="https://app.codspeed.io/Nichokas/SDAT?utm_source=badge"><img src="https://img.shields.io/endpoint?url=https://codspeed.io/badge.json" alt="CodSpeed"/></a>
</p>

<h3 align="center">
  <a href="https://altdirect.app/?url=https://raw.githubusercontent.com/Nichokas/SDAT/main/feather/source.json&app=com.nichokas.SDAT"><img src="https://altdirect.app/assets/png/AltSource_Blue.png" height="56" alt="Add the SDAT source to Feather"></a>
  &nbsp;
  <a href="https://apps.obtainium.imranr.dev/redirect?r=obtainium://app/%7B%22id%22%3A%22com.nichokas.sdat%22%2C%22url%22%3A%22https%3A%2F%2Fgithub.com%2FNichokas%2FSDAT%22%2C%22author%22%3A%22Nichokas%22%2C%22name%22%3A%22SDAT%22%2C%22preferredApkIndex%22%3A0%2C%22additionalSettings%22%3A%22%7B%5C%22includePrereleases%5C%22%3Afalse%2C%5C%22fallbackToOlderReleases%5C%22%3Atrue%2C%5C%22filterReleaseTitlesByRegEx%5C%22%3A%5C%22%5ESDAT%20Android%5C%22%2C%5C%22versionExtractionRegEx%5C%22%3A%5C%22%5C%5C%5C%5Cd%2B%5C%5C%5C%5C.%5C%5C%5C%5Cd%2B%5C%5C%5C%5C.%5C%5C%5C%5Cd%2B%5C%22%2C%5C%22matchGroupToUse%5C%22%3A%5C%22%5C%22%2C%5C%22autoApkFilterByArch%5C%22%3Atrue%2C%5C%22trackOnly%5C%22%3Afalse%7D%22%7D"><img src="docs/obtainium-badge.png" height="56" alt="Get it on Obtainium"></a>
</h3>

## Screenshots

<!-- Screenshots live in docs/screenshots/ (ios-*.jpg, android-*.jpg), shown at width 250. -->

| iPhone | Android |
|:---:|:---:|
| <img src="docs/screenshots/ios-discover.jpg" width="250" alt="Discover on iPhone"> | _Coming soon_ |

## Install

**iPhone** (iOS 26+). Add this source in [Feather](https://github.com/CLARATION/Feather) (**Sources** → **+**), or tap the button above:

```
https://raw.githubusercontent.com/Nichokas/SDAT/main/feather/source.json
```

The `.ipa` is unsigned; Feather signs it with your own certificate. More in [`feather/README.md`](feather/README.md).

**Android** (13+). Tap the Obtainium button above on your phone, or add the app by hand as described in
[`obtainium/README.md`](obtainium/README.md). The signed APKs are also attached to every `android-v*`
[release](https://github.com/Nichokas/SDAT/releases).

**Fedora**

```sh
sudo dnf copr enable nichokas/tonearm-rs
sudo dnf install sdat-desktop
```

**Arch Linux** (x86_64), from the AUR as [`sdat-bin`](https://aur.archlinux.org/packages/sdat-bin):

```sh
yay -S sdat-bin
```

## Repository

| Directory | What | Built by |
|---|---|---|
| `sdat-mobile/` | iPhone app (SwiftUI, Liquid Glass), sideloaded with xtool / Feather | `ios-build.yml` |
| `sdat-android/` | Android app (Kotlin, Jetpack Compose, Material You) | `android-build.yml`, `android-release.yml` |
| `sdat-desktop/` | Linux desktop app (GTK4 / libadwaita), Rust port of [Tonearm](https://codeberg.org/dergs/Tonearm) | `rust.yml`, `desktop-fedora.yml`, `desktop-copr.yml` |
| `sdat-core/` | Shared Rust core (`tonearm-core`) and its UniFFI bindings (`tonearm-ffi`) | all of the above |
| `feather/` | Feather / AltStore source (`source.json`), kept at the root so existing source URLs keep working | `feather-source.yml` |

The root `Cargo.toml` is a workspace with `sdat-core/tonearm-core`, `sdat-core/tonearm-ffi` and `sdat-desktop`.

```sh
cargo test -p tonearm-core -p tonearm-ffi   # core
cargo codspeed build -p tonearm-core && cargo codspeed run -p tonearm-core   # core benchmarks (cargo install cargo-codspeed)
cargo run -p sdat-desktop                   # desktop (needs GTK4, libadwaita, GStreamer, libsecret)
sdat-mobile/scripts/build-rust.sh           # iOS static lib + Swift bindings, then `xtool dev` in sdat-mobile/
cd sdat-android && ./gradlew assembleDebug  # Android
```

## Releases

Each platform has its own version and tag, created by the manual `Release` workflow:

- `vX.Y.Z`: iOS. The unsigned `.ipa` is attached to the release and `feather/source.json` is updated.
- `android-vX.Y.Z`: Android. Signed APKs for `arm64-v8a` and `x86_64`; Obtainium reads them straight from GitHub.
- `desktop-vX.Y.Z`: desktop. Fedora spec bump, vendor archive, COPR rebuild, and the Arch binary for `sdat-bin` on the AUR.

## History and licence

SDAT is built on the foundation of [tonearm-rs](https://github.com/Nichokas/tonearm-rs), a Rust port of
[Tonearm](https://codeberg.org/dergs/Tonearm) by the dergs team. That foundation shows mostly in the desktop app,
much less in the mobile apps. The desktop app and core are GPL-3.0-or-later (see `sdat-desktop/LICENSE`).

Code written with AI agents using Opus 5.5, GPT 6.2 Sol and Gemini Neon. Design by Nichokas in Figma.

SDAT is not affiliated with or endorsed by TIDAL.

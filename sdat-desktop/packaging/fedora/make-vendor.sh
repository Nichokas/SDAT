#!/usr/bin/env bash
# make-vendor.sh VERSION [OUTDIR]
# Build sdat-desktop-VERSION-vendor.tar.xz (`cargo vendor` of tag desktop-vVERSION's
# Cargo.lock) so the RPM build can run offline. Deterministic tar.
# The archive also carries `sentry-dsn`, the $SENTRY_DSN of this run (empty when unset), which the spec
# exports as SENTRY_DSN for the build. A DSN is public by design: it ships inside every client.
# Likewise `lastfm-api-key`, `lastfm-secret`, `google-client-id` and `google-client-secret`, which every client also carries.
set -euo pipefail
VERSION="${1:?usage: make-vendor.sh VERSION [OUTDIR]}"; VERSION="${VERSION#v}"
OUTDIR="$(realpath -m "${2:-.}")"
REPO="${GITHUB_REPOSITORY:-Nichokas/SDAT}"
mkdir -p "$OUTDIR"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
curl -fsSL "https://github.com/${REPO}/archive/refs/tags/desktop-v${VERSION}.tar.gz" | tar -xz -C "$work"
cd "$work"/*/
cargo vendor --locked --versioned-dirs vendor >/dev/null
out="$OUTDIR/sdat-desktop-${VERSION}-vendor.tar.xz"
printf '%s' "${SENTRY_DSN:-}" > sentry-dsn
printf '%s' "${SDAT_LASTFM_API_KEY:-}" > lastfm-api-key
printf '%s' "${SDAT_LASTFM_SECRET:-}" > lastfm-secret
printf '%s' "${SDAT_GOOGLE_CLIENT_ID:-}" > google-client-id
printf '%s' "${SDAT_GOOGLE_CLIENT_SECRET:-}" > google-client-secret
tar --sort=name --mtime='2000-01-01 00:00Z' --owner=0 --group=0 --numeric-owner -cJf "$out" vendor sentry-dsn lastfm-api-key lastfm-secret google-client-id google-client-secret
echo "$out"

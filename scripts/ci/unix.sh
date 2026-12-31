#!/usr/bin/env bash
set -euo pipefail
os=$(uname -s)
version=$(node -p "require('./package.json').version")
mkdir -p target/delivery
case "$os" in
  Linux)
    npm run tauri -w @clipperfeed/desktop -- build --bundles deb -- --locked
    package=target/release/bundle/deb/ClipCatcher_${version}_amd64.deb
    test "$(dpkg-deb -f "$package" Version)" = "$version"
    dest=$(mktemp -d)
    trap 'rm -rf -- "$dest"' EXIT
    dpkg-deb -x "$package" "$dest"
    for bin in clipperfeed-desktop clipperfeed-native-host; do
      test -x "$dest/usr/bin/$bin"
    done
    test -s "$dest/usr/share/doc/clipperfeed/THIRD-PARTY-NOTICES.txt"
    if [[ "${GITHUB_ACTIONS:-}" == true ]]; then
      dbus-run-session -- xvfb-run -a node scripts/ci/unix-smoke.mjs "$dest/usr/bin"
    fi
    ;;
  Darwin)
    npm run tauri -w @clipperfeed/desktop -- build --target universal-apple-darwin --bundles app,dmg -- --locked
    bundle=target/universal-apple-darwin/release/bundle
    package="$bundle/dmg/ClipCatcher_${version}_universal.dmg"
    hdiutil verify "$package"
    app="$bundle/macos/ClipCatcher.app"
    codesign --verify --deep --strict "$app"
    for bin in clipperfeed-desktop clipperfeed-native-host; do
      lipo "$app/Contents/MacOS/$bin" -verify_arch arm64 x86_64
    done
    test -s "$app/Contents/Resources/THIRD-PARTY-NOTICES.txt"
    ;;
  *) exit 1 ;;
esac
cp "$package" target/delivery/
cd target/delivery
shasum -a 256 "${package##*/}" > "SHA256SUMS.$os"

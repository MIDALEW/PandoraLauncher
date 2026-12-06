#!/bin/bash
set -e

if [ -z "$1" ]; then
    echo "Missing version argument"
    exit 1
fi

version=${1#v}
export PANDORA_RELEASE_VERSION=$version

sudo apt-get update --yes && sudo apt-get install --yes libssl-dev libdbus-1-dev libx11-xcb1 libxkbcommon-x11-dev pkg-config libseccomp-dev libfontconfig-dev libudev-dev
cargo build --release --frozen --target x86_64-unknown-linux-gnu
strip target/x86_64-unknown-linux-gnu/release/pandora_launcher
mkdir -p dist
mv target/x86_64-unknown-linux-gnu/release/pandora_launcher dist/PandoraLauncher-Linux-x86_64

cargo install cargo-packager

# Work around cargo-packager 0.11.8 bug: build_appimage.sh copies the cached
# AppRun-x86_64 to AppRun without preserving mode, and the CI umask strips the
# execute bits, leaving AppRun at 0744. appimagetool then aborts because it
# requires at least 0755. We run cargo packager in the background and poll for
# the staged AppRun, chmod'ing it to 0755 before appimagetool runs.
APPRUN_CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/.cargo-packager/AppImage"
mkdir -p "$APPRUN_CACHE"
for apprun_name in AppRun AppRun-x86_64; do
    if [ ! -f "$APPRUN_CACHE/$apprun_name" ]; then
        curl -fsSL -o "$APPRUN_CACHE/$apprun_name" \
            "https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/AppRun-x86_64"
    fi
    chmod 0755 "$APPRUN_CACHE/$apprun_name"
done

PACKAGER_CONFIG='{'\
'  "name": "pandora-launcher",'\
'  "outDir": "./dist",'\
'  "formats": ["deb", "appimage"],'\
'  "productName": "Pandora Launcher",'\
'  "version": "'"$version"'",'\
'  "identifier": "com.moulberry.pandoralauncher",'\
'  "resources": [],'\
'  "authors": ["Moulberry"],'\
'  "binaries": [{ "path": "PandoraLauncher-Linux-x86_64", "main": true }],'\
'  "icons": ["package/windows_icons/icon_16x16.png", "package/windows_icons/icon_32x32.png", "package/windows_icons/icon_48x48.png", "package/windows_icons/icon_256x256.png"]'\
'}'

env -u CARGO_PACKAGER_SIGN_PRIVATE_KEY APPIMAGE_EXTRACT_AND_RUN=1 cargo packager --config "$PACKAGER_CONFIG" &
PACKAGER_PID=$!

while kill -0 "$PACKAGER_PID" 2>/dev/null; do
    for apprun in dist/.cargo-packager/appimage/*.AppDir/AppRun; do
        if [ -f "$apprun" ]; then
            chmod 0755 "$apprun" 2>/dev/null || true
        fi
    done
    sleep 0.1
done
wait "$PACKAGER_PID"

mv -f dist/PandoraLauncher-Linux-x86_64 dist/PandoraLauncher-Linux-x86_64-Portable
mv -f 'dist/PandoraLauncher-Linux-x86_64_'$version'_x86_64.AppImage' dist/PandoraLauncher-Linux-x86_64.AppImage

if [[ -n "$CARGO_PACKAGER_SIGN_PRIVATE_KEY" ]]; then
    cargo packager signer sign dist/PandoraLauncher-Linux-x86_64-Portable
    cargo packager signer sign dist/PandoraLauncher-Linux-x86_64.AppImage

    GITHUB_REPO="${GITHUB_REPOSITORY_URL:-https://github.com/Moulberry/PandoraLauncher}"
    echo "{
    \"version\": \"$version\",
    \"downloads\": {
        \"x86_64\": {
            \"executable\": {
                \"download\": \"$GITHUB_REPO/releases/download/v$version/PandoraLauncher-Linux-x86_64-Portable\",
                \"size\": $(wc -c < dist/PandoraLauncher-Linux-x86_64-Portable),
                \"sha1\": \"$(sha1sum dist/PandoraLauncher-Linux-x86_64-Portable | cut -d ' ' -f 1)\",
                \"sig\": \"$(cat dist/PandoraLauncher-Linux-x86_64-Portable.sig)\"
            },
            \"appimage\": {
                \"download\": \"$GITHUB_REPO/releases/download/v$version/PandoraLauncher-Linux-x86_64.AppImage\",
                \"size\": $(wc -c < dist/PandoraLauncher-Linux-x86_64.AppImage),
                \"sha1\": \"$(sha1sum dist/PandoraLauncher-Linux-x86_64.AppImage | cut -d ' ' -f 1)\",
                \"sig\": \"$(cat dist/PandoraLauncher-Linux-x86_64.AppImage.sig)\"
            }
        }
    }
}" > dist/update_linux.json
    cp dist/update_linux.json dist/update_manifest_linux.json

    rm dist/*.sig
fi

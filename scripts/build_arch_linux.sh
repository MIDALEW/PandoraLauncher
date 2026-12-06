#!/bin/bash
set -euo pipefail

if [ -z "${1:-}" ]; then
    echo "Missing version argument"
    echo "Usage: $0 <version>"
    exit 1
fi

version=${1#v}
export PANDORA_RELEASE_VERSION="$version"

# Build dependencies
sudo pacman -S --needed --noconfirm \
    openssl \
    dbus \
    libx11 \
    libxcb \
    libxkbcommon-x11 \
    pkgconf \
    libseccomp \
    fontconfig 

# Build
cargo build --release --frozen

strip target/release/pandora_launcher

mkdir -p dist

mv target/release/pandora_launcher \
    "dist/PandoraLauncher-Linux-x86_64"

# Install cargo-packager if necessary
if ! command -v cargo-packager >/dev/null 2>&1; then
    cargo install cargo-packager
fi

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

# Package
# APPIMAGE_EXTRACT_AND_RUN=1 makes all AppImages (linuxdeploy, appimagetool)
# extract and run instead of mounting via FUSE, which doesn't work inside
# the Arch container used by CI.
# NO_STRIP=1 skips stripping in linuxdeploy, which fails on Arch's newer
# glibc libraries that use .relr.dyn sections the bundled strip doesn't understand.
env -u CARGO_PACKAGER_SIGN_PRIVATE_KEY APPIMAGE_EXTRACT_AND_RUN=1 NO_STRIP=1 \
    cargo packager --config "{
        \"name\": \"pandora-launcher\",
        \"outDir\": \"./dist\",
        \"formats\": [\"appimage\", \"pacman\"],
        \"productName\": \"Pandora Launcher\",
        \"version\": \"$version\",
        \"identifier\": \"com.moulberry.pandoralauncher\",
        \"resources\": [],
        \"authors\": [\"Moulberry\"],
        \"binaries\": [{
            \"path\": \"PandoraLauncher-Linux-x86_64\",
            \"main\": true
        }],
        \"icons\": [
            \"package/windows_icons/icon_16x16.png\",
            \"package/windows_icons/icon_32x32.png\",
            \"package/windows_icons/icon_48x48.png\",
            \"package/windows_icons/icon_256x256.png\"
        ]
    }" &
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

mv -f \
    dist/PandoraLauncher-Linux-x86_64 \
    dist/PandoraLauncher-Linux-x86_64-Portable

mv -f \
    "dist/PandoraLauncher-Linux-x86_64_${version}_x86_64.AppImage" \
    dist/PandoraLauncher-Linux-x86_64.AppImage

# Rename the pacman package to a stable name (cargo-packager emits a .tar.gz + PKGBUILD)
for pkg in dist/*x86_64*.pkg.tar.gz dist/*x86_64*.tar.gz; do
    [ -e "$pkg" ] || continue
    mv -f "$pkg" dist/PandoraLauncher-Linux-x86_64.pkg.tar.gz
    break
done

if [[ -n "${CARGO_PACKAGER_SIGN_PRIVATE_KEY:-}" ]]; then
    cargo packager signer sign \
        dist/PandoraLauncher-Linux-x86_64-Portable

    cargo packager signer sign \
        dist/PandoraLauncher-Linux-x86_64.AppImage

    cat > dist/update_manifest_linux.json <<EOF
{
    "version": "$version",
    "downloads": {
        "x86_64": {
            "executable": {
                "download": "https://github.com/Moulberry/PandoraLauncher/releases/download/v$version/PandoraLauncher-Linux-x86_64-Portable",
                "size": $(wc -c < dist/PandoraLauncher-Linux-x86_64-Portable),
                "sha1": "$(sha1sum dist/PandoraLauncher-Linux-x86_64-Portable | cut -d ' ' -f 1)",
                "sig": "$(cat dist/PandoraLauncher-Linux-x86_64-Portable.sig)"
            },
            "appimage": {
                "download": "https://github.com/Moulberry/PandoraLauncher/releases/download/v$version/PandoraLauncher-Linux-x86_64.AppImage",
                "size": $(wc -c < dist/PandoraLauncher-Linux-x86_64.AppImage),
                "sha1": "$(sha1sum dist/PandoraLauncher-Linux-x86_64.AppImage | cut -d ' ' -f 1)",
                "sig": "$(cat dist/PandoraLauncher-Linux-x86_64.AppImage.sig)"
            }
        }
    }
}
EOF

    rm -f dist/*.sig
fi

echo
echo "Build complete:"
ls -lh dist/

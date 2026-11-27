#!/usr/bin/env bash
# Monta dist/cncgrbl-<versão>-<arch>.AppImage a partir de um binário já compilado.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${1:-$ROOT/target/release/cncgrbl}"
OUT_DIR="${2:-$ROOT/dist}"

if [[ ! -x "$BIN" ]]; then
    echo "binário em falta: $BIN" >&2
    echo "corra 'make release' antes de 'make appimage'" >&2
    exit 1
fi

VERSION="$(awk -F'"' '/^version[[:space:]]*=/ { print $2; exit }' "$ROOT/Cargo.toml")"
ARCH="$(uname -m)"
APPDIR="$(mktemp -d /tmp/cncgrbl-appdir.XXXXXX)"
LIBDIR="$APPDIR/usr/lib"
TOOL_CACHE="${APPIMAGETOOL:-$ROOT/target/appimagetool-$ARCH.AppImage}"
cleanup() { rm -rf "$APPDIR"; }
trap cleanup EXIT

mkdir -p "$LIBDIR" "$APPDIR/usr/bin" "$OUT_DIR"

install -m 755 "$BIN" "$APPDIR/usr/bin/cncgrbl"
install -m 755 "$ROOT/packaging/AppRun" "$APPDIR/AppRun"
install -m 644 "$ROOT/packaging/cncgrbl.desktop" "$APPDIR/cncgrbl.desktop"
mkdir -p "$APPDIR/usr/share/applications" "$APPDIR/usr/share/metainfo" \
    "$APPDIR/usr/share/icons/hicolor/256x256/apps"
install -m 644 "$ROOT/packaging/cncgrbl.desktop" "$APPDIR/usr/share/applications/cncgrbl.desktop"
install -m 644 "$ROOT/packaging/cncgrbl.appdata.xml" \
    "$APPDIR/usr/share/metainfo/io.github.cristovao.cncgrbl.metainfo.xml"
python3 "$ROOT/packaging/gen_icon.py" "$APPDIR/cncgrbl.png"
cp "$APPDIR/cncgrbl.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/cncgrbl.png"

is_host_lib() {
    case "$(basename "$1")" in
        libc.so*|libm.so*|libdl.so*|librt.so*|libpthread.so*|libresolv.so*|libnss_*|libgcc_s.so*|ld-linux*|libvulkan.so*|libwayland*.so*)
            return 0
            ;;
    esac
    return 1
}

declare -a queue=("$APPDIR/usr/bin/cncgrbl")
index=0
while (( index < ${#queue[@]} )); do
    obj="${queue[$index]}"
    index=$((index + 1))
    while read -r lib; do
        [[ -n "$lib" && -f "$lib" ]] || continue
        is_host_lib "$lib" && continue
        base="$(basename "$lib")"
        if [[ ! -e "$LIBDIR/$base" ]]; then
            cp -L "$lib" "$LIBDIR/$base"
            queue+=("$LIBDIR/$base")
        fi
    done < <(ldd "$obj" 2>/dev/null | awk '/=> \// { print $3 }')
done

if [[ -d /usr/share/X11/xkb ]]; then
    mkdir -p "$APPDIR/usr/share/X11"
    cp -a /usr/share/X11/xkb "$APPDIR/usr/share/X11/xkb"
fi

if [[ ! -x "$TOOL_CACHE" ]]; then
    mkdir -p "$(dirname "$TOOL_CACHE")"
    url="https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-${ARCH}.AppImage"
    echo "a obter appimagetool ($ARCH)…"
    curl -fL --retry 3 -o "$TOOL_CACHE" "$url"
    chmod +x "$TOOL_CACHE"
fi

image="$OUT_DIR/cncgrbl-${VERSION}-${ARCH}.AppImage"
rm -f "$image"
ARCH="$ARCH" APPIMAGE_EXTRACT_AND_RUN=1 "$TOOL_CACHE" "$APPDIR" "$image"
chmod +x "$image"
echo "AppImage: $image"

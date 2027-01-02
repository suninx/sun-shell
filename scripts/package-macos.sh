#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

source "$HOME/.cargo/env" 2>/dev/null || true
cargo build --release --workspace --locked

release="$root/target/release"
app="$release/Sun Shell.app"
contents="$app/Contents"
macos="$contents/MacOS"
resources="$contents/Resources"
iconset="$root/target/macos-iconset.iconset"
icns="$root/target/SunShell.generated.icns"

mkdir -p "$macos" "$resources" "$iconset"
cp "$release/sun-shell" "$macos/sun-shell"
cp "$release/sun-shell-mcp" "$macos/sun-shell-mcp"
if [[ ! -e "$macos/.runtime" ]]; then
    ln -s "../../../.runtime" "$macos/.runtime"
fi

for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$root/crates/sun-app/assets/sun-shell-icon.png" \
        --out "$iconset/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z "$double" "$double" "$root/crates/sun-app/assets/sun-shell-icon.png" \
        --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil --convert icns --output "$icns" "$iconset"
cp "$icns" "$resources/SunShell.icns"

python3 - "$contents/Info.plist" <<'PY'
from pathlib import Path
import plistlib
import sys

path = Path(sys.argv[1])
info = plistlib.loads(path.read_bytes()) if path.exists() else {}
info.update(
    CFBundleDisplayName="Sun Shell",
    CFBundleExecutable="sun-shell",
    CFBundleIdentifier="local.sunshell.desktop",
    CFBundleName="Sun Shell",
    CFBundlePackageType="APPL",
    CFBundleShortVersionString="0.1.0",
    CFBundleVersion="1",
    CFBundleIconFile="SunShell",
    CFBundleIconFiles=["SunShell"],
    CFBundleIconName="SunShell",
    NSHighResolutionCapable=True,
    NSPrincipalClass="NSApplication",
)
path.parent.mkdir(parents=True, exist_ok=True)
path.write_bytes(plistlib.dumps(info))
PY

codesign --force --sign - "$macos/sun-shell-mcp"
codesign --force --deep --sign - "$app"
codesign --verify --deep "$app"
printf '已生成 %s\n' "$app"

#!/bin/zsh
set -euo pipefail
cd "${0:A:h}"
destination="${1:-$HOME/Desktop/oblazes.app}"
if [[ -e "$destination" || -L "$destination" ]]; then
  print -u2 "Бандл уже существует: $destination"
  exit 1
fi
if [[ ! -f /Applications/OBS.app/Contents/Frameworks/libobs.framework/libobs ]]; then
  print -u2 "Установи OBS Studio 32.1 в /Applications/OBS.app."
  exit 1
fi
cargo build --release --locked
stage="$(mktemp -d "${TMPDIR:-/tmp}/oblazes-package.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
bundle="$stage/oblazes.app"
mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources"
cp target/release/oblazes "$bundle/Contents/MacOS/oblazes"
cp packaging/Info.plist "$bundle/Contents/Info.plist"
python3 packaging/icon.py "$stage/oblazes.iconset"
iconutil -c icns "$stage/oblazes.iconset" -o "$bundle/Contents/Resources/oblazes.icns"
codesign --force --sign "${OBLAZES_SIGN_IDENTITY:--}" "$bundle"
codesign --verify --strict "$bundle"
mv "$bundle" "$destination"
print "$destination"

#!/bin/sh
set -eu
case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) target=x86_64-unknown-linux-musl ;;
  Darwin-arm64) target=aarch64-apple-darwin ;;
  Darwin-x86_64) target=x86_64-apple-darwin ;;
  *) echo "Unsupported platform. Install with cargo install localtop-cli." >&2; exit 1 ;;
esac
repo=https://github.com/jaimecab/localtop/releases
fetch() { curl --proto '=https' --proto-redir '=https' -fsSL "$1" -o "$2"; }
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
base=$(curl --proto '=https' --proto-redir '=https' -fsSL -o /dev/null -w '%{url_effective}' "$repo/latest")
tag=${base##*/}
printf '%s\n' "$tag" | grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+$'
file="localtop-$tag-$target.tar.gz"
fetch "$repo/download/$tag/SHA256SUMS.txt" "$tmp/sums"
fetch "$repo/download/$tag/$file" "$tmp/archive"
expected=$(awk -v f="$file" '$2==f {print $1}' "$tmp/sums")
if command -v sha256sum >/dev/null; then
  hash=$(sha256sum "$tmp/archive")
else
  hash=$(shasum -a 256 "$tmp/archive")
fi
[ "$expected" = "${hash%% *}" ] || { echo "SHA-256 mismatch" >&2; exit 1; }
tar -xOzf "$tmp/archive" ./localtop > "$tmp/localtop"
test -s "$tmp/localtop"
dest=${LOCALTOP_BIN_DIR:-"$HOME/.local/bin"}
mkdir -p "$dest"
install -m 755 "$tmp/localtop" "$dest/localtop"
echo "Installed $tag at $dest/localtop. Add $dest to PATH if needed."

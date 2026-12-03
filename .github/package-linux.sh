#!/usr/bin/env bash
set -euo pipefail

version=$(dpkg-parsechangelog --show-field Version)
arch=$(dpkg --print-architecture)
test "$arch" = "${EXPECTED_ARCH:-$arch}"
if [[ ${GITHUB_REF_TYPE:-} == tag && ${GITHUB_REF_NAME:-} != "v$version" ]]; then
    printf 'Tag %s must match Debian version v%s\n' "$GITHUB_REF_NAME" "$version" >&2
    exit 1
fi

package="sonde_${version}_${arch}.deb"
test "$(dpkg-deb --field "../$package" Architecture)" = "$arch"

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
bundle="sonde_${version}_linux_${arch}"
dpkg-deb --extract "../$package" "$work/package"
mkdir -p "$work/$bundle" dist
install -m 755 "$work/package/usr/bin/sonde" "$work/$bundle/sonde"
install -m 644 LICENSE "$work/$bundle/LICENSE"
install -m 644 "$work/package/usr/share/doc/sonde/copyright" "$work/$bundle/COPYRIGHT"
install -m 644 "$work/package/usr/share/man/man1/sonde.1.gz" "$work/$bundle/sonde.1.gz"

test "$("$work/$bundle/sonde" --version)" = "Sonde $version"
timeout 30s dbus-run-session -- "$work/$bundle/sonde" --dump-tree > "$work/tree.txt"
grep -Fx 'focusId = /org/freedesktop/DBus' "$work/tree.txt"

cp -- "../$package" "dist/$package"
tar -czf "dist/$bundle.tar.gz" -C "$work" "$bundle"

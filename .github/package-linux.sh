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
install -m 644 "$work/package/usr/share/applications/sonde.desktop" "$work/$bundle/sonde.desktop"
install -m 644 "$work/package/usr/share/icons/hicolor/scalable/apps/sonde.svg" "$work/$bundle/sonde.svg"
install -m 755 packaging/install.sh "$work/$bundle/install.sh"
install -m 644 LICENSE "$work/$bundle/LICENSE"
install -m 644 vendor/gpui-pre-wgpu/LICENSE-APACHE "$work/$bundle/LICENSE-APACHE"

install -m 644 "$work/package/usr/share/doc/sonde/copyright" "$work/$bundle/COPYRIGHT"
install -m 644 "$work/package/usr/share/man/man1/sonde.1.gz" "$work/$bundle/sonde.1.gz"

DESTDIR="$work/root" "$work/$bundle/install.sh"
prefix="$work/root/usr/local"
desktop-file-validate "$prefix/share/applications/sonde.desktop"
test -r "$prefix/share/icons/hicolor/scalable/apps/sonde.svg"
cmp vendor/gpui-pre-wgpu/LICENSE-APACHE "$prefix/share/doc/sonde/LICENSE-APACHE"
test "$("$prefix/bin/sonde" --version)" = "Sonde $version"
timeout 30s dbus-run-session -- "$prefix/bin/sonde" --dump-tree > "$work/tree.txt"
grep -Fx 'focusId = /org/freedesktop/DBus' "$work/tree.txt"

cp -- "../$package" "dist/$package"
tar -czf "dist/$bundle.tar.gz" -C "$work" "$bundle"

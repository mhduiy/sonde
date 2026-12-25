#!/bin/sh
set -eu

if [ -z "${DESTDIR:-}" ] && [ "$(id -u)" -ne 0 ]; then
    printf '%s\n' 'Run sudo ./install.sh to install Sonde to /usr/local.' >&2
    exit 1
fi

bundle=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
prefix=${DESTDIR:-}/usr/local

install -Dm755 "$bundle/sonde" "$prefix/bin/sonde"
install -Dm644 "$bundle/sonde.desktop" "$prefix/share/applications/sonde.desktop"
install -Dm644 "$bundle/sonde.svg" "$prefix/share/icons/hicolor/scalable/apps/sonde.svg"
install -Dm644 "$bundle/sonde.1.gz" "$prefix/share/man/man1/sonde.1.gz"
install -Dm644 -t "$prefix/share/doc/sonde" "$bundle/LICENSE" "$bundle/COPYRIGHT" "$bundle/LICENSE-APACHE"

printf 'Sonde installed to %s\n' "$prefix"

#!/usr/bin/env bash
set -euo pipefail
umask 022

die() {
    printf 'package: %s\n' "$*" >&2
    exit 1
}

[[ $# == 1 && $1 == arch ]] || die "usage: $0 arch"
[[ $(uname -sm) == 'Linux x86_64' ]] || die "build on x86_64 Linux"
[[ $EUID != 0 ]] || die "makepkg requires an unprivileged build user"
for tool in makepkg cargo jq desktop-file-validate; do
    command -v "$tool" >/dev/null || die "required tool not found: $tool"
done

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd -- "$repo"
# shellcheck source=packaging/version.sh
source packaging/version.sh
version=$(package_version) || die "could not read a MAJOR.MINOR.PATCH version from Cargo.toml"
desktop-file-validate packaging/assets/tivi.desktop

out="$repo/target/packages"
mkdir -p -- "$out"
work=$(mktemp -d "$out/.build-arch.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
cp -- packaging/arch/PKGBUILD "$work/"
(
    cd -- "$work"
    export TIVI_REPO="$repo" TIVI_VERSION="$version" TIVI_RELEASE="$release"
    export BUILDDIR="$work" PKGDEST="$work" LOGDEST="$work" SRCDEST="$work" PKGEXT=.pkg.tar.zst
    # Cargo.lock decides what goes in, and a missing runtime package cannot affect it.
    makepkg --nocolor --nosign --nodeps
)
artifact="tivi-$version-$release-x86_64.pkg.tar.zst"
mv -f -- "$work/$artifact" "$out/"
printf '%s\n' "$out/$artifact"

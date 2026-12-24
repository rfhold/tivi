#!/usr/bin/env bash
set +x
set -euo pipefail

die() {
    printf 'publish linux: %s\n' "$*" >&2
    exit 1
}

dry_run=false
case $#:${1:-} in
    0:) ;;
    1:--dry-run) dry_run=true ;;
    *) die "usage: just publish linux [--dry-run]" ;;
esac

if ! $dry_run; then
    token=${FORGEJO_ACCESS_TOKEN:-}
    export -n token
    [[ $token =~ ^[a-zA-Z0-9]+$ ]] ||
        die "set FORGEJO_ACCESS_TOKEN to a Forgejo token with package write access"
fi
unset FORGEJO_ACCESS_TOKEN

for tool in cargo jq bsdtar awk curl git; do
    command -v "$tool" >/dev/null || die "required tool not found: $tool"
done

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
# shellcheck source=packaging/version.sh
source packaging/version.sh
version=$(package_version) || die "could not read a MAJOR.MINOR.PATCH version from Cargo.toml"
file="$PWD/target/packages/tivi-$version-$release-x86_64.pkg.tar.zst"
url=https://git.holdenitdown.net/api/packages/rfhold/arch/tivi

[[ -f $file && -r $file && -s $file ]] || die "missing, empty, or unreadable package: $file"
bsdtar -xOf "$file" .PKGINFO |
    awk -F ' = ' -v release="$version-$release" '
        $1 == "pkgname" { name = $2 }
        $1 == "pkgver"  { version = $2 }
        $1 == "arch"    { arch = $2 }
        END { exit !(name == "tivi" && version == release && arch == "x86_64") }
    ' || die "expected pkgname=tivi, pkgver=$version-$release, arch=x86_64 in $file"

if $dry_run; then
    printf 'Would upload %s -> %s\n' "$file" "$url"
    exit
fi
[[ -z $(git status --porcelain) ]] || die "commit your changes first, so the package matches a commit"

status=$(printf 'Authorization: token %s\n' "$token" |
    curl --disable --silent --proto '=https' --http1.1 --connect-timeout 15 --max-time 300 \
        --header @- --header 'Expect:' --header 'Content-Type: application/octet-stream' \
        --upload-file "$file" --output /dev/null --write-out '%{http_code}' "$url" 2>/dev/null) ||
    die "upload outcome unknown for $file -> $url; check Forgejo before retrying"
case $status in
    201) printf 'Uploaded %s -> %s\n' "$file" "$url" ;;
    409) die "this version is already published; raise it in Cargo.toml or packaging/version.sh" ;;
    *) die "Forgejo returned HTTP $status for $file -> $url; check Forgejo before retrying" ;;
esac

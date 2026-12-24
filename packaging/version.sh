# The package release rises when the same version is packaged again.
release=1

package_version() {
    local version
    version=$(cargo metadata --format-version 1 --frozen --no-deps |
        jq -er '.packages[] | select(.name == "tivi") | .version') || return 1
    [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || return 1
    printf '%s\n' "$version"
}

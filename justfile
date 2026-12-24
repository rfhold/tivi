default:
    @just --list

build:
    cargo build --locked

check:
    cargo fmt --all --check
    cargo clippy --all-targets --locked
    cargo test --locked
    niri validate -c config/niri-htpc.kdl
    niri validate -c config/niri-pc.kdl

package distro="arch":
    ./packaging/package.sh {{ quote(distro) }}

publish platform mode="":
    #!/usr/bin/env bash
    case {{ quote(platform) }}:{{ quote(mode) }} in
        linux:) exec bash packaging/publish-linux.sh ;;
        linux:--dry-run) exec bash packaging/publish-linux.sh --dry-run ;;
        *) echo 'usage: just publish linux [--dry-run]' >&2; exit 1 ;;
    esac

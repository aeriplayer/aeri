# The task contract the owner's Claude Code hooks call; the logic lives in xtask.
set shell := ["bash", "-euo", "pipefail", "-c"]

check:
    prek run --all-files
    prek run --all-files --stage pre-push

fix +files:
    prek run --files {{files}} >/dev/null || prek run --files {{files}}

test filter="":
    cargo nextest run --workspace --all-features --locked {{filter}}

# Run by bushido's worktree hook inside a new worktree: clone the main checkout's built dependencies.
setup-worktree main:
    #!/usr/bin/env bash
    set -euo pipefail
    from="{{main}}/target/debug"
    # Copying over a worktree's own build swaps dependencies under its crates, which then fail to compile.
    [[ -d "$from" && ! -e target/debug ]] || exit 0
    case "$(uname -s)" in
        Darwin) clone() { cp -c -R -p "$1" "$2"; } ;;
        *) clone() { cp -a --reflink=auto "$1" "$2"; } ;;
    esac
    # The workspace's own crates and incremental state depend on the checkout's path: rebuilt anyway.
    members="$(cd "{{main}}" && cargo tree --workspace --depth 0 --prefix none | awk 'NF {print $1}' | sort -u)"
    mkdir -p target/debug/build
    for entry in "$from"/* "$from"/.fingerprint; do
        [[ -e "$entry" ]] || continue
        case "$(basename "$entry")" in
            build | incremental | .cargo-*lock) ;;
            *) clone "$entry" target/debug/ ;;
        esac
    done
    for entry in "$from"/build/*; do
        grep -qxF "$(basename "$entry")" <<<"$members" || clone "$entry" target/debug/build/
    done

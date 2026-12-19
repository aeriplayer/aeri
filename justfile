# The task contract the owner's Claude Code hooks call; the logic lives in xtask.
set shell := ["bash", "-euo", "pipefail", "-c"]

check:
    prek run --all-files
    prek run --all-files --stage pre-push

fix +files:
    prek run --files {{files}} >/dev/null || prek run --files {{files}}

test filter="":
    cargo nextest run --workspace --all-features --locked {{filter}}

# A worktree for one task beside the main checkout, its dependencies cloned already built.
worktree branch:
    #!/usr/bin/env bash
    set -euo pipefail
    main="$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")"
    tree="$(dirname "$main")/aeri-worktrees/{{branch}}"
    on="$(git -C "$main" branch --show-current)"
    if [[ "$on" != main ]]; then
        echo "error: $main is on '${on:-a detached HEAD}', not main; switch it to main, then retry" >&2
        exit 1
    fi
    if [[ -n "$(git -C "$main" status --porcelain)" ]]; then
        echo "error: $main has uncommitted changes; commit or stash them there, then retry" >&2
        exit 1
    fi
    git -C "$main" pull --ff-only origin main
    git -C "$main" worktree add -b "{{branch}}" "$tree" main
    from="$main/target/debug"
    [[ -d "$from" ]] || { echo "$tree"; exit 0; }
    case "$(uname -s)" in
        Darwin) clone() { cp -c -R -p "$1" "$2"; } ;;
        *) clone() { cp -a --reflink=auto "$1" "$2"; } ;;
    esac
    # The workspace's own crates and incremental state depend on the checkout's path: rebuilt anyway.
    members="$(cd "$main" && cargo tree --workspace --depth 0 --prefix none | awk 'NF {print $1}' | sort -u)"
    mkdir -p "$tree/target/debug/build"
    for entry in "$from"/* "$from"/.fingerprint; do
        case "$(basename "$entry")" in
            build | incremental | .cargo-*lock) ;;
            *) clone "$entry" "$tree/target/debug/" ;;
        esac
    done
    for entry in "$from"/build/*; do
        grep -qxF "$(basename "$entry")" <<<"$members" || clone "$entry" "$tree/target/debug/build/"
    done
    echo "$tree"

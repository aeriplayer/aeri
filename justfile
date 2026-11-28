set shell := ["bash", "-euo", "pipefail", "-c"]

check:
    prek run --all-files
    prek run --all-files --stage pre-push

fix +files:
    prek run --files {{files}} >/dev/null || prek run --files {{files}}

test filter="":
    cargo nextest run --workspace --all-features --locked {{filter}}

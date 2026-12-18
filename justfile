# debtrap — convert Debian packages to Arch Linux packages
# List all recipes: just --list

# Cargo registry: respect $CARGO_HOME; fall back to a workspace-local registry
# when $HOME/.cargo is not writable (sandboxed environments / CI).
export CARGO_HOME := shell('''
    if [ -n "${CARGO_HOME:-}" ]; then
        printf '%s' "$CARGO_HOME"
    elif [ -w "$HOME/.cargo/registry" ]; then
        printf '%s' "$HOME/.cargo"
    else
        printf '%s' "$PWD/.cargo-home"
    fi
''')
# NOTE: just runs shell() with `sh -cu`; every env var must use ${VAR:-} guards.

bin := "target/debug/debtrap"

# default: list all recipes
default:
    @just --list

# build (debug)
build:
    cargo build

# build optimized release binary
release:
    cargo build --release

# type-check without codegen
check:
    cargo check

# run tests
test:
    cargo test

# lint with clippy
clippy:
    cargo clippy --all-targets

# format all code
fmt:
    cargo fmt --all

# verify formatting only
fmt-check:
    cargo fmt --all -- --check

# run everything CI would: format check, clippy, tests
ci: fmt-check clippy test

# regenerate golden fixtures (hello .PKGINFO); needs .tmp-test/hello deb
golden-update:
    GOLDEN_UPDATE=1 cargo test --test golden

# run golden regression tests against the recorded fixtures
golden:
    cargo test --test golden

# run the CLI in debug mode: just run -- meta foo.deb --json
run *args:
    cargo run -- {{args}}

# show deb metadata: just meta hello.deb --json
meta deb *args:
    cargo run --quiet -- meta {{deb}} {{args}}

# sync file-to-package databases: just sync --only-debian
sync *args:
    cargo run --quiet -- sync {{args}}

# query the index: just files --owner /usr/bin/hello
files *args:
    cargo run --quiet -- files {{args}}

# convert: just convert hello.deb -o out
convert deb *args:
    cargo run --quiet -- convert {{deb}} {{args}}

# end-to-end demo with a real Debian package (needs network)
demo:
    @mkdir -p .tmp-test && cd .tmp-test && \
    { test -f hello_2.10-3_amd64.deb || curl -sLO https://ftp.debian.org/debian/pool/main/h/hello/hello_2.10-3_amd64.deb; } && \
    cargo run --quiet -- meta hello_2.10-3_amd64.deb | head -8 && \
    cargo run --quiet -- convert hello_2.10-3_amd64.deb -o out && \
    ls -la out/hello-*.pkg.tar.zst

# install the debtrap binary into $CARGO_HOME/bin (default ~/.cargo/bin)
install:
    cargo install --path debtrap-cli

# clean build artifacts and test scratch space
clean:
    cargo clean
    rm -rf .tmp-test

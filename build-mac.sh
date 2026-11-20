#!/bin/bash
# Builds Anchor Watch for a Mac with Apple Silicon. Run on the Mac, from anywhere:
#
#     bash build-mac.sh            both builds
#     bash build-mac.sh debug      the debug build only
#     bash build-mac.sh release    the release build only
#     bash build-mac.sh test       the tests of the parts ported so far, and no build
#
# The programs end up in `target/mac-arm debug` and `target/mac-arm release`, and
# everything the build said in `target/mac-arm build.log`: when a build fails, that file
# is what to bring back.
#
# Needs: Xcode Command Line Tools (`xcode-select --install`), Rust (https://rustup.rs),
# Node.js and CMake.

set -u -o pipefail
cd "$(dirname "$0")" || exit 1

TARGET=aarch64-apple-darwin
WHICH="${1:-both}"
LOG="target/mac-arm build.log"
mkdir -p target
: > "$LOG"

say() { echo "== $*" | tee -a "$LOG"; }
run() { "$@" 2>&1 | tee -a "$LOG"; }

missing=0
need() {
    if ! command -v "$1" > /dev/null; then
        say "Missing: $1 ($2)"
        missing=1
    fi
}
need cargo "Rust, from https://rustup.rs"
need npm "Node.js"
need cmake "CMake"
if ! xcode-select -p > /dev/null 2>&1; then
    say "Missing: Xcode Command Line Tools (xcode-select --install)"
    missing=1
fi
[ "$missing" = 0 ] || exit 1

# `.cargo/config.toml` names the Windows PC's CMake; a variable already set wins over it.
CMAKE="$(command -v cmake)"
export CMAKE

say "macOS $(sw_vers -productVersion), $(uname -m), $(rustc --version)"

# The tests of the crates that have their Mac code. The first run may ask for the
# Keychain (the key that protects the key file is kept there) and whether to let the
# test programs take connections (they talk to each other on this Mac only): allow both.
PORTED="-p aw-proto -p aw-turn -p aw-social -p aw-transport"
if [ "$WHICH" = test ]; then
    say "Testing the ported parts"
    # shellcheck disable=SC2086
    run cargo test $PORTED --target "$TARGET" || { say "Tests failed. See $LOG."; exit 1; }
    say "Every test passed."
    exit 0
fi

# The page. `node_modules` copied from Windows holds Windows programs: it is made again
# here whenever the Mac's own are not in it.
say "Building the page"
(
    cd apps/desktop || exit 1
    if [ ! -d node_modules/@rolldown/binding-darwin-arm64 ]; then
        rm -rf node_modules
        npm ci || exit 1
    fi
    npm run build
) 2>&1 | tee -a "$LOG" || { say "The page did not build."; exit 1; }

# The app, with the page inside it (`custom-protocol`), so each program runs on its own.
build() {
    local profile="$1" flag="$2"
    say "Building the $profile app"
    # shellcheck disable=SC2086
    run cargo build -p anchor-watch --target "$TARGET" --features custom-protocol $flag || {
        say "The $profile build failed. See $LOG."
        return 1
    }
    mkdir -p "target/mac-arm $profile"
    cp "target/$TARGET/$profile/anchor-watch" "target/mac-arm $profile/Anchor Watch" || return 1
    say "Built: target/mac-arm $profile/Anchor Watch"
}

failed=0
case "$WHICH" in
    debug) build debug "" || failed=1 ;;
    release) build release "--release" || failed=1 ;;
    both)
        build debug "" || failed=1
        build release "--release" || failed=1
        ;;
    *)
        echo "Say debug, release, test or nothing (both builds)."
        exit 1
        ;;
esac
exit "$failed"

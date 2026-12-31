#!/bin/sh
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
target=aarch64-apple-ios
if [ "${1:-}" = "--simulator" ]; then
    target=aarch64-apple-ios-sim
    shift
fi

cd "$root"
sh "$root/ios/prepare-vendor.sh"
export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-17.0}"
exec cargo --config "$root/ios/cargo-ios.toml" build --locked --profile ipad \
    --target "$target" --target-dir "$root/target" --bin nyatidraw "$@"

#!/bin/sh
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
vendor="$root/vendor"
patches="$root/ios/vendor-patches"
cargo_home=${CARGO_HOME:-$HOME/.cargo}
stamp="$vendor/.nyati-vendor-stamp"

crates='
gpui 0.3.0 92c8921628e3982138048a3f759d156040a440ca299c99977a8472e4c311035c
gpui-macros 0.3.0 162fc413a9240af4af03d54e03eb4d0f27854334243891dbcb53bf4a50662dfe
gpui-pre-macros 0.3.16 75d0e322cf805ccb7863004917281eb636dbf56d5645a3367cf384dd4f494f7c
gpui_platform_ios 0.3.0 68f752d40996a598e51779e512495de347f1e7320c496da2e203b7fc663e5bfd
wgpu-hal 31.0.1 97ba5a341557bbb85a670e1f710ea500d069013d4add5b23eea7548a3755e2db
'

hash_stream() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum | cut -d' ' -f1
    else
        shasum -a 256 | cut -d' ' -f1
    fi
}

signature=$(cat "$0" "$patches"/*.patch | hash_stream)

prepared=true
printf '%s\n' "$crates" | while read -r name version checksum; do
    [ -n "$name" ] || continue
    if [ ! -d "$vendor/$name" ]; then
        exit 1
    fi
done || prepared=false

if [ "$prepared" = true ] && [ -f "$stamp" ] && [ "$(cat "$stamp")" = "$signature" ]; then
    printf '%s\n' "$crates" | while read -r name version checksum; do
        [ -n "$name" ] || continue
        git -C "$root" apply --check --reverse --directory="vendor/$name" "$patches/$name.patch"
    done
    exit 0
fi

tmp=$(mktemp -d "${TMPDIR:-/tmp}/nyatidraw-vendor.XXXXXX")
trap 'rm -rf "$tmp"' EXIT INT TERM

mkdir -p "$vendor"
printf '%s\n' "$crates" | while read -r name version checksum; do
    [ -n "$name" ] || continue
    crate_file=$(find "$cargo_home/registry/cache" -maxdepth 2 -name "$name-$version.crate" -print 2>/dev/null | head -n 1)
    if [ -z "$crate_file" ]; then
        crate_file="$tmp/$name-$version.crate"
        curl -fsSL --retry 3 -o "$crate_file" \
            "https://static.crates.io/crates/$name/$name-$version.crate"
    fi
    actual=$(hash_stream <"$crate_file")
    if [ "$actual" != "$checksum" ]; then
        printf 'prepare-vendor: checksum mismatch for %s-%s.crate: got %s\n' "$name" "$version" "$actual" >&2
        exit 1
    fi
    mkdir -p "$tmp/$name"
    tar -xzf "$crate_file" -C "$tmp/$name"
    rm -rf "$vendor/$name"
    mv "$tmp/$name/$name-$version" "$vendor/$name"
    git -C "$root" apply --directory="vendor/$name" "$patches/$name.patch"
done

printf '%s\n' "$signature" >"$stamp"

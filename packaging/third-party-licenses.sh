#!/bin/sh
# Writes target/THIRD-PARTY-LICENSES.txt: the license texts of every library and
# font inside the ruflow binary. Every package ships this file.
# Needs cargo-about: cargo install cargo-about --locked --features cli
set -eu
cd "$(dirname "$0")/.."
out=target/THIRD-PARTY-LICENSES.txt
mkdir -p target
cargo about generate --locked --fail -m crates/ruflow-cli/Cargo.toml -c about.toml about.hbs -o "$out"
for font in Hack-Regular emoji-icon-font-mit-license OFL; do
    printf '\n================================================================================\n'
    printf 'Fonts: %s\n' "$font"
    printf -- '--------------------------------------------------------------------------------\n'
    cat "crates/ruflow-ui/src/fonts/$font.txt"
done >> "$out"

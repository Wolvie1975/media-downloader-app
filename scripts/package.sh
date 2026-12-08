#!/usr/bin/env bash
# Build Ferry and package it as .deb (Debian, Ubuntu, Pop!_OS) and .rpm (Fedora).
# Needs: cargo install cargo-deb cargo-generate-rpm
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --release -p ferry -p ferry-cli
# Clear earlier builds so only this version is collected.
rm -f target/debian/ferry_*.deb target/generate-rpm/ferry-*.rpm
cargo deb -p ferry --no-build
cargo generate-rpm -p crates/app

# Collect this version's packages in release/ (older ones are removed so there's no mix-up).
mkdir -p release
rm -f release/ferry*.deb release/ferry*.rpm release/SHA256SUMS
cp target/debian/ferry_*.deb target/generate-rpm/ferry-*.rpm release/
(cd release && sha256sum ferry*.deb ferry*.rpm > SHA256SUMS)

echo
echo "Release files (see release/INSTALL.md):"
ls -1 release/ferry* release/SHA256SUMS

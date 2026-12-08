#!/usr/bin/env bash
# Build Ferry and package it as .deb (Debian, Ubuntu, Pop!_OS) and .rpm (Fedora).
# Needs: cargo install cargo-deb cargo-generate-rpm
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --release -p ferry -p ferry-cli
cargo deb -p ferry --no-build
cargo generate-rpm -p crates/app

echo
echo "Packages:"
ls -1 target/debian/*.deb target/generate-rpm/*.rpm
echo
echo "Install on Fedora:   sudo dnf install ./target/generate-rpm/ferry-*.rpm"
echo "Install on Pop!_OS:  sudo apt install ./target/debian/ferry_*.deb"

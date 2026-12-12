# Build disk space — media-downloader-app

Rules for keeping `target/` from filling the disk. They apply to people and AI agents (Claude, Gemini, Copilot) working in this repo.

**Why this exists:** in December 2026 the Rust projects on the Fedora dev machine had over 580 GB of build output in their `target/` folders. tvdash alone had 508 GB in `target/debug`. All of it was regenerable build artifacts.

## Why `target/` grows

Cargo keeps a separate compiled copy of the project and every dependency for each distinct build configuration. It doesn't delete old copies. Each of these creates a new set:

- switching features (`--all-features`, `--no-default-features`, `--features x`)
- switching profiles (`dev`, `release`, `test`, custom profiles)
- changing `RUSTFLAGS`, or building from a shell where it's set differently than in the IDE
- a new toolchain version (`rustup update`, nightly vs stable)
- a different target triple (cross-compiling)

The `incremental/` folder also keeps growing on projects that are rebuilt all day. Full debug info for dependencies is the largest single contributor to size.

## Rules

1. **Check rather than build.** Use `cargo check` or `cargo clippy` when you only need to know whether the code compiles. Use `cargo build`, `cargo run` or `cargo test` only when you need to run something.
2. **Keep build settings stable.** Don't switch features, profiles or `RUSTFLAGS` unless the task requires it. If a task needs a one-off configuration, clean up afterwards (rule 7).
3. **Don't set `RUSTFLAGS` in the environment.** Put flags in `.cargo/config.toml`. An environment `RUSTFLAGS` replaces config rustflags, and a terminal that sets it while the IDE doesn't makes the two keep invalidating each other's builds.
4. **Use the one target directory.** Don't set `CARGO_TARGET_DIR` or pass `--target-dir`.
5. **Keep `target/` for build output only.** Don't write logs, databases, caches, screenshots or test output there. Use a temp directory (`std::env::temp_dir()` or the `tempfile` crate).
6. **Never commit build output.** That includes `target/`, `dist/`, `releases/`, packaged installers and binaries. `/target` must stay in `.gitignore`.
7. **Check the size at the end of a session.** Run `du -sh target`. If it's over 15 GB, clean up:

   ```bash
   command -v cargo-sweep >/dev/null || cargo install cargo-sweep
   cargo sweep --installed   # artifacts from toolchains no longer installed
   cargo sweep --time 7      # artifacts not used in the last 7 days
   du -sh target             # still over 15 GB? then:
   cargo clean
   ```

   Never fall back to `rm -rf`, and never delete anything outside `target/`.

## Recommended Cargo settings

These cut the size of debug builds several times over and make linking faster. Put them in `~/.cargo/config.toml` to cover every project on the machine, or in this repo's `.cargo/config.toml`. Merge by hand if a `[profile.dev]` section already exists; don't overwrite it.

```toml
[profile.dev]
debug = "line-tables-only"   # file + line numbers in backtraces, no full debug info

[profile.dev.package."*"]
debug = false                # no debug info for dependencies
```

Changing these triggers one full rebuild. Agents should not remove or override these settings.

## Checking all projects at once

```bash
cd ~/Development/Environment/Rust_Projects
du -sh */target 2>/dev/null | sort -rh
cargo sweep -r --time 14 .   # removes artifacts unused for 14 days in every project
```

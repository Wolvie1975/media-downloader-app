# Ferry

A download-only SFTP / FTPS / FTP client for Linux, written in Rust and Slint.
It shows only the drives you allow on a server and copies files from the
server to this computer. **It never writes to the server.**

- Build brief: [docs/ferry-ftp-client-build.md](docs/ferry-ftp-client-build.md)
- Server setup (read-only account): [docs/server-setup.md](docs/server-setup.md)

## Build and run

```bash
# Pop!_OS / Ubuntu build packages
sudo apt install libfontconfig1-dev libxkbcommon-dev
# Fedora
sudo dnf install fontconfig-devel libxkbcommon-devel

cargo run -p ferry                   # the app
cargo run -p ferry-cli -- --help     # sites, ls, get, drives, import-filezilla
cargo test --workspace
```

## Packages

See [release/INSTALL.md](release/INSTALL.md) for install, upgrade and uninstall steps.

```bash
cargo install cargo-deb cargo-generate-rpm
./scripts/package.sh
sudo dnf install ./release/ferry-*.rpm   # Fedora
sudo apt install ./release/ferry_*.deb   # Pop!_OS / Ubuntu
```

## Moving from FileZilla

Site Manager › **Import from FileZilla…** reads FileZilla's `sitemanager.xml`
(or asks for a file, such as a File › Export from another computer). Saved
passwords go to the keyring. Afterwards, add allowed drives to each site.
From a terminal: `ferry-cli import-filezilla [file] --dry-run`, then without
`--dry-run` to save.

## Where things live

| What | Where |
|---|---|
| Sites and settings | `~/.config/ferry/config.toml` |
| Trusted SSH host keys / FTPS certificates | `~/.config/ferry/known_hosts`, `~/.config/ferry/known_certs` |
| Passwords and key passphrases | System keyring (Secret Service), service `ferry` |
| Log (7 days) | `~/.local/state/ferry/logs/` (also the app's **Log** tab) |
| Drive breakdown cache | `~/.cache/ferry/breakdown.json` |

`FERRY_LOG=debug` raises the log level.

## Testing against a real server

```bash
FERRY_TEST_HOST=media.lan FERRY_TEST_USER=ferry FERRY_TEST_PASSWORD=… \
FERRY_TEST_ROOT=/media1 cargo test -p ferry-core -- --ignored
```

These only list (never write). `cargo run -p ferry --example screenshot -- out.png [main|sitemanager|log|hostkey|exists|empty]`
renders the window offscreen with sample data.

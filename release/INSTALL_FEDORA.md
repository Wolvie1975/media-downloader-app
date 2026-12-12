# Installing Ferry on Fedora

This guide covers installing, upgrading, and uninstalling Ferry on Fedora using `ferry-0.4.1-1.x86_64.rpm`.

## What gets installed

- `ferry` (`/usr/bin/ferry`) — Desktop application (appears in your app launcher as **Ferry**)
- `ferry-cli` (`/usr/bin/ferry-cli`) — Command-line tool (`sites`, `ls`, `get`, `drives`, `import-filezilla`)
- Desktop entry (`/usr/share/applications/io.github.wolvie1975.Ferry.desktop`)
- Application icon (`/usr/share/icons/hicolor/scalable/apps/io.github.wolvie1975.Ferry.svg`)

Runtime dependencies (`fontconfig`, `libwayland-client`, `libxkbcommon`, `mesa-libEGL`) are pulled in automatically by `dnf`.

## Before you install

1. **Check the RPM checksum** (run in the folder containing the RPM and `SHA256SUMS`):

   ```bash
   sha256sum --check --ignore-missing SHA256SUMS
   ```

   Confirm it prints `ferry-0.4.1-1.x86_64.rpm: OK`.

2. **Check glibc version** (this RPM was built on Fedora 45 and requires glibc 2.43 or newer):

   ```bash
   ldd --version | head -1
   ```

   If the target machine has an older glibc version (e.g., an older Fedora release), `dnf` will report a `GLIBC_2.43` dependency error. In that case, build the RPM directly on that machine (see [Building on an older Fedora release](#building-on-an-older-fedora-release) below).

## First install

Run from the directory containing the `.rpm` file (keep the `./` so `dnf` installs the local file):

```bash
sudo dnf install ./ferry-0.4.1-1.x86_64.rpm
```

After installation, launch **Ferry** from your application menu or run `ferry` in a terminal.

## Upgrading or reinstalling

Close Ferry before upgrading or reinstalling. If any downloads were in progress, they will resume from their `.part` files when you press **Retry**.

**Upgrade to a newer version:**

```bash
sudo dnf upgrade ./ferry-<version>-1.x86_64.rpm
```

**Reinstall the same version** (for example, after rebuilding `0.4.1-1` on Fedora):

```bash
sudo dnf reinstall ./ferry-0.4.1-1.x86_64.rpm
```

Your sites, trusted servers, saved passwords, and logs are stored in your home directory and system keyring and are preserved across upgrades:

| Data | Location |
|---|---|
| Sites and settings | `~/.config/ferry/config.toml` |
| Trusted SSH host keys / FTPS certs | `~/.config/ferry/known_hosts`, `~/.config/ferry/known_certs` |
| Passwords and key passphrases | System keyring (Secret Service), service `ferry` |
| Logs (7 days) | `~/.local/state/ferry/logs/` |
| Drive breakdown cache | `~/.cache/ferry/breakdown.json` |

## Checking what is installed

```bash
rpm -q ferry
```

## Uninstalling

```bash
sudo dnf remove ferry
```

This removes the application while keeping your settings. To remove user data as well, delete `~/.config/ferry`, `~/.local/state/ferry`, and `~/.cache/ferry`, and remove any `ferry` entries from your keyring (in GNOME, use **Passwords and Keys**).

## Building on an older Fedora release

If the target Fedora machine has glibc older than 2.43, build the RPM locally on that machine:

```bash
sudo dnf install fontconfig-devel libxkbcommon-devel rpm-build
cargo install cargo-generate-rpm
cargo build --release -p ferry -p ferry-cli
cargo generate-rpm -p crates/app
sudo dnf install ./target/generate-rpm/ferry-0.4.1-1.x86_64.rpm
```

## Troubleshooting

- **Ferry does not appear in the app launcher immediately:** log out and back in, or start it from a terminal with `ferry`.
- **Ferry fails to start:** run `FERRY_LOG=debug ferry` in a terminal to see detailed logs, or inspect `~/.local/state/ferry/logs/`.
- **`nothing provides libm.so.6(GLIBC_2.43)(64bit)`:** the target machine is on an older Fedora/glibc version; build the RPM on that machine using the steps above.

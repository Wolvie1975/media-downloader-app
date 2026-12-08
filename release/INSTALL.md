# Installing and upgrading Ferry

This folder holds the packages that `scripts/package.sh` builds:

| File | For |
|---|---|
| `ferry-<version>-1.x86_64.rpm` | Fedora (the main target) |
| `ferry_<version>-1_amd64.deb` | Pop!_OS, Ubuntu, Debian |
| `SHA256SUMS` | Checksums for both |

Both install the same things: the app `ferry` (in your app launcher as **Ferry**), the test tool
`ferry-cli`, a desktop entry and an icon.

Copy the one you need to the other computer (or clone the repository there). To rebuild them, run
`./scripts/package.sh` from the repository root.

## Before you install

1. **Check the files arrived intact** (run this in the folder holding the package and `SHA256SUMS`):

   ```bash
   sha256sum --check --ignore-missing SHA256SUMS
   ```

   It should print `OK` for the package you copied.

2. **Fedora only: check glibc.** Ferry is built on Pop!_OS and needs glibc 2.43 or newer:

   ```bash
   ldd --version | head -1      # needs 2.43 or higher
   ```

   If it's older, build on that machine instead (see the main README) and use the package it makes.

## First install

**Fedora**

```bash
sudo dnf install ./ferry-0.3.0-1.x86_64.rpm
```

**Pop!_OS / Ubuntu**

```bash
sudo apt install ./ferry_0.3.0-1_amd64.deb
```

Keep the `./`: it tells the package manager to use the local file, and it fetches any libraries
Ferry needs. Then open **Ferry** from the app launcher, or run `ferry` in a terminal.

## Upgrading

Install the newer package the same way. It replaces the old version in place:

**Fedora**

```bash
sudo dnf upgrade ./ferry-0.3.0-1.x86_64.rpm
```

**Pop!_OS / Ubuntu**

```bash
sudo apt install ./ferry_0.3.0-1_amd64.deb
```

Close Ferry before you upgrade, then start it again. If downloads were running, they resume from
their `.part` files when you press **Retry**.

**Your setup is kept.** Upgrades only replace the program. Your sites, trusted servers, saved
passwords and logs are in your home folder and the system keyring, and the package manager doesn't
touch them:

| What | Where |
|---|---|
| Sites and settings | `~/.config/ferry/config.toml` |
| Trusted servers | `~/.config/ferry/known_hosts`, `~/.config/ferry/known_certs` |
| Passwords | System keyring, service `ferry` |
| Logs (7 days) | `~/.local/state/ferry/logs/` |

**Same version again?** An upgrade only happens when the version number goes up. To reinstall the
same version (say, a rebuild with a fix but no version change), use:

```bash
sudo dnf reinstall ./ferry-0.3.0-1.x86_64.rpm      # Fedora
sudo apt install --reinstall ./ferry_0.3.0-1_amd64.deb   # Pop!_OS / Ubuntu
```

### Making a new version (for whoever builds it)

1. Raise `version` under `[workspace.package]` in the root `Cargo.toml` (for example `0.3.0` → `0.4.0`).
2. Run `./scripts/package.sh`. The new packages replace the old ones in this folder.
3. Commit the `release/` folder (packages and `SHA256SUMS`) with the version bump.

## Checking what's installed

```bash
rpm -q ferry          # Fedora
dpkg -s ferry | grep Version    # Pop!_OS / Ubuntu
```

## Uninstalling

```bash
sudo dnf remove ferry     # Fedora
sudo apt remove ferry     # Pop!_OS / Ubuntu
```

This removes the program and keeps your settings. To remove those too, delete
`~/.config/ferry`, `~/.local/state/ferry` and `~/.cache/ferry`, and remove the `ferry` entries from
the keyring (GNOME: the **Passwords and Keys** app).

## If something goes wrong

- **Ferry doesn't appear in the launcher right after installing:** log out and back in, or run `ferry`
  from a terminal.
- **It won't start:** run `FERRY_LOG=debug ferry` in a terminal and look at the output, or the log in
  `~/.local/state/ferry/logs/`.
- **"nothing provides libc.so.6(GLIBC_2.43)" on Fedora:** glibc is older than 2.43; see
  "Before you install" above.

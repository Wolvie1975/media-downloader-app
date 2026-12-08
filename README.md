# Ferry

A download-only SFTP/FTPS/FTP client for Linux, written in Rust and Slint.
It shows only the drives you allow on a server and copies files from the
server to this computer. It never writes to the server.

- Build brief: [docs/ferry-ftp-client-build.md](docs/ferry-ftp-client-build.md)
- Server setup: [docs/server-setup.md](docs/server-setup.md)

```bash
cargo run -p ferry        # the app
cargo run -p ferry-cli -- --help
```

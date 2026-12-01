# Rusty BSSH

A modern, secure SSH client built in Rust. Multi-tab sessions, an integrated SFTP explorer, a network scanner, an encrypted secrets vault, and a clean graphical interface: all in a single native binary.

---

## Features

- **Multi-tab terminal**: open as many SSH sessions as you need, switch with Ctrl+Tab
- **SFTP explorer**: side-by-side file browser with drag-and-drop, rename, delete, download, permissions coloring (Ctrl+Shift+E)
- **Encrypted vault**: host, username and password are never stored in plaintext; encrypted with ChaCha20-Poly1305 behind a master key (Argon2id)
- **Network scanner**: scan a CIDR range for open SSH ports and connect in one click
- **System monitor**: live CPU, RAM and disk graphs pulled from the remote host (F3)
- **Snippet manager**: save and replay frequently used commands (F4)
- **xterm-256color terminal**: ANSI colors, bold, italic, OSC sequences, progress bars (`\r`), `clear` command

---

## Screenshots

> _Coming soon._

---

## Usage

### Launch

```
rusty_bssh.exe
```

The application opens in GUI mode. No arguments required.

### Keyboard shortcuts

While a session is open, the terminal receives every plain key, `Ctrl+letter` and `F1`-`F12`
(nano, vim, htop, mc, bash shortcuts all work). Program shortcuts use `Ctrl+Shift`:

| Shortcut | Action |
|---|---|
| `Ctrl+Shift+T` (`Ctrl+T` without session) | New connection |
| `Ctrl+Shift+W` | Close current tab |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous tab |
| `Ctrl+Shift+E` (`F2` without session) | Toggle SFTP file explorer |
| `Ctrl+Shift+M` (`F3` without session) | Toggle system monitor |
| `Ctrl+Shift+S` (`F4` without session) | Toggle snippet manager |
| `Ctrl+Shift+N` (`F5` without session) | Toggle network scanner |
| `Ctrl+Shift+R` | Local command history |
| `Ctrl+Shift+C` / `Ctrl+Shift+V` | Copy / paste (`Ctrl+C` copies when text is selected) |
| `Ctrl+,` | Preferences |

### SFTP explorer shortcuts (when explorer is focused)

| Shortcut | Action |
|---|---|
| `Delete` | Delete selected files / folders |
| `F2` | Rename selected item |
| `Ctrl+A` | Select all |
| `Ctrl+C` | Copy |
| `Ctrl+X` | Cut |
| `Ctrl+V` | Paste |

---

## Vault: encrypted secrets

Host, username and password are stored encrypted in `vault.toml` with **ChaCha20-Poly1305**; the key is derived from your master passphrase with **Argon2id**. The master key is **never** written to disk. Vaults created by older versions (age format) are migrated automatically.

When opening a saved profile that contains encrypted data, Rusty BSSH shows only the vault unlock prompt: no fields are visible until the correct master key is entered. Once unlocked, all fields are decrypted and the connection can proceed.

---

## Network scanner

The built-in scanner probes a CIDR range (e.g. `192.168.1.0/24`) for open SSH ports. Results show hostname, banner and response time. Double-click any result to connect immediately.

---

## Build from source

**Requirements:** Rust 1.75 or later.

```bash
# Clone
git clone https://github.com/rusty-suite/rusty_bssh.git
cd rusty_bssh

# Debug build
cargo build

# Release build (optimized, stripped binary)
cargo build --release
```

The binary is placed in `target/release/rusty_bssh` (Linux/macOS) or `target\release\rusty_bssh.exe` (Windows).

### Cross-compile for Linux from Windows

```bash
rustup target add x86_64-unknown-linux-gnu
cargo build --release --target x86_64-unknown-linux-gnu
```

---

## Configuration

Rusty BSSH is **portable**: its data lives in the `rusty_bssh-data` folder next to the
executable (or in the user configuration folder if that one is not writable). An
existing `~/.betterssh` folder from an older version keeps being used, so nothing is
lost on update. The former `better_ssh-data` folder (name used before v0.5.0) is renamed automatically to `rusty_bssh-data` at first launch.

| File | Contents |
|---|---|
| `config.toml` | Application settings (font size, network defaults) |
| `profiles.toml` | Saved connection profiles (no secrets) |
| `vault.toml` | Encrypted secrets (host, username, password) |
| `rusty_bssh.log` | Application log |
| `settings.toml` | Language and update preferences |

---

## Download

Pre-built binaries are available on the [Releases](https://github.com/rusty-suite/rusty_bssh/releases) page.

| Platform | File |
|---|---|
| Windows x64 | `rusty_bssh.exe` |
| Linux x64 | `rusty_bssh-linux-x86_64` |

---

## License

Copyright © rusty-suite.

This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version (`GPL-3.0-or-later`).
See [LICENSE](LICENSE) for the full text.

This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY.

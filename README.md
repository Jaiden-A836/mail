# Mail

Mail is a lightweight terminal email client with a full-screen, mouse-friendly interface in the style of Apple Mail and Outlook: a folder sidebar, a message list and a reading pane. It is written in Rust and built on the [Pimalaya](https://github.com/pimalaya) `email-lib` IMAP engine, `mail-parser`, `ratatui` and SQLite.

The look follows the *Industrial Forge* theme: graphite surfaces, burnt-orange accents, and `NO_COLOR` / reduced-color fallbacks.

> [!IMPORTANT]
> The IMAP/SMTP code path has been exercised only against an in-memory fake server (unit and UI tests). It has **not** been verified against a live Gmail, iCloud, Microsoft 365 or other real server, so no provider is claimed as supported yet. See [Known limitations](#known-limitations).

## Features

- Multiple accounts, folder discovery, incremental header sync, load-more paging.
- Read, star, mark unread, archive, delete (to Trash) and move between folders; changes are applied to the local cache only after the server confirms them.
- Plain-text and multipart MIME, charset decoding, HTML shown as text (no scripts, no remote content), terminal control characters stripped.
- Compose, reply, reply all, forward, Cc/Bcc, attachments, signatures, local drafts that survive restarts. Sending always requires a confirmation step.
- Local full-text search (senders, recipients, subjects, and the text of messages you have opened), read/starred filters, sorting.
- Attachments: list, save to a folder you choose (never overwrites, path traversal is neutralized), open with the system application (executable types are refused).

## Requirements

- Rust 1.98 or newer (`rust-version` in `Cargo.toml`).
- A C compiler (SQLite is built from source).
- Linux only: a Secret Service provider (for example GNOME Keyring or KWallet) to persist passwords. Without one, passwords are kept in memory for the session only.

## Install and launch

```bash
git clone <this repository> mail
cd mail
cargo install --path .
mail
```

The binary is named `mail`, which can shadow a system `mail` command. Use `cargo install --path . --bin mail --root ~/.local` and put `~/.local/bin` first in `PATH`, or call it by full path.

To try the interface without an account or network access:

```bash
mail --demo
```

Demo data is in memory only and nothing is sent.

## Adding an account

On first launch the account form opens. Pick a provider preset (it only prefills server names) or choose *Custom*, enter your address, password, and the IMAP/SMTP servers. Mail tests the IMAP and SMTP logins before saving anything. Wrong credentials, unreachable servers and certificate problems are reported in the form.

Supported authentication: password or app password over TLS or STARTTLS. Certificates are always validated; there is no option to skip validation. OAuth 2.0 is not implemented, so accounts that only allow OAuth (such as most Microsoft 365 tenants) cannot be used yet.

## Keyboard and mouse

Press `?` in the app for the full reference.

| Key | Action |
|---|---|
| `Tab`, `1` `2` `3` | Move between folders, list and message |
| `j` `k`, `Space`, `g` `G` | Move or scroll |
| `Enter`, `z` | Open message, full-screen reading |
| `c` `r` `R` `f` | Compose, reply, reply all, forward |
| `s` `u` `e` `d` `m` | Star, toggle read, archive, delete, move |
| `/`, `F`, `o` | Search, filter, sort |
| `v`, `H`, `A`, `y` | Plain/HTML, headers, attachments, copy text |
| `Ctrl+X` / `Ctrl+S` / `Ctrl+T` | Composer: send, save draft, attach |
| `Ctrl+R`, `a`, `,`, `D`, `q` | Sync, accounts, settings, drafts, quit |

Mouse: click folders, messages and toolbar buttons; double-click a message for full-screen reading; scroll with the wheel; drag the pane borders to resize.

## Files and credentials

| Item | Location |
|---|---|
| Settings and accounts (no secrets) | `<config dir>/mail/config.toml` |
| Message cache and drafts (SQLite) | `<data dir>/mail/mail.db` |
| Passwords | OS keyring, service `mail-tui` |

`<config dir>` and `<data dir>` are the platform defaults (for example `~/Library/Application Support` on macOS, `~/.config` and `~/.local/share` on Linux, `%APPDATA%` on Windows). Set `MAIL_CONFIG_DIR` or `MAIL_DATA_DIR` to override them. On Unix the cache directory is created owner-only. The cache holds message content, so treat it as private.

If no keyring is available, the password is held in memory for the session and you are asked again on the next start. It is never written to a file. Mail does not write logs.

## Terminals

Mouse, bracketed paste and color depth depend on the terminal. Color is detected from `COLORTERM`/`TERM`; `NO_COLOR` disables color; `MAIL_ASCII=1` (or a non-UTF-8 locale) switches to ASCII symbols. Clipboard copy (`y`) uses the OSC 52 escape sequence and only works in terminals that allow it.

## Known limitations

- Not verified against any real mail provider, and not built or run on Linux or Windows yet; development and tests ran on macOS only.
- No OAuth 2.0.
- Search is local: it covers cached headers and messages you have opened, not the whole server mailbox.
- No conversation threading; messages are listed individually.
- Only the newest page of each folder is refreshed on sync, so flag changes made elsewhere on older messages appear after scrolling or reloading that folder.
- Drafts are stored locally, not in the server's Drafts folder.
- Forwarding does not re-attach the original's attachments.
- Attachments are held in memory while saved or sent (limits: 100 MiB to save, 25 MiB to send).
- Certificates are validated against bundled Mozilla roots, so servers using a private CA are rejected.
- Remote images in HTML mail are never loaded.

## Development

```bash
cargo fmt --check
cargo clippy --all-targets
cargo test
```

Design notes are in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## License

MIT, see [LICENSE](LICENSE).

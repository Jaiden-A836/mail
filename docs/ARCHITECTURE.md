# Architecture

Mail is one Rust crate (library + binary). The email engine never depends on
the terminal interface, so every engine module is testable on its own.

## Reused components

| Concern | Crate | Why |
|---|---|---|
| IMAP backend, folder/envelope/flag/move/append operations | `email-lib` (Pimalaya) | Mature, async, shared with Himalaya |
| SMTP submission | `mail-send` (the client `email-lib` uses) | Explicit envelope so Bcc never reaches headers |
| MIME parsing, charset decoding, HTML-to-text | `mail-parser` 1.x | Robust against malformed mail |
| MIME composition | `mail-builder` | Same ecosystem as the parser |
| TUI and input | `ratatui`, bundled `crossterm` | Cross-platform terminal and mouse events |
| Multi-line editor | `ratatui-textarea` | Composer body and signature |
| Cache and search | `rusqlite` (bundled SQLite, FTS5) | No system dependency |
| OAuth 2.0 (PKCE, loopback redirect, refresh) | `oauth-lib` (Pimalaya) |
| Credentials | `keyring` | macOS Keychain, Windows Credential Manager, Secret Service |

Himalaya itself is a CLI; only its underlying libraries are used.

## Modules

- `model`: plain domain types.
- `config`: TOML account and settings persistence (never holds secrets).
- `credentials`: OS keyring with an in-memory, session-only fallback.
- `store`: SQLite cache (folders, headers, opened bodies, drafts, FTS index).
- `provider`: the `MailProvider` trait; `imap_smtp` implements it with
  `email-lib`; `mock` is an in-memory fake for tests and `--demo`.
- `sync`: header sync with UIDVALIDITY checks, server-side deletion
  detection, flag/move/delete/send operations. Mutations touch the cache
  only after the server confirmed them.
- `oauth`: browser sign-in and `TokenManager`, which hands out fresh access
  tokens, persists rotated refresh tokens, and is the only place tokens are
  renewed (email-lib is given the access token only).
- `render`: parsing, plain/HTML text selection, terminal-escape stripping.
- `compose`: recipient parsing, reply/forward drafts, MIME building.
- `attachments`: filename sanitizing, no-overwrite saving, safe opening.
- `app`: UI-independent state machine: keys, tasks, dialogs, forms.
- `tui`: drawing, mouse hit-testing, terminal setup and event loop.

## Data flow

Input and background task results arrive as `Event`s on one channel. `App`
mutates its state; the loop redraws when `App::dirty` is set. Network work
runs in tokio tasks that return a `TaskResult`, so the interface never
blocks on the network.

## Decisions

- Plaintext IMAP/SMTP is not offered; TLS or STARTTLS only. Certificates are
  always validated (webpki roots; no bypass option exists).
- Passwords are collected in the TUI, stored in the OS keyring, and kept in
  memory only for the session if no keyring exists.
- HTML mail is converted to text; no script, style or remote resource is
  ever loaded.
- OAuth uses the user's own client registration; nothing is hardcoded. IMAP
  uses email-lib's XOAUTH2 support, SMTP uses `mail-send`'s XOAUTH2.
  email-lib's `keyring` feature is enabled only because its OAuth types
  require it; Mail itself stores secrets through `credentials`.

# Rust TUI, Headless Daemon, and Embedded Web UI Stack Options

> Research for [soodoh/agent-workflows#276](https://github.com/soodoh/agent-workflows/issues/276) (Wayfinder map [#274](https://github.com/soodoh/agent-workflows/issues/274)).
> Crate versions, MSRVs, licenses, dependency trees, and maintenance signals were verified against primary sources ([crates.io](https://crates.io/), [docs.rs](https://docs.rs/), and upstream repositories/specifications) as of December 2026.

## Executive Summary & Recommended Reference Stack

A standalone Rust `agent-workflows` architecture splits cleanly into a **single headless daemon** (owning workflow execution, **Harness** sessions, SQLite state, schedulers, and webhook ingestion) and **thin typed clients** (local TUI, remote TUI, CLI, and an optional feature-gated Web UI). The entire stack aligns on `tokio` + `axum` 0.8 + `ratatui` 0.30 without version splits.

| Layer | Recommended Primary Choice | Strong Alternative | Why |
| :--- | :--- | :--- | :--- |
| **TUI framework & backend** | `ratatui` `0.30` + `crossterm` `0.29` | `iocraft` `0.9` | Modular `ratatui-core` `0.1` ecosystem, 31M+ recent downloads, cross-platform Windows/macOS/Linux. |
| **Multiline editor widget** | `ratatui-textarea` `0.9` | `edtui` `0.11` (Vim modal) | Official `ratatui` org fork targeting `ratatui-core` `0.1`; original `tui-textarea` `0.7` is stale on Ratatui `0.29`. |
| **Markdown / syntax / diff** | `tui-markdown` `0.3` + `syntect` `5` (+ `two-face`) + `similar` `3` | Custom `pulldown-cmark` `0.13` + `imara-diff` `0.2` | `tui-markdown` targets `ratatui-core` `0.1` with built-in `syntect` code fences; `similar` offers clean inline/word diffing. |
| **Notifications** | Terminal OSC (`99` / `777` / `9` / `BEL` + tmux passthrough) + `notify-rust` `4` | OSC-only over SSH | OSC works transparently over SSH/remote terminals; `notify-rust` covers native Linux/macOS/Windows desktop alerts. |
| **Embedded PTY fallback** | `portable-pty` `0.9` + `vt100` `0.18` (or `tui-term` `0.3`) | `alacritty_terminal` `0.26` | Lightest cross-platform PTY + VT emulator when a **Harness** needs raw terminal fallback instead of structured ACP/JSON. |
| **Daemon runtime & HTTP/WS** | `tokio` `1.54` + `axum` `0.8` (`ws`, `http1`, `http2`) | `tonic` `0.14` (gRPC) | One server handles REST, bidirectional WebSockets, webhooks, Unix domain sockets, OIDC callbacks, and optional SPA serving. |
| **Client protocol & typegen** | Axum REST + typed WebSocket JSON frames; `utoipa-axum` `0.3` + `ts-rs` `12` | `jsonrpsee` `0.26` or `tonic` + `tonic-web` | Browser-native, trivial over HTTP/HTTPS proxies/Tailscale, full OpenAPI + TypeScript enum generation for WS events. |
| **Embedded SQLite** | `sqlx` `0.9` (segregated 1-conn writer pool + reader pool) | `rusqlite` `0.44` (dedicated writer thread + `rusqlite_migration`) | `sqlx` integrates natively with Tokio and `tower-sessions-sqlx-store` `0.16`; `rusqlite` avoids async pool footguns and lowers MSRV (`1.89` vs `1.94`). |
| **Config (comment-preserving)** | TOML via `toml_edit` `0.25` + `toml` `1.2` | YAML via `yaml-edit` `0.3` + `serde-saphyr` `3` | `toml_edit` is Cargo's own battle-tested format-preserving editor; Rust YAML crates suffered major deprecations (`serde_yaml`, `serde_yml`). |
| **Optional Web UI + Auth** | Feature-gated `rust-embed` `8` + `argon2` `0.6` + `tower-sessions` `0.15` + `axum-login` `0.19` + `openidconnect` `4.1` | TUI-only v1 (Web UI deferred to v2) | Single-binary release distribution with zero Node requirement when `--features web-ui` is off; battle-tested Axum `0.8` auth stack. |

---

## 1. Rust TUI Ecosystem

### 1.1 Core TUI Framework & Terminal Backends

| Crate | Latest Stable | Released | Recent Downloads | License | MSRV | Maintenance & Ecosystem Notes | Primary Source |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`ratatui`** | `0.30.2` | 2026-06-19 | 31.3M | MIT | `1.88.0` | De facto Rust TUI standard. Modularized in `0.30` into `ratatui-core` `0.1.2`, `ratatui-widgets` `0.3.2`, and backend crates (`ratatui-crossterm`, `ratatui-termion`, `ratatui-termwiz`, `ratatui-termina`). | [crates.io](https://crates.io/crates/ratatui) / [GitHub](https://github.com/ratatui/ratatui) / [docs.rs](https://docs.rs/ratatui/0.30.2/ratatui/) |
| **`crossterm`** | `0.29.0` | 2025-04-05 | 67.0M | MIT | `1.63.0` | Default Ratatui backend (`crossterm_0_29`), cross-platform (Linux, macOS, Windows), supports `event-stream` (`futures::Stream`) for `tokio::select!`. | [crates.io](https://crates.io/crates/crossterm) / [GitHub](https://github.com/crossterm-rs/crossterm) |
| **`termwiz`** | `0.23.3` | 2025-03-20 | 17.8M | MIT | — | WezTerm's cross-platform terminal crate; rich capability detection (Kitty keyboard protocol, sixel/iTerm images), heavier API. | [crates.io](https://crates.io/crates/termwiz) / [GitHub](https://github.com/wezterm/wezterm) |
| **`termion`** | `4.0.6` | 2025-11-21 | 4.2M | MIT | — | Pure-Rust, bindless Unix/Redox backend. No Windows support. | [crates.io](https://crates.io/crates/termion) / [GitLab](https://gitlab.redox-os.org/redox-os/termion) |
| **`iocraft`** | `0.9.7` | 2026-12-08 | 82k | MIT/Apache-2.0 | — | Declarative React-like TUI framework with Flexbox (`taffy`) and hooks; actively maintained, smaller third-party widget ecosystem than Ratatui. | [crates.io](https://crates.io/crates/iocraft) / [GitHub](https://github.com/ccbrown/iocraft) |
| **`tuirealm`** | `4.1.0` | 2026-05-02 | 48k | MIT | `1.88` | Elm/React-inspired component framework layered atop Ratatui; adds structured event routing at the cost of extra abstraction. | [crates.io](https://crates.io/crates/tuirealm) / [GitHub](https://github.com/veeso/tui-realm) |
| **`cursive`** | `0.21.1` | 2024-08-03 | 350k | MIT | — | Retained-mode dialog/form TUI; low recent release cadence and awkward for high-frequency streaming views (live **Harness** output, diffs). | [crates.io](https://crates.io/crates/cursive) / [GitHub](https://github.com/gyscos/cursive) |

**Key architectural insight (`ratatui` 0.30):** Starting with Ratatui `0.30.0`, the workspace split into `ratatui-core` (`0.1.x`), `ratatui-widgets` (`0.3.x`), and separate backend crates (`ratatui-crossterm` `0.1.x`) so third-party widget crates depend on `ratatui-core` rather than breaking on every minor Ratatui release ([Ratatui 0.30 release notes](https://ratatui.rs/highlights/v030/)). For an application binary, depend on `ratatui` `0.30` (with default `crossterm` + `layout-cache`) plus `crossterm` `0.29` with the `event-stream` feature for async event loops. `Ratatui` also provides `TestBackend` (`Error = Infallible` in `0.30`) for deterministic snapshot testing of TUI frames.

### 1.2 Multiline & Editor Input Widgets

| Crate | Latest Stable | Released | Recent Downloads | Ratatui `0.30` / `ratatui-core` `0.1` | Capabilities & Caveats | Primary Source |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`ratatui-textarea`** | `0.9.5` | 2026-11-28 | 1.02M | Yes (`ratatui-core ^0.1.1`) | Official Ratatui-org fork of `tui-textarea`. Multiline editing, Emacs keybindings, undo/redo, soft wrap (char/word), regex search, selection, yank, mouse scroll, backend-agnostic. | [crates.io](https://crates.io/crates/ratatui-textarea) / [GitHub](https://github.com/ratatui/ratatui-textarea) |
| **`tui-textarea`** | `0.7.0` | 2024-10-22 | 668k | **No** (pinned to `ratatui ^0.29`, `crossterm ^0.28`) | Original upstream by `rhysd`; unupdated since Oct 2024. **Avoid for new Ratatui `0.30` projects**—use `ratatui-textarea` instead. | [crates.io](https://crates.io/crates/tui-textarea) / [GitHub](https://github.com/rhysd/tui-textarea) |
| **`edtui`** | `0.11.11` | 2026-12-06 | 131k | Yes (`ratatui-core ^0.1`, `crossterm ^0.29`) | Vim-modal editor widget (Normal/Insert/Visual/Search), optional `syntect` highlighting, optional `arboard` clipboard, optional `$EDITOR` handoff (`edit` crate). | [crates.io](https://crates.io/crates/edtui) / [GitHub](https://github.com/preiter93/edtui) |
| **`tui-input`** | `0.15.6` | 2026-12-11 | 794k | Backend-agnostic state struct | Single-line input state machine (filter bars, search prompts, token inputs). Lightweight, zero widget lock-in. | [crates.io](https://crates.io/crates/tui-input) / [GitHub](https://github.com/sayanarijit/tui-input) |

**Recommendation:** Use **`ratatui-textarea`** for multiline prompt/steering input in interactive **Harness** sessions and **`tui-input`** for single-line filters/commands. If power-user Vim editing or `$EDITOR` handoff is desired later, `edtui` is drop-in compatible with `ratatui-core` `0.1`.

### 1.3 Markdown, Diff, and Code Highlighting Rendering

| Concern | Crate | Latest Stable | Released | Recent Downloads | License | Notes | Primary Source |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Markdown -> Ratatui `Text`** | **`tui-markdown`** | `0.3.15` | 2026-12-10 | 307k | MIT/Apache-2.0 | Converts Markdown directly to `ratatui_core::text::Text` using `pulldown-cmark ^0.13.5`. Default `highlight-code` feature integrates `syntect ^5` + `ansi-to-tui ^9`. Maintained by Ratatui maintainer Josh McKinney (`joshka`), though README still notes experimental PoC status—easy to wrap or replace if custom table/callout rendering is needed. | [crates.io](https://crates.io/crates/tui-markdown) / [GitHub](https://github.com/joshka/tui-markdown) |
| **Markdown parser (custom)** | **`pulldown-cmark`** | `0.13.6` | 2026-10-30 | 89.8M | MIT | Fast CommonMark + GFM (tables, task lists, strikethrough) pull parser; standard foundation if building a custom Ratatui renderer (e.g., collapsible tool cards, streaming partial markdown). | [crates.io](https://crates.io/crates/pulldown-cmark) / [GitHub](https://github.com/raphlinus/pulldown-cmark) |
| **Syntax highlighting (TextMate)** | **`syntect`** + **`two-face`** | `5.3.0` / `0.5.3+bat-0.27.0` | 2025-09-27 / 2026-11-28 | 22.6M / 14.8M | MIT / MIT-Apache-2.0 | `syntect` bundles Sublime Text grammars (can be pure-Rust via `regex-fancy` without Oniguruma C build). Default `syntect` grammars omit modern languages (TypeScript, TOML, Nix, Dockerfile); `two-face` adds `bat`'s extended syntax/theme sets pre-compiled. | [syntect](https://crates.io/crates/syntect) / [two-face](https://crates.io/crates/two-face) |
| **Syntax highlighting (AST)** | **`tree-sitter-highlight`** | `0.27.2` | 2026-11-07 | 1.0M | MIT | Accurate incremental AST highlighting, but requires compiling C/C++ grammar crates for each language you support (increases binary size and cross-compilation complexity). Prefer `syntect` + `two-face` for a standalone multi-language tool unless AST semantics are required. | [crates.io](https://crates.io/crates/tree-sitter-highlight) / [GitHub](https://github.com/tree-sitter/tree-sitter) |
| **Diff computation** | **`similar`** | `3.2.1` | 2026-10-24 | 88.0M | Apache-2.0 | Myers, Patience, and LCS algorithms; supports line-level diffs, **inline word/char diffs** (`iter_inline_changes`), and unified diff formatting. Ideal for TUI side-by-side or unified diff panes. | [crates.io](https://crates.io/crates/similar) / [GitHub](https://github.com/mitsuhiko/similar) |
| **Diff computation (fast histogram)** | **`imara-diff`** | `0.2.0` | 2025-06-14 | 7.1M | Apache-2.0 | Histogram/Myers diff engine used by `helix` and `gitoxide`; faster on massive files, lower-level API (no built-in inline word diff helper like `similar`). | [crates.io](https://crates.io/crates/imara-diff) / [GitHub](https://github.com/pascalkuthe/imara-diff) |
| **ANSI -> Ratatui `Text`** | **`ansi-to-tui`** | `9.0.0` | 2026-11-26 | 4.35M | MIT | Maintained under the `ratatui` org; useful when rendering pre-styled command/test output or `syntect` ANSI output inside Ratatui widgets. | [crates.io](https://crates.io/crates/ansi-to-tui) / [GitHub](https://github.com/ratatui/ansi-to-tui) |

### 1.4 Terminal Notifications & Desktop Notifications

For an operator watching long-running **Harness** sessions or an attention queue (e.g., `needs-info` / human approval / failure), notifications have **two complementary channels**:

#### A. Terminal Escape Sequences (works over SSH, Tailscale, and remote terminals)

| Protocol | Wire Format | Supported Terminals | Strengths & Caveats | Primary Source |
| :--- | :--- | :--- | :--- | :--- |
| **`OSC 99`** (Kitty protocol) | `\x1b]99;i=<id>:p=title:d=0;<title>\x1b\\` followed by `\x1b]99;i=<id>:p=body:u=<0\|1\|2>;<body>\x1b\\` | Kitty, Ghostty, Foot | Richest standard: title + body, chunking (`d=0/1`), base64 payload encoding (`e=1`), urgency (`u=0..2`), notification IDs for replacement/deduplication, capability query (`p=?`), and click-to-focus. | [Kitty Desktop Notifications Spec](https://sw.kovidgoyal.net/kitty/desktop-notifications/) |
| **`OSC 777`** (rxvt-unicode / VTE) | `\x1b]777;notify;<title>;<body>\x1b\\` (or `\x07`) | Ghostty, WezTerm, VTE-based (GNOME Terminal/Tilix), Foot, Windows Terminal (opt-in `compatibility.allowOSC777`) | Widely supported title + body format; **not** supported by iTerm2. Strip `;` and control chars from title/body. | [WezTerm Escape Sequences](https://wezterm.org/escape-sequences.html) / [Ghostty Docs](https://ghostty.org/docs/vt/osc/777) |
| **`OSC 9`** (iTerm2) | `\x1b]9;<message>\x07` (or `\x1b\\`) | iTerm2, Ghostty, WezTerm, Warp | Single-string message only. **Collision warning:** ConEmu/Windows Terminal use `OSC 9;4;...` for progress bars, so never emit messages starting with a numeric subcommand followed by `;` (e.g., `4;`). | [iTerm2 Proprietary Escape Codes](https://iterm2.com/documentation-escape-codes.html) / [Ghostty OSC 9](https://ghostty.org/docs/vt/osc/9) |
| **`BEL`** | `\x07` | Universal (ECMA-48 / VT100) | Universal lowest-common-denominator fallback; triggers dock bounce / tab badge / audible bell depending on user terminal settings. | [ECMA-48](https://www.ecma-international.org/publications-and-standards/standards/ecma-48/) |

**Multiplexer (`tmux`) passthrough:** When `TMUX` is set in the environment, `tmux` filters OSC sequences unless wrapped in a DCS passthrough envelope with every inner `ESC` (`\x1b`) doubled: `\x1bPtmux;\x1b\x1b]...\x1b\x1b\\\x1b\\`. On tmux 3.2+, the user must also enable `set -g allow-passthrough on` (or `all` for unfocused panes) ([tmux Wiki: Passthrough](https://github.com/tmux/tmux/wiki/FAQ#what-is-the-passthrough-escape-sequence-and-how-do-i-use-it)).

**Practical dispatch heuristic in the TUI:** Inspect `KITTY_WINDOW_ID` / `TERM` (`xterm-kitty`, `foot`) -> emit `OSC 99`; `TERM_PROGRAM=iTerm.app` -> emit `OSC 9`; `TERM_PROGRAM=WezTerm` or `ghostty` or `VTE_VERSION` -> emit `OSC 777`; fallback -> `BEL`. Make the preference configurable in user config (with `auto | osc99 | osc777 | osc9 | bel | none`).

#### B. Native Desktop Notifications (`notify-rust`)

| Crate | Latest Stable | Released | Recent Downloads | License | MSRV | Platform Implementation & Caveats | Primary Source |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`notify-rust`** | `4.19.0` | 2026-11-08 | 9.6M | MIT/Apache-2.0 | `1.89.0` | **Linux/BSD:** pure-Rust D-Bus via `zbus ^6` (feature `z-with-tokio` reuses Tokio runtime instead of spawning an async-io thread!). **macOS:** `mac-notification-sys ^0.6.15` (legacy `NSUserNotification`, works from unsigned CLI binaries, limited action buttons) plus experimental `preview-macos-un` (`mac-usernotifications ^0.3.1` using modern `UNUserNotificationCenter`, which macOS restricts to signed `.app` bundles). **Windows:** `tauri-winrt-notification ^0.8`. | [crates.io](https://crates.io/crates/notify-rust) / [docs.rs](https://docs.rs/notify-rust/4.19.0/notify_rust/) / [GitHub](https://github.com/hoodie/notify-rust) |
| **`user-notify`** | `0.4.2` | 2026-01-23 | 24k | **LGPL-3.0-or-later** | — | Cross-platform desktop notification wrapper; LGPL license and tiny adoption make `notify-rust` clearly preferable for MIT/Apache-2.0 tools. | [crates.io](https://crates.io/crates/user-notify) |

**Caveat for headless/SSH daemons:** Native desktop notifications only fire on the machine where the process runs (and fail or no-op in headless Docker/SSH sessions without D-Bus/WindowServer). Therefore, desktop alerts should be triggered by the **local TUI client** reacting to daemon events (or emitted via terminal OSC sequences), while the **daemon** handles server-side external channels (webhooks like ntfy/Slack/Discord) when no interactive client is attached.

### 1.5 Embedded PTY Fallback Crates

When a **Harness** supports structured protocols (e.g., ACP or JSON-lines stdout), structured Ratatui widgets give superior UX (searchable transcripts, collapsible tool calls, clean diffs). However, if a **Harness** requires raw interactive terminal emulation (fallback PTY mode):

| Crate | Latest Stable | Released | Recent Downloads | License | Role & Tradeoffs | Primary Source |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`portable-pty`** | `0.9.0` | 2025-02-11 | 21.8M | MIT | Cross-platform PTY allocation (Unix `openpty` + Windows ConPTY) extracted from WezTerm. Supports dynamic `resize(PtySize)` and spawning child commands. Note: reader/writer are blocking `std::io`—bridge via `tokio::task::spawn_blocking` or dedicated I/O threads. | [crates.io](https://crates.io/crates/portable-pty) / [GitHub](https://github.com/wezterm/wezterm) |
| **`vt100`** | `0.18.1` | 2026-10-19 | 14.4M | MIT | Lightweight headless VT100/ANSI parser maintaining a cell grid (`Screen` with scrollback, cursor position, foreground/background colors, attributes). Easy to render into a Ratatui `Buffer` (~80 lines of mapping code) and cheap to serialize over WebSocket or run inside the daemon. | [crates.io](https://crates.io/crates/vt100) / [GitHub](https://github.com/doy/vt100-rust) |
| **`tui-term`** | `0.3.4` | 2026-04-07 | 421k | MIT | Ready-made Ratatui `PseudoTerminal` widget targeting `ratatui-core ^0.1.0` and optional `portable-pty ^0.9.0` / `vt100 ^0.16.2`. Note README marks it active WIP and `vt100` dependency lags `0.18.1` by two minor versions—good for fast prototyping, easy to replace with a thin custom `vt100` renderer if needed. | [crates.io](https://crates.io/crates/tui-term) / [GitHub](https://github.com/a-kenji/tui-term) |
| **`alacritty_terminal`** | `0.26.0` | 2026-04-06 | 2.1M | Apache-2.0 | Full production terminal emulator core (used by Alacritty and Zed). Most complete VT/CSI/OSC/UTF-8 fidelity, but significantly heavier API surface (`Term<EventListener>`, `EventLoop`, `FairMutex`) than `vt100`. | [crates.io](https://crates.io/crates/alacritty_terminal) / [GitHub](https://github.com/alacritty/alacritty) |

**Architectural note:** In a daemon + remote-TUI topology, `portable-pty` runs **on the daemon** (next to the **Harness** process), streaming raw PTY bytes (or `vt100` snapshots/deltas) over the WebSocket session channel and accepting resize (`cols`, `rows`) + stdin keystroke frames from the attached TUI/Web client. Running `vt100` on the daemon also allows late-joining clients to immediately receive the current rendered screen buffer.

### 1.6 Local TUI Connecting Remotely to a Self-Hosted Daemon

| Transport Mode | How It Works | Auth & TLS | Best Fit |
| :--- | :--- | :--- | :--- |
| **Local Unix Domain Socket (UDS)** | Daemon listens on `$XDG_RUNTIME_DIR/agent-workflows.sock` (mode `0600`). `axum::serve` natively implements `Listener` for `tokio::net::UnixListener` ([docs.rs](https://docs.rs/axum/0.8.9/axum/serve/trait.Listener.html)). | OS filesystem permissions (`0600`), no TLS needed. | Same-machine local TUI & CLI (zero open TCP ports). |
| **Tailscale Serve (`https://` + `wss://`)** | Daemon binds strictly to `127.0.0.1:<port>`; `tailscale serve` terminates TLS with automatic Let's Encrypt certs and proxies HTTP/WebSockets across the tailnet ([Tailscale Serve docs](https://tailscale.com/kb/1312/serve)). | Tailscale injects verified `Tailscale-User-Login` / `Tailscale-User-Name` headers (stripping any spoofed client headers) during the initial HTTP/WS handshake **provided the daemon binds only to loopback** ([Tailscale identity headers](https://tailscale.com/kb/1312/serve#identity-headers)); optionally pair with Bearer token. | Zero-config remote TUI + Web UI for personal or small-team self-hosted Docker daemon. |
| **SSH Local Port Forward (`ssh -L`)** | `ssh -N -L 127.0.0.1:7420:127.0.0.1:7420 host` (or UDS forward `ssh -L local.sock:/run/daemon.sock`). | SSH handles transport encryption & host auth; daemon still enforces Bearer token (or local UDS permissions). | Developers without Tailscale or connecting to locked-down VMs. |
| **Direct HTTPS/WSS (`rustls`)** | Daemon behind Caddy/Nginx/Traefik (or direct `rustls` `0.23`) over public/VPN network. | `Authorization: Bearer <opaque-token>` on HTTP requests and WebSocket `Upgrade` request (`tokio-tungstenite` `0.30` with `rustls-tls-webpki-roots` / `native-roots`). | Shared-team self-hosted Docker deployments with custom domain. |

**Resilient TUI <-> Daemon Streaming Pattern:**
1. **Decoupled Tokio loop:** Run `crossterm::event::EventStream` (terminal input), render ticks (e.g., 30–60 fps coalesced on dirty state), and the WebSocket client (`tokio-tungstenite` `0.30`) in a `tokio::select!` loop or separate network actor communicating over bounded `tokio::sync::mpsc` channels so network stalls never freeze terminal rendering or `Ctrl+C` exit.
2. **Snapshot + Monotonic Event Cursor (`seq`):** Every daemon state mutation increments a monotonic sequence number and publishes an event onto a bounded `tokio::sync::broadcast` channel (and optionally persists recent events in SQLite). On connect/reconnect, the TUI sends `last_seen_seq`:
   - If the daemon's ring buffer still holds `(last_seen_seq..=head]`, it replays missed deltas seamlessly.
   - If the client lagged (`RecvError::Lagged`) or was disconnected too long, the daemon sends a fresh full `Snapshot` frame + current `seq`, eliminating drift.
3. **Reconnect & Liveness:** Client uses WebSocket `Ping`/`Pong` heartbeats (e.g., 15s interval, 30s timeout) and reconnects with capped exponential backoff + jitter (e.g., 250ms -> 30s), showing a non-blocking connection banner in the TUI status bar while preserving unsent composer text.

---

## 2. Headless Rust Daemon & Client Protocol

### 2.1 Async Runtime, Server Framework & Client Protocol

`tokio` (`1.54.2`, MSRV `1.85`, MIT; [crates.io](https://crates.io/crates/tokio)) + **`axum`** (`0.8.9`, MSRV `1.80`, MIT; [crates.io](https://crates.io/crates/axum)) is the dominant production stack for Rust HTTP/WebSocket daemons. Axum builds directly on `tower` middleware (`tower-http` `0.7.1`) and `hyper`, natively supports `TcpListener` and `UnixListener` via `axum::serve::Listener` ([docs.rs](https://docs.rs/axum/0.8.9/axum/serve/trait.Listener.html)), and includes first-class WebSocket extraction (`axum::extract::ws` backed by `tokio-tungstenite` `0.30`; [docs.rs](https://docs.rs/axum/0.8.9/axum/extract/ws/index.html)) and Server-Sent Events (`axum::response::Sse`).

#### Client Protocol Comparison

| Option | Crates & Versions | Browser Web UI Support | Bidirectional Streaming (Interactive Harness/PTY) | Proxy / Tailscale / Firewall Compatibility | Codegen / Schema Ergonomics | Verdict |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Axum REST + WebSocket (typed JSON envelopes)** | `axum` `0.8.9`, `tokio-tungstenite` `0.30.0`, `serde_json` | Native (`fetch` + `WebSocket`) | Native (full-duplex text + binary frames) | Excellent (standard HTTP/1.1 Upgrade & HTTP/2) | Strong via `utoipa-axum` (OpenAPI) + `ts-rs` (TS unions) | **Recommended.** One protocol & port serves local TUI, remote TUI, CLI, Web UI, webhooks, and OIDC callbacks. |
| **gRPC (`tonic`)** | `tonic` `0.14.10`, `tonic-web` `0.14.10` ([crates.io](https://crates.io/crates/tonic)) | Requires `tonic-web` translation layer; browsers cannot do native HTTP/2 bidirectional gRPC streams without WebSocket/gRPC-Web workarounds | Native for Rust TUI; **limited in browsers** (gRPC-Web lacks true client-streaming) | Moderate (requires HTTP/2 end-to-end; some proxies/tunnels break trailers) | Excellent (`.proto` -> Rust + TS) | Strong for pure service-to-service RPC, but adds protobuf build tooling (`protoc`) and friction for browser bidirectional streams. |
| **JSON-RPC 2.0 (`jsonrpsee`)** | `jsonrpsee` `0.26.2` ([crates.io](https://crates.io/crates/jsonrpsee)) | Native over WS/HTTP | Supported via pub/sub subscriptions + RPC calls | Good | Procedural macro RPC traits (`#[rpc]`); weaker OpenAPI/REST tooling | Viable, especially if mirroring ACP's JSON-RPC 2.0 wire style, but awkward for non-RPC HTTP concerns (webhooks, OIDC redirects, cookie login, SPA serving) — you'd still need Axum alongside or underneath it. |
| **`tarpc`** | `tarpc` `0.38.0` ([crates.io](https://crates.io/crates/tarpc)) | **None** (Rust-to-Rust only) | Request/response RPC only (no native stream multiplexing) | Raw TCP/UDS framing | Rust trait macros only | **Not recommended**—locks out Web UI and non-Rust integrations. |
| **SSE + HTTP POST** | `axum::response::Sse` | Native (`EventSource`) | Half-duplex (server->client stream; client sends separate POSTs) | Excellent (pure HTTP) | Strong (`utoipa-axum`) | Clean for read-heavy dashboards, but higher per-keystroke latency and overhead for interactive **Harness** steering/PTY stdin compared to WebSocket. |

**Recommended hybrid shape on Axum:**
- **REST JSON endpoints (`/api/v1/...`)** for request/response commands, paginated history queries, config CRUD, webhook receivers (`/webhooks/github`, `/webhooks/linear`), health checks, and auth flows (`/auth/login`, `/auth/oidc/...`).
- **Single multiplexed WebSocket (`/api/v1/ws`)** using a versioned tagged JSON envelope (`#[serde(tag = "type", content = "data")]`) for live event subscriptions (runs, attention queue, **Harness** output chunks, interactive user prompts/approvals, and optional binary PTY frames).

#### Typed Schema, OpenAPI & TypeScript Codegen

| Crate | Latest Stable | Released | Recent Downloads | License | Strengths & Fit | Primary Source |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`utoipa`** + **`utoipa-axum`** | `6.0.0` / `0.3.0` | 2026-09-22 | 28.6M / 6.7M | MIT/Apache-2.0 | Compile-time OpenAPI 3.1 generation directly from `axum` `0.8` handlers via `OpenApiRouter` and `#[utoipa::path]`. Pairs with `openapi-typescript` + `openapi-fetch` in Vite/React for end-to-end typed REST calls. | [utoipa](https://crates.io/crates/utoipa) / [utoipa-axum docs.rs](https://docs.rs/utoipa-axum/0.3.0/utoipa_axum/) |
| **`ts-rs`** | `12.0.1` | 2026-01-31 | 13.6M | MIT | `#[derive(TS)]` exports exact TypeScript definitions (including serde-tagged discriminated union enums!) via `cargo test`. Essential for **WebSocket message envelopes** (which OpenAPI 3.1 does not model well). | [crates.io](https://crates.io/crates/ts-rs) / [docs.rs](https://docs.rs/ts-rs/12.0.1/ts_rs/) |
| **`schemars`** | `1.2.3` | 2026-10-12 | 304M | MIT | Generates JSON Schema from Rust structs—also valuable for validating/documenting `agent-workflows` TOML config schemas (`taplo` editor autocomplete!). | [crates.io](https://crates.io/crates/schemars) / [GitHub](https://github.com/GREsau/schemars) |
| **`specta`** | `1.0.5` (`2.0.0-rc.29`) | 2023-07-17 (RC: 2026-12-08) | 5.9M | MIT | Powers `tauri-specta` / `rspc`; v2 has been in release candidates for a long cycle. Prefer stable `ts-rs` `12` + `utoipa-axum` `0.3`. | [crates.io](https://crates.io/crates/specta) / [GitHub](https://github.com/specta-rs/specta) |

### 2.2 Embedded SQLite Persistence (`sqlx` vs. `rusqlite`)

| Crate | Latest Stable | Released | Recent Downloads | License | MSRV | Async & Migration Story | Primary Source |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`sqlx`** (`sqlite` feature) | `0.9.1` | 2026-11-18 | 70.5M | MIT/Apache-2.0 | **`1.94.0`** | Native Tokio async wrapper over bundled SQLite (`sqlite-bundled` + `sqlite-unlock-notify` included in `sqlite` feature). Built-in `sqlx::migrate!()` macro, optional compile-time SQL checking (`query!`, offline `.sqlx/` cache for CI without a live DB), and first-party `tower-sessions-sqlx-store` `0.16.0` + `apalis-sqlite` `1.2.0` compatibility. | [crates.io](https://crates.io/crates/sqlx) / [GitHub](https://github.com/launchbadge/sqlx) |
| **`rusqlite`** (`bundled` feature) | `0.44.0` | 2026-12-10 | 81.0M | MIT | `1.89.0` | Thin, synchronous C-FFI wrapper over bundled SQLite; lowest overhead, full access to SQLite C features (custom functions, hooks, backup API, `SQLCipher`). Bridge into Tokio via dedicated writer thread (`tokio::sync::mpsc` + `oneshot`), `tokio-rusqlite` (`0.10.0`, [crates.io](https://crates.io/crates/tokio-rusqlite)), or `deadpool-sqlite` (`0.15.0`, [crates.io](https://crates.io/crates/deadpool-sqlite)). Migrations via **`rusqlite_migration`** (`2.9.0`, uses `PRAGMA user_version`, [crates.io](https://crates.io/crates/rusqlite_migration)) or `refinery` (`0.10.0`). | [crates.io](https://crates.io/crates/rusqlite) / [GitHub](https://github.com/rusqlite/rusqlite) |
| **`libsql`** | `0.10.0` | 2026-10-13 | 878k | MIT | — | Turso's SQLite fork with remote replication/HTTP mode. Adds complexity unnecessary for a local/single-runner daemon; stick to standard upstream SQLite. | [crates.io](https://crates.io/crates/libsql) / [GitHub](https://github.com/tursodatabase/libsql) |

#### Mandatory SQLite Daemon Concurrency Pattern (Applies to Both Crates)

SQLite allows **concurrent readers with only one writer at a time**, even in WAL mode ([SQLite WAL docs](https://www.sqlite.org/wal.html)). Misconfiguring a pooled async client against SQLite causes spurious `SQLITE_BUSY` / `SQLITE_BUSY_SNAPSHOT` failures:

1. **Startup PRAGMAs on every connection:**
   - `PRAGMA journal_mode = WAL;` (concurrent readers + non-blocking writes)
   - `PRAGMA synchronous = NORMAL;` (safe against app crashes in WAL mode with dramatically faster commits; [SQLite WAL docs](https://www.sqlite.org/wal.html#performance_considerations))
   - `PRAGMA foreign_keys = ON;` (off by default per SQLite connection!)
   - `PRAGMA busy_timeout = 5000;` (milliseconds to wait on lock contention)
2. **Use `BEGIN IMMEDIATE` for write transactions:** Default `DEFERRED` transactions that start with a `SELECT` and upgrade to `INSERT`/`UPDATE` can fail immediately with `SQLITE_BUSY_SNAPSHOT` without honoring `busy_timeout` ([SQLite Transactions docs](https://www.sqlite.org/lang_transaction.html)). Both `sqlx` (`pool.begin_with("BEGIN IMMEDIATE")` / `conn.begin_immediate()`) and `rusqlite` (`TransactionBehavior::Immediate`) support this directly.
3. **Segregate writes from reads:**
   - With **`sqlx`**: Maintain a `write_pool` with `max_connections(1)` (serializing writes cleanly in Rust async space with zero lock thrashing) and a `read_pool` with `read_only(true)` and e.g. `max_connections(4–8)`.
   - With **`rusqlite`**: Own one write `Connection` on a single dedicated OS thread receiving typed commands over `tokio::sync::mpsc`, plus a `deadpool-sqlite` / `r2d2_sqlite` read-only pool.

**Tradeoff summary:** Choose **`sqlx` `0.9`** if you expect to enable the optional Web UI with `tower-sessions-sqlx-store` `0.16` (note `tower-sessions-rusqlite-store` `0.15` lags behind `rusqlite` `0.44` and has ~2k recent downloads) and want built-in migrations + compile-time query checks—accepting `sqlx` `0.9`'s newer MSRV (`1.94.0`). Choose **`rusqlite` `0.44` + `rusqlite_migration`** if you prioritize minimal compile times, deterministic single-writer actor control, lower MSRV (`1.89.0`), and don't mind writing a ~60-line `SessionStore` impl for `tower-sessions-core` if a Web UI is added later.

### 2.3 Background Jobs, Schedulers, Polling & Webhook Receivers

#### Structured Concurrency & Durable Workflow Queue

| Mechanism / Crate | Latest Stable | License | Fit for `agent-workflows` Daemon | Primary Source |
| :--- | :--- | :--- | :--- | :--- |
| **`tokio-util`** (`CancellationToken`, `TaskTracker`) + `tokio::sync::Semaphore` + `tokio::time::interval` | `0.7.20` | MIT | **Core building block.** Clean graceful shutdown (`SIGTERM`/`SIGINT`), bounded **Harness** concurrency (`Semaphore`), and drift-safe tracker polling (`MissedTickBehavior::Skip`). | [crates.io](https://crates.io/crates/tokio-util) / [Tokio graceful shutdown](https://tokio.rs/tokio/topics/shutdown) |
| **Custom SQLite durable job table** (`UPDATE ... RETURNING` atomic lease) | — | — | **Recommended for workflow runs & pollers.** SQLite 3.35+ supports `RETURNING` so workers atomically claim due jobs (`WHERE state = 'queued' AND run_at <= ?`) with a lease timeout (`lease_expires_at`), crash recovery on daemon restart, attempt budgets, and transactional coupling with run/session state in the same DB transaction. | [SQLite RETURNING docs](https://www.sqlite.org/lang_returning.html) |
| **`apalis`** + **`apalis-sqlite`** | `1.3.0` / `1.2.0` | MIT/Apache-2.0 | SQLite-backed worker queue with Tower middleware (`Retry`, `Timeout`, `ConcurrencyLimit`), aligned on `sqlx ^0.9.0`. Useful if you want off-the-shelf background jobs, though custom workflow state machines (attempt budgets, human-in-the-loop pauses, cancellation) are often clearer as first-class SQLite tables. | [apalis](https://crates.io/crates/apalis) / [apalis-sqlite](https://crates.io/crates/apalis-sqlite) |
| **`tokio-cron-scheduler`** | `0.15.1` | MIT/Apache-2.0 | Cron-expression scheduler on Tokio. Only needed if user-facing cron schedules (e.g., nightly retros) are required; simple polling intervals need only `tokio::time::interval` + jitter. | [crates.io](https://crates.io/crates/tokio-cron-scheduler) |

#### Webhook Receiver Pattern in Axum

Both GitHub Issues/PRs and Linear deliver webhooks signed with HMAC-SHA256 over the **raw unparsed HTTP body**:
- **GitHub:** Header `X-Hub-Signature-256: sha256=<hex>`, delivery ID `X-GitHub-Delivery`, event `X-GitHub-Event` ([GitHub Webhooks Validation Docs](https://docs.github.com/en/webhooks/using-webhooks/validating-webhook-deliveries)).
- **Linear:** Header `Linear-Signature: <hex>`, delivery ID `Linear-Delivery`, event `Linear-Event`, timestamp `Linear-Timestamp` (validate freshness window, e.g., ±60s, against replay attacks) ([Linear Webhooks Docs](https://linear.app/developers/webhooks)).

**Axum implementation blueprint:**
1. Extract `headers: HeaderMap` and `body: axum::body::Bytes` (with `DefaultBodyLimit::max(...)`, e.g., 2–5 MiB)—**never** deserialize `Json<T>` before signature verification.
2. Compute HMAC-SHA256 using **`hmac`** (`0.13.0`, [crates.io](https://crates.io/crates/hmac)) + **`sha2`** (`0.11.3`, [crates.io](https://crates.io/crates/sha2)) and verify in constant time via `Mac::verify_slice` (backed by **`subtle`** `2.6.1`, [crates.io](https://crates.io/crates/subtle)).
3. Insert `(provider, delivery_id)` into a SQLite deduplication table with `UNIQUE` constraint (idempotent replay handling), enqueue a lightweight wake/reconcile event, and return `202 Accepted` immediately so upstream webhook timeouts (10s on GitHub) never fire.
4. Keep **periodic polling as a reconciliation safety net** (at a slower cadence when webhooks are configured) so missed deliveries during daemon downtime self-heal automatically.

### 2.4 Configuration Read/Write Preserving Comments & Formatting

Because the TUI/Web UI and CLI may update user/project settings (e.g., active **Route**, concurrency limits, notification prefs) while humans keep comments and structure in config files, **lossless round-trip editing** matters:

| Format & Crate | Latest Stable | Released | Recent Downloads | License | Lossless Comment/Formatting Preservation | Primary Source |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **TOML: `toml_edit`** (+ `toml` `1.2.3`) | `0.25.21+spec-1.1.0` | 2026-11-25 | 346M | MIT/Apache-2.0 | **Gold standard.** Used by `cargo` itself (`cargo add`, `cargo remove`). `DocumentMut` preserves every comment, blank line, quote style, and key ordering on round-trip ([docs.rs](https://docs.rs/toml_edit/0.25.21+spec-1.1.0/toml_edit/)). Supports TOML 1.1.0. | [crates.io](https://crates.io/crates/toml_edit) / [GitHub](https://github.com/toml-rs/toml) |
| **YAML: `yaml-edit`** | `0.3.6` | 2026-10-31 | 410k | Apache-2.0 | Rowan-based lossless CST parser/editor for YAML; actively developed, preserves whitespace/comments, but ~850× smaller adoption than `toml_edit` and still `0.3.x` (edge cases around YAML anchors, block scalars, and multi-doc streams). | [crates.io](https://crates.io/crates/yaml-edit) / [GitHub](https://github.com/jelmer/yaml-edit) |
| **YAML: `serde-saphyr` / `saphyr`** | `3.0.0` / `0.4.1` | 2026-12-06 / 2026-11-25 | 23.6M / 2.1M | MIT/Apache-2.0 | Pure-Rust YAML 1.2 successor stack for Serde deserialization (and `yaml-rust2` `0.13.2`). **Not comment-preserving** on write. | [serde-saphyr](https://crates.io/crates/serde-saphyr) / [saphyr](https://crates.io/crates/saphyr) |
| **YAML: `serde_yaml` & `serde_yml`** | `0.9.34+deprecated` / `0.0.13` | 2024-03-25 / 2026-05-27 | — | — | **Both deprecated/unmaintained.** `serde_yaml` was archived by dtolnay in March 2024; `serde_yml` explicitly marks itself deprecated and unmaintained on crates.io. Do not adopt either. | [serde_yaml](https://crates.io/crates/serde_yaml) / [serde_yml](https://crates.io/crates/serde_yml) |

**Recommendation:** Standardize new standalone `agent-workflows` configuration on **TOML** (`toml` for typed read deserialization + `toml_edit` for in-place comment-preserving writes + `schemars` for optional JSON Schema IDE validation). Only pull in `serde-saphyr` if reading legacy/external YAML files (such as GitHub Actions workflows).

---

## 3. Optional Embedded React + Tailwind + shadcn/ui Web UI & Auth

### 3.1 Serving a Vite/React + Tailwind + shadcn/ui SPA from Axum

| Crate | Latest Stable | Released | Recent Downloads | License | Behavior & Tradeoffs | Primary Source |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`rust-embed`** | `8.14.0` | 2026-11-11 | 25.0M | MIT | **Recommended.** By default, reads from disk in debug builds (fast iteration) and embeds into the binary in release builds (or in debug when `debug-embed` feature is enabled). Built-in SHA-256 `Metadata` for `ETag`, optional `compression` (`include-flate`) and `mime-guess` features. | [crates.io](https://crates.io/crates/rust-embed) / [docs.rs](https://docs.rs/rust-embed/8.14.0/rust_embed/) |
| **`include_dir`** | `0.7.4` | 2024-06-17 | 25.5M | MIT | Always embeds at compile time (no debug disk reload, no built-in SHA-256 hash/ETag metadata); less ergonomic for SPA development. | [crates.io](https://crates.io/crates/include_dir) / [GitHub](https://github.com/Michael-F-Bryan/include_dir) |
| **`tower-http`** (`ServeDir` + `CompressionLayer`) | `0.7.1` | 2026-08-31 | 272.7M | MIT | Best paired with `rust-embed` for `CompressionLayer` (gzip/brotli), `TraceLayer`, and `CorsLayer`; `ServeDir` alone requires shipping a separate `dist/` folder alongside the binary. | [crates.io](https://crates.io/crates/tower-http) / [GitHub](https://github.com/tower-rs/tower-http) |
| **`axum-embed`** | `0.1.0` | 2023-12-17 | 147k | MIT | Unmaintained since Dec 2023; a custom ~40-line Axum fallback handler over `rust-embed` + `mime_guess` (`2.0.5`) is trivial and gives exact control over `Cache-Control` and `ETag`. | [crates.io](https://crates.io/crates/axum-embed) |

#### Production Axum + Vite SPA Architecture
1. **Cargo feature gate (`--features web-ui`):** Compile `rust-embed` only behind `#[cfg(feature = "web-ui")]` so `cargo build` / TUI-only / GitHub Actions builds have **zero Node.js/Vite build dependency** and smaller binaries.
2. **Dev ergonomics:** Run `vite` dev server (HMR for React/Tailwind/shadcn) with `server.proxy` forwarding `/api` and `/auth` (with `ws: true` on `/api/v1/ws`) to the local Axum daemon. No rebuild of Rust is needed while editing UI components.
3. **Release routing & caching:**
   - Mount `/api/*`, `/auth/*`, and `/webhooks/*` routers **first** (with a dedicated JSON `404` fallback on `/api/*` so typos under `/api/` never return HTML!).
   - Mount the SPA fallback on the root router: look up `Assets::get(path)`; if found, serve with `mime_guess::from_path(path)` and `ETag` from `file.metadata.sha256_hash()`.
   - **Cache headers:** Serve Vite's content-hashed `/assets/*` files with `Cache-Control: public, max-age=31536000, immutable`; serve `index.html` with `Cache-Control: no-cache` so upgrades take effect immediately.
   - **SPA fallback rule:** For unmatched `GET` requests where the last path segment has no file extension (e.g., `/runs/42`), return `index.html` (`200 OK`); for missing files with extensions (e.g., `/assets/old.js`), return `404 Not Found`.

### 3.2 Local Email/Password Authentication

| Layer | Crate | Latest Stable | Released | Recent Downloads | License | Security & Integration Details | Primary Source |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Password hashing** | **`argon2`** (`0.6.0`) + **`password-hash`** (`0.6.1`) (or **`password-auth`** `2.0.0`) | `0.6.0` / `0.6.1` | 2026-08-27 / 2026-04-08 | 39.5M / 57.8M | MIT/Apache-2.0 | Pure-Rust Argon2id (OWASP & [RFC 9106](https://datatracker.ietf.org/doc/html/rfc9106) recommended default), PHC string encoding (`$argon2id$v=19$...`) with embedded random salt & params. **Always run hashing/verification inside `tokio::task::spawn_blocking`** so CPU/memory-hard work does not starve Tokio async worker threads. | [argon2](https://crates.io/crates/argon2) / [RustCrypto/password-hashes](https://github.com/RustCrypto/password-hashes) |
| **Session middleware** | **`tower-sessions`** | `0.15.0` | 2026-02-01 | 1.73M | MIT | Tower/Axum session middleware supporting `HttpOnly`, `SameSite=Lax`, `Secure`, sliding inactivity expiry, and `session.cycle_id()` on login to prevent session fixation. | [crates.io](https://crates.io/crates/tower-sessions) / [GitHub](https://github.com/maxcountryman/tower-sessions) |
| **SQLite session store** | **`tower-sessions-sqlx-store`** | `0.16.0` | 2026-11-11 | 250k | MIT | First-party `sqlx ^0.9.0` SQLite store (`SqliteStore::new(pool)` + `migrate()`), persisting sessions across daemon restarts. (Community `tower-sessions-rusqlite-store` `0.15.0` pins older `rusqlite ^0.40.2` and has only ~2k recent downloads.) | [crates.io](https://crates.io/crates/tower-sessions-sqlx-store) / [GitHub](https://github.com/maxcountryman/tower-sessions-stores) |
| **Axum auth extractor** | **`axum-login`** | `0.19.0` | 2026-11-21 | 794k | MIT | Maintained by the `tower-sessions` author; aligns directly with `axum ^0.8.1` and `tower-sessions ^0.15.0`. Provides `AuthnBackend` trait, `AuthSession` extractor, and `login_required!` middleware. | [crates.io](https://crates.io/crates/axum-login) / [GitHub](https://github.com/maxcountryman/axum-login) |
| **Alternative: Stateless JWT** | **`jsonwebtoken`** | `12.0.0` | 2026-11-13 | 89.3M | MIT | Good for short-lived bearer tokens, but **worse than server-side sessions for a self-hosted Web UI** because immediate logout/revocation requires a DB blocklist anyway. Better split: **cookie sessions (`tower-sessions`) for Web UI**, **opaque random Bearer tokens (stored as SHA-256 hashes in SQLite) for TUI/CLI**. | [crates.io](https://crates.io/crates/jsonwebtoken) / [GitHub](https://github.com/Keats/jsonwebtoken) |

**CSRF protection for cookie sessions:** Because browsers automatically attach session cookies on cross-site requests, enforce: (1) `SameSite=Lax` + `HttpOnly` + `Secure` (over HTTPS), (2) JSON-only `Content-Type: application/json` on mutating endpoints, and (3) a lightweight Tower middleware checking `Sec-Fetch-Site` (`same-origin` / `none`) or matching `Origin` header on all non-`GET`/`HEAD` cookie-authenticated requests (and validating `Origin` on WebSocket upgrades!).

### 3.3 OIDC Authentication

| Crate | Latest Stable | Released | Recent Downloads | License | MSRV | Capabilities & Notes | Primary Source |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`openidconnect`** | `4.1.0` | 2026-10-31 | 7.0M | MIT | `1.88` | Standard Rust OIDC relying-party crate (wraps `oauth2 ^5.0.0`, defaults to `reqwest` + `rustls-tls`). Uses v4 compile-time typestate endpoints, supports OIDC Discovery (`/.well-known/openid-configuration`), Authorization Code + PKCE ([RFC 7636](https://datatracker.ietf.org/doc/html/rfc7636)), JWKS signature verification (RS256/ES256/EdDSA), and `CsrfToken` + `Nonce` validation. | [crates.io](https://crates.io/crates/openidconnect) / [docs.rs](https://docs.rs/openidconnect/4.1.0/openidconnect/) / [GitHub](https://github.com/ramosbugs/openidconnect-rs) |
| **`oauth2`** | `5.0.0` | 2025-01-21 | 22.4M | MIT/Apache-2.0 | `1.65` | Underlying OAuth 2.0 library re-exported/used by `openidconnect` `4.1` (also useful if adding non-OIDC GitHub OAuth login). | [crates.io](https://crates.io/crates/oauth2) / [GitHub](https://github.com/ramosbugs/oauth2-rs) |

**OIDC Flow & Account Mapping for Single-Operator / Small-Team Self-Hosting:**
1. **`GET /auth/oidc/login`:** Generate `PkceCodeChallenge` (S256), `CsrfToken` (state), and `Nonce`; persist `(state, pkce_verifier, nonce)` in the short-lived `tower-sessions` session; redirect to provider `authorize_url`.
2. **`GET /auth/oidc/callback`:** Verify returned `state` against session (constant-time), exchange `code` + `pkce_verifier` via `client.exchange_code(...)`, verify ID token signature + `issuer` + `audience` + `nonce` via `id_token.claims(&client.id_token_verifier(), &nonce)`.
3. **Identity keying & access control:** Key external identities on the immutable `(issuer, sub)` pair—never blindly trust mutable `email` claims for auto-linking unless `email_verified == true` and explicitly configured. Enforce an **explicit operator allowlist** (configured emails/domains or pre-created invite records in SQLite) so misconfigured public IdPs (e.g., Google) cannot accidentally grant access to arbitrary accounts.
4. **Tailscale shortcut:** For solo/small-team users behind `tailscale serve`, trusting `Tailscale-User-Login` (strictly when bound to `127.0.0.1` and opted-in via config) can coexist as a third auth mode alongside local password and OIDC.

### 3.4 Tradeoffs: Embedded Web UI vs. TUI-Only

| Dimension | TUI-Only (`ratatui` + daemon) | Daemon + TUI + Optional Embedded Web UI (`--features web-ui`) |
| :--- | :--- | :--- |
| **Build & CI toolchain** | Pure Rust (`cargo build` only); fast CI, trivial cross-compilation (`cargo-dist` / Homebrew / static Linux). | Dual toolchain (Rust + Node.js/pnpm + Vite + Tailwind + shadcn/ui); requires multi-stage Docker builds and CI asset build step (mitigated by gating behind `--features web-ui` so TUI-only builds stay pure Rust). |
| **Binary size** | Small (~10–25 MB release binary). | Adds ~0.5–3 MB gzipped static assets (`rust-embed` + `compression`)—negligible compared to Rust/SQLite/TLS binaries. |
| **Security & ops surface** | Minimal: local UDS (`0600`) or SSH/Tailscale + opaque Bearer token. No cookies, no CSRF, no browser XSS surface, no password-reset flows, no OIDC callback URLs. | Significant: cookie sessions, CSRF/Origin checks, CSP headers, Argon2 password lifecycle (initial admin bootstrap, password reset CLI command), OIDC secrets & redirect URI management, HTTPS termination. |
| **Maintenance cost** | Single UI codebase (Rust) sharing exact domain structs with the daemon. | Two UI codebases (Ratatui Rust + React TypeScript) requiring synchronized schema evolution (mitigated—but not eliminated—by `utoipa-axum` + `ts-rs` codegen). |
| **Operator UX & reach** | Fast keyboard-driven workflow, works seamlessly over SSH/tmux, zero browser context switching. Hard to check from a phone/tablet or share read-only run status with a non-terminal teammate. | Richer visual diffs, clickable Markdown/links, mobile/tablet notifications & review over Tailscale, lower onboarding friction for small teams on a shared Docker runner. |

**Architectural takeaway for the Wayfinder spec:** Designing the headless daemon around **Axum REST + typed WebSocket** from day one keeps the **v1 vs. v2 UI boundary clean and reversible**. A TUI-first v1 pays zero Node/auth/frontend tax while establishing the exact HTTP/WS protocol, SQLite schema, and auth middleware seam (`tower`) that an optional `--features web-ui` embedded React + Tailwind + shadcn/ui SPA can plug into cleanly without re-architecting the daemon.

<p align="center">
  <img src="assets/icon/well.svg" width="96" height="96" alt="The abyss mark: six nested squares descending to a dark centre">
</p>

<h1 align="center">abyss</h1>

<p align="center">Look in. Nothing looks back.</p>

A small, auditable Telegram client for macOS, written in Rust with
[GPUI](https://www.gpui.rs/) and [grammers](https://github.com/Lonami/grammers).

## Threat model

abyss reduces the client-side attack surface: less code parses what
strangers send you, and there are no secret chats, calls, stickers, browser
or Mini Apps. It does not protect your chats from Telegram itself; cloud
chats are still readable by Telegram's servers.

## Install

Requires macOS 13 (Ventura) or newer. Prebuilt releases target Apple Silicon
(`arm64`); on Intel Macs, build from source below.

### Option 1: Install script (recommended)

Downloads the latest release, verifies its SHA-256 checksum and code signature,
and installs `abyss.app` into `/Applications`:

```sh
curl -fsSL https://raw.githubusercontent.com/tac0turtle/abyss/main/scripts/install.sh | bash
```

### Option 2: Homebrew

```sh
brew tap tac0turtle/abyss https://github.com/tac0turtle/abyss
brew install --cask --no-quarantine abyss
```

### Option 3: DMG download

Download `abyss-*-macos-arm64.dmg` from
[GitHub Releases](https://github.com/tac0turtle/abyss/releases), open it, and
drag `abyss.app` into `Applications`.

> **Signing note:** Prereleases are ad-hoc signed and not yet notarized with an
> Apple Developer ID. If you download the DMG in a browser, macOS Gatekeeper
> quarantines it; clear the quarantine attribute before opening:
>
> ```sh
> xattr -dr com.apple.quarantine /Applications/abyss.app
> ```

### First sign-in

Follow [Connecting abyss to Telegram](docs/connecting.md). You need your own
`api_id` and `api_hash` from my.telegram.org; the guide walks through it.

## Build from source & development

Build and install `/Applications/abyss.app` locally (Apple Silicon or Intel):

```sh
scripts/install.sh --from-source
```

Or build the bundle without installing:

```sh
scripts/bundle.sh --debug
open target/bundle/debug/abyss.app
```

Run against the built-in demo backend (no network, no account):

```sh
cargo dev                   # demo account; the login code is 12345
cargo dev -- --onboarding   # demo, starting from the credential screens
```

The bundle runs in the App Sandbox, so its files (the message cache, theme,
colourway and preferences) live in the container,
`~/Library/Containers/dev.abyss/Data/Library/Application Support/dev.abyss`.
`cargo dev` and `cargo run` start a bare binary that is not sandboxed and
keep theirs in `~/Library/Application Support/dev.abyss`. The bundle and
bare binary keep separate sessions, caches and Keychain items. Sign in
separately in each installation you use.

What is done, what is next and what is still undecided: [roadmap](docs/roadmap.md).

## License

Apache-2.0. See [LICENSE](LICENSE).

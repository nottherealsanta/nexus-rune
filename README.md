# nexus-rune

The Rune client for Nexus: one Rust UI, built on [Rune](https://github.com/anomalyco/rune), for the browser
(wasm), a native macOS window and iOS, with a phone layout and an installable PWA.

## Part of Nexus

`nexus-rune` is the Rune client of Nexus Core's HTTP API. It is one component of Nexus, composed by
[Nexus Prime](https://github.com/nottherealsanta/nexus), which includes it as a git submodule at `nexus-rune/`
and launches it through `scripts/nexus` (`nexus web|macos|pwa|ios`). It builds standalone against the
published component repos ([nexus-interface](https://github.com/nottherealsanta/nexus-interface),
[nexus-vt](https://github.com/nottherealsanta/nexus-vt),
[nexus-annotate](https://github.com/nottherealsanta/nexus-annotate),
[nexus-recorder-spool](https://github.com/nottherealsanta/nexus-recorder-spool)), pinned by git rev.

It needs a running Nexus Core to be useful (start one from Nexus Prime); the native app reads the address from
`nexus-core.json` or the Connect screen.

```sh
cargo test --locked          # the gate (rust-toolchain.toml pins the toolchain)
cargo build --release        # native macOS binary: target/release/nexus-rune
node --test scripts/pwa-assets.test.mjs
```

The web bundle is built with Rune's `scripts/web-build.sh nexus-rune --out dist` (see Rune's README), and the
PWA assets are added with `node scripts/pwa-assets.mjs dist-pwa`. The latter finds the brand icons in
`../interface/brand` (Prime layout) or `../nexus-interface/brand` (sibling checkout); set `NEXUS_BRAND_DIR` to
override and `NEXUS_NSH_THEME` to read the PWA colours from a generated `nexus-nsh/gen/theme.json`.

## Large pastes

A paste of 500 characters or more shows as one inline `[Pasted ~N tokens]` marker in the composer (no separate row). Paste the same text again to reveal it in place (undoable); with a selection a new marker is inserted. In the timeline the sent message shows the marker inline, in order; click it to read the full text.

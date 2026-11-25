# abyss brand

Status: decided in the branding workshop on 2026-11-16, amended for colourways on 2026-11-19 (`docs/plans/colourways.md`) and cut to two colourways on 2026-11-25. The colour system, type, the mark and rules 2, 4 and 5 are implemented in `crates/app/src/ui/theme.rs`, `ui/mark.rs` and the shell views. The icon is drawn (`assets/icon/`) and attached by the bundle script. A first landing page (`site/index.html`) and store listing copy (`docs/brand/store-listing.md`) exist; neither is published. What remains is under "Open".

**Checking the look.** The views can be rendered to PNG without opening a window:

```sh
ABYSS_SNAPSHOT_DIR=/path/to/shots cargo test -p abyss --features snapshots shell::tests::snapshots
```

It writes the Welcome and sign-in screens, an open chat, the appearance panel, tabs, topics, menus, a busy group chat and hover states in each colourway, in day and night. Shots are prefixed with the colourway's name.

## Positioning

- **Audience:** privacy-curious mainstream users.
- **What it is:** the quiet, hardened window onto every network you message on. Telegram first.
- **Lead claim:** calm. Safety is the reason the calm can be trusted.
- **Idea:** the stream is the abyss; the app is the glass you read it through.
- **Personality:** austere and exact, calm and quiet. Not menacing, not wry.
- **Name:** `abyss`, lowercase, no article. "The abyss" means the endless stream, never the product.
- **No Telegram marks:** no paper plane, no logo. Colourways take their structure from familiar messengers under their own names and values; "Telegram" and "Signal" are never colourway names. The brand must stretch to other networks.
- **Terms note:** colourways that echo familiar messengers are a design decision (owner, 2026-11-19, decision 2 of the colourways plan). They copy structure, not marks, names or exact values.
- **Tagline:** Look in. Nothing looks back.
- **Descriptor:** "abyss, an unofficial Telegram client" as a store title, until a second network ships. In the app: "abyss is an unofficial Telegram client. It uses the Telegram API." Telegram's API terms allow "Telegram" in a title only after "Unofficial", forbid its logo, and require stating prominently that the app uses the Telegram API. The sign-in screens carry the wordmark, the tagline and that sentence.

## Rules

Rules keep their workshop numbers, so a reference such as "rule 3" still holds.

- **Rule 2: No state depends on hue alone.** The accent may mark a state, but shape, weight or a rule marks it too.
- **Rule 4: People are set in Charter.** Names and the wordmark use the serif. Messages, times and states use Avenir Next.
- **Rule 5: One radius, full-width bands.** Messages and the composer share a 12-point corner. Chat rows touch edge to edge.

Rules 1 (old things sink), 3 (the user's words carry the most contrast) and 6 (the strata) belonged to the abyss colourway, which was removed on 2026-11-25 to keep the app small. Their numbers stay retired.

## Colour

**Two colourways**, picked at the top of Settings. Each defines a night and a day theme, and the system appearance picks between them. Both are flat: one surface, a coloured fill for the user's own messages, and an accent (badges, row marks, buttons, the tab rail). No colour is user-chosen.

- **Ultramarine** (Signal-like): flat neutrals and a saturated blue (oklch 0.51 0.20 265) for the user's own messages and the accent. The default.
- **Sky** (Telegram-like): flat, slightly cool surfaces, white incoming messages by day, and a sky-blue accent.

**File.** The colourway is saved as two lines of text in `~/Library/Application Support/dev.abyss/colourway` (`abyss-colourway 1`, then its name in lowercase), readable only by the user. Nothing is written until the user picks; a missing or damaged file means Ultramarine.

**Contrast**, the weakest text pair in each theme (minimum 4.5):

| Colourway | Day | Night |
| --- | --- | --- |
| Ultramarine | 4.91 | 4.91 |
| Sky | 5.11 | 5.03 |

Every pair the roles paint is checked in `crates/app/src/ui/theme/tests.rs`, in both modes and with Increase Contrast. The values live in `crates/app/src/ui/theme/flat.rs`.

**No state depends on hue alone**, in every colourway. Avatars are initials on a faint disc of the row's text colour, sender names take the message's text colour, a link is marked by its underline, a mention by its weight, and an error by a rule and a heavier weight.

**Public ramp.** Everything outside the app (icon, website, frames, backdrops) uses hue 215 and these six tones only. In-app screenshots show the app as it is, in any colourway; the store set shows Ultramarine.

| Name | oklch | Hex |
| --- | --- | --- |
| Surface | 0.93 0.015 | `#DDEBEE` |
| Shallows | 0.74 0.035 | `#93B1B9` |
| Mid water | 0.56 0.050 | `#517C87` |
| Deep | 0.40 0.050 | `#244F59` |
| Trench | 0.27 0.045 | `#032C34` |
| Floor | 0.17 0.032 | `#001318` |

What is ownable is the low saturation, not the hue. Keep the chroma low so 215 never reads as Telegram blue.

Mid water is the one tone that cannot carry body text in ramp colours at 4.5:1. The landing page sets text in black on that band; prefer headings or no text there.

## Type

- **Charter:** names and the wordmark.
- **Avenir Next:** everything else. It is licensed only as part of macOS, so it cannot ship on another platform or be embedded on a website.
- **On macOS nothing is bundled.** Both faces come from the system, which keeps font files out of the app's supply chain.

**For other platforms and the web** (research by a delegated model on 2026-11-16; licences and metrics not re-checked by hand, so confirm before shipping any font file):

- **Charter:** Matthew Butterick's free Charter package, under the Bitstream Charter licence. Regular, italic, bold and bold italic only, and no Cyrillic, so names in other scripts fall back to another face.
- **Sans:** Lato (SIL Open Font License 1.1) is the recommended stand-in: regular, medium and semibold with italics, tabular figures, Latin, Cyrillic, Greek and Vietnamese. It runs about 3% narrower than Avenir Next and is a little warmer, so line heights and truncation need retuning. Source Sans 3 and Montserrat were the alternatives considered.
- **If fonts are ever bundled:** static cuts only, pinned to an upstream revision with a checksum verified in the build. This is a small but real addition to the attack surface, since the system's font parser then reads files the app supplies.
- **Fallback order with nothing bundled:** names in Charter, Bitstream Charter, Charis SIL, Georgia, Noto Serif; everything else in Avenir Next, Lato, Segoe UI, Noto Sans.

## Icon

"Well": the tile shape repeated inward, each step darker, drifting slightly downward.

- Built only from the public ramp, so it survives system tinting.
- The centre stays empty and dark. Never add a highlight; that is the "nothing looks back" part.
- **The mark** is the shape full bleed: [well.svg](../../assets/icon/well.svg). The app draws it live beside the wordmark (`crates/app/src/ui/mark.rs`), in the public ramp (hue 215) in both colourways.
- **The app icon** is the shape on Apple's macOS icon grid (824-point body on a 1024-point canvas, continuous corners, soft shadow): `assets/icon/abyss.icns`, generated by `assets/icon/render.swift`.
- **Building the app bundle:** `scripts/bundle.sh` builds the release binary and writes `target/bundle/abyss.app` (binary, `abyss.icns`, `assets/macos/Info.plist`), then signs it ad hoc and verifies the seal. `ABYSS_BUNDLE_PRECOMPILED_SHADERS=1` builds with `--no-default-features`, as CI does. `scripts/icon.sh` regenerates `abyss.icns` from `render.swift`.
- **Development launches:** `scripts/bundle.sh --debug` writes `target/bundle/debug/abyss.app` for Finder and Dock use. Direct `cargo run` and `cargo dev` launches set the Dock icon from the same embedded `abyss.icns`.
- **Small sizes** (32 pixels and under) draw four levels instead of six. Checked by eye at 16 points on light and dark grounds: it reads as nested squares; six levels blurred together.

## Voice

- Say what happened and what abyss did. Plain words, sentence case.
- No exclamation marks. No adjectives such as "secure" or "military-grade". Numbers over adjectives.
- The app's text is always shorter and quieter than the user's.
- State uncertainty as a fact ("Not sure it was sent").
- Water vocabulary is for marketing only. Interface labels stay plain ("Chats", not "Depths").
- The link claim is "never opens links from messages". Onboarding opens one fixed URL, so the unqualified claim is false.

## Open

- **Layered icon, not yet used:** `assets/icon/abyss.icon` is an Icon Composer document that Xcode 27.2's `actool` compiles without errors, rendered and checked in the default and dark appearances only. Open it in Icon Composer to check clear and tinted before the bundle switches to it; the system adds a faint rim sheen in the default appearance that the file cannot turn off. The bundle still uses `abyss.icns`.
- **Signing:** the bundle is signed ad hoc. Developer ID signing, notarization and the App Sandbox are Stage 3.
- **A project `api_id`:** packaged releases are to embed one (plan section 17.1, amended), and none is registered yet.
- **Per-network Welcome copy:** onboarding (task 6b) is built and themed, with the brand header on the Welcome and sign-in screens. The Welcome copy is one fixed statement for Telegram (`crates/app/src/ui/copy/onboarding.rs`); the per-network threat model of plan section 17.3 waits for a second network.
- **Type off macOS:** the stand-ins above are a recommendation, not adopted. No font is bundled anywhere, so the landing page shows system faces on non-Apple devices.
- **Publishing:** `site/index.html` and the store listing are drafts. Check every claim on them against the app before publishing.

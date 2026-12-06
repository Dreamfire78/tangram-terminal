<!-- Hand-maintained. scripts/third-party.ps1 appends this file to THIRD-PARTY-NOTICES.md. -->

## Fonts

Tangram Terminal bundles the font files below. They are embedded in the executable; nothing is downloaded at run time.
The license texts are shipped next to the files in `assets/fonts/`.

### Hack Nerd Font Mono (terminal default font)

- Files: `assets/fonts/hack-nerd-font/HackNerdFontMono-{Regular,Bold,Italic,BoldItalic}.ttf`
- Source: Nerd Fonts v3.5.1, https://github.com/ryanoasis/nerd-fonts (release asset `Hack.zip`)
- Contents: the Hack typeface patched with the Nerd Fonts symbol glyphs (Powerline, Font Awesome
  Extension, Devicons, Octicons, Material Design Icons and others).
- Licenses: the Hack work is Copyright 2018 Source Foundry Authors under the MIT License; it is
  derived from DejaVu Sans Mono (public domain additions) and Bitstream Vera Sans Mono, Copyright
  2003 Bitstream Inc., under the Bitstream Vera License (Reserved Font Names "Bitstream" and
  "Vera"). The Nerd Fonts patcher and the added symbol glyphs are under the MIT License or the
  SIL Open Font License 1.1, depending on their origin. Full text: `assets/fonts/hack-nerd-font/LICENSE.md`.

### Font Awesome Free 7.3.1 (symbols)

- Files: `assets/fonts/font-awesome/fa-solid-900.otf`, `fa-brands-400.otf`
- Source: https://github.com/FortAwesome/Font-Awesome (release `7.3.1`, `fontawesome-free-7.3.1-desktop.zip`)
- Attribution: Font Awesome Free by Fonticons, Inc. - https://fontawesome.com
- Licenses: the icons are licensed under CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/),
  the font files under the SIL Open Font License 1.1, the code under the MIT License.
  Full text: `assets/fonts/font-awesome/LICENSE.txt`.
- The name and search-term table in `app/src/icons_data.rs` is generated from the official
  `metadata/icons.json` of that release by `scripts/gen-icons.py`. No other icon or image assets are bundled.
- Font Awesome Free includes icons of third-party brands (the Brands set). Their trademarks belong
  to their owners; the icons are used for identification only.

### System fonts

Characters missing in Hack Nerd Font Mono are drawn from fonts installed on the user's system. No such font is bundled or redistributed.

## Syntax definitions and editor themes (embedded by the `syntect` crate)

The `syntect` crate (MIT, listed above) embeds pre-compiled data that is distributed under other terms. It is
compiled into the executable (features `default-syntaxes`, `default-themes`). The editor uses the themes
`base16-ocean.dark` and `InspiredGitHub`; the other embedded themes are present in the binary but not offered.

- **Default syntax definitions**: the Sublime Text default package set, https://github.com/sublimehq/Packages
  (a submodule of syntect's `testdata`). The repository `LICENSE` is a short permissive notice, not an SPDX
  license: "Permission to copy, use, modify, sell and distribute this software is granted. This software is
  provided "as is" without express or implied warranty ...", and files that carry their own license text fall
  under that license.
- **Theme `InspiredGitHub`**: https://github.com/sethlopezme/InspiredGitHub.tmtheme, MIT License,
  Copyright (c) 2015 Seth Lopez.
- **Themes `base16-ocean`, `base16-eighties`, `base16-mocha`**: Base16 by Chris Kempson,
  https://github.com/chriskempson/base16, MIT License, Copyright (C) 2012 Chris Kempson.
- **Themes `Solarized (dark)`, `Solarized (light)`**: Solarized by Ethan Schoonover (TextMate/Sublime port
  https://github.com/braver/Solarized), MIT License, Copyright (c) 2016 Koen Lageveen; original Solarized color
  scheme https://github.com/altercation/solarized, MIT License, Copyright (c) 2011 Ethan Schoonover.
- Tangram Terminal also compiles two syntax definitions of its own (`crates/tangram-editor/syntaxes/`: PowerShell and TOML),
  written for this project; they are part of the product and need no notice.

## Modified crate: egui-wgpu 0.37.0

- Location: `vendor/egui-wgpu/`, used instead of the crates.io package via `[patch.crates-io]` in `Cargo.toml`.
- Source: crates.io package `egui-wgpu` 0.37.0 (https://github.com/emilk/egui, `crates/egui-wgpu`, git commit
  `7c0b40402271e8d40cda69f87cf3c2617c2e4382`), by Nils Hasenbanck, embotech and Emil Ernerfeldt.
- License: MIT OR Apache-2.0, texts in `vendor/egui-wgpu/LICENSE-MIT` and `LICENSE-APACHE` (part 3).
- Modified by the Tangram Terminal project (2026-12-01): on a software graphics adapter the egui shader filters textures with
  `textureLoad` instead of `textureSample`. The changed files (`src/lib.rs`, `src/renderer.rs`) are marked with
  "tangram patch" comments; the complete diff is in `vendor/egui-wgpu/TANGRAM-PATCH.md`.

## Modified crate: egui-winit 0.37.0

- Location: `vendor/egui-winit/`, used instead of the crates.io package via `[patch.crates-io]` in `Cargo.toml`.
- Source: crates.io package `egui-winit` 0.37.0 (https://github.com/emilk/egui, `crates/egui-winit`, git commit
  `7c0b40402271e8d40cda69f87cf3c2617c2e4382`), by Emil Ernerfeldt.
- License: MIT OR Apache-2.0, texts in `vendor/egui-winit/LICENSE-MIT` and `LICENSE-APACHE` (part 3).
- Modified by the Tangram Terminal project (2026-12-06): a hook that the application can set sees every window
  event before egui translates it and may swallow it (the keyboard of remote desktop blocks on Linux). The changed
  file (`src/lib.rs`) and the new file `src/tangram_hook.rs` are marked with "tangram patch" comments; the complete
  diff is in `vendor/egui-winit/TANGRAM-PATCH.md`.

<!-- scripts/third-party.ps1 emits a "Modified crate" section only while that crate is in the release build (picky/sspi/winscard: once the app uses tangram-rdp). -->

## Modified crate: picky 7.0.0-rc.26

- Location: `vendor/picky/`, used instead of the crates.io package via `[patch.crates-io]` in `Cargo.toml`.
- Source: crates.io package `picky` 7.0.0-rc.26 (https://github.com/Devolutions/picky-rs, git commit `f99da8b`,
  path `picky`), by Devolutions Inc. (Benoît Cortier and others).
- License: MIT OR Apache-2.0, texts in `vendor/picky/LICENSE-MIT` and `LICENSE-APACHE` (part 3).
- Modified by the Tangram Terminal project (2026-12-03): accepts the final `rsa` 0.10.0 / `pkcs1` 0.8.0 instead of the exact
  pre-release pins (manifest), lint settings for deprecated names, and one mechanical type adaptation in
  `src/key/mod.rs` (marked `TANGRAM-PATCH`); the complete description is in `vendor/picky/TANGRAM-PATCH.md`.

## Modified crate: sspi 0.23.0

- Location: `vendor/sspi/`, used instead of the crates.io package via `[patch.crates-io]` in `Cargo.toml`.
- Source: crates.io package `sspi` 0.23.0 (https://github.com/devolutions/sspi-rs, git commit `b21f458`), by
  Devolutions Inc.
- License: MIT OR Apache-2.0, texts in `vendor/sspi/LICENSE-MIT` and `LICENSE-APACHE` (part 3).
- Modified by the Tangram Terminal project (2026-12-03): accepts the final `rsa` 0.10.0 / `pkcs1` 0.8.0 instead of the exact
  pre-release pins (manifest only); unused repository files removed. Details: `vendor/sspi/TANGRAM-PATCH.md`.

## Modified crate: winscard 0.4.0

- Location: `vendor/winscard/`, used instead of the crates.io package via `[patch.crates-io]` in `Cargo.toml`.
- Source: crates.io package `winscard` 0.4.0 (https://github.com/devolutions/sspi-rs, git commit `b21f458`, path
  `crates/winscard`), by Devolutions Inc.
- License: MIT OR Apache-2.0, texts in `vendor/winscard/LICENSE-MIT` and `LICENSE-APACHE` (part 3; taken from the
  sspi package of the same repository and commit, the crate package ships none).
- Modified by the Tangram Terminal project (2026-12-03): accepts the final `rsa` 0.10.0 instead of the exact pre-release pin
  and enables its `hazmat`/`pkcs1v15` features (manifest only), lint settings for deprecated names. Details:
  `vendor/winscard/TANGRAM-PATCH.md`.

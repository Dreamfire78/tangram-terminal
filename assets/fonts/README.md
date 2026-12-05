# Bundled fonts

Only the files below are bundled; they were downloaded once from the official GitHub releases
(not copied from any other project) and are embedded with `include_bytes!` in `app/src/fonts.rs`.

| File | Source | SHA-256 |
|---|---|---|
| `hack-nerd-font/HackNerdFontMono-Regular.ttf` | ryanoasis/nerd-fonts v3.5.1, `Hack.zip` | `e5aeb58577a8acf2b42083e4a07ce48bd53116fdd868636403cadb5b547351be` |
| `hack-nerd-font/HackNerdFontMono-Bold.ttf` | same | `7c2c76c26ff80fb546798b204ae519335573417c969eb3142d202298722d3832` |
| `hack-nerd-font/HackNerdFontMono-Italic.ttf` | same | `7b45fbee724e4a58bca6e23d176006d6334cdc848d0ec53ec38daef252900fa8` |
| `hack-nerd-font/HackNerdFontMono-BoldItalic.ttf` | same | `ad9e8d4504c0ffaab07ff44bb98cc0cfd67655df9cda97f5c9fc15e77b301497` |
| `hack-nerd-font/LICENSE.md` | same (`LICENSE.md` of the zip) | `1f61bb7c790c59b4b0ecdf304628b94e42ae4c8020094a8c3da73381ab212623` |
| `font-awesome/fa-solid-900.otf` | FortAwesome/Font-Awesome 7.3.1, `fontawesome-free-7.3.1-desktop.zip`, `otfs/Font Awesome 7 Free-Solid-900.otf` | `daa92774861a14e9ccbccc5e73a5fba514271ba4d1bd7e5adbf952182bc00835` |
| `font-awesome/fa-brands-400.otf` | same, `otfs/Font Awesome 7 Brands-Regular-400.otf` | `6232968ccac5ea8ef40ec03da2961b94e791c629451d358e82f96c49fb318799` |
| `font-awesome/LICENSE.txt` | same (`LICENSE.txt` of the zip) | `20c6f40715a567c97b80f6944beb8bb325835cab47ea7dcab89ee3b8e077eced` |

Archives (not stored in the repository):

- `Hack.zip` SHA-256 `FA24DA7DE7CEFE7766614D27762570B20453C852FC1D5B657111666DF9A5E449`
- `fontawesome-free-7.3.1-desktop.zip` SHA-256 `C61EDDE261707F33376A28E9A30BB8C70C1A20BF0BD975206B809F3B3B70ADD5`

## Updating the icon table

`app/src/icons_data.rs` is generated, not edited:

```
python -I scripts/gen-icons.py <unpacked zip>/metadata/icons.json app/src/icons_data.rs
```

Licenses: see `THIRD-PARTY-NOTICES.md`.

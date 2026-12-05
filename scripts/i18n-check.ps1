# i18n check (docs/i18n.md). Part of scripts\check.ps1.
# A pure structure check: crates/tangram-i18n/tests/ratchet.rs scans every product file (no literal UI
# text, no switched-off egui text ban, no Text::data with words, no direct window title) and fails when
# scripts/i18n-pending.txt has any entry (the list is empty and stays so; the egui ban itself is clippy.toml,
# checked by the clippy step).
# Usage: powershell -ExecutionPolicy Bypass -File scripts\i18n-check.ps1
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')

cargo test -p tangram-i18n --test ratchet --quiet
exit $LASTEXITCODE

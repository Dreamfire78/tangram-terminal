# Quality gate: run before every commit. Exits non-zero on the first failing step.
# Usage: powershell -ExecutionPolicy Bypass -File scripts\check.ps1 [-Fix]
param([switch]$Fix)

$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')

function Invoke-Step([string]$Name, [scriptblock]$Cmd) {
    Write-Host "==> $Name" -ForegroundColor Cyan
    & $Cmd
    if ($LASTEXITCODE -ne 0) {
        Write-Host "FAILED: $Name" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

# Rename guard: the former working name must not come back in code, scripts, catalogs or the vendored patches.
# Case-sensitive: the lower-case word (not inside another word such as "yuletide"), the capitalised and the
# upper-case spelling. No exceptions. This script is not scanned (it spells the word out). Private folders (docs, notes, spikes,
# .claude) and the repository folder name are out of scope.
$oldName = 't' + 'ide'
$oldPattern = "(?<![a-z])$oldName|" + $oldName.Substring(0, 1).ToUpper() + $oldName.Substring(1) + '|' + $oldName.ToUpper()
Invoke-Step 'rename guard' {
    $hits = @(git grep -n -I -P $oldPattern -- app crates scripts vendor clippy.toml Cargo.toml ':!scripts/check.ps1')
    $names = @(git ls-files app crates scripts vendor | Where-Object { $_ -cmatch $oldPattern })
    if ($hits.Count -gt 0 -or $names.Count -gt 0) {
        $hits | Select-Object -First 30 | ForEach-Object { Write-Host $_ }
        $names | ForEach-Object { Write-Host "file name: $_" }
        Write-Host "The former name '$oldName' is back ($($hits.Count) lines, $($names.Count) file names)." -ForegroundColor Red
        $global:LASTEXITCODE = 1
    } else {
        $global:LASTEXITCODE = 0
    }
}
# Internal-reference guard: code, comments, tests, log texts and scripts explain things on their own and do not
# cite internal task or ADR numbers (a "T-" or "ADR" prefix with digits, a "t" or "T" with digits in identifiers) or decision notes (such as
# "user decision" or a role in parentheses). Reasons belong in the comment; history is in the commit
# messages. Output: file:line. This script and export-public.ps1 are not scanned (they spell the patterns out). To allow a false positive,
# add a line to $refAllow below with the reason.
$refPattern = '\b(T-0\d{3}|ADR[ -]?0\d{3})\b|(?<![A-Za-z0-9])[tT]0\d{3}(?![0-9])|[Uu]ser decision|[Ll]ead decision|[Nn]utzerentscheidung|\(Le[a]d\)'
$refAllow = @()   # entries: a regex matched against the whole "path:line:text" hit
Invoke-Step 'internal references guard' {
    $hits = @(git grep -n -I -P $refPattern -- app crates scripts vendor ':!scripts/check.ps1' ':!scripts/export-public.ps1')
    $hits = @($hits | Where-Object {
        $line = [string]$_
        -not ($refAllow | Where-Object { $line -match $_ })
    })
    if ($hits.Count -gt 0) {
        $hits | Select-Object -First 30 | ForEach-Object { Write-Host $_ }
        Write-Host "Internal references (task/ADR numbers, decision notes) in code: $($hits.Count) lines. Give the reason instead." -ForegroundColor Red
        $global:LASTEXITCODE = 1
    } else {
        $global:LASTEXITCODE = 0
    }
}
if ($Fix) {
    Invoke-Step 'cargo fmt' { cargo fmt --all }
} else {
    Invoke-Step 'cargo fmt --check' { cargo fmt --all --check }
}
Invoke-Step 'cargo clippy' { cargo clippy --workspace --all-targets -- -D warnings }
Invoke-Step 'cargo clippy (linux, domain crates)' {
    # The cfg(unix) code of all crates without a UI toolkit is never compiled by the Windows run above.
    # Base crate. Helper crates: fs, sys, proto, helper, i18n (language detection). Further: pty, config, secrets, state, layout,
    # term, admin. Not here: tangram-editor and tangram-clipboard (egui/smithay need system libraries), app, rdp
    # (and the rdp-view spike), ssh and remote (checked by the Linux gate, scripts/check-linux.sh).
    cargo clippy -p tangram-base -p tangram-fs -p tangram-sys -p tangram-proto -p tangram-helper -p tangram-i18n -p tangram-pty -p tangram-config -p tangram-secrets -p tangram-state -p tangram-layout -p tangram-term -p tangram-admin --all-targets --target x86_64-unknown-linux-musl -- -D warnings
}
Invoke-Step 'cargo test' { cargo test --workspace }
# Dependencies between our own crates and use of the UI toolkits: only the listed edges (scripts/crate-layers.ps1).
Invoke-Step 'crate layers' { powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'crate-layers.ps1') }
# Public items of every crate are documented: every lib.rs has #![warn(missing_docs)] (list of exceptions: scripts/missing-docs-pending.txt, only shrinks).
Invoke-Step 'missing_docs ratchet' { powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'missing-docs-check.ps1') }
# Multilingual UI (docs/i18n.md): the list of files not converted yet only shrinks, and every other
# file takes its visible texts from the catalogs (the egui text ban itself is clippy.toml, checked above).
Invoke-Step 'i18n ratchet' { powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'i18n-check.ps1') }
# The patched copy of egui-wgpu is no workspace member: run its patch tests explicitly.
Invoke-Step 'vendored egui-wgpu patch tests' { cargo test --offline -p egui-wgpu --lib tangram_patch }
# Licenses of all release dependencies are allowed and THIRD-PARTY-NOTICES.md is current (offline).
Invoke-Step 'third-party notices' { powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'third-party.ps1') -Check }

Write-Host 'All checks passed.' -ForegroundColor Green

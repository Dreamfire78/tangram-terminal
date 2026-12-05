# Builds the remote helper (tangram-helper) for the Linux targets as static musl binaries, size-optimised
# (Cargo profile "helper"), and puts each binary with its SHA-256 into target\helper\<triple>\.
# Linking uses Rust's bundled rust-lld (.cargo\config.toml); no C toolchain is needed.
# Build paths are remapped so the binary neither contains the local user/registry path nor depends on it.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1 [-Target <triple>[,<triple>]] [-HelperB]
#   default targets: x86_64-unknown-linux-musl, aarch64-unknown-linux-musl
# Output per target: target\helper\<triple>\tangram-helper and tangram-helper.sha256 ("<hex>  tangram-helper", LF),
# the format of `sha256sum -c`.
#
# -HelperB: builds only "helper B" of the WSL test wsl_generations: the same helper with
#   `--features test-next-session-generation` (session generation 2), default target x86_64-unknown-linux-musl,
#   in its own target directory (target\helper-b-build), output target\helper-b\<triple>\tangram-helper. The embedded
#   helper (target\helper\) stays untouched. The test finds helper B there by itself; TANGRAM_HELPER_B overrides.
param(
    [string[]]$Target = @('x86_64-unknown-linux-musl', 'aarch64-unknown-linux-musl'),
    [switch]$HelperB
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location $root

if ($HelperB -and -not $PSBoundParameters.ContainsKey('Target')) {
    $Target = @('x86_64-unknown-linux-musl')
}

$cargoHome = $env:CARGO_HOME
if (-not $cargoHome) { $cargoHome = Join-Path $env:USERPROFILE '.cargo' }
$registry = Join-Path $cargoHome 'registry\src'

# Remap absolute source paths (panic locations) to neutral prefixes. Separator 0x1f: paths may contain spaces.
$sep = [string][char]0x1f
$flags = @("--remap-path-prefix=$registry=registry", "--remap-path-prefix=$root=tangram")
$env:CARGO_ENCODED_RUSTFLAGS = $flags -join $sep

$failed = $false
foreach ($t in $Target) {
    if ($HelperB) {
        Write-Host "==> tangram-helper B (test-next-session-generation) for $t" -ForegroundColor Cyan
        # Own target directory: the feature build must not replace the normal helper's artifacts.
        $targetDir = Join-Path $root 'target\helper-b-build'
        cargo build --locked --profile helper -p tangram-helper --target $t `
            --features test-next-session-generation --target-dir $targetDir
        $bin = Join-Path $targetDir "$t\helper\tangram-helper"
        $outDir = Join-Path $root "target\helper-b\$t"
    } else {
        Write-Host "==> tangram-helper for $t" -ForegroundColor Cyan
        cargo build --locked --profile helper -p tangram-helper --target $t
        $bin = Join-Path $root "target\$t\helper\tangram-helper"
        $outDir = Join-Path $root "target\helper\$t"
    }
    if ($LASTEXITCODE -ne 0) {
        Write-Host "FAILED: build for $t" -ForegroundColor Red
        $failed = $true
        continue
    }
    New-Item -ItemType Directory -Force $outDir | Out-Null
    $dest = Join-Path $outDir 'tangram-helper'
    Copy-Item -LiteralPath $bin -Destination $dest -Force
    $hash = (Get-FileHash -LiteralPath $dest -Algorithm SHA256).Hash.ToLowerInvariant()
    # LF and no BOM, so `sha256sum -c tangram-helper.sha256` works on the target.
    [System.IO.File]::WriteAllText((Join-Path $outDir 'tangram-helper.sha256'), "$hash  tangram-helper`n")
    $size = (Get-Item -LiteralPath $dest).Length
    Write-Host ("{0}: {1:N0} bytes ({2:N0} KiB), sha256 {3}" -f $t, $size, [math]::Round($size / 1024), $hash)
}

if ($failed) { exit 1 }
if ($HelperB) {
    Write-Host "Helper B in target\helper-b\ (wsl_generations finds it there; TANGRAM_HELPER_B overrides)." -ForegroundColor Green
} else {
    Write-Host "Helper binaries in target\helper\." -ForegroundColor Green
}

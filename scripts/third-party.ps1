# Generates THIRD-PARTY-NOTICES.md: every crate that ends up in the release build (normal dependencies of the
# shipped binaries for one target), its license expression and license text, plus docs/third-party-extra.md.
# Offline only: uses `cargo metadata --offline` and the crate sources in the Cargo registry cache.
# Fails if a license expression is not covered by the allowed list (CLAUDE.md + lead exceptions).
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\third-party.ps1 [-Target <triple>] [-Check] [-SelfTest] [-InjectTest]
#   -Target      only this platform (with tangram and tangram-helper); default: the union of the Windows program, the
#                Linux program (x86_64-unknown-linux-gnu) and the Linux helper they embed (x86_64- and
#                aarch64-unknown-linux-musl, tangram-helper only)
#   -Check       do not write; exit 1 if THIRD-PARTY-NOTICES.md differs from the generated text
#   -SelfTest    unit-test the license evaluator and exit
#   -InjectTest  add an artificial crate with a forbidden license (must make the script fail)
param(
    [string]$Target = '',
    [switch]$Check,
    [switch]$SelfTest,
    [switch]$InjectTest
)

$ErrorActionPreference = 'Stop'
$root = Join-Path $PSScriptRoot '..'
Set-Location $root

# Shipped binaries (workspace packages whose dependency closure is listed).
$rootPackages = @('tangram', 'tangram-helper')

# Allowed SPDX ids (CLAUDE.md). BSD = the BSD-N-Clause family.
$allowed = @('MIT', 'Apache-2.0', 'BSD-1-Clause', 'BSD-2-Clause', 'BSD-3-Clause', 'Zlib', 'ISC', 'Unicode-3.0', 'BSL-1.0')
# Exceptions, per crate (docs/status.md): notify is CC0-1.0. "Unlicense OR MIT" passes through MIT.
$exceptions = @{ 'notify' = @('CC0-1.0') }
# Preference when an OR expression offers several allowed alternatives (used to pick fallback texts).
$preference = @('MIT', 'Apache-2.0', 'Zlib', 'ISC', 'BSD-3-Clause', 'BSD-2-Clause', 'BSL-1.0', 'Unicode-3.0', 'CC0-1.0')

# ---- SPDX expression evaluation -------------------------------------------------------------------------------
# Returns @{ Ok = bool; Ids = chosen ids }. OR: first allowed alternative (by expression order); AND: all must be allowed.
function Get-Tokens([string]$expr) {
    $e = $expr -replace '/', ' OR '
    $e = $e -replace '\(', ' ( ' -replace '\)', ' ) '
    return @($e -split '\s+' | Where-Object { $_ -ne '' })
}

function Test-License([string]$expr, [string[]]$extra) {
    $script:tok = @(Get-Tokens $expr)
    $script:pos = 0
    $ok = $extra
    function Peek { if ($script:pos -lt $script:tok.Count) { $script:tok[$script:pos] } else { $null } }
    function Take { $t = Peek; $script:pos++; $t }
    function ParseOr {
        $res = ParseAnd
        while ((Peek) -eq 'OR') {
            [void](Take)
            $r = ParseAnd
            if (-not $res.Ok -and $r.Ok) { $res = $r }
            elseif ($res.Ok -and $r.Ok) {
                # keep the more preferred alternative
                $a = ($preference | ForEach-Object { $_ }).IndexOf($res.Ids[0])
                $b = ($preference | ForEach-Object { $_ }).IndexOf($r.Ids[0])
                if ($a -lt 0) { $a = 99 }
                if ($b -lt 0) { $b = 99 }
                if ($b -lt $a) { $res = $r }
            }
        }
        return $res
    }
    function ParseAnd {
        $res = ParseAtom
        while ((Peek) -eq 'AND') {
            [void](Take)
            $r = ParseAtom
            $res = @{ Ok = ($res.Ok -and $r.Ok); Ids = @($res.Ids) + @($r.Ids) }
        }
        return $res
    }
    function ParseAtom {
        $t = Take
        if ($t -eq '(') {
            $r = ParseOr
            [void](Take)
            return $r
        }
        $id = $t -replace '\+$', ''
        if ((Peek) -eq 'WITH') { [void](Take); [void](Take) }
        return @{ Ok = (($allowed -contains $id) -or ($ok -contains $id)); Ids = @($id) }
    }
    return (ParseOr)
}

if ($SelfTest) {
    $cases = @(
        @('MIT', $true), @('MIT OR Apache-2.0', $true), @('Apache-2.0/MIT', $true), @('Unlicense OR MIT', $true),
        @('Unlicense/MIT', $true), @('(MIT OR Apache-2.0) AND Unicode-3.0', $true), @('Apache-2.0 AND ISC', $true),
        @('Apache-2.0 WITH LLVM-exception', $true), @('Apache-2.0 OR GPL-2.0-only', $true),
        @('GPL-3.0-only', $false), @('MIT AND GPL-3.0-only', $false), @('MPL-2.0', $false), @('Unlicense', $false),
        @('CC0-1.0', $false)
    )
    $bad = 0
    foreach ($c in $cases) {
        $r = Test-License $c[0] @()
        if ($r.Ok -ne $c[1]) { Write-Host "SELFTEST FAIL: '$($c[0])' -> $($r.Ok), expected $($c[1])" -ForegroundColor Red; $bad++ }
    }
    if (-not (Test-License 'CC0-1.0' @('CC0-1.0')).Ok) { Write-Host 'SELFTEST FAIL: exception' -ForegroundColor Red; $bad++ }
    if ($bad -gt 0) { exit 1 }
    Write-Host "Self-test passed ($($cases.Count + 1) cases)." -ForegroundColor Green
    exit 0
}

# ---- Collect the release crate set ------------------------------------------------------------------------------
# What is shipped: the Windows program and the Linux program (glibc, x64; each with its root packages) and,
# embedded in them, the Linux helper for both musl targets (only `tangram-helper`). The notices list the union, so
# one file serves both downloads. `-Target` limits it to one target.
if ($Target) {
    $sets = @(@{ Target = $Target; Roots = $rootPackages })
} else {
    $sets = @(
        @{ Target = 'x86_64-pc-windows-msvc'; Roots = $rootPackages },
        @{ Target = 'x86_64-unknown-linux-gnu'; Roots = $rootPackages },
        @{ Target = 'x86_64-unknown-linux-musl'; Roots = @('tangram-helper') },
        @{ Target = 'aarch64-unknown-linux-musl'; Roots = @('tangram-helper') }
    )
}

$byId = @{}
$seen = New-Object 'System.Collections.Generic.HashSet[string]'
foreach ($set in $sets) {
    $tmp = Join-Path ([IO.Path]::GetTempPath()) ("third-party-" + [Guid]::NewGuid().ToString('N') + '.json')
    try {
        cmd /c "cargo metadata --format-version 1 --offline --filter-platform $($set.Target) > `"$tmp`" 2>nul"
        if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed (offline; is the registry cache complete?)" }
        $meta = [IO.File]::ReadAllText($tmp, [Text.Encoding]::UTF8) | ConvertFrom-Json
    } finally {
        Remove-Item $tmp -ErrorAction SilentlyContinue
    }
    $byKey = @{}
    foreach ($p in $meta.packages) {
        $byId[$p.id] = $p
        $byKey["$($p.name) $($p.version)"] = $p.id
    }
    # Per program: `cargo tree -p <root>` resolves the features of that package alone, as the release
    # build `cargo build -p <root>` does. The resolve graph of `cargo metadata` unifies the features of the whole
    # workspace and listed crates that only other members (tangram-rdp, spikes) pull in.
    # Normal (non-build, non-dev) dependencies only: these end up in the binary.
    foreach ($program in $set.Roots) {
        $lines = @(cmd /c "cargo tree -p $program -e normal --target $($set.Target) --offline --prefix none --format `"{p}`" 2>nul")
        if ($LASTEXITCODE -ne 0 -or $lines.Count -eq 0) { throw "cargo tree failed for $program ($($set.Target), offline)" }
        foreach ($l in $lines) {
            if ($l -notmatch '^(\S+) v(\S+)') { continue }
            $key = "$($Matches[1]) $($Matches[2])"
            if (-not $byKey.ContainsKey($key)) { throw "cargo tree lists $key, which cargo metadata does not know" }
            [void]$seen.Add($byKey[$key])
        }
    }
}
$targetText = (@($sets | ForEach-Object { "``$($_.Target)`` ($(@($_.Roots) -join ', '))" })) -join ', '
# Registry crates, plus modified copies of crates in vendor/ (path crates via [patch.crates-io]).
$vendorDir = (Join-Path (Resolve-Path $root).Path 'vendor') + ''
function Test-Vendored($c) { return (-not $c.source) -and $c.manifest_path.StartsWith($vendorDir, [StringComparison]::OrdinalIgnoreCase) }
$crates = @($seen | ForEach-Object { $byId[$_] } | Where-Object { $_.source -or (Test-Vendored $_) })
if ($InjectTest) {
    $crates += [pscustomobject]@{ name = 'fake-gpl-crate'; version = '1.0.0'; license = 'GPL-3.0-only'; license_file = $null; authors = @(); manifest_path = "$root\Cargo.toml"; repository = $null }
}
$crates = @($crates | Sort-Object @{ Expression = { $_.name }; Ascending = $true }, @{ Expression = { $_.version }; Ascending = $true })
# Ordinal sort for reproducibility independent of culture
$crates = [System.Linq.Enumerable]::ToArray([System.Linq.Enumerable]::ThenBy(
    [System.Linq.Enumerable]::OrderBy([object[]]$crates, [Func[object, string]] { param($c) $c.name }, [StringComparer]::Ordinal),
    [Func[object, string]] { param($c) $c.version }, [StringComparer]::Ordinal))

# ---- License check -----------------------------------------------------------------------------------------------
$violations = @()
$chosen = @{}
foreach ($c in $crates) {
    if (-not $c.license) { $violations += "$($c.name) $($c.version): no license field (license_file=$($c.license_file))"; continue }
    $extra = @()
    if ($exceptions.ContainsKey($c.name)) { $extra = $exceptions[$c.name] }
    $r = Test-License $c.license $extra
    if (-not $r.Ok) { $violations += "$($c.name) $($c.version): $($c.license)"; continue }
    $chosen["$($c.name) $($c.version)"] = @($r.Ids)
}
if ($violations.Count -gt 0) {
    Write-Host "License check FAILED for $($violations.Count) crate(s):" -ForegroundColor Red
    $violations | ForEach-Object { Write-Host "  $_" -ForegroundColor Red }
    Write-Host 'Allowed: ' ($allowed -join ', ') '; exceptions: notify=CC0-1.0. New licenses need approval by the lead.' -ForegroundColor Red
    exit 1
}

# ---- License texts -----------------------------------------------------------------------------------------------
function Normalize-Text([string]$t) {
    $t = $t.TrimStart([char]0xFEFF)
    $t = $t -replace "`r`n", "`n" -replace "`r", "`n"
    $lines = $t -split "`n" | ForEach-Object { $_.TrimEnd() }
    return (($lines -join "`n").Trim("`n"))
}

$fallbackDir = Join-Path $PSScriptRoot 'license-texts'
function Get-FallbackText($c, [string[]]$ids) {
    foreach ($pref in $preference) {
        if ($ids -contains $pref) {
            $f = Join-Path $fallbackDir "$pref.txt"
            if (Test-Path $f) {
                $t = [IO.File]::ReadAllText($f, [Text.Encoding]::UTF8)
                $auth = @($c.authors | Where-Object { $_ }) -join ', '
                if (-not $auth) { $auth = "the $($c.name) authors" }
                $auth = $auth -replace '\s*<[^>]*>', ''
                return (Normalize-Text ($t -replace '\{\{COPYRIGHT\}\}', "Copyright (c) $auth"))
            }
        }
    }
    throw "No license file in crate $($c.name) $($c.version) and no fallback text in scripts/license-texts for: $($ids -join ', ')"
}

$groups = @{}   # text -> list of "name version"
foreach ($c in $crates) {
    $key = "$($c.name) $($c.version)"
    if ($c.name -eq 'fake-gpl-crate') { continue }
    $dir = Split-Path $c.manifest_path
    $files = @(Get-ChildItem -LiteralPath $dir -File | Where-Object { $_.Name -match '^(licen[sc]e|copying|unlicense|notice)' } |
        Sort-Object @{ Expression = { $_.Name }; Ascending = $true })
    $texts = @()
    foreach ($f in $files) { $texts += (Normalize-Text ([IO.File]::ReadAllText($f.FullName, [Text.Encoding]::UTF8))) }
    if ($texts.Count -eq 0) { $texts = @(Get-FallbackText $c $chosen[$key]) }
    foreach ($t in $texts) {
        if (-not $groups.ContainsKey($t)) { $groups[$t] = New-Object 'System.Collections.Generic.List[string]' }
        $groups[$t].Add($key)
    }
}

# ---- Render ------------------------------------------------------------------------------------------------------
$sb = New-Object Text.StringBuilder
function Add-Line([string]$s = '') { [void]$sb.Append($s).Append("`n") }

Add-Line '# Third-party notices'
Add-Line
Add-Line '<!-- Generated by scripts/third-party.ps1. Do not edit; edit docs/third-party-extra.md instead. -->'
Add-Line
Add-Line "Tangram Terminal is built from the components listed below. Part 1 lists the Rust crates in the release build"
Add-Line "($($crates.Count) crates; union of $targetText; the Linux helper is embedded in the program),"
Add-Line "part 2 the bundled non-crate content (fonts, syntax definitions, themes), part 3 the license texts."
Add-Line
Add-Line '## Part 1: Rust crates'
Add-Line
Add-Line '| Crate | Version | License |'
Add-Line '| --- | --- | --- |'
foreach ($c in $crates) {
    $version = $c.version
    if (Test-Vendored $c) { $version += " (modified copy in vendor/$($c.name), see part 2)" }
    Add-Line "| $($c.name) | $version | $($c.license) |"
}
Add-Line
Add-Line '## Part 2: Bundled content'
Add-Line
$extraFile = Join-Path $root 'docs\third-party-extra.md'
$extra = Normalize-Text ([IO.File]::ReadAllText($extraFile, [Text.Encoding]::UTF8))
$extra = ($extra -split "`n" | Where-Object { $_ -notmatch '^<!--.*-->$' }) -join "`n"
# A "## Modified crate: <name> ..." section only while that vendored crate is in the release build.
$vendoredNames = @($crates | Where-Object { $_.manifest_path -and (Test-Vendored $_) } | ForEach-Object { $_.name })
$kept = New-Object 'System.Collections.Generic.List[string]'
$skip = $false
foreach ($line in ($extra -split "`n")) {
    if ($line -match '^## ') {
        $skip = ($line -match '^## Modified crate: (\S+)') -and ($vendoredNames -notcontains $Matches[1])
    }
    if (-not $skip) { $kept.Add($line) }
}
$extra = ((($kept -join "`n") -replace "`n{3,}", "`n`n")).Trim("`n")
$extra = $extra -replace '(?m)^## ', '### ' -replace '(?m)^### (Hack|Font Awesome|System)', '#### $1'
Add-Line ($extra.Trim("`n"))
Add-Line
Add-Line '## Part 3: License texts'
Add-Line
Add-Line 'Identical texts are listed once with all crates they apply to. Dual-licensed crates ship several texts; the'
Add-Line 'recipient may choose any of the alternatives offered by the license expression in part 1.'
$ordered = [System.Linq.Enumerable]::ToArray([System.Linq.Enumerable]::ThenBy(
    [System.Linq.Enumerable]::OrderBy([string[]]$groups.Keys, [Func[string, string]] { param($k) ($groups[$k] | Sort-Object { $_ } | Select-Object -First 1) }, [StringComparer]::Ordinal),
    [Func[string, string]] { param($k) $k }, [StringComparer]::Ordinal))
$i = 0
foreach ($t in $ordered) {
    $i++
    $names = [System.Linq.Enumerable]::ToArray([System.Linq.Enumerable]::OrderBy([string[]]$groups[$t].ToArray(), [Func[string, string]] { param($n) $n }, [StringComparer]::Ordinal))
    Add-Line
    Add-Line "### License text $i"
    Add-Line
    Add-Line ("Applies to: " + (($names | Select-Object -Unique) -join ', '))
    Add-Line
    Add-Line '```text'
    Add-Line $t
    Add-Line '```'
}

$out = $sb.ToString()
$outFile = Join-Path $root 'THIRD-PARTY-NOTICES.md'
if ($Check) {
    $cur = ''
    if (Test-Path $outFile) { $cur = ([IO.File]::ReadAllText($outFile, [Text.Encoding]::UTF8) -replace "`r`n", "`n") }
    if ($cur -ne $out) { Write-Host 'THIRD-PARTY-NOTICES.md is out of date; run scripts\third-party.ps1' -ForegroundColor Red; exit 1 }
    Write-Host "THIRD-PARTY-NOTICES.md is up to date ($($crates.Count) crates)." -ForegroundColor Green
    exit 0
}
[IO.File]::WriteAllText($outFile, $out, (New-Object Text.UTF8Encoding($false)))
Write-Host "Wrote THIRD-PARTY-NOTICES.md: $($crates.Count) crates, $($groups.Count) distinct license texts." -ForegroundColor Green

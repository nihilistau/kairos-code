<#
.SYNOPSIS
Builds kc from this checkout and installs it.

.DESCRIPTION
Needs Rust (https://rustup.rs). Installs kc.exe into <Prefix>\bin (default: ~\.kairos-code\bin, or
$env:KC_HOME\bin) and adds that folder to your user PATH unless -NoPath is given. The model profiles are
built into kc; your own go in <Prefix>\profiles. Run it again after `git pull` to update.
#>
param(
    [string]$Prefix = $(if ($env:KC_HOME) { $env:KC_HOME } else { Join-Path $HOME ".kairos-code" }),
    [switch]$NoPath
)
$ErrorActionPreference = "Stop"

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Error "kc is built from source with Rust. Install it from https://rustup.rs, open a new terminal, and run this again."
}

cargo install --locked --force --path (Join-Path $PSScriptRoot "crates\kc-cli") --root $Prefix
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
New-Item -ItemType Directory -Force (Join-Path $Prefix "profiles") | Out-Null

$bin = Join-Path $Prefix "bin"
if (-not $NoPath) {
    $userPath = "$([Environment]::GetEnvironmentVariable('Path', 'User'))"
    if (($userPath -split ';') -notcontains $bin) {
        $parts = @($userPath.TrimEnd(';'), $bin) | Where-Object { $_ }
        [Environment]::SetEnvironmentVariable('Path', ($parts -join ';'), 'User')
        Write-Host "Added $bin to your user PATH; new terminals will find kc."
    }
}

& (Join-Path $bin "kc.exe") --version
Write-Host ""
& (Join-Path $bin "kc.exe") profiles

<#
.SYNOPSIS
Builds kc from this checkout and installs it.

.DESCRIPTION
Needs Rust (https://rustup.rs). Installs kc.exe into <Prefix>\bin (default: ~\.kairos-code\bin, or
$env:KC_HOME\bin) and adds that folder to your user PATH unless -NoPath is given. The model profiles are
built into kc; your own go in <Prefix>\profiles. Run it again after `git pull` to update.

With Node.js it also builds the Kairos room (ui\) into <Prefix>\bin\ui, where kc serve and kc room find it,
and adds a "Kairos" Start menu shortcut that opens the room in its own window (unless -NoShortcut).
#>
param(
    [string]$Prefix = $(if ($env:KC_HOME) { $env:KC_HOME } else { Join-Path $HOME ".kairos-code" }),
    [switch]$NoPath,
    [switch]$NoShortcut
)
$ErrorActionPreference = "Stop"

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Error "kc is built from source with Rust. Install it from https://rustup.rs, open a new terminal, and run this again."
}

# Its own target folder, so a kc.exe running from target\release (kc serve, kc eval) doesn't block the install.
cargo install --locked --force --path (Join-Path $PSScriptRoot "crates\kc-cli") --root $Prefix `
    --target-dir (Join-Path $PSScriptRoot "target\install")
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

# The Kairos room: a web page kc serves, built with Node.
$ui = Join-Path $PSScriptRoot "ui"
if (Get-Command npm -ErrorAction SilentlyContinue) {
    Push-Location $ui
    try {
        npm install --no-audit --no-fund
        if ($LASTEXITCODE -eq 0) { npm run build }
        if ($LASTEXITCODE -ne 0) { Write-Warning "Building the Kairos room failed; kc works without it." }
    } finally { Pop-Location }
    $dist = Join-Path $ui "dist"
    if (Test-Path (Join-Path $dist "index.html")) {
        $dest = Join-Path $bin "ui"
        if (Test-Path $dest) { Remove-Item -Recurse -Force $dest }
        Copy-Item -Recurse $dist $dest
        if (-not $NoShortcut) {
            $lnk = Join-Path ([Environment]::GetFolderPath('Programs')) "Kairos.lnk"
            $sh = (New-Object -ComObject WScript.Shell).CreateShortcut($lnk)
            $sh.TargetPath = Join-Path $bin "kc.exe"
            $sh.Arguments = "room --project `"Kairos Code=$PSScriptRoot`""
            $sh.WorkingDirectory = $PSScriptRoot
            $sh.Description = "The Kairos room: Kairos and Kairos Code in one window"
            $sh.WindowStyle = 7  # the console starts minimised; the room opens in its own window
            $sh.Save()
            Write-Host "Added the Kairos shortcut to the Start menu."
        }
    }
} else {
    Write-Host "Node.js not found: skipping the Kairos room (kc room). Install Node and run this again for it."
}

& (Join-Path $bin "kc.exe") --version
Write-Host ""
& (Join-Path $bin "kc.exe") profiles

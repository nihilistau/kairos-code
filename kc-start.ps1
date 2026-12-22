# Start the local model server, then kc with the matching profile.
#
#   .\kc-start.ps1                         llama-server (IQ2_S, one slot), then the kc TUI in this folder
#   .\kc-start.ps1 -Slots 2                two slots (team workers side by side), profile qwen4-35b-local-2slots
#   .\kc-start.ps1 -Engine                 kairos-code-engine's qwen4 serve (IQ4_XS, --cpu-experts 10 --draft 31) on :8090
#   .\kc-start.ps1 room                    the rest goes to kc: `room`, `serve --project ...`, `run -p "..."`
#   .\kc-start.ps1 -ServerOnly             start the server and stop there
#   .\kc-start.ps1 -Stop                   stop llama-server and qwen4
#
# Only one model server runs at a time: starting one stops any llama-server or qwen4 already running (two on a
# 32 GB machine can freeze it). A server that already answers on the port is reused unless -Restart is given.
# The defaults are the measured best settings on an RTX 2060 12 GB with 32 GB RAM (README "Speed",
# docs/model-notes.md).
#
# Options come first; the first word that is not one of them, and everything after it, goes to kc
# (kc's own flags such as -p pass through untouched; a lone -- before them also works).
# Paths can be changed with environment variables: KC_LLAMA_EXE, KC_IQ2_DIR, KC_ENGINE_EXE, KC_TRUNK, KC_PLE,
# KC_SLOT_DIR, KC_CPU_EXPERTS, KC_LOG_DIR. KC_DRAFT is how many tokens the engine drafts at a time (31; 0 turns
# drafting off).
function Env-Or([string]$Name, [string]$Default) {
    $v = [Environment]::GetEnvironmentVariable($Name)
    if ($v) { return $v } else { return $Default }
}
$Engine = $false; $Slots = 1; $Restart = $false; $NoWarm = $false; $ServerOnly = $false; $Stop = $false
$KcArgs = @()
for ($i = 0; $i -lt $args.Count; $i++) {
    $a = "$($args[$i])"
    switch ($a) {
        "-Engine" { $Engine = $true; continue }
        "-Slots" { $i++; $Slots = [int]"$($args[$i])"; continue }
        "-Restart" { $Restart = $true; continue }
        "-NoWarm" { $NoWarm = $true; continue }
        "-ServerOnly" { $ServerOnly = $true; continue }
        "-Stop" { $Stop = $true; continue }
        default {
            $rest = @($args[$i..($args.Count - 1)] | ForEach-Object { "$_" })
            if ($rest[0] -eq "--") { $rest = @($rest | Select-Object -Skip 1) }
            $KcArgs = $rest
            $i = $args.Count
        }
    }
}
if ($Slots -lt 1 -or $Slots -gt 2) { throw "-Slots must be 1 or 2" }
$LlamaExe = Env-Or KC_LLAMA_EXE "D:\llama.cpp\b13368-cu124\llama-server.exe"
$Iq2Dir = Env-Or KC_IQ2_DIR "C:\Files\Models\Qwen4-35B-A3B-GSQ-RCO-IQ2_S"
$EngineExe = Env-Or KC_ENGINE_EXE "D:\Files\Projects\kairos-code-engine\tools\qwen4\target\release\qwen4.exe"
$Trunk = Env-Or KC_TRUNK "D:\Files\Models\Qwen4-35b-A3-Uncensored\Qwen4-35B-A3B-Uncensored-AD-IQ4_XS-trunk.gguf"
$PleFile = Env-Or KC_PLE "F:\llama-ple\Qwen4-35B-A3B-Uncensored-AD-PLE.gguf"
$CpuExperts = Env-Or KC_CPU_EXPERTS "10"
$Draft = Env-Or KC_DRAFT "31"
$SlotDir = Env-Or KC_SLOT_DIR "D:\Files\kc-slots"
$LogDir = Env-Or KC_LOG_DIR "$HOME\.kairos-code\logs"
$ErrorActionPreference = "Stop"

function Test-Health([int]$Port) {
    try { return (Invoke-WebRequest "http://127.0.0.1:$Port/health" -UseBasicParsing -TimeoutSec 2).StatusCode -eq 200 }
    catch { return $false }
}

function Stop-ModelServers {
    $procs = @(Get-Process llama-server, qwen4 -ErrorAction SilentlyContinue)
    foreach ($p in $procs) { Write-Host "stopping $($p.Name) ($($p.Id))" }
    $procs | Stop-Process -Force
    # Wait for them to exit so their RAM and VRAM are free before the next one loads.
    $procs | Wait-Process -Timeout 30 -ErrorAction SilentlyContinue
}

if ($Stop) { Stop-ModelServers; return }

if ($Engine) {
    $port = 8090; $profileName = "qwen4-35b-engine"; $exe = $EngineExe
    $srvArgs = @("serve", "--model", $Trunk, "--ple", $PleFile, "--ram-experts", "--ctx", "131072", "--kv", "q8",
                 "--port", "$port", "--slot-save-path", $SlotDir, "--cpu-experts", $CpuExperts)
    if ($Draft -ne "0") { $srvArgs += @("--draft", $Draft) }
} else {
    $port = 8080; $exe = $LlamaExe
    $profileName = if ($Slots -gt 1) { "qwen4-35b-local-2slots" } else { "qwen4-35b-local" }
    # Two slots need room for a second 128k KV, so the MoE cache shrinks to 5 GB.
    $cache = if ($Slots -gt 1) { "5120" } else { "6656" }
    $srvArgs = @("-m", "$Iq2Dir\Qwen4-35B-A3B-GSQ-RCO-IQ2_S-00001-of-00002.gguf",
                 "--ple", "$Iq2Dir\Qwen4-35B-A3B-ngram-Q8_0.gguf",
                 "--load-mode", "dio", "--lazy-mode", "on", "-ngl", "99", "-fa", "on", "-ncmoe", "40",
                 "--moe-cache-mib", $cache, "-c", "$(131072 * $Slots)", "-ctk", "q8_0", "-ctv", "q8_0",
                 "--parallel", "$Slots", "--spec-type", "ngram-mod", "--jinja", "--alias", "qwen4-35b",
                 "--port", "$port", "--slot-save-path", ($SlotDir -replace '\\', '/'))
}

if ((Test-Health $port) -and -not $Restart) {
    Write-Host "model server already up on :$port, using it (-Restart starts it fresh)"
} else {
    if (-not (Test-Path $exe)) { throw "server not found: $exe (set KC_LLAMA_EXE or KC_ENGINE_EXE)" }
    Stop-ModelServers
    New-Item -ItemType Directory -Force $SlotDir, $LogDir | Out-Null
    $ts = Get-Date -Format "yyyyMMdd-HHmmss"
    $log = Join-Path $LogDir "$(if ($Engine) { 'qwen4' } else { 'llama-server' })-$ts"
    # Quote paths that hold spaces; Start-Process joins the list with spaces.
    $quoted = $srvArgs | ForEach-Object { if ($_ -match '\s') { "`"$_`"" } else { $_ } }
    Start-Process $exe -ArgumentList $quoted -WindowStyle Hidden `
        -RedirectStandardError "$log.log" -RedirectStandardOutput "$log.out" | Out-Null
    Write-Host "starting $(Split-Path $exe -Leaf) on :$port (log $log.log)"
    $t0 = Get-Date
    while (-not (Test-Health $port)) {
        if (((Get-Date) - $t0).TotalSeconds -gt 300) { throw "server not healthy after 300 s; see $log.log" }
        if (-not (Get-Process llama-server, qwen4 -ErrorAction SilentlyContinue)) { throw "server exited; see $log.log" }
        Start-Sleep 2
    }
    Write-Host "healthy after $([int]((Get-Date) - $t0).TotalSeconds) s"
    if (-not $NoWarm) {
        # The first request loads experts from disk; a short one now keeps that out of the first real turn.
        $body = '{"model":"qwen4-35b","messages":[{"role":"user","content":"Say hello and count to twenty."}],"max_tokens":64,"cache_prompt":false}'
        $t1 = Get-Date
        try {
            Invoke-RestMethod "http://127.0.0.1:$port/v1/chat/completions" -Method Post -ContentType "application/json" `
                -Body $body -TimeoutSec 600 | Out-Null
            Write-Host "warm-up done in $([int]((Get-Date) - $t1).TotalSeconds) s"
        } catch { Write-Host "warm-up failed: $_" }
    }
}

if ($ServerOnly) { return }

$kc = (Get-Command kc -ErrorAction SilentlyContinue).Source
if (-not $kc) { $kc = "$HOME\.kairos-code\bin\kc.exe" }
if (-not (Test-Path $kc)) { throw "kc not found; run install.ps1 first" }
$env:KC_PROFILE = $profileName
& $kc @KcArgs
exit $LASTEXITCODE

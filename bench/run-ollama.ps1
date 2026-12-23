#requires -Version 5.1
<#
.SYNOPSIS
  Runs the Stage 5b real-backend benchmark against the already-running Ollama
  server.

.DESCRIPTION
  Verifies `ollama ps` shows the requested model at 100% GPU with CONTEXT 4096,
  builds release loadgen (and gateway unless -SkipBuild), optionally calibrates
  direct-mode capacity, then runs each requested mode over the rate ladder and
  seed set. Every gateway run starts a fresh gateway on a free loopback port,
  executes one loadgen process against Ollama or the gateway, captures gateway
  /metrics, and stops the gateway. The Ollama server is never restarted or
  reconfigured.

  Raw artifacts are written under bench/results/raw/ollama:
    <run>.json / <run>.md                 loadgen raw records and summary
    <run>-gateway-metrics.json            gateway /metrics after the run
    <run>-meta.json                       mode, env, config, exit code, paths
    <run>-loadgen.log / .err              loadgen stdout / stderr
    <run>-gateway.log / .err              gateway stdout / stderr (gateway mode)
#>
[CmdletBinding()]
param(
    [object]$Modes = @('direct', 'gateway'),

    [object]$Rates = @(),
    [object]$RateFactors = @(0.8, 1.0, 1.3),
    [double]$CalibrationRate = 0.5,
    [double]$CalibrationDuration = 30.0,
    [int]$CalibrationSeed = 1,
    [switch]$SkipCalibration,

    [double]$Duration = 180.0,
    [object]$Seeds = @(1, 2, 3),
    [double]$ClientTimeout = 180.0,
    [string]$Mix = 'small=0.76,large=0.19,oversize=0.05',
    [string]$Model = 'qwen3:4b',
    [string]$OllamaUrl = 'http://127.0.0.1:11434',

    [int]$SmallPromptTokens = 200,
    [int]$SmallMaxTokens = 768,
    [int]$LargePromptTokens = 2500,
    [int]$LargeMaxTokens = 1024,
    [int]$OversizePromptTokens = 5000,
    [int]$OversizeMaxTokens = 1024,

    [int]$MaxConcurrent = 2,
    [int]$BackendParallel = 2,
    [int]$BackendContextTokens = 4096,
    [int]$TokenBudget = 8192,
    [int]$MaxQueue = 64,
    [int]$QueueWaitTimeoutMs = 60000,
    [int]$SchedulerAgingMs = 2000,

    [string]$OutDir = 'bench/results/raw/ollama',
    [switch]$SkipBuild,
    [switch]$Clean
)

$ErrorActionPreference = 'Stop'
$Invariant = [System.Globalization.CultureInfo]::InvariantCulture
$script:RepoRoot = Split-Path -Parent $PSScriptRoot
$script:GatewayExe = Join-Path $script:RepoRoot 'target/release/gateway.exe'
$script:LoadgenExe = Join-Path $script:RepoRoot 'target/release/loadgen.exe'
$script:CalibrationCapacity = $null
$script:RunResults = @()
$script:OllamaUrl = $OllamaUrl.TrimEnd('/')
$script:OllamaPsLine = ''

function Write-Step {
    param([string]$Message)
    Write-Host ("[{0}] {1}" -f (Get-Date -Format 'HH:mm:ss'), $Message)
}

function Format-Invariant {
    param([double]$Value, [string]$Format = '0.####')
    return $Value.ToString($Format, $Invariant)
}

function Format-Rate {
    param([double]$Rate)
    return (Format-Invariant -Value $Rate -Format '0.####')
}

function ConvertTo-StringList {
    param([object]$Value)
    $items = @()
    if ($null -eq $Value) { return $items }
    foreach ($entry in @($Value)) {
        if ($null -eq $entry) { continue }
        foreach ($part in ([string]$entry -split ',')) {
            $trimmed = $part.Trim()
            if ($trimmed) { $items += $trimmed }
        }
    }
    return $items
}

function ConvertTo-DoubleList {
    param([object]$Value)
    $items = @()
    foreach ($text in @(ConvertTo-StringList -Value $Value)) {
        $parsed = 0.0
        if (-not [double]::TryParse($text, [System.Globalization.NumberStyles]::Float, $Invariant, [ref]$parsed)) {
            throw "invalid number '$text'"
        }
        if ([double]::IsNaN($parsed) -or [double]::IsInfinity($parsed)) {
            throw "number must be finite: '$text'"
        }
        $items += $parsed
    }
    return $items
}

function ConvertTo-IntList {
    param([object]$Value)
    $items = @()
    foreach ($text in @(ConvertTo-StringList -Value $Value)) {
        $parsed = 0
        if (-not [int]::TryParse($text, [System.Globalization.NumberStyles]::Integer, $Invariant, [ref]$parsed)) {
            throw "invalid integer '$text'"
        }
        $items += $parsed
    }
    return $items
}

function Quote-Argument {
    param([string]$Value)
    if ($Value -match '[\s"]') {
        return '"' + ($Value -replace '"', '\"') + '"'
    }
    return $Value
}

function Get-FreePort {
    $listener = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, 0)
    $listener.Start()
    try { return [int]$listener.LocalEndpoint.Port } finally { $listener.Stop() }
}

function Wait-HttpOk {
    param(
        [string]$Url,
        [System.Diagnostics.Process]$Process,
        [string]$Label,
        [int]$TimeoutSec = 20
    )
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ((Get-Date) -lt $deadline) {
        if ($Process.HasExited) {
            throw "$Label exited with code $($Process.ExitCode) before $Url became ready"
        }
        try {
            $response = Invoke-WebRequest -Uri $Url -UseBasicParsing -TimeoutSec 1
            if ($response.StatusCode -ge 200 -and $response.StatusCode -lt 300) { return }
        } catch {
            # Service is still starting; retry until the deadline.
        }
        Start-Sleep -Milliseconds 100
    }
    throw "timed out after $TimeoutSec s waiting for $Label at $Url"
}

function Save-Json {
    param([object]$Value, [string]$Path)
    $json = $Value | ConvertTo-Json -Depth 12
    $encoding = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($Path, $json + "`n", $encoding)
}

function Start-WithEnvironment {
    param(
        [string]$Exe,
        [hashtable]$Environment,
        [string]$Stdout,
        [string]$Stderr
    )
    $saved = @{}
    foreach ($key in $Environment.Keys) {
        $saved[$key] = [Environment]::GetEnvironmentVariable($key, 'Process')
        [Environment]::SetEnvironmentVariable($key, [string]$Environment[$key], 'Process')
    }
    try {
        return Start-Process -FilePath $Exe -PassThru `
            -RedirectStandardOutput $Stdout -RedirectStandardError $Stderr `
            -WindowStyle Hidden
    } finally {
        foreach ($key in $Environment.Keys) {
            [Environment]::SetEnvironmentVariable($key, $saved[$key], 'Process')
        }
    }
}

function Stop-ServiceProcess {
    param([System.Diagnostics.Process]$Process, [string]$Label)
    if ($null -eq $Process) { return }
    if (-not $Process.HasExited) {
        Stop-Process -Id $Process.Id -Force -ErrorAction SilentlyContinue
        if (-not $Process.WaitForExit(5000)) {
            Write-Warning "$Label did not exit within 5 s after Stop-Process"
        }
    }
}

function Get-VerifiedOllamaPsLine {
    param([string]$ModelName)
    $output = @()
    try {
        $output = @(& ollama ps 2>&1 | ForEach-Object { [string]$_ })
    } catch {
        throw "failed to run 'ollama ps': $($_.Exception.Message)"
    }
    $matching = @($output | Where-Object {
        $_ -match [regex]::Escape($ModelName) -and $_ -match '100%\s+GPU'
    })
    if ($matching.Count -eq 0) {
        $tail = ($output | Select-Object -Last 10) -join "`n"
        throw "ollama ps does not show $ModelName at 100% GPU; stopping. Output:`n$tail"
    }
    $line = $matching[0].Trim()
    if ($line -notmatch '\s4096(\s|$)') {
        throw "ollama ps does not show CONTEXT 4096 for $ModelName; stopping. Line: $line"
    }
    return $line
}

function Get-GatewayEnv {
    param([int]$Port)
    return @{
        PORT = [string]$Port
        BACKEND_URL = $script:OllamaUrl
        MAX_CONCURRENT = [string]$script:MaxConcurrent
        BACKEND_PARALLEL = [string]$script:BackendParallel
        BACKEND_CONTEXT_TOKENS = [string]$script:BackendContextTokens
        TOKEN_BUDGET = [string]$script:TokenBudget
        ALLOW_APPROX_TOKENIZER = '1'
        MAX_QUEUE = [string]$script:MaxQueue
        QUEUE_WAIT_TIMEOUT_MS = [string]$script:QueueWaitTimeoutMs
        SCHEDULER_AGING_MS = [string]$script:SchedulerAgingMs
        RUST_LOG = 'warn'
    }
}

function Invoke-OllamaRun {
    param(
        [string]$Mode,
        [double]$Rate,
        [int]$Seed,
        [double]$RunDuration,
        [string]$RunKind,
        [double]$RateFactor = 0,
        [string]$LabelPrefix = ''
    )

    $rateTag = Format-Rate -Rate $Rate
    $baseName = if ($LabelPrefix) {
        "$LabelPrefix-r$rateTag-s$Seed"
    } else {
        "$Mode-r$rateTag-s$Seed"
    }
    $prefix = Join-Path $script:OutDir $baseName
    $gatewayPort = $null
    $gateway = $null
    $loadgen = $null
    $gatewayEnv = $null

    Write-Step ("run {0} rate={1} req/s seed={2} duration={3} s" -f `
        $baseName, $rateTag, $Seed, (Format-Invariant -Value $RunDuration))

    try {
        $targetUrl = "$($script:OllamaUrl)/v1/chat/completions"
        if ($Mode -eq 'gateway') {
            $gatewayPort = Get-FreePort
            $gatewayEnv = Get-GatewayEnv -Port $gatewayPort
            $gateway = Start-WithEnvironment -Exe $script:GatewayExe -Environment $gatewayEnv `
                -Stdout "$prefix-gateway.log" -Stderr "$prefix-gateway.err"
            Wait-HttpOk -Url "http://127.0.0.1:$gatewayPort/healthz" -Process $gateway `
                -Label 'gateway'
            $targetUrl = "http://127.0.0.1:$gatewayPort/v1/chat/completions"
        }

        $loadgenArgs = @(
            '--url', $targetUrl,
            '--rate', $rateTag,
            '--duration', (Format-Invariant -Value $RunDuration),
            '--seed', [string]$Seed,
            '--mix', $script:Mix,
            '--timeout', (Format-Invariant -Value $script:ClientTimeout),
            '--model', $script:Model,
            '--small-prompt-tokens', [string]$script:SmallPromptTokens,
            '--small-max-tokens', [string]$script:SmallMaxTokens,
            '--large-prompt-tokens', [string]$script:LargePromptTokens,
            '--large-max-tokens', [string]$script:LargeMaxTokens,
            '--oversize-prompt-tokens', [string]$script:OversizePromptTokens,
            '--oversize-max-tokens', [string]$script:OversizeMaxTokens,
            '--out', $prefix
        )
        $loadgenArgString = ($loadgenArgs | ForEach-Object { Quote-Argument -Value $_ }) -join ' '
        $loadgen = Start-Process -FilePath $script:LoadgenExe -ArgumentList $loadgenArgString `
            -PassThru -RedirectStandardOutput "$prefix-loadgen.log" `
            -RedirectStandardError "$prefix-loadgen.err" -WindowStyle Hidden
        $null = $loadgen.Handle

        $loadgenTimeoutSec = [int][math]::Ceiling($RunDuration + $script:ClientTimeout + 120.0)
        if (-not $loadgen.WaitForExit($loadgenTimeoutSec * 1000)) {
            Stop-ServiceProcess -Process $loadgen -Label 'loadgen'
            throw "loadgen exceeded $loadgenTimeoutSec s for $baseName"
        }
        $loadgen.Refresh()
        if ($loadgen.ExitCode -ne 0) {
            throw "loadgen exited with code $($loadgen.ExitCode) for $baseName"
        }

        $loadgenJsonPath = "$prefix.json"
        if (-not (Test-Path -LiteralPath $loadgenJsonPath)) {
            throw "loadgen did not write $loadgenJsonPath"
        }
        $loadgenJson = Get-Content -LiteralPath $loadgenJsonPath -Raw | ConvertFrom-Json

        $gatewayMetrics = $null
        if ($gateway) {
            Start-Sleep -Milliseconds 100
            $gatewayMetrics = Invoke-RestMethod -Uri "http://127.0.0.1:$gatewayPort/metrics" -TimeoutSec 5
            Save-Json -Value $gatewayMetrics -Path "$prefix-gateway-metrics.json"
        }

        $meta = [ordered]@{
            schema_version = 1
            run_kind = $RunKind
            base_name = $baseName
            mode = $Mode
            rate = $Rate
            rate_factor = $RateFactor
            seed = $Seed
            duration_s = $RunDuration
            mix = $script:Mix
            model = $script:Model
            class_limits = [ordered]@{
                small_prompt_tokens = $script:SmallPromptTokens
                small_max_tokens = $script:SmallMaxTokens
                large_prompt_tokens = $script:LargePromptTokens
                large_max_tokens = $script:LargeMaxTokens
                oversize_prompt_tokens = $script:OversizePromptTokens
                oversize_max_tokens = $script:OversizeMaxTokens
            }
            client_timeout_s = $script:ClientTimeout
            calibration_capacity_req_s = $script:CalibrationCapacity
            ollama_url = $script:OllamaUrl
            gateway_port = $gatewayPort
            gateway_env = $gatewayEnv
            loadgen_exit_code = $loadgen.ExitCode
            loadgen_wall_s = $loadgenJson.wall_s
            planned_requests = $loadgenJson.planned_requests
            completed_requests = $loadgenJson.completed_requests
            started_at_unix_ms = $loadgenJson.started_at_unix_ms
            finished_at_unix_ms = $loadgenJson.finished_at_unix_ms
            loadgen_json = "$baseName.json"
            loadgen_markdown = "$baseName.md"
            gateway_metrics = if ($gateway) { "$baseName-gateway-metrics.json" } else { $null }
        }
        Save-Json -Value $meta -Path "$prefix-meta.json"

        return [pscustomobject]@{
            Mode = $Mode
            Rate = $Rate
            Seed = $Seed
            BaseName = $baseName
            WallS = [double]$loadgenJson.wall_s
            Success = [int]$loadgenJson.summary.overall.success
            Completed = [int]$loadgenJson.completed_requests
            GatewayMetrics = $gatewayMetrics
        }
    } finally {
        Stop-ServiceProcess -Process $gateway -Label 'gateway'
    }
}

# ---------------------------------------------------------------------------
# Normalize list-valued parameters and validate before building or running
# ---------------------------------------------------------------------------

$allowedModes = @('direct', 'gateway')
$modeList = @(ConvertTo-StringList -Value $Modes)
if ($modeList.Count -eq 0) { throw 'at least one mode is required' }
foreach ($mode in $modeList) {
    if ($allowedModes -notcontains $mode) {
        throw "unknown mode '$mode'; expected one of $($allowedModes -join ', ')"
    }
}
$rateList = @(ConvertTo-DoubleList -Value $Rates)
$factorList = @(ConvertTo-DoubleList -Value $RateFactors)
if ($factorList.Count -eq 0 -and $rateList.Count -eq 0) {
    throw 'provide -Rates or a non-empty -RateFactors list'
}
$seedList = @(ConvertTo-IntList -Value $Seeds)
if ($seedList.Count -eq 0) { throw 'at least one seed is required' }
if ($Duration -le 0) { throw '-Duration must be positive' }
if ($ClientTimeout -le 0) { throw '-ClientTimeout must be positive' }
foreach ($limit in @($SmallPromptTokens, $SmallMaxTokens, $LargePromptTokens, $LargeMaxTokens,
    $OversizePromptTokens, $OversizeMaxTokens)) {
    if ($limit -le 0) { throw 'prompt/max token limits must be positive' }
}

# ---------------------------------------------------------------------------
# Verify Ollama before doing anything else
# ---------------------------------------------------------------------------

$script:OllamaPsLine = Get-VerifiedOllamaPsLine -ModelName $Model
Write-Step "ollama ps verified: $($script:OllamaPsLine)"

# ---------------------------------------------------------------------------
# Setup
# ---------------------------------------------------------------------------

$script:OutDir = if ([System.IO.Path]::IsPathRooted($OutDir)) {
    $OutDir
} else {
    Join-Path $script:RepoRoot $OutDir
}
New-Item -ItemType Directory -Force -Path $script:OutDir | Out-Null

if ($Clean) {
    Write-Step "cleaning $script:OutDir"
    Get-ChildItem -LiteralPath $script:OutDir -File |
        Where-Object { $_.Extension -in @('.json', '.md', '.log', '.err') } |
        Remove-Item -Force
}

if (-not $SkipBuild) {
    Write-Step 'building release binaries (gateway, loadgen)'
    Push-Location $script:RepoRoot
    try {
        $previousErrorAction = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        try {
            & cargo build --release -p gateway -p loadgen 2>&1 |
                ForEach-Object { [string]$_ }
            $buildExit = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $previousErrorAction
        }
        if ($buildExit -ne 0) { throw "cargo build failed with exit code $buildExit" }
    } finally {
        Pop-Location
    }
}

if (-not (Test-Path -LiteralPath $script:LoadgenExe)) {
    throw "missing binary $script:LoadgenExe; run without -SkipBuild"
}
if (($modeList -contains 'gateway') -and -not (Test-Path -LiteralPath $script:GatewayExe)) {
    throw "missing binary $script:GatewayExe; run without -SkipBuild"
}

if ($rateList.Count -gt 0 -and -not $SkipCalibration) {
    Write-Step 'explicit -Rates supplied; skipping calibration'
    $SkipCalibration = $true
}

$ratesToRun = @()
if ($rateList.Count -gt 0) {
    $ratesToRun = @($rateList | Sort-Object -Unique)
} elseif ($SkipCalibration) {
    throw 'no rates: pass -Rates or allow calibration'
} else {
    Write-Step ("calibration: direct mode, rate={0} req/s, duration={1} s, seed={2}" -f `
        (Format-Invariant -Value $CalibrationRate),
        (Format-Invariant -Value $CalibrationDuration),
        $CalibrationSeed)
    $calibration = Invoke-OllamaRun -Mode 'direct' -Rate $CalibrationRate `
        -Seed $CalibrationSeed -RunDuration $CalibrationDuration `
        -RunKind 'calibration' -LabelPrefix 'calibration'
    if ($calibration.WallS -le 0) { throw 'calibration wall time was zero' }
    $script:CalibrationCapacity = $calibration.Success / $calibration.WallS
    if ($script:CalibrationCapacity -le 0) {
        throw 'calibration produced zero successful requests'
    }
    Write-Step ("calibration capacity: {0} successful req/s ({1} successes over {2} s wall)" -f `
        (Format-Invariant -Value $script:CalibrationCapacity -Format '0.0000'), `
        $calibration.Success, `
        (Format-Invariant -Value $calibration.WallS -Format '0.000'))
    $ratesToRun = @($factorList | ForEach-Object {
        [math]::Round($script:CalibrationCapacity * $_, 4)
    } | Where-Object { $_ -gt 0 } | Sort-Object -Unique)
}

if ($ratesToRun.Count -eq 0) { throw 'no positive rates to run' }

Write-Step ("modes: {0}" -f ($modeList -join ', '))
Write-Step ("rates: {0}" -f (($ratesToRun | ForEach-Object { Format-Rate -Rate $_ }) -join ', '))
Write-Step ("seeds: {0}; duration: {1} s; runs: {2}" -f `
    ($seedList -join ', '),
    (Format-Invariant -Value $Duration),
    ($modeList.Count * $ratesToRun.Count * $seedList.Count))

$gitCommit = 'unknown'
$gitDescribe = 'unknown'
try {
    $gitCommit = (& git -C $script:RepoRoot rev-parse --short HEAD 2>$null | Out-String).Trim()
    $gitDescribe = (& git -C $script:RepoRoot describe --always --dirty 2>$null | Out-String).Trim()
} catch {
    # Git metadata is informative only.
}
if (-not $gitCommit) { $gitCommit = 'unknown' }
if (-not $gitDescribe) { $gitDescribe = 'unknown' }

$plan = [ordered]@{
    schema_version = 1
    generated_at_unix_ms = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    repo_root = $script:RepoRoot
    git_commit = $gitCommit
    git_describe = $gitDescribe
    powershell_version = $PSVersionTable.PSVersion.ToString()
    os_version = [System.Environment]::OSVersion.VersionString
    modes = $modeList
    rates = $ratesToRun
    rate_factors = $factorList
    calibration = [ordered]@{
        skipped = [bool]$SkipCalibration
        rate = $CalibrationRate
        duration_s = $CalibrationDuration
        seed = $CalibrationSeed
        capacity_req_s = $script:CalibrationCapacity
    }
    duration_s = $Duration
    seeds = $seedList
    mix = $Mix
    model = $Model
    ollama_url = $script:OllamaUrl
    ollama_ps = $script:OllamaPsLine
    class_limits = [ordered]@{
        small_prompt_tokens = $SmallPromptTokens
        small_max_tokens = $SmallMaxTokens
        large_prompt_tokens = $LargePromptTokens
        large_max_tokens = $LargeMaxTokens
        oversize_prompt_tokens = $OversizePromptTokens
        oversize_max_tokens = $OversizeMaxTokens
    }
    client_timeout_s = $ClientTimeout
    max_concurrent = $MaxConcurrent
    backend_parallel = $BackendParallel
    backend_context_tokens = $BackendContextTokens
    token_budget = $TokenBudget
    max_queue = $MaxQueue
    queue_wait_timeout_ms = $QueueWaitTimeoutMs
    scheduler_aging_ms = $SchedulerAgingMs
    out_dir = $script:OutDir
}
Save-Json -Value $plan -Path (Join-Path $script:OutDir 'plan.json')

# ---------------------------------------------------------------------------
# Measurement runs
# ---------------------------------------------------------------------------

$runIndex = 0
$totalRuns = $modeList.Count * $ratesToRun.Count * $seedList.Count
foreach ($mode in $modeList) {
    foreach ($rate in $ratesToRun) {
        $factor = $null
        if ($script:CalibrationCapacity -and $script:CalibrationCapacity -gt 0) {
            $factor = $rate / $script:CalibrationCapacity
        }
        foreach ($seed in $seedList) {
            $runIndex += 1
            Write-Step ("[{0}/{1}] {2}" -f $runIndex, $totalRuns, $mode)
            $result = Invoke-OllamaRun -Mode $mode -Rate $rate -Seed $seed `
                -RunDuration $Duration -RunKind 'measurement' `
                -RateFactor ([double]$factor)
            $script:RunResults += $result
        }
    }
}

$manifest = [ordered]@{
    schema_version = 1
    generated_at_unix_ms = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    plan = 'plan.json'
    runs = @($script:RunResults | ForEach-Object {
        [ordered]@{
            mode = $_.Mode
            rate = $_.Rate
            seed = $_.Seed
            base_name = $_.BaseName
            wall_s = $_.WallS
            success = $_.Success
            completed = $_.Completed
            gateway_context_rejected_total = if ($_.GatewayMetrics) { $_.GatewayMetrics.context_rejected_total } else { $null }
            gateway_rejected_total = if ($_.GatewayMetrics) { $_.GatewayMetrics.rejected_total } else { $null }
            gateway_queue_timeout_total = if ($_.GatewayMetrics) { $_.GatewayMetrics.queue_timeout_total } else { $null }
        }
    })
}
Save-Json -Value $manifest -Path (Join-Path $script:OutDir 'manifest.json')

Write-Step ("done: {0} runs; raw artifacts in {1}" -f $script:RunResults.Count, $script:OutDir)

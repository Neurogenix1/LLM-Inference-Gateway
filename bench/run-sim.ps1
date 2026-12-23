#requires -Version 5.1
<#
.SYNOPSIS
  Runs the Stage 5a calibrated simulator benchmark.

.DESCRIPTION
  Builds release binaries, optionally calibrates direct-mode capacity, then runs
  the requested modes over a rate ladder and seed set. Every run starts a fresh
  mock backend (and gateway when the mode uses one), executes one loadgen
  process, captures mock /stats and gateway /metrics, and stops both services.

  Raw artifacts are written under bench/results/raw:
    <run>.json / <run>.md                 loadgen raw records and summary
    <run>-mock-stats.json                 mock /stats after the run
    <run>-gateway-metrics.json            gateway /metrics after the run
    <run>-meta.json                       mode, env, ports, exit code, paths
    <run>-loadgen.log / .err              loadgen stdout / stderr
    <run>-mock.log / .err                 mock stdout / stderr
    <run>-gateway.log / .err              gateway stdout / stderr

.PARAMETER Modes
  direct              loadgen -> mock, no gateway
  slots-only          gateway TOKEN_BUDGET=0, strict FIFO slot queue
  hybrid-fifo         gateway TOKEN_BUDGET=KV_POOL_TOKENS, SCHEDULER_AGING_MS=0
  hybrid-aging        gateway TOKEN_BUDGET=KV_POOL_TOKENS, SCHEDULER_AGING_MS=2000
  hybrid-aging-<ms>   gateway TOKEN_BUDGET=KV_POOL_TOKENS, SCHEDULER_AGING_MS=<ms>
                      (supported sweep values: 0, 2000, 15000, 600000)

.PARAMETER Rates
  Explicit offered rates in req/s. When omitted, a calibration run estimates
  direct-mode successful-request capacity and RateFactors scale it.

.PARAMETER RateFactors
  Multipliers applied to the calibration capacity (default 0.5, 0.8, 1.0, 1.3,
  1.7).

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File bench/run-sim.ps1

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File bench/run-sim.ps1 -Modes direct,slots-only `
    -Rates 0.3,0.6 -Seeds 1 -Duration 10 -SkipCalibration -OutDir bench/results/smoke
#>
[CmdletBinding()]
param(
    # Accepts either a string array (PowerShell call) or a comma-separated
    # string (powershell -File call, which passes one string per parameter).
    [object]$Modes = @('direct', 'slots-only', 'hybrid-fifo', 'hybrid-aging'),

    [object]$Rates = @(),
    [object]$RateFactors = @(0.5, 0.8, 1.0, 1.3, 1.7),
    [double]$CalibrationRate = 1.0,
    [double]$CalibrationDuration = 20.0,
    [int]$CalibrationSeed = 1,
    [switch]$SkipCalibration,

    [double]$Duration = 60.0,
    [object]$Seeds = @(1, 2, 3),
    [double]$ClientTimeout = 120.0,
    [string]$Mix = 'small=0.8,large=0.2',

    [int]$SimParallel = 4,
    [string]$SimDecodeTps = '76.6,58.9,39.48,38.44',
    [double]$SimPrefillTps = 1500.0,
    [int]$KvPoolTokens = 8192,
    [int]$MaxConcurrent = 4,
    [int]$MaxQueue = 64,
    [int]$QueueWaitTimeoutMs = 30000,

    [string]$OutDir = 'bench/results/raw',
    [switch]$SkipBuild,
    [switch]$Clean
)

$ErrorActionPreference = 'Stop'
$Invariant = [System.Globalization.CultureInfo]::InvariantCulture
$script:RepoRoot = Split-Path -Parent $PSScriptRoot
$script:MockExe = Join-Path $script:RepoRoot 'target/release/mock-backend.exe'
$script:GatewayExe = Join-Path $script:RepoRoot 'target/release/gateway.exe'
$script:LoadgenExe = Join-Path $script:RepoRoot 'target/release/loadgen.exe'
$script:CalibrationCapacity = $null
$script:RunResults = @()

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
    if ($null -eq $Value) {
        return $items
    }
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
    try {
        return [int]$listener.LocalEndpoint.Port
    } finally {
        $listener.Stop()
    }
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
            if ($response.StatusCode -ge 200 -and $response.StatusCode -lt 300) {
                return
            }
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
    if ($null -eq $Process) {
        return
    }
    if (-not $Process.HasExited) {
        Stop-Process -Id $Process.Id -Force -ErrorAction SilentlyContinue
        if (-not $Process.WaitForExit(5000)) {
            Write-Warning "$Label did not exit within 5 s after Stop-Process"
        }
    }
}

function Get-ModeConfig {
    param([string]$Mode)
    switch ($Mode) {
        'direct' {
            return [pscustomobject]@{ Gateway = $false; TokenBudget = 0; AgingMs = 0 }
        }
        'slots-only' {
            return [pscustomobject]@{ Gateway = $true; TokenBudget = 0; AgingMs = 0 }
        }
        'hybrid-fifo' {
            return [pscustomobject]@{
                Gateway = $true
                TokenBudget = $script:KvPoolTokens
                AgingMs = 0
            }
        }
        'hybrid-aging' {
            return [pscustomobject]@{
                Gateway = $true
                TokenBudget = $script:KvPoolTokens
                AgingMs = 2000
            }
        }
        'hybrid-aging-0' {
            return [pscustomobject]@{
                Gateway = $true
                TokenBudget = $script:KvPoolTokens
                AgingMs = 0
            }
        }
        'hybrid-aging-2000' {
            return [pscustomobject]@{
                Gateway = $true
                TokenBudget = $script:KvPoolTokens
                AgingMs = 2000
            }
        }
        'hybrid-aging-15000' {
            return [pscustomobject]@{
                Gateway = $true
                TokenBudget = $script:KvPoolTokens
                AgingMs = 15000
            }
        }
        'hybrid-aging-600000' {
            return [pscustomobject]@{
                Gateway = $true
                TokenBudget = $script:KvPoolTokens
                AgingMs = 600000
            }
        }
        default {
            throw "unknown mode $Mode"
        }
    }
}

function Invoke-BenchRun {
    param(
        [string]$Mode,
        [double]$Rate,
        [int]$Seed,
        [double]$RunDuration,
        [string]$RunKind,
        [double]$RateFactor = 0,
        [string]$LabelPrefix = ''
    )

    $modeConfig = Get-ModeConfig -Mode $Mode
    $rateTag = Format-Rate -Rate $Rate
    $baseName = if ($LabelPrefix) {
        "$LabelPrefix-r$rateTag-s$Seed"
    } else {
        "$Mode-r$rateTag-s$Seed"
    }
    $prefix = Join-Path $script:OutDir $baseName
    $mockPort = Get-FreePort
    $gatewayPort = Get-FreePort
    while ($gatewayPort -eq $mockPort) {
        $gatewayPort = Get-FreePort
    }

    $mockEnv = @{
        PORT = [string]$mockPort
        SIM_PARALLEL = [string]$script:SimParallel
        SIM_DECODE_TPS = [string]$script:SimDecodeTps
        SIM_PREFILL_TPS = (Format-Invariant -Value $script:SimPrefillTps)
        KV_POOL_TOKENS = [string]$script:KvPoolTokens
        RUST_LOG = 'warn'
    }
    $gatewayEnv = @{
        PORT = [string]$gatewayPort
        BACKEND_URL = "http://127.0.0.1:$mockPort"
        MAX_CONCURRENT = [string]$script:MaxConcurrent
        MAX_QUEUE = [string]$script:MaxQueue
        QUEUE_WAIT_TIMEOUT_MS = [string]$script:QueueWaitTimeoutMs
        SCHEDULER_AGING_MS = [string]$modeConfig.AgingMs
        TOKEN_BUDGET = [string]$modeConfig.TokenBudget
        BACKEND_CONTEXT_TOKENS = '0'
        ALLOW_APPROX_TOKENIZER = '1'
        DEFAULT_MAX_OUTPUT_TOKENS = '2048'
        MAX_OUTPUT_TOKENS = '2048'
        RUST_LOG = 'warn'
    }

    $mock = $null
    $gateway = $null
    $loadgen = $null
    Write-Step ("run {0} rate={1} req/s seed={2} duration={3} s" -f `
        $baseName, $rateTag, $Seed, (Format-Invariant -Value $RunDuration))

    try {
        $mock = Start-WithEnvironment -Exe $script:MockExe -Environment $mockEnv `
            -Stdout "$prefix-mock.log" -Stderr "$prefix-mock.err"
        Wait-HttpOk -Url "http://127.0.0.1:$mockPort/stats" -Process $mock `
            -Label 'mock backend'

        $targetUrl = "http://127.0.0.1:$mockPort/v1/chat/completions"
        if ($modeConfig.Gateway) {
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
            '--out', $prefix
        )
        $loadgenArgString = ($loadgenArgs | ForEach-Object { Quote-Argument -Value $_ }) -join ' '
        $loadgen = Start-Process -FilePath $script:LoadgenExe -ArgumentList $loadgenArgString `
            -PassThru -RedirectStandardOutput "$prefix-loadgen.log" `
            -RedirectStandardError "$prefix-loadgen.err" -WindowStyle Hidden
        # PowerShell 5.1 only exposes ExitCode after the process handle has
        # been opened; without this, ExitCode is empty even after WaitForExit.
        $null = $loadgen.Handle

        # Allow the arrival window plus a generous drain for queued work.
        $loadgenTimeoutSec = [int][math]::Ceiling($RunDuration + $script:ClientTimeout + 60.0)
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

        $mockStats = Invoke-RestMethod -Uri "http://127.0.0.1:$mockPort/stats" -TimeoutSec 5
        Save-Json -Value $mockStats -Path "$prefix-mock-stats.json"

        $gatewayMetrics = $null
        if ($gateway) {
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
            client_timeout_s = $script:ClientTimeout
            calibration_capacity_req_s = $script:CalibrationCapacity
            mock_port = $mockPort
            gateway_port = if ($gateway) { $gatewayPort } else { $null }
            mock_env = $mockEnv
            gateway_env = if ($gateway) { $gatewayEnv } else { $null }
            loadgen_exit_code = $loadgen.ExitCode
            loadgen_wall_s = $loadgenJson.wall_s
            planned_requests = $loadgenJson.planned_requests
            completed_requests = $loadgenJson.completed_requests
            started_at_unix_ms = $loadgenJson.started_at_unix_ms
            finished_at_unix_ms = $loadgenJson.finished_at_unix_ms
            loadgen_json = "$baseName.json"
            loadgen_markdown = "$baseName.md"
            mock_stats = "$baseName-mock-stats.json"
            gateway_metrics = if ($gateway) { "$baseName-gateway-metrics.json" } else { $null }
        }
        Save-Json -Value $meta -Path "$prefix-meta.json"

        return [pscustomobject]@{
            Mode = $Mode
            Rate = $Rate
            Seed = $Seed
            BaseName = $baseName
            Prefix = $prefix
            WallS = [double]$loadgenJson.wall_s
            Success = [int]$loadgenJson.summary.overall.success
            Completed = [int]$loadgenJson.completed_requests
            MockStats = $mockStats
            GatewayMetrics = $gatewayMetrics
        }
    } finally {
        Stop-ServiceProcess -Process $gateway -Label 'gateway'
        Stop-ServiceProcess -Process $mock -Label 'mock backend'
    }
}

# ---------------------------------------------------------------------------
# Normalize list-valued parameters and validate before building or running
# ---------------------------------------------------------------------------

$allowedModes = @('direct', 'slots-only', 'hybrid-fifo', 'hybrid-aging',
    'hybrid-aging-0', 'hybrid-aging-2000', 'hybrid-aging-15000', 'hybrid-aging-600000')
$modeList = @(ConvertTo-StringList -Value $Modes)
if ($modeList.Count -eq 0) {
    throw 'at least one mode is required'
}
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
if ($seedList.Count -eq 0) {
    throw 'at least one seed is required'
}
if ($Duration -le 0) {
    throw '-Duration must be positive'
}
if ($ClientTimeout -le 0) {
    throw '-ClientTimeout must be positive'
}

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
    Write-Step 'building release binaries'
    Push-Location $script:RepoRoot
    try {
        # PowerShell 5.1 turns native stderr into NativeCommandError under
        # ErrorActionPreference=Stop, which fails an otherwise successful build
        # when the caller redirects the script's streams. Merge cargo output
        # into the success stream while the build runs and check its exit code.
        $previousErrorAction = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        try {
            & cargo build --release -p gateway -p mock-backend -p loadgen 2>&1 |
                ForEach-Object { [string]$_ }
            $buildExit = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $previousErrorAction
        }
        if ($buildExit -ne 0) {
            throw "cargo build failed with exit code $buildExit"
        }
    } finally {
        Pop-Location
    }
}

foreach ($exe in @($script:MockExe, $script:LoadgenExe)) {
    if (-not (Test-Path -LiteralPath $exe)) {
        throw "missing binary $exe; run without -SkipBuild"
    }
}
if (($modeList | Where-Object { $_ -ne 'direct' }).Count -gt 0 -and
    -not (Test-Path -LiteralPath $script:GatewayExe)) {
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
    $calibration = Invoke-BenchRun -Mode 'direct' -Rate $CalibrationRate `
        -Seed $CalibrationSeed -RunDuration $CalibrationDuration `
        -RunKind 'calibration' -LabelPrefix 'calibration'
    if ($calibration.WallS -le 0) {
        throw 'calibration wall time was zero'
    }
    $script:CalibrationCapacity = $calibration.Success / $calibration.WallS
    if ($script:CalibrationCapacity -le 0) {
        throw 'calibration produced zero successful requests'
    }
    Write-Step ("calibration capacity: {0} successful req/s ({1} successes over {2} s wall)" -f `
        (Format-Invariant -Value $script:CalibrationCapacity -Format '0.0000'),
        $calibration.Success,
        (Format-Invariant -Value $calibration.WallS -Format '0.000'))
    $ratesToRun = @($factorList | ForEach-Object {
        [math]::Round($script:CalibrationCapacity * $_, 4)
    } | Where-Object { $_ -gt 0 } | Sort-Object -Unique)
}

if ($ratesToRun.Count -eq 0) {
    throw 'no positive rates to run'
}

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
    # Git metadata is informative only; the benchmark does not depend on it.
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
    client_timeout_s = $ClientTimeout
    sim_parallel = $SimParallel
    sim_decode_tps = $SimDecodeTps
    sim_prefill_tps = $SimPrefillTps
    kv_pool_tokens = $KvPoolTokens
    max_concurrent = $MaxConcurrent
    max_queue = $MaxQueue
    queue_wait_timeout_ms = $QueueWaitTimeoutMs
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
            $result = Invoke-BenchRun -Mode $mode -Rate $rate -Seed $seed `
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
            mock_kv_failures = $_.MockStats.kv_failures
            gateway_rejected_total = if ($_.GatewayMetrics) { $_.GatewayMetrics.rejected_total } else { $null }
            gateway_queue_timeout_total = if ($_.GatewayMetrics) { $_.GatewayMetrics.queue_timeout_total } else { $null }
        }
    })
}
Save-Json -Value $manifest -Path (Join-Path $script:OutDir 'manifest.json')

Write-Step ("done: {0} runs; raw artifacts in {1}" -f $script:RunResults.Count, $script:OutDir)

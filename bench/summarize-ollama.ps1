#requires -Version 5.1
<#
.SYNOPSIS
  Builds bench/results/SUMMARY-ollama.md from the Stage 5b real-backend runs.

.DESCRIPTION
  Reads plan.json, every *-meta.json measurement run, and the corresponding
  loadgen JSON and gateway /metrics snapshots. Latency percentiles are pooled
  across seeds from the raw successful loadgen records using nearest-rank
  percentiles. Empty-content counts come from the loadgen's saw_content field.
  Oversize silent truncation is counted from successful HTTP 200 records whose
  usage.prompt_tokens is far below the configured oversize prompt target.

  This script only aggregates facts. It does not interpret which mode or config
  is "better".
#>
[CmdletBinding()]
param(
    [string]$RawDir = 'bench/results/raw/ollama',
    [string]$OutFile = 'bench/results/SUMMARY-ollama.md'
)

$ErrorActionPreference = 'Stop'
$Invariant = [System.Globalization.CultureInfo]::InvariantCulture
$script:RepoRoot = Split-Path -Parent $PSScriptRoot

function Format-Rate {
    param([double]$Rate)
    return $Rate.ToString('0.####', $Invariant)
}

function Format-Number {
    param([double]$Value, [string]$Format = '0.####')
    return $Value.ToString($Format, $Invariant)
}

function Format-Ms {
    param([double]$Value)
    return $Value.ToString('F1', $Invariant)
}

function Format-Count {
    param([double]$Value)
    return $Value.ToString('F0', $Invariant)
}

function Format-Percent {
    param([int]$Count, [int]$Total)
    if ($Total -le 0) { return '-' }
    $rate = ([double]$Count / [double]$Total) * 100.0
    return (Format-Number -Value $rate -Format 'F2') + '%'
}

function Get-ModeOrder {
    param([string]$Mode)
    if ($Mode -eq 'direct') { return 0 }
    if ($Mode -eq 'gateway') { return 1 }
    return 99
}

function New-ClassAccumulator {
    return [pscustomobject]@{
        Requests = 0
        Success = 0
        ExplicitReject = 0
        Failure = 0
        Other = 0
        Explicit413 = 0
        Success200 = 0
        Truncated = 0
        EmptyContent = 0
        CompletionTokens = 0.0
        RejectCodes = @{}
        FailureCodes = @{}
        OtherCodes = @{}
        TotalValues = [System.Collections.ArrayList]::new()
        TtftValues = [System.Collections.ArrayList]::new()
        PromptTokenValues = [System.Collections.ArrayList]::new()
        SeedTotalP50 = [System.Collections.ArrayList]::new()
        SeedTtftP50 = [System.Collections.ArrayList]::new()
        SeedGoodput = [System.Collections.ArrayList]::new()
    }
}

function Add-CodeCount {
    param([hashtable]$Map, [string]$Code)
    if (-not $Map.ContainsKey($Code)) { $Map[$Code] = 0 }
    $Map[$Code] = [int]$Map[$Code] + 1
}

function Get-Percentile {
    param($Values, [double]$Fraction)
    if ($null -eq $Values) { return $null }
    $numbers = [System.Collections.Generic.List[double]]::new()
    foreach ($value in $Values) {
        if ($null -ne $value) { [void]$numbers.Add([double]$value) }
    }
    if ($numbers.Count -eq 0) { return $null }
    $array = $numbers.ToArray()
    [Array]::Sort($array)
    $index = [int][math]::Ceiling($Fraction * $array.Length) - 1
    if ($index -lt 0) { $index = 0 }
    if ($index -ge $array.Length) { $index = $array.Length - 1 }
    return [double]$array[$index]
}

function Get-RangeText {
    param($Values, [string]$Format = 'F1')
    $numbers = @($Values | Where-Object { $null -ne $_ } | ForEach-Object { [double]$_ })
    if ($numbers.Count -eq 0) { return '-' }
    $min = $numbers[0]
    $max = $numbers[0]
    foreach ($number in $numbers) {
        if ($number -lt $min) { $min = $number }
        if ($number -gt $max) { $max = $number }
    }
    return "$(Format-Number -Value $min -Format $Format) - $(Format-Number -Value $max -Format $Format)"
}

function Format-P50Range {
    param($Values, $SeedP50s)
    if ($null -eq $Values -or $Values.Count -eq 0) { return '-' }
    $p50 = Get-Percentile -Values $Values -Fraction 0.5
    if ($null -eq $p50) { return '-' }
    $text = Format-Ms -Value ([double]$p50)
    if ($null -ne $SeedP50s -and $SeedP50s.Count -gt 0) {
        $text += " [$(Get-RangeText -Values $SeedP50s -Format 'F1')]"
    }
    return $text
}

function Format-PercentileCell {
    param($Values, [double]$Fraction, [int]$MinSamples)
    if ($null -eq $Values -or $Values.Count -lt $MinSamples) { return '-' }
    $p = Get-Percentile -Values $Values -Fraction $Fraction
    if ($null -eq $p) { return '-' }
    return Format-Ms -Value ([double]$p)
}

function Format-PromptStats {
    param($Values)
    $numbers = @($Values | Where-Object { $null -ne $_ } | ForEach-Object { [double]$_ })
    if ($numbers.Count -eq 0) { return '-' }
    $min = $numbers[0]
    $max = $numbers[0]
    foreach ($number in $numbers) {
        if ($number -lt $min) { $min = $number }
        if ($number -gt $max) { $max = $number }
    }
    $median = Get-Percentile -Values $numbers -Fraction 0.5
    return "$(Format-Count -Value $min) / $(Format-Count -Value $median) / $(Format-Count -Value $max)"
}

function Format-CodeSummary {
    param([int]$Count, [hashtable]$Codes)
    if ($Count -eq 0) { return '0' }
    if ($null -eq $Codes -or $Codes.Count -eq 0) { return [string]$Count }
    $parts = @($Codes.Keys | Sort-Object | ForEach-Object { "$_=$($Codes[$_])" })
    return "$Count ($($parts -join ', '))"
}

function Format-GoodputCell {
    param($SeedGoodput)
    $numbers = @($SeedGoodput | ForEach-Object { [double]$_ })
    if ($numbers.Count -eq 0) { return '-' }
    $sum = 0.0
    foreach ($number in $numbers) { $sum += $number }
    $mean = $sum / $numbers.Count
    $min = $numbers[0]; $max = $numbers[0]
    foreach ($number in $numbers) {
        if ($number -lt $min) { $min = $number }
        if ($number -gt $max) { $max = $number }
    }
    return "$(Format-Number -Value $mean -Format 'F2') [$(Format-Number -Value $min -Format 'F2') - $(Format-Number -Value $max -Format 'F2')]"
}

$rawPath = if ([System.IO.Path]::IsPathRooted($RawDir)) {
    $RawDir
} else {
    Join-Path $script:RepoRoot $RawDir
}
$outPath = if ([System.IO.Path]::IsPathRooted($OutFile)) {
    $OutFile
} else {
    Join-Path $script:RepoRoot $OutFile
}
if (-not (Test-Path -LiteralPath $rawPath)) {
    throw "raw directory not found: $rawPath"
}

$plan = $null
$planPath = Join-Path $rawPath 'plan.json'
if (Test-Path -LiteralPath $planPath) {
    $plan = Get-Content -LiteralPath $planPath -Raw | ConvertFrom-Json
}

$metaFiles = @(Get-ChildItem -LiteralPath $rawPath -Filter '*-meta.json' -File | Sort-Object Name)
if ($metaFiles.Count -eq 0) {
    throw "no *-meta.json files in $rawPath"
}

$classNames = @('small', 'large', 'oversize')
$oversizeTarget = 5000.0
$oversizeThreshold = 4500.0
if ($plan -and $plan.class_limits -and $plan.class_limits.oversize_prompt_tokens) {
    $oversizeTarget = [double]$plan.class_limits.oversize_prompt_tokens
    $oversizeThreshold = $oversizeTarget * 0.9
}

$allRuns = [System.Collections.ArrayList]::new()
$groups = @{}
$modeInfo = @{}
$calibrationRunCount = 0
$clientFailureRunRecords = [System.Collections.ArrayList]::new()
$clientFailureCodeSet = @{}
$clientFailureCodes = @(
    'client_timeout', 'stream_abort', 'incomplete_stream', 'sse_parse_error',
    'sse_decode_error', 'sse_line_too_long', 'connect_error', 'request_error',
    'request_build_failed', 'task_failed'
)

foreach ($metaFile in $metaFiles) {
    $meta = Get-Content -LiteralPath $metaFile.FullName -Raw | ConvertFrom-Json
    if ([string]$meta.run_kind -ne 'measurement') {
        if ([string]$meta.run_kind -eq 'calibration') { $calibrationRunCount += 1 }
        continue
    }

    $loadgenPath = Join-Path $rawPath $meta.loadgen_json
    if (-not (Test-Path -LiteralPath $loadgenPath)) {
        throw "missing loadgen JSON $loadgenPath referenced by $($metaFile.Name)"
    }
    $loadgen = Get-Content -LiteralPath $loadgenPath -Raw | ConvertFrom-Json

    $gatewayMetrics = $null
    if ($meta.gateway_metrics) {
        $gatewayPath = Join-Path $rawPath $meta.gateway_metrics
        if (Test-Path -LiteralPath $gatewayPath) {
            $gatewayMetrics = Get-Content -LiteralPath $gatewayPath -Raw | ConvertFrom-Json
        }
    }

    $runRecord = [pscustomobject]@{
        Meta = $meta
        Loadgen = $loadgen
        GatewayMetrics = $gatewayMetrics
    }
    [void]$allRuns.Add($runRecord)

    $mode = [string]$meta.mode
    if (-not $modeInfo.ContainsKey($mode)) {
        $gatewayEnv = $meta.gateway_env
        $modeInfo[$mode] = [pscustomobject]@{
            Name = $mode
            ModeOrder = Get-ModeOrder -Mode $mode
            Gateway = ($null -ne $gatewayEnv)
        }
    }

    $groupKey = "$mode|$(Format-Rate -Rate ([double]$meta.rate))"
    if (-not $groups.ContainsKey($groupKey)) {
        $group = [pscustomobject]@{
            Mode = $mode
            Rate = [double]$meta.rate
            ModeOrder = Get-ModeOrder -Mode $mode
            Classes = @{}
            Gateway = @()
        }
        foreach ($cls in $classNames) {
            $group.Classes[$cls] = New-ClassAccumulator
        }
        $groups[$groupKey] = $group
    }
    $group = $groups[$groupKey]

    if ($null -ne $gatewayMetrics) {
        $group.Gateway = @($group.Gateway) + [pscustomobject]@{
            Seed = [int]$meta.seed
            ContextRejected = [double]$gatewayMetrics.context_rejected_total
            Rejected = [double]$gatewayMetrics.rejected_total
            QueueTimeout = [double]$gatewayMetrics.queue_timeout_total
            SkippedAhead = [double]$gatewayMetrics.skipped_ahead_total
            AgedBarrier = [double]$gatewayMetrics.aged_barrier_total
            AdmissionWaitMax = [double]$gatewayMetrics.admission_wait_ms_max
            Completed = [double]$gatewayMetrics.completed_total
            Cancelled = [double]$gatewayMetrics.cancelled_total
            UpstreamError = [double]$gatewayMetrics.upstream_error_total
            Timeout = [double]$gatewayMetrics.timeout_total
            UsageMissing = [double]$gatewayMetrics.usage_missing_total
            InFlight = [double]$gatewayMetrics.in_flight
            Queued = [double]$gatewayMetrics.queued
            TokensReserved = [double]$gatewayMetrics.tokens_reserved
        }
    }

    $runTotal = @{}
    $runTtft = @{}
    $runCompletion = @{}
    foreach ($cls in $classNames) {
        $runTotal[$cls] = [System.Collections.ArrayList]::new()
        $runTtft[$cls] = [System.Collections.ArrayList]::new()
        $runCompletion[$cls] = 0.0
    }
    $runClientCodes = @{}

    foreach ($record in @($loadgen.records)) {
        $cls = [string]$record.class
        if (-not $group.Classes.ContainsKey($cls)) {
            $group.Classes[$cls] = New-ClassAccumulator
            $runTotal[$cls] = [System.Collections.ArrayList]::new()
            $runTtft[$cls] = [System.Collections.ArrayList]::new()
            $runCompletion[$cls] = 0.0
        }
        $acc = $group.Classes[$cls]
        $acc.Requests += 1
        $outcome = [string]$record.outcome
        $code = if ($null -ne $record.error_code -and [string]$record.error_code) {
            [string]$record.error_code
        } else {
            '(none)'
        }
        $status = if ($null -ne $record.status) { [int]$record.status } else { 0 }

        if ($outcome -eq 'success') {
            $acc.Success += 1
            if ($status -eq 200) { $acc.Success200 += 1 }
            if ($null -ne $record.total_ms) {
                [void]$acc.TotalValues.Add([double]$record.total_ms)
                [void]$runTotal[$cls].Add([double]$record.total_ms)
            }
            if ($null -ne $record.ttft_ms) {
                [void]$acc.TtftValues.Add([double]$record.ttft_ms)
                [void]$runTtft[$cls].Add([double]$record.ttft_ms)
            }
            if ($null -ne $record.prompt_tokens) {
                $promptTokens = [double]$record.prompt_tokens
                [void]$acc.PromptTokenValues.Add($promptTokens)
                if ($cls -eq 'oversize' -and $status -eq 200 -and $promptTokens -lt $oversizeThreshold) {
                    $acc.Truncated += 1
                }
            }
            if ($null -ne $record.completion_tokens) {
                $tokens = [double]$record.completion_tokens
                $acc.CompletionTokens += $tokens
                $runCompletion[$cls] += $tokens
            }
            $sawContent = $true
            if ($record.PSObject.Properties.Name -contains 'saw_content') {
                $sawContent = [bool]$record.saw_content
            }
            if (-not $sawContent) { $acc.EmptyContent += 1 }
        } elseif ($outcome -eq 'explicit_reject') {
            $acc.ExplicitReject += 1
            Add-CodeCount -Map $acc.RejectCodes -Code $code
            if ($status -eq 413) { $acc.Explicit413 += 1 }
        } elseif ($outcome -eq 'failure') {
            $acc.Failure += 1
            Add-CodeCount -Map $acc.FailureCodes -Code $code
            if ($clientFailureCodes -contains $code) {
                $runClientCodes[$code] = $true
                $clientFailureCodeSet[$code] = $true
            }
        } else {
            $acc.Other += 1
            Add-CodeCount -Map $acc.OtherCodes -Code $code
        }
    }

    foreach ($cls in @($runTotal.Keys)) {
        $acc = $group.Classes[$cls]
        $totalP50 = Get-Percentile -Values $runTotal[$cls] -Fraction 0.5
        if ($null -ne $totalP50) { [void]$acc.SeedTotalP50.Add([double]$totalP50) }
        $ttftP50 = Get-Percentile -Values $runTtft[$cls] -Fraction 0.5
        if ($null -ne $ttftP50) { [void]$acc.SeedTtftP50.Add([double]$ttftP50) }
        $wall = [double]$loadgen.wall_s
        if ($wall -gt 0) {
            [void]$acc.SeedGoodput.Add([double]$runCompletion[$cls] / $wall)
        }
    }

    if ($runClientCodes.Count -gt 0) {
        [void]$clientFailureRunRecords.Add([pscustomobject]@{
            Mode = $mode
            Rate = [double]$meta.rate
            Seed = [int]$meta.seed
            Codes = @($runClientCodes.Keys | Sort-Object)
        })
    }
}

if ($allRuns.Count -eq 0) {
    throw "no measurement runs in $rawPath"
}

$sortedGroups = @($groups.Values | Sort-Object `
    @{ Expression = { $_.ModeOrder } }, `
    @{ Expression = { $_.Rate } })
$sortedModes = @($modeInfo.Values | Sort-Object ModeOrder)
$firstRun = $allRuns[0]
$firstMeta = $firstRun.Meta
$firstLoadgen = $firstRun.Loadgen

$duration = if ($plan -and $null -ne $plan.duration_s) { [double]$plan.duration_s } else { [double]$firstMeta.duration_s }
$clientTimeout = if ($plan -and $null -ne $plan.client_timeout_s) { [double]$plan.client_timeout_s } else { [double]$firstMeta.client_timeout_s }
$mix = if ($plan -and $plan.mix) { [string]$plan.mix } else { [string]$firstMeta.mix }
$model = if ($plan -and $plan.model) { [string]$plan.model } else { [string]$firstMeta.model }
$ollamaUrl = if ($plan -and $plan.ollama_url) { [string]$plan.ollama_url } else { [string]$firstMeta.ollama_url }
$ollamaPs = if ($plan -and $plan.ollama_ps) { [string]$plan.ollama_ps } else { '-' }
$seeds = if ($plan -and $plan.seeds) {
    @($plan.seeds | ForEach-Object { [int]$_ })
} else {
    @($allRuns | ForEach-Object { [int]$_.Meta.seed } | Sort-Object -Unique)
}
$rates = @($sortedGroups | ForEach-Object { $_.Rate } | Sort-Object -Unique)
$limits = if ($plan -and $plan.class_limits) {
    $plan.class_limits
} elseif ($firstMeta.class_limits) {
    $firstMeta.class_limits
} else {
    [pscustomobject]@{
        small_prompt_tokens = $firstLoadgen.config.small_prompt_tokens
        small_max_tokens = $firstLoadgen.config.small_max_tokens
        large_prompt_tokens = $firstLoadgen.config.large_prompt_tokens
        large_max_tokens = $firstLoadgen.config.large_max_tokens
        oversize_prompt_tokens = $firstLoadgen.config.oversize_prompt_tokens
        oversize_max_tokens = $firstLoadgen.config.oversize_max_tokens
    }
}
$maxConcurrent = if ($plan -and $plan.max_concurrent) { $plan.max_concurrent } elseif ($firstMeta.gateway_env) { $firstMeta.gateway_env.MAX_CONCURRENT } else { '-' }
$backendParallel = if ($plan -and $plan.backend_parallel) { $plan.backend_parallel } elseif ($firstMeta.gateway_env) { $firstMeta.gateway_env.BACKEND_PARALLEL } else { '-' }
$backendContext = if ($plan -and $plan.backend_context_tokens) { $plan.backend_context_tokens } elseif ($firstMeta.gateway_env) { $firstMeta.gateway_env.BACKEND_CONTEXT_TOKENS } else { '-' }
$tokenBudget = if ($plan -and $plan.token_budget) { $plan.token_budget } elseif ($firstMeta.gateway_env) { $firstMeta.gateway_env.TOKEN_BUDGET } else { '-' }
$maxQueue = if ($plan -and $null -ne $plan.max_queue) { $plan.max_queue } elseif ($firstMeta.gateway_env) { $firstMeta.gateway_env.MAX_QUEUE } else { '-' }
$queueWaitTimeoutMs = if ($plan -and $null -ne $plan.queue_wait_timeout_ms) { $plan.queue_wait_timeout_ms } elseif ($firstMeta.gateway_env) { $firstMeta.gateway_env.QUEUE_WAIT_TIMEOUT_MS } else { '-' }
$schedulerAgingMs = if ($plan -and $null -ne $plan.scheduler_aging_ms) { $plan.scheduler_aging_ms } elseif ($firstMeta.gateway_env) { $firstMeta.gateway_env.SCHEDULER_AGING_MS } else { '-' }
$calibrationCapacity = if ($plan -and $plan.calibration -and $null -ne $plan.calibration.capacity_req_s) {
    [double]$plan.calibration.capacity_req_s
} else { $null }

$lines = New-Object System.Collections.Generic.List[string]
$lines.Add('# Stage 5b real-backend benchmark (Ollama)')
$lines.Add('')
$lines.Add("Generated: $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss zzz')")
if ($plan) {
    $lines.Add("Git: ``$($plan.git_describe)`` (commit ``$($plan.git_commit)``)")
    $lines.Add("Host: $($plan.os_version); PowerShell $($plan.powershell_version)")
}
$lines.Add("Raw directory: ``$RawDir``")
$lines.Add("Measurement runs: $($allRuns.Count) ($($sortedModes.Count) modes x $($rates.Count) rates x $($seeds.Count) seeds)")
if ($calibrationRunCount -gt 0) {
    $lines.Add("Calibration runs: $calibrationRunCount")
}
$lines.Add('')

$lines.Add('## Configuration')
$lines.Add('')
$lines.Add('### Ollama backend')
$lines.Add('')
$lines.Add("- Model: ``$model``; endpoint: ``$ollamaUrl/v1/chat/completions``")
$lines.Add("- ``ollama ps`` at benchmark start: ``$ollamaPs``")
$lines.Add('- The Ollama server was not restarted or reconfigured. Requests send `stream: true` with `stream_options.include_usage: true` and `max_tokens` per class.')
$lines.Add('')
$lines.Add('### Load generator')
$lines.Add('')
$lines.Add("- Open-loop Poisson arrivals; mix ``$mix``; English prompts built from repeating three-letter English words.")
$lines.Add("- Arrival duration: $duration s per run; client timeout: $clientTimeout s; seeds: $($seeds -join ', ').")
$lines.Add("- Offered rates (req/s): $(($rates | ForEach-Object { Format-Rate -Rate $_ }) -join ', ').")
$lines.Add('')
$lines.Add('| class | prompt words (target tokens) | max_tokens |')
$lines.Add('| --- | --- | --- |')
$lines.Add("| small | $($limits.small_prompt_tokens) | $($limits.small_max_tokens) |")
$lines.Add("| large | $($limits.large_prompt_tokens) | $($limits.large_max_tokens) |")
$lines.Add("| oversize | $($limits.oversize_prompt_tokens) | $($limits.oversize_max_tokens) |")
$lines.Add('')
if ($calibrationCapacity -and $plan.calibration -and -not $plan.calibration.skipped) {
    $factors = @($plan.rate_factors | ForEach-Object { Format-Number -Value ([double]$_) -Format '0.####' })
    $lines.Add("- Calibration: direct mode, rate $(Format-Number -Value ([double]$plan.calibration.rate)) req/s, duration $(Format-Number -Value ([double]$plan.calibration.duration_s)) s, seed $($plan.calibration.seed).")
    $lines.Add("- Calibration capacity: $(Format-Number -Value $calibrationCapacity -Format '0.0000') successful req/s (successful requests / loadgen wall_s).")
    $lines.Add("- Rate factors: $($factors -join ', '); resulting offered rates: $(($rates | ForEach-Object { Format-Rate -Rate $_ }) -join ', ').")
} elseif ($plan -and $plan.calibration -and $plan.calibration.skipped) {
    $lines.Add('- Calibration: skipped; explicit offered rates were supplied.')
}
$lines.Add('')
$lines.Add('### Gateway')
$lines.Add('')
$lines.Add("- ``MAX_CONCURRENT=$maxConcurrent``; ``BACKEND_PARALLEL=$backendParallel``; ``BACKEND_CONTEXT_TOKENS=$backendContext``; ``TOKEN_BUDGET=$tokenBudget``; ``ALLOW_APPROX_TOKENIZER=1``.")
$lines.Add("- ``MAX_QUEUE=$maxQueue``; ``QUEUE_WAIT_TIMEOUT_MS=$queueWaitTimeoutMs``; ``SCHEDULER_AGING_MS=$schedulerAgingMs``.")
$lines.Add('- Other gateway timeouts and output defaults were left at gateway defaults (`HEADER_TIMEOUT_MS=30000`, `IDLE_TIMEOUT_MS=15000`, `DEFAULT_MAX_OUTPUT_TOKENS=1024`, `MAX_OUTPUT_TOKENS=2048`); `stream: true` makes `NONSTREAM_TIMEOUT_MS` irrelevant.')
$lines.Add('- `direct`: loadgen -> Ollama, no gateway.')
$lines.Add('- `gateway`: fresh gateway per run, loadgen -> gateway -> Ollama.')
$lines.Add('')

$lines.Add('## Results')
$lines.Add('')
$lines.Add('### Per-class outcomes (pooled across seeds)')
$lines.Add('')
$lines.Add('Counts are pooled across seeds for each mode and offered rate. Explicit-reject and failure cells show `count (error_code=count, ...)`; `0` means none.')
$lines.Add('')
$lines.Add('| mode | offered req/s | class | n | success | explicit reject | failure |')
$lines.Add('| --- | --- | --- | --- | --- | --- | --- |')
foreach ($group in $sortedGroups) {
    foreach ($cls in $classNames) {
        $acc = $group.Classes[$cls]
        $rejectText = Format-CodeSummary -Count $acc.ExplicitReject -Codes $acc.RejectCodes
        $failureText = Format-CodeSummary -Count $acc.Failure -Codes $acc.FailureCodes
        $lines.Add("| $($group.Mode) | $(Format-Rate -Rate $group.Rate) | $cls | $($acc.Requests) | $($acc.Success) | $rejectText | $failureText |")
    }
}
$lines.Add('')

$lines.Add('### Successful responses with empty content')
$lines.Add('')
$lines.Add('A successful response is counted as empty content when no non-empty `choices[].delta.content` chunk was observed in the stream before completion. Reasoning deltas are not counted as visible content.')
$lines.Add('')
$lines.Add('| mode | offered req/s | class | successes | empty content | empty content % of successes |')
$lines.Add('| --- | --- | --- | --- | --- | --- |')
foreach ($group in $sortedGroups) {
    $totalSuccess = 0
    $totalEmpty = 0
    foreach ($cls in $classNames) {
        $acc = $group.Classes[$cls]
        $totalSuccess += $acc.Success
        $totalEmpty += $acc.EmptyContent
        $lines.Add("| $($group.Mode) | $(Format-Rate -Rate $group.Rate) | $cls | $($acc.Success) | $($acc.EmptyContent) | $(Format-Percent -Count $acc.EmptyContent -Total $acc.Success) |")
    }
    $lines.Add("| $($group.Mode) | $(Format-Rate -Rate $group.Rate) | all | $totalSuccess | $totalEmpty | $(Format-Percent -Count $totalEmpty -Total $totalSuccess) |")
}
$lines.Add('')

$lines.Add('### Pooled latency (successful requests, ms)')
$lines.Add('')
$lines.Add('Latency percentiles are computed from the raw successful request records pooled across seeds using nearest-rank (`index = ceil(p * n) - 1`). `p50 [min - max]` shows the pooled p50 followed by the minimum and maximum per-seed p50. A percentile cell is `-` when the pooled successful sample is too small (`p95` requires at least 20 observations; `p99` requires at least 100 observations).')
$lines.Add('')
$lines.Add('| mode | offered req/s | class | successes | total p50 [seed min-max] | total p95 | total p99 | TTFT p50 [seed min-max] | TTFT p95 | TTFT p99 |')
$lines.Add('| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |')
foreach ($group in $sortedGroups) {
    foreach ($cls in $classNames) {
        $acc = $group.Classes[$cls]
        $totalP50 = Format-P50Range -Values $acc.TotalValues -SeedP50s $acc.SeedTotalP50
        $totalP95 = Format-PercentileCell -Values $acc.TotalValues -Fraction 0.95 -MinSamples 20
        $totalP99 = Format-PercentileCell -Values $acc.TotalValues -Fraction 0.99 -MinSamples 100
        $ttftP50 = Format-P50Range -Values $acc.TtftValues -SeedP50s $acc.SeedTtftP50
        $ttftP95 = Format-PercentileCell -Values $acc.TtftValues -Fraction 0.95 -MinSamples 20
        $ttftP99 = Format-PercentileCell -Values $acc.TtftValues -Fraction 0.99 -MinSamples 100
        $lines.Add("| $($group.Mode) | $(Format-Rate -Rate $group.Rate) | $cls | $($acc.Success) | $totalP50 | $totalP95 | $totalP99 | $ttftP50 | $ttftP95 | $ttftP99 |")
    }
}
$lines.Add('')

$lines.Add('### Observed successful usage.prompt_tokens')
$lines.Add('')
$lines.Add('Min / median / max of `usage.prompt_tokens` reported by the backend over successful requests pooled across seeds.')
$lines.Add('')
$lines.Add('| mode | offered req/s | class | successes with usage | prompt_tokens min / median / max |')
$lines.Add('| --- | --- | --- | --- | --- |')
foreach ($group in $sortedGroups) {
    foreach ($cls in $classNames) {
        $acc = $group.Classes[$cls]
        $lines.Add("| $($group.Mode) | $(Format-Rate -Rate $group.Rate) | $cls | $($acc.PromptTokenValues.Count) | $(Format-PromptStats -Values $acc.PromptTokenValues) |")
    }
}
$lines.Add('')

$lines.Add('### Goodput (successful completion tokens)')
$lines.Add('')
$lines.Add('Goodput per seed is successful completion tokens for the class in that run divided by the run `wall_s`; cells show the mean over seeds followed by the per-seed min-max.')
$lines.Add('')
$lines.Add('| mode | offered req/s | class | successful completion tokens (sum) | goodput tok/s mean [min - max] |')
$lines.Add('| --- | --- | --- | --- | --- |')
foreach ($group in $sortedGroups) {
    foreach ($cls in $classNames) {
        $acc = $group.Classes[$cls]
        $lines.Add("| $($group.Mode) | $(Format-Rate -Rate $group.Rate) | $cls | $(Format-Count -Value $acc.CompletionTokens) | $(Format-GoodputCell -SeedGoodput $acc.SeedGoodput) |")
    }
}
$lines.Add('')

$lines.Add('### Oversize requests: silent truncation vs explicit 413')
$lines.Add('')
$lines.Add("Silent truncation is counted as an HTTP 200 success whose `usage.prompt_tokens` is below $(Format-Count -Value $oversizeThreshold) (90% of the configured $($limits.oversize_prompt_tokens)-word oversize prompt target). Explicit 413 counts explicit rejections with HTTP status 413.")
$lines.Add('')
$lines.Add('| mode | offered req/s | oversize n | HTTP 200 success | silent truncation (200, low prompt_tokens) | 200 not truncated | explicit 413 | other explicit reject | failure |')
$lines.Add('| --- | --- | --- | --- | --- | --- | --- | --- | --- |')
foreach ($group in $sortedGroups) {
    $acc = $group.Classes['oversize']
    $notTruncated = $acc.Success200 - $acc.Truncated
    $otherReject = $acc.ExplicitReject - $acc.Explicit413
    $lines.Add("| $($group.Mode) | $(Format-Rate -Rate $group.Rate) | $($acc.Requests) | $($acc.Success) | $($acc.Truncated) | $notTruncated | $($acc.Explicit413) | $otherReject | $($acc.Failure) |")
}
$lines.Add('')

$lines.Add('### Gateway metrics (run-level, not class-specific)')
$lines.Add('')
$lines.Add('Gateway metrics are captured once per run from `/metrics`. Counter cells show the sum across seeds with the per-seed min-max in brackets; `admission_wait_ms_max` shows the maximum across seeds with the per-seed min-max in brackets. `-` means no gateway metrics for that mode.')
$lines.Add('')
$lines.Add('| mode | offered req/s | context_rejected_total | rejected_total | queue_timeout_total | completed_total | upstream_error_total | timeout_total | usage_missing_total | skipped_ahead_total | aged_barrier_total | admission_wait_ms_max |')
$lines.Add('| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |')
foreach ($group in $sortedGroups) {
    $runs = @($group.Gateway)
    if ($runs.Count -eq 0) {
        $lines.Add("| $($group.Mode) | $(Format-Rate -Rate $group.Rate) | - | - | - | - | - | - | - | - | - | - |")
        continue
    }
    $props = @('ContextRejected', 'Rejected', 'QueueTimeout', 'Completed', 'UpstreamError', 'Timeout', 'UsageMissing', 'SkippedAhead', 'AgedBarrier')
    $cells = @()
    foreach ($prop in $props) {
        $values = @($runs | ForEach-Object { [double]$_.$prop })
        $sum = 0.0
        $min = $values[0]; $max = $values[0]
        foreach ($value in $values) {
            $sum += $value
            if ($value -lt $min) { $min = $value }
            if ($value -gt $max) { $max = $value }
        }
        $cells += "$(Format-Count -Value $sum) [$(Format-Count -Value $min) - $(Format-Count -Value $max)]"
    }
    $admValues = @($runs | ForEach-Object { [double]$_.AdmissionWaitMax })
    $admMax = $admValues[0]; $admMin = $admValues[0]
    foreach ($value in $admValues) {
        if ($value -lt $admMin) { $admMin = $value }
        if ($value -gt $admMax) { $admMax = $value }
    }
    $admCell = "$(Format-Ms -Value $admMax) [$(Format-Ms -Value $admMin) - $(Format-Ms -Value $admMax)]"
    $lines.Add("| $($group.Mode) | $(Format-Rate -Rate $group.Rate) | $($cells -join ' | ') | $admCell |")
}
$lines.Add('')

$lines.Add('## Consistency checks')
$lines.Add('')
$totalRequests = 0
$totalSuccess = 0
$totalReject = 0
$totalFailure = 0
$totalEmpty = 0
$allRejectCodes = @{}
$allFailureCodes = @{}
$modeOversize = @{}
foreach ($group in $sortedGroups) {
    foreach ($cls in @($group.Classes.Keys)) {
        $acc = $group.Classes[$cls]
        $totalRequests += $acc.Requests
        $totalSuccess += $acc.Success
        $totalReject += $acc.ExplicitReject
        $totalFailure += $acc.Failure
        $totalEmpty += $acc.EmptyContent
        foreach ($key in @($acc.RejectCodes.Keys)) {
            if (-not $allRejectCodes.ContainsKey($key)) { $allRejectCodes[$key] = 0 }
            $allRejectCodes[$key] = [int]$allRejectCodes[$key] + [int]$acc.RejectCodes[$key]
        }
        foreach ($key in @($acc.FailureCodes.Keys)) {
            if (-not $allFailureCodes.ContainsKey($key)) { $allFailureCodes[$key] = 0 }
            $allFailureCodes[$key] = [int]$allFailureCodes[$key] + [int]$acc.FailureCodes[$key]
        }
    }
    if (-not $modeOversize.ContainsKey($group.Mode)) {
        $modeOversize[$group.Mode] = [pscustomobject]@{
            Requests = 0; Success = 0; Truncated = 0; Success200 = 0; Explicit413 = 0; ExplicitReject = 0; Failure = 0
        }
    }
    $ov = $group.Classes['oversize']
    $modeOversize[$group.Mode].Requests += $ov.Requests
    $modeOversize[$group.Mode].Success += $ov.Success
    $modeOversize[$group.Mode].Truncated += $ov.Truncated
    $modeOversize[$group.Mode].Success200 += $ov.Success200
    $modeOversize[$group.Mode].Explicit413 += $ov.Explicit413
    $modeOversize[$group.Mode].ExplicitReject += $ov.ExplicitReject
    $modeOversize[$group.Mode].Failure += $ov.Failure
}
$lines.Add("- Outcomes over all measurement runs: $totalRequests requests, $totalSuccess successes, $totalReject explicit rejections, $totalFailure failures.")
if ($allRejectCodes.Count -gt 0) {
    $parts = @($allRejectCodes.Keys | Sort-Object | ForEach-Object { "$_ ($($allRejectCodes[$_]))" })
    $lines.Add("- Explicit-reject error codes: $($parts -join ', ').")
} else {
    $lines.Add('- Explicit-reject error codes: none.')
}
if ($allFailureCodes.Count -gt 0) {
    $parts = @($allFailureCodes.Keys | Sort-Object | ForEach-Object { "$_ ($($allFailureCodes[$_]))" })
    $lines.Add("- Failure error codes: $($parts -join ', ').")
} else {
    $lines.Add('- Failure error codes: none.')
}
$lines.Add("- Successful responses with empty content: $totalEmpty of $totalSuccess ($(Format-Percent -Count $totalEmpty -Total $totalSuccess)).")
foreach ($modeName in @($sortedModes | ForEach-Object { $_.Name })) {
    if ($modeOversize.ContainsKey($modeName)) {
        $m = $modeOversize[$modeName]
        $notTruncated = $m.Success200 - $m.Truncated
        $otherReject = $m.ExplicitReject - $m.Explicit413
        $lines.Add("- Oversize totals in $modeName mode: n=$($m.Requests), HTTP 200 success=$($m.Success), silent truncation=$($m.Truncated), 200 not truncated=$notTruncated, explicit 413=$($m.Explicit413), other explicit reject=$otherReject, failure=$($m.Failure).")
    }
}
$gatewayRuns = @($allRuns | Where-Object { $null -ne $_.GatewayMetrics })
if ($gatewayRuns.Count -gt 0) {
    $leakRuns = @($gatewayRuns | Where-Object {
        [double]$_.GatewayMetrics.in_flight -ne 0 -or
        [double]$_.GatewayMetrics.queued -ne 0 -or
        [double]$_.GatewayMetrics.tokens_reserved -ne 0
    }).Count
    $usageMissingRuns = @($gatewayRuns | Where-Object { [double]$_.GatewayMetrics.usage_missing_total -gt 0 }).Count
    $lines.Add("- Gateway runs with nonzero post-run ``in_flight``/``queued``/``tokens_reserved``: $leakRuns of $($gatewayRuns.Count).")
    $lines.Add("- Gateway runs with ``usage_missing_total > 0``: $usageMissingRuns of $($gatewayRuns.Count).")
}
$lines.Add("- Runs with client-side failure codes ($($clientFailureCodes -join ', ')): $($clientFailureRunRecords.Count) of $($allRuns.Count).")
if ($clientFailureCodeSet.Count -gt 0) {
    $lines.Add("- Observed client-side failure codes: $(($clientFailureCodeSet.Keys | Sort-Object) -join ', ').")
}
$lines.Add('')

$lines.Add('## Notes')
$lines.Add('')
$lines.Add('- Each measurement runs one loadgen process for the specified arrival duration; direct mode sends to Ollama `/v1/chat/completions`, gateway mode sends to a fresh gateway process that forwards to Ollama.')
$lines.Add('- `success` requires HTTP 2xx, normal `[DONE]`, and a usage chunk. `explicit_reject` is HTTP 413, 429, or 503. `failure` is any other non-2xx, stream abort/error, incomplete stream, or client timeout.')
$lines.Add('- `total_ms` is send to response stream EOF; `ttft_ms` is send to the first non-empty content or reasoning delta. Latency percentiles include only successful requests.')
$lines.Add('- Per-seed p50 ranges are computed from the successful requests of each seed run separately; pooled percentiles use all successful requests for the mode, rate, and class across seeds.')
$lines.Add('- Empty content is determined from the loadgen SSE stream: a successful response with no non-empty visible `content` delta counts as empty, even if reasoning deltas arrived or `completion_tokens` was nonzero.')
$lines.Add('- Oversize silent truncation is based on the backend-reported `usage.prompt_tokens`; the threshold is 90% of the configured oversize prompt-word target. This is a factual classification under that threshold, not a claim about the backend internals.')
$lines.Add('- The summary reports facts only; it does not rank modes or claim causal explanations.')

$encoding = New-Object System.Text.UTF8Encoding($false)
$outDirectory = Split-Path -Parent $outPath
if ($outDirectory -and -not (Test-Path -LiteralPath $outDirectory)) {
    New-Item -ItemType Directory -Force -Path $outDirectory | Out-Null
}
[System.IO.File]::WriteAllText($outPath, ($lines -join "`n") + "`n", $encoding)
Write-Host "wrote $outPath"

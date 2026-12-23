#requires -Version 5.1
<#
.SYNOPSIS
  Builds bench/results/SUMMARY-aging.md from the Stage 5a.2 aging sweep runs.

.DESCRIPTION
  Reads plan.json, every *-meta.json measurement run, the corresponding
  loadgen JSON, mock /stats, and gateway /metrics snapshots. Latency
  percentiles are pooled across seeds from the raw successful loadgen records
  using nearest-rank percentiles. Gateway counters are run-level values, not
  class-specific, summarized across seeds.

  This script only aggregates facts. It does not interpret which aging setting
  is "better".
#>
[CmdletBinding()]
param(
    [string]$RawDir = 'bench/results/raw/aging',
    [string]$OutFile = 'bench/results/SUMMARY-aging.md'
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

function Get-ModeOrder {
    param([string]$Mode)
    if ($Mode -eq 'direct') { return 0 }
    if ($Mode -match '^hybrid-fifo$') { return 10 }
    if ($Mode -match '^hybrid-aging$') { return 20 }
    if ($Mode -match '^hybrid-aging-(\d+)$') { return 100 + [int]$Matches[1] }
    return 9999
}

function New-ClassAccumulator {
    return [pscustomobject]@{
        Requests = 0
        Success = 0
        ExplicitReject = 0
        Failure = 0
        Other = 0
        RejectCodes = @{}
        FailureCodes = @{}
        OtherCodes = @{}
        TotalValues = [System.Collections.ArrayList]::new()
        TtftValues = [System.Collections.ArrayList]::new()
        SeedTotalP50 = [System.Collections.ArrayList]::new()
        SeedTtftP50 = [System.Collections.ArrayList]::new()
    }
}

function Add-CodeCount {
    param([hashtable]$Map, [string]$Code)
    if (-not $Map.ContainsKey($Code)) {
        $Map[$Code] = 0
    }
    $Map[$Code] = [int]$Map[$Code] + 1
}

function Get-Percentile {
    param($Values, [double]$Fraction)
    if ($null -eq $Values) {
        return $null
    }
    $numbers = [System.Collections.Generic.List[double]]::new()
    foreach ($value in $Values) {
        [void]$numbers.Add([double]$value)
    }
    if ($numbers.Count -eq 0) {
        return $null
    }
    $array = $numbers.ToArray()
    [Array]::Sort($array)
    $index = [int][math]::Ceiling($Fraction * $array.Length) - 1
    if ($index -lt 0) { $index = 0 }
    if ($index -ge $array.Length) { $index = $array.Length - 1 }
    return [double]$array[$index]
}

function Format-P50Range {
    param($Values, $SeedP50s)
    if ($null -eq $Values -or $Values.Count -eq 0) {
        return '-'
    }
    $p50 = Get-Percentile -Values $Values -Fraction 0.5
    if ($null -eq $p50) {
        return '-'
    }
    $text = Format-Ms -Value ([double]$p50)
    if ($null -ne $SeedP50s -and $SeedP50s.Count -gt 0) {
        $min = [double]$SeedP50s[0]
        $max = [double]$SeedP50s[0]
        foreach ($value in $SeedP50s) {
            $v = [double]$value
            if ($v -lt $min) { $min = $v }
            if ($v -gt $max) { $max = $v }
        }
        $text += " [$(Format-Ms -Value $min) - $(Format-Ms -Value $max)]"
    }
    return $text
}

function Format-PercentileCell {
    param($Values, [double]$Fraction, [int]$MinSamples)
    if ($null -eq $Values -or $Values.Count -lt $MinSamples) {
        return '-'
    }
    $p = Get-Percentile -Values $Values -Fraction $Fraction
    if ($null -eq $p) {
        return '-'
    }
    return Format-Ms -Value ([double]$p)
}

function Format-CodeSummary {
    param([int]$Count, [hashtable]$Codes)
    if ($Count -eq 0) {
        return '0'
    }
    if ($null -eq $Codes -or $Codes.Count -eq 0) {
        return [string]$Count
    }
    $parts = @($Codes.Keys | Sort-Object | ForEach-Object { "$_=$($Codes[$_])" })
    return "$Count ($($parts -join ', '))"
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

$classNames = @('small', 'large')
$allRuns = [System.Collections.ArrayList]::new()
$groups = @{}
$modeInfo = @{}
$leakRunCount = 0
$usageMissingRunCount = 0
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
        continue
    }

    $loadgenPath = Join-Path $rawPath $meta.loadgen_json
    if (-not (Test-Path -LiteralPath $loadgenPath)) {
        throw "missing loadgen JSON $loadgenPath referenced by $($metaFile.Name)"
    }
    $loadgen = Get-Content -LiteralPath $loadgenPath -Raw | ConvertFrom-Json

    $mockStats = $null
    if ($meta.mock_stats) {
        $mockPath = Join-Path $rawPath $meta.mock_stats
        if (Test-Path -LiteralPath $mockPath) {
            $mockStats = Get-Content -LiteralPath $mockPath -Raw | ConvertFrom-Json
        }
    }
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
        MockStats = $mockStats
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
            TokenBudget = if ($null -ne $gatewayEnv) { [string]$gatewayEnv.TOKEN_BUDGET } else { '-' }
            AgingMs = if ($null -ne $gatewayEnv) { [string]$gatewayEnv.SCHEDULER_AGING_MS } else { '-' }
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

    # Post-run gauge and usage checks are per-run facts.
    $isLeak = $false
    if ($null -ne $mockStats) {
        if (($null -ne $mockStats.current -and [double]$mockStats.current -ne 0) -or
            ($null -ne $mockStats.kv_used -and [double]$mockStats.kv_used -ne 0)) {
            $isLeak = $true
        }
    }
    if ($null -ne $gatewayMetrics) {
        if (($null -ne $gatewayMetrics.in_flight -and [double]$gatewayMetrics.in_flight -ne 0) -or
            ($null -ne $gatewayMetrics.queued -and [double]$gatewayMetrics.queued -ne 0) -or
            ($null -ne $gatewayMetrics.tokens_reserved -and [double]$gatewayMetrics.tokens_reserved -ne 0)) {
            $isLeak = $true
        }
        if ($null -ne $gatewayMetrics.usage_missing_total -and [double]$gatewayMetrics.usage_missing_total -gt 0) {
            $usageMissingRunCount += 1
        }
        $group.Gateway = @($group.Gateway) + [pscustomobject]@{
            Seed = [int]$meta.seed
            SkippedAhead = [double]$gatewayMetrics.skipped_ahead_total
            AgedBarrier = [double]$gatewayMetrics.aged_barrier_total
            AdmissionWaitMax = [double]$gatewayMetrics.admission_wait_ms_max
        }
    }
    if ($isLeak) {
        $leakRunCount += 1
    }

    $runClassTotal = @{
        small = [System.Collections.ArrayList]::new()
        large = [System.Collections.ArrayList]::new()
    }
    $runClassTtft = @{
        small = [System.Collections.ArrayList]::new()
        large = [System.Collections.ArrayList]::new()
    }
    $runClientCodes = @{}

    foreach ($record in @($loadgen.records)) {
        $cls = [string]$record.class
        if (-not $group.Classes.ContainsKey($cls)) {
            $group.Classes[$cls] = New-ClassAccumulator
            if (-not $runClassTotal.ContainsKey($cls)) {
                $runClassTotal[$cls] = [System.Collections.ArrayList]::new()
                $runClassTtft[$cls] = [System.Collections.ArrayList]::new()
            }
        }
        $acc = $group.Classes[$cls]
        $acc.Requests += 1
        $outcome = [string]$record.outcome
        $code = if ($null -ne $record.error_code -and [string]$record.error_code) {
            [string]$record.error_code
        } else {
            '(none)'
        }

        if ($outcome -eq 'success') {
            $acc.Success += 1
            if ($null -ne $record.total_ms) {
                [void]$acc.TotalValues.Add([double]$record.total_ms)
                [void]$runClassTotal[$cls].Add([double]$record.total_ms)
            }
            if ($null -ne $record.ttft_ms) {
                [void]$acc.TtftValues.Add([double]$record.ttft_ms)
                [void]$runClassTtft[$cls].Add([double]$record.ttft_ms)
            }
        } elseif ($outcome -eq 'explicit_reject') {
            $acc.ExplicitReject += 1
            Add-CodeCount -Map $acc.RejectCodes -Code $code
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

    foreach ($cls in @($runClassTotal.Keys)) {
        $acc = $group.Classes[$cls]
        $totalP50 = Get-Percentile -Values $runClassTotal[$cls] -Fraction 0.5
        if ($null -ne $totalP50) {
            [void]$acc.SeedTotalP50.Add([double]$totalP50)
        }
        $ttftP50 = Get-Percentile -Values $runClassTtft[$cls] -Fraction 0.5
        if ($null -ne $ttftP50) {
            [void]$acc.SeedTtftP50.Add([double]$ttftP50)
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
$seeds = if ($plan -and $plan.seeds) {
    @($plan.seeds | ForEach-Object { [int]$_ })
} else {
    @($allRuns | ForEach-Object { [int]$_.Meta.seed } | Sort-Object -Unique)
}
$rates = @($sortedGroups | ForEach-Object { $_.Rate } | Sort-Object -Unique)
$simParallel = if ($plan -and $plan.sim_parallel) {
    [string]$plan.sim_parallel
} elseif ($null -ne $firstMeta.mock_env) {
    [string]$firstMeta.mock_env.SIM_PARALLEL
} else { '-' }
$kvPoolTokens = if ($plan -and $plan.kv_pool_tokens) {
    [string]$plan.kv_pool_tokens
} elseif ($null -ne $firstMeta.mock_env) {
    [string]$firstMeta.mock_env.KV_POOL_TOKENS
} else { '-' }
$simPrefillTps = if ($plan -and $plan.sim_prefill_tps) {
    [string]$plan.sim_prefill_tps
} elseif ($null -ne $firstMeta.mock_env) {
    [string]$firstMeta.mock_env.SIM_PREFILL_TPS
} else { '-' }
$simDecodeTps = if ($plan -and $plan.sim_decode_tps) {
    [string]$plan.sim_decode_tps
} elseif ($null -ne $firstMeta.mock_env) {
    [string]$firstMeta.mock_env.SIM_DECODE_TPS
} else { '-' }
$maxConcurrent = if ($plan -and $plan.max_concurrent) {
    [string]$plan.max_concurrent
} elseif ($null -ne $firstMeta.gateway_env) {
    [string]$firstMeta.gateway_env.MAX_CONCURRENT
} else { '-' }
$maxQueue = if ($plan -and $plan.max_queue) {
    [string]$plan.max_queue
} elseif ($null -ne $firstMeta.gateway_env) {
    [string]$firstMeta.gateway_env.MAX_QUEUE
} else { '-' }
$queueWaitTimeoutMs = if ($plan -and $null -ne $plan.queue_wait_timeout_ms) {
    [string]$plan.queue_wait_timeout_ms
} elseif ($null -ne $firstMeta.gateway_env) {
    [string]$firstMeta.gateway_env.QUEUE_WAIT_TIMEOUT_MS
} else { '-' }

$lines = New-Object System.Collections.Generic.List[string]
$lines.Add('# Stage 5a.2 aging sweep on the calibrated simulator')
$lines.Add('')
$lines.Add("Generated: $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss zzz')")
if ($plan) {
    $lines.Add("Git: ``$($plan.git_describe)`` (commit ``$($plan.git_commit)``)")
    $lines.Add("Host: $($plan.os_version); PowerShell $($plan.powershell_version)")
}
$lines.Add("Raw directory: ``$RawDir``")
$lines.Add("Measurement runs: $($allRuns.Count) ($($sortedModes.Count) modes x $($rates.Count) rates x $($seeds.Count) seeds)")
if ($plan -and $plan.calibration -and $plan.calibration.skipped) {
    $lines.Add('Calibration: skipped; explicit offered rates were used.')
}
$lines.Add('')

$lines.Add('## Configuration')
$lines.Add('')
$lines.Add('### Mock backend')
$lines.Add('')
$lines.Add("- ``SIM_PARALLEL=$simParallel``; ``KV_POOL_TOKENS=$kvPoolTokens``")
$lines.Add("- ``SIM_PREFILL_TPS=$simPrefillTps``; ``SIM_DECODE_TPS=$simDecodeTps``")
$lines.Add('- Prompt tokens are whitespace-separated words. The mock reserves prompt tokens at start and one additional token per generated token, freeing the lease on completion or cancel.')
$lines.Add('- The mock does not preempt: a prompt that does not fit at start returns HTTP 500 `kv_pool_exhausted`, and a mid-stream growth failure aborts the stream.')
$lines.Add('')
$lines.Add('### Gateway')
$lines.Add('')
$lines.Add("- ``MAX_CONCURRENT=$maxConcurrent``; ``MAX_QUEUE=$maxQueue``; ``QUEUE_WAIT_TIMEOUT_MS=$queueWaitTimeoutMs``")
$lines.Add('- `ALLOW_APPROX_TOKENIZER=1`; `BACKEND_CONTEXT_TOKENS=0`; `DEFAULT_MAX_OUTPUT_TOKENS=2048`; `MAX_OUTPUT_TOKENS=2048`.')
$lines.Add('- `direct`: loadgen -> mock, no gateway.')
$lines.Add('')
$lines.Add('| mode | gateway | TOKEN_BUDGET | SCHEDULER_AGING_MS |')
$lines.Add('| --- | --- | --- | --- |')
foreach ($mode in $sortedModes) {
    $lines.Add("| $($mode.Name) | $(if ($mode.Gateway) { 'yes' } else { 'no' }) | $($mode.TokenBudget) | $($mode.AgingMs) |")
}
$lines.Add('')
$lines.Add('### Load generator')
$lines.Add('')
$lines.Add("- Open-loop Poisson arrivals; mix ``$mix``.")
$lines.Add('- small: 200 prompt tokens, `max_tokens=150`; large: 2500 prompt tokens, `max_tokens=800`.')
$lines.Add("- Arrival duration: $duration s per run; client timeout: $clientTimeout s; seeds: $($seeds -join ', ').")
$lines.Add("- Offered rates (req/s): $(($rates | ForEach-Object { Format-Rate -Rate $_ }) -join ', ').")
$lines.Add('')

$lines.Add('## Results')
$lines.Add('')
$lines.Add('### Per-class outcomes and pooled latency (successful requests, ms)')
$lines.Add('')
$lines.Add('Counts are pooled across seeds for each mode and offered rate. Latency percentiles are computed from the raw successful request records pooled across seeds using nearest-rank (`index = ceil(p * n) - 1`). `p50 [min - max]` shows the pooled p50 followed by the minimum and maximum per-seed p50. A percentile cell is `-` when the pooled successful sample is too small (`p95` requires at least 20 observations; `p99` requires at least 100 observations). Explicit-reject and failure cells show `count (error_code=count, ...)`; `0` means none.')
$lines.Add('')
$lines.Add('| mode | offered req/s | class | n | success | explicit reject | failure | total p50 [seed min-max] | total p95 | total p99 | TTFT p50 [seed min-max] | TTFT p95 | TTFT p99 |')
$lines.Add('| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |')

foreach ($group in $sortedGroups) {
    foreach ($cls in $classNames) {
        if (-not $group.Classes.ContainsKey($cls)) {
            continue
        }
        $acc = $group.Classes[$cls]
        $totalP50 = Format-P50Range -Values $acc.TotalValues -SeedP50s $acc.SeedTotalP50
        $totalP95 = Format-PercentileCell -Values $acc.TotalValues -Fraction 0.95 -MinSamples 20
        $totalP99 = Format-PercentileCell -Values $acc.TotalValues -Fraction 0.99 -MinSamples 100
        $ttftP50 = Format-P50Range -Values $acc.TtftValues -SeedP50s $acc.SeedTtftP50
        $ttftP95 = Format-PercentileCell -Values $acc.TtftValues -Fraction 0.95 -MinSamples 20
        $ttftP99 = Format-PercentileCell -Values $acc.TtftValues -Fraction 0.99 -MinSamples 100
        $rejectText = Format-CodeSummary -Count $acc.ExplicitReject -Codes $acc.RejectCodes
        $failureText = Format-CodeSummary -Count $acc.Failure -Codes $acc.FailureCodes
        $lines.Add("| $($group.Mode) | $(Format-Rate -Rate $group.Rate) | $cls | $($acc.Requests) | $($acc.Success) | $rejectText | $failureText | $totalP50 | $totalP95 | $totalP99 | $ttftP50 | $ttftP95 | $ttftP99 |")
    }
}
$lines.Add('')

$gatewayGroups = @($sortedGroups | Where-Object { $_.Gateway.Count -gt 0 })
$lines.Add('### Gateway scheduler metrics (run-level, not class-specific)')
$lines.Add('')
$lines.Add('Gateway metrics are captured once per run from `/metrics`; they are not split by class. `skipped_ahead_total` and `aged_barrier_total` show the sum across seeds with the per-seed min-max in brackets; `admission_wait_ms_max` shows the maximum across seeds with the per-seed min-max in brackets. `-` means no gateway metrics for that mode.')
$lines.Add('')
$lines.Add('| mode | offered req/s | skipped_ahead_total (sum [min - max]) | aged_barrier_total (sum [min - max]) | admission_wait_ms_max (max [min - max]) |')
$lines.Add('| --- | --- | --- | --- | --- |')
foreach ($group in $sortedGroups) {
    $runs = @($group.Gateway)
    if ($runs.Count -eq 0) {
        $lines.Add("| $($group.Mode) | $(Format-Rate -Rate $group.Rate) | - | - | - |")
        continue
    }
    $skippedVals = @($runs | ForEach-Object { [double]$_.SkippedAhead })
    $barrierVals = @($runs | ForEach-Object { [double]$_.AgedBarrier })
    $admissionVals = @($runs | ForEach-Object { [double]$_.AdmissionWaitMax })

    $skippedSum = 0.0
    $barrierSum = 0.0
    $skippedMin = $skippedVals[0]; $skippedMax = $skippedVals[0]
    $barrierMin = $barrierVals[0]; $barrierMax = $barrierVals[0]
    $admissionMin = $admissionVals[0]; $admissionMax = $admissionVals[0]
    foreach ($value in $skippedVals) {
        $skippedSum += $value
        if ($value -lt $skippedMin) { $skippedMin = $value }
        if ($value -gt $skippedMax) { $skippedMax = $value }
    }
    foreach ($value in $barrierVals) {
        $barrierSum += $value
        if ($value -lt $barrierMin) { $barrierMin = $value }
        if ($value -gt $barrierMax) { $barrierMax = $value }
    }
    foreach ($value in $admissionVals) {
        if ($value -lt $admissionMin) { $admissionMin = $value }
        if ($value -gt $admissionMax) { $admissionMax = $value }
    }
    $skippedText = "$(Format-Number -Value $skippedSum -Format 'F0') [$(Format-Number -Value $skippedMin -Format 'F0') - $(Format-Number -Value $skippedMax -Format 'F0')]"
    $barrierText = "$(Format-Number -Value $barrierSum -Format 'F0') [$(Format-Number -Value $barrierMin -Format 'F0') - $(Format-Number -Value $barrierMax -Format 'F0')]"
    $admissionText = "$(Format-Ms -Value $admissionMax) [$(Format-Ms -Value $admissionMin) - $(Format-Ms -Value $admissionMax)]"
    $lines.Add("| $($group.Mode) | $(Format-Rate -Rate $group.Rate) | $skippedText | $barrierText | $admissionText |")
}
$lines.Add('')

$lines.Add('## Consistency checks')
$lines.Add('')
$totalRequests = 0
$totalSuccess = 0
$totalReject = 0
$totalFailure = 0
$allRejectCodes = @{}
$allFailureCodes = @{}
foreach ($group in $sortedGroups) {
    foreach ($cls in @($group.Classes.Keys)) {
        $acc = $group.Classes[$cls]
        $totalRequests += $acc.Requests
        $totalSuccess += $acc.Success
        $totalReject += $acc.ExplicitReject
        $totalFailure += $acc.Failure
        foreach ($key in @($acc.RejectCodes.Keys)) {
            if (-not $allRejectCodes.ContainsKey($key)) { $allRejectCodes[$key] = 0 }
            $allRejectCodes[$key] = [int]$allRejectCodes[$key] + [int]$acc.RejectCodes[$key]
        }
        foreach ($key in @($acc.FailureCodes.Keys)) {
            if (-not $allFailureCodes.ContainsKey($key)) { $allFailureCodes[$key] = 0 }
            $allFailureCodes[$key] = [int]$allFailureCodes[$key] + [int]$acc.FailureCodes[$key]
        }
    }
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
$lines.Add("- Runs with nonzero post-run mock ``current``/``kv_used`` or gateway ``in_flight``/``queued``/``tokens_reserved``: $leakRunCount of $($allRuns.Count).")
$lines.Add("- Runs with gateway ``usage_missing_total > 0``: $usageMissingRunCount of $($allRuns.Count).")
$lines.Add("- Runs with client-side failure codes ($($clientFailureCodes -join ', ')): $($clientFailureRunRecords.Count) of $($allRuns.Count).")
if ($clientFailureCodeSet.Count -gt 0) {
    $lines.Add("- Observed client-side failure codes: $(($clientFailureCodeSet.Keys | Sort-Object) -join ', ').")
}
$lines.Add('')
$lines.Add('## Notes')
$lines.Add('')
$lines.Add('- Each measurement starts a fresh mock backend (and gateway for gateway modes), runs one loadgen process, captures `/stats` and `/metrics`, and stops the processes. Raw per-run files are under the raw directory.')
$lines.Add('- `success` requires HTTP 2xx, normal `[DONE]`, and a usage chunk. `explicit_reject` is HTTP 413, 429, or 503. `failure` is any other non-2xx, stream abort/error, incomplete stream, or client timeout.')
$lines.Add('- Latency percentiles include only successful requests. `total_ms` is send to response stream EOF; `ttft_ms` is send to the first non-empty content or reasoning delta.')
$lines.Add('- Per-seed p50 ranges are computed from the successful requests of each seed run separately; pooled percentiles use all successful requests for the mode, rate, and class across seeds.')
$lines.Add('- The summary reports facts only; it does not rank modes or claim causal explanations.')

$encoding = New-Object System.Text.UTF8Encoding($false)
$outDirectory = Split-Path -Parent $outPath
if ($outDirectory -and -not (Test-Path -LiteralPath $outDirectory)) {
    New-Item -ItemType Directory -Force -Path $outDirectory | Out-Null
}
[System.IO.File]::WriteAllText($outPath, ($lines -join "`n") + "`n", $encoding)
Write-Host "wrote $outPath"

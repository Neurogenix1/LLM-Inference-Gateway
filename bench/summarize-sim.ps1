#requires -Version 5.1
<#
.SYNOPSIS
  Builds bench/results/SUMMARY-sim.md from the raw Stage 5a benchmark runs.

.DESCRIPTION
  Reads plan.json, every *-meta.json measurement run, and the corresponding
  loadgen JSON, mock /stats, and gateway /metrics snapshots. Each table cell
  reports the mean over seeds followed by the observed min-max range.

  This script only aggregates facts. It does not interpret which mode is
  "better"; inspect the tables and the raw per-run files for that.
#>
[CmdletBinding()]
param(
    [string]$RawDir = 'bench/results/raw',
    [string]$OutFile = 'bench/results/SUMMARY-sim.md'
)

$ErrorActionPreference = 'Stop'
$Invariant = [System.Globalization.CultureInfo]::InvariantCulture
$script:RepoRoot = Split-Path -Parent $PSScriptRoot

function Format-Rate {
    param([double]$Rate)
    return $Rate.ToString('0.####', $Invariant)
}

function Format-Stat {
    param([object[]]$Values, [int]$Precision = 2)
    $numbers = @($Values | Where-Object { $null -ne $_ } | ForEach-Object { [double]$_ })
    if ($numbers.Count -eq 0) {
        return '-'
    }
    $mean = ($numbers | Measure-Object -Average).Average
    $min = ($numbers | Measure-Object -Minimum).Minimum
    $max = ($numbers | Measure-Object -Maximum).Maximum
    $format = 'F' + $Precision
    return ('{0} [{1} - {2}]' -f `
        $mean.ToString($format, $Invariant),
        $min.ToString($format, $Invariant),
        $max.ToString($format, $Invariant))
}

function Format-Number {
    param([double]$Value, [string]$Format = '0.####')
    return $Value.ToString($Format, $Invariant)
}

function Get-Values {
    param([object[]]$Runs, [string]$Property)
    return @($Runs | ForEach-Object { $_.$Property })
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

$metaFiles = Get-ChildItem -LiteralPath $rawPath -Filter '*-meta.json' -File
if ($metaFiles.Count -eq 0) {
    throw "no *-meta.json files in $rawPath"
}

$allRuns = @()
foreach ($metaFile in $metaFiles) {
    $meta = Get-Content -LiteralPath $metaFile.FullName -Raw | ConvertFrom-Json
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

    $small = $loadgen.summary.by_class.small
    $large = $loadgen.summary.by_class.large
    $overall = $loadgen.summary.overall
    $allRuns += [pscustomobject]@{
        RunKind = $meta.run_kind
        Mode = [string]$meta.mode
        Rate = [double]$meta.rate
        RateFactor = [double]$meta.rate_factor
        Seed = [int]$meta.seed
        DurationS = [double]$meta.duration_s
        BaseName = [string]$meta.base_name
        CalibrationCapacity = if ($null -ne $meta.calibration_capacity_req_s) { [double]$meta.calibration_capacity_req_s } else { $null }
        MockEnv = $meta.mock_env
        GatewayEnv = $meta.gateway_env
        WallS = [double]$loadgen.wall_s
        SuccessRate = [double]$overall.success_rate
        RejectRate = [double]$overall.explicit_reject_rate
        FailureRate = [double]$overall.failure_rate
        Successes = [int]$overall.success
        Rejects = [int]$overall.explicit_reject
        Failures = [int]$overall.failure
        Requests = [int]$overall.requests
        Goodput = [double]$overall.goodput_tokens_per_s
        GoodputSmall = [double]$small.goodput_tokens_per_s
        GoodputLarge = [double]$large.goodput_tokens_per_s
        SmallTotalP50 = $small.total_ms.p50
        SmallTotalP95 = $small.total_ms.p95
        SmallTotalP99 = $small.total_ms.p99
        SmallTtftP50 = $small.ttft_ms.p50
        SmallTtftP95 = $small.ttft_ms.p95
        SmallTtftP99 = $small.ttft_ms.p99
        LargeTotalP50 = $large.total_ms.p50
        LargeTotalP95 = $large.total_ms.p95
        LargeTotalP99 = $large.total_ms.p99
        LargeTtftP50 = $large.ttft_ms.p50
        LargeTtftP95 = $large.ttft_ms.p95
        LargeTtftP99 = $large.ttft_ms.p99
        KvPeak = if ($mockStats) { [double]$mockStats.kv_peak } else { $null }
        KvFailures = if ($mockStats) { [double]$mockStats.kv_failures } else { $null }
        MockCurrent = if ($mockStats) { [int]$mockStats.current } else { $null }
        MockKvUsed = if ($mockStats) { [double]$mockStats.kv_used } else { $null }
        GatewayRejected = if ($gatewayMetrics) { [double]$gatewayMetrics.rejected_total } else { $null }
        GatewayQueueTimeout = if ($gatewayMetrics) { [double]$gatewayMetrics.queue_timeout_total } else { $null }
        GatewaySkippedAhead = if ($gatewayMetrics) { [double]$gatewayMetrics.skipped_ahead_total } else { $null }
        GatewayAgedBarrier = if ($gatewayMetrics) { [double]$gatewayMetrics.aged_barrier_total } else { $null }
        GatewayAdmissionWaitMax = if ($gatewayMetrics) { [double]$gatewayMetrics.admission_wait_ms_max } else { $null }
        GatewayCompleted = if ($gatewayMetrics) { [double]$gatewayMetrics.completed_total } else { $null }
        GatewayCancelled = if ($gatewayMetrics) { [double]$gatewayMetrics.cancelled_total } else { $null }
        GatewayUpstreamError = if ($gatewayMetrics) { [double]$gatewayMetrics.upstream_error_total } else { $null }
        GatewayTimeout = if ($gatewayMetrics) { [double]$gatewayMetrics.timeout_total } else { $null }
        GatewayUsageMissing = if ($gatewayMetrics) { [double]$gatewayMetrics.usage_missing_total } else { $null }
        GatewayInFlight = if ($gatewayMetrics) { [int]$gatewayMetrics.in_flight } else { $null }
        GatewayQueued = if ($gatewayMetrics) { [int]$gatewayMetrics.queued } else { $null }
        GatewayTokensReserved = if ($gatewayMetrics) { [double]$gatewayMetrics.tokens_reserved } else { $null }
        SmallErrorCodes = @($small.error_codes)
        LargeErrorCodes = @($large.error_codes)
        Loadgen = $loadgen
    }
}

$measurements = @($allRuns | Where-Object { $_.RunKind -eq 'measurement' })
$calibrations = @($allRuns | Where-Object { $_.RunKind -eq 'calibration' })
if ($measurements.Count -eq 0) {
    throw "no measurement runs in $rawPath"
}

$modeOrder = @{
    'direct' = 0
    'slots-only' = 1
    'hybrid-fifo' = 2
    'hybrid-aging' = 3
}
$groups = @{}
foreach ($run in $measurements) {
    $key = "$($run.Mode)|$(Format-Rate -Rate $run.Rate)"
    if (-not $groups.ContainsKey($key)) {
        $groups[$key] = [pscustomobject]@{
            Mode = $run.Mode
            Rate = $run.Rate
            Runs = @()
        }
    }
    $groups[$key].Runs += $run
}
$sortedGroups = @($groups.Values | Sort-Object `
    @{ Expression = { $modeOrder[$_.Mode] } }, `
    @{ Expression = { $_.Rate } })

$modes = @($measurements | ForEach-Object { $_.Mode } | Sort-Object -Unique |
    Sort-Object @{ Expression = { $modeOrder[$_] } })
$seeds = @($measurements | ForEach-Object { $_.Seed } | Sort-Object -Unique)
$rates = @($measurements | ForEach-Object { $_.Rate } | Sort-Object -Unique)

$first = $measurements[0]
$calibrationCapacity = if ($plan -and $plan.calibration -and $plan.calibration.capacity_req_s) {
    [double]$plan.calibration.capacity_req_s
} elseif ($null -ne $first.CalibrationCapacity) {
    $first.CalibrationCapacity
} else {
    $null
}
$duration = if ($plan) { [double]$plan.duration_s } else { $first.DurationS }
$clientTimeout = if ($plan) { [double]$plan.client_timeout_s } else { [double]$first.Loadgen.config.timeout_s }
$mix = if ($plan) { [string]$plan.mix } else { "small=$($first.Loadgen.config.mix.small),large=$($first.Loadgen.config.mix.large)" }
$simParallel = if ($plan) { $plan.sim_parallel } elseif ($first.MockEnv) { $first.MockEnv.SIM_PARALLEL } else { '-' }
$simDecodeTps = if ($plan) { $plan.sim_decode_tps } elseif ($first.MockEnv) { $first.MockEnv.SIM_DECODE_TPS } else { '-' }
$simPrefillTps = if ($plan) { $plan.sim_prefill_tps } elseif ($first.MockEnv) { $first.MockEnv.SIM_PREFILL_TPS } else { '-' }
$kvPoolTokens = if ($plan) { $plan.kv_pool_tokens } elseif ($first.MockEnv) { $first.MockEnv.KV_POOL_TOKENS } else { '-' }
$maxConcurrent = if ($plan) { $plan.max_concurrent } elseif ($first.GatewayEnv) { $first.GatewayEnv.MAX_CONCURRENT } else { '-' }
$maxQueue = if ($plan) { $plan.max_queue } elseif ($first.GatewayEnv) { $first.GatewayEnv.MAX_QUEUE } else { '-' }
$queueWaitTimeoutMs = if ($plan) { $plan.queue_wait_timeout_ms } elseif ($first.GatewayEnv) { $first.GatewayEnv.QUEUE_WAIT_TIMEOUT_MS } else { '-' }

$lines = New-Object System.Collections.Generic.List[string]
$lines.Add('# Stage 5a simulator benchmark')
$lines.Add('')
$lines.Add("Generated: $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss zzz')")
if ($plan) {
    $lines.Add("Git: ``$($plan.git_describe)`` (commit ``$($plan.git_commit)``)")
    $lines.Add("Host: $($plan.os_version); PowerShell $($plan.powershell_version)")
}
$lines.Add("Raw directory: ``$RawDir``")
$lines.Add("Measurement runs: $($measurements.Count) ($($modes.Count) modes x $($rates.Count) rates x $($seeds.Count) seeds)")
if ($calibrations.Count -gt 0) {
    $lines.Add("Calibration runs: $($calibrations.Count)")
}
$lines.Add('')

$lines.Add('## Configuration')
$lines.Add('')
$lines.Add('### Mock backend')
$lines.Add('')
$lines.Add("- ``SIM_PARALLEL=$simParallel``; ``KV_POOL_TOKENS=$kvPoolTokens``")
$lines.Add("- ``SIM_PREFILL_TPS=$simPrefillTps``; ``SIM_DECODE_TPS=$simDecodeTps``")
$lines.Add('- `SIM_DECODE_TPS` is indexed by active stream count. Counts beyond the list hold the last entry (38.44 tok/s per stream).')
$lines.Add('- Prompt tokens are whitespace-separated words. The mock reserves prompt tokens at start and one additional token per generated token, freeing the lease on completion or cancel.')
$lines.Add('- The mock does not preempt: a prompt that does not fit at start returns HTTP 500 `kv_pool_exhausted`, and a mid-stream growth failure aborts the stream. Real vLLM-style servers preempt instead of failing.')
$lines.Add('')
$lines.Add('### Gateway')
$lines.Add('')
$lines.Add("- ``MAX_CONCURRENT=$maxConcurrent``; ``MAX_QUEUE=$maxQueue``; ``QUEUE_WAIT_TIMEOUT_MS=$queueWaitTimeoutMs``")
$lines.Add('- `ALLOW_APPROX_TOKENIZER=1`; `BACKEND_CONTEXT_TOKENS=0`; `DEFAULT_MAX_OUTPUT_TOKENS=2048`; `MAX_OUTPUT_TOKENS=2048`.')
$lines.Add('- `direct`: loadgen -> mock, no gateway.')
$lines.Add('- `slots-only`: gateway `TOKEN_BUDGET=0`, `SCHEDULER_AGING_MS=0`; slot capacity is the only admission limit.')
$lines.Add("- ``hybrid-fifo``: gateway ``TOKEN_BUDGET=$kvPoolTokens``, ``SCHEDULER_AGING_MS=0`` (strict FIFO).")
$lines.Add("- ``hybrid-aging``: gateway ``TOKEN_BUDGET=$kvPoolTokens``, ``SCHEDULER_AGING_MS=2000``.")
$lines.Add('')
$lines.Add('### Load generator')
$lines.Add('')
$lines.Add("- Open-loop Poisson arrivals; mix ``$mix``.")
$lines.Add('- small: 200 prompt tokens, `max_tokens=150`; large: 2500 prompt tokens, `max_tokens=800`.')
$lines.Add('- Every prompt starts with a unique three-letter token and is built from three-letter words each followed by one space, so chars/4 equals the mock word count.')
$lines.Add("- Arrival duration: $duration s per run; client timeout: $clientTimeout s; seeds: $($seeds -join ', ').")
$lines.Add('')

if ($plan -and $plan.calibration) {
    $lines.Add('### Calibration and rate ladder')
    $lines.Add('')
    if ($plan.calibration.skipped) {
        $lines.Add('- Calibration was skipped; explicit offered rates were used.')
        $lines.Add('')
        $lines.Add('| offered rate (req/s) |')
        $lines.Add('| --- |')
        foreach ($rate in $rates) {
            $lines.Add("| $(Format-Number -Value $rate -Format '0.0000') |")
        }
    } else {
        $lines.Add("- Calibration: direct mode, rate $($plan.calibration.rate) req/s, duration $($plan.calibration.duration_s) s, seed $($plan.calibration.seed).")
        if ($null -ne $plan.calibration.capacity_req_s) {
            $lines.Add("- Estimated capacity: $(Format-Number -Value ([double]$plan.calibration.capacity_req_s) -Format '0.0000') successful requests/s (successful requests / loadgen wall time).")
        }
        $lines.Add('')
        $lines.Add('| factor | offered rate (req/s) |')
        $lines.Add('| --- | --- |')
        foreach ($factor in @($plan.rate_factors)) {
            $rate = if ($null -ne $plan.calibration.capacity_req_s) {
                [double]$plan.calibration.capacity_req_s * [double]$factor
            } else {
                $null
            }
            $rateText = if ($null -ne $rate) { Format-Number -Value $rate -Format '0.0000' } else { '-' }
            $lines.Add("| $([double]$factor) | $rateText |")
        }
    }
    $lines.Add('')
}

$lines.Add('## Results')
$lines.Add('')
$lines.Add('Cells are `mean [min - max]` over the seeds for each mode and offered rate. Latency cells include only successful requests; `-` means no successful request produced that statistic. Rates and percentages are shown in percent, goodput in completion tokens/s of successful requests, and wall time in seconds.')
$lines.Add('')

$lines.Add('### Outcomes and throughput')
$lines.Add('')
$lines.Add('| mode | offered req/s | factor | success % | explicit reject % | failure % | goodput tok/s | wall s | kv peak | kv failures |')
$lines.Add('| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |')
foreach ($group in $sortedGroups) {
    $runs = @($group.Runs)
    $factor = if ($calibrationCapacity -and $calibrationCapacity -gt 0) {
        Format-Number -Value ($group.Rate / $calibrationCapacity) -Format '0.00'
    } else {
        '-'
    }
    $success = Format-Stat -Values @(Get-Values -Runs $runs -Property 'SuccessRate' | ForEach-Object { $_ * 100.0 })
    $reject = Format-Stat -Values @(Get-Values -Runs $runs -Property 'RejectRate' | ForEach-Object { $_ * 100.0 })
    $failure = Format-Stat -Values @(Get-Values -Runs $runs -Property 'FailureRate' | ForEach-Object { $_ * 100.0 })
    $goodput = Format-Stat -Values @(Get-Values -Runs $runs -Property 'Goodput')
    $wall = Format-Stat -Values @(Get-Values -Runs $runs -Property 'WallS')
    $kvPeak = Format-Stat -Values @(Get-Values -Runs $runs -Property 'KvPeak')
    $kvFailures = Format-Stat -Values @(Get-Values -Runs $runs -Property 'KvFailures')
    $lines.Add("| $($group.Mode) | $(Format-Rate -Rate $group.Rate) | $factor | $success | $reject | $failure | $goodput | $wall | $kvPeak | $kvFailures |")
}
$lines.Add('')

$lines.Add('### Small class latency (successful requests, ms)')
$lines.Add('')
$lines.Add('| mode | offered req/s | total p50 | total p95 | total p99 | TTFT p50 | TTFT p95 | TTFT p99 |')
$lines.Add('| --- | --- | --- | --- | --- | --- | --- | --- |')
foreach ($group in $sortedGroups) {
    $runs = @($group.Runs)
    $cells = @(
        Format-Stat -Values @(Get-Values -Runs $runs -Property 'SmallTotalP50') -Precision 1
        Format-Stat -Values @(Get-Values -Runs $runs -Property 'SmallTotalP95') -Precision 1
        Format-Stat -Values @(Get-Values -Runs $runs -Property 'SmallTotalP99') -Precision 1
        Format-Stat -Values @(Get-Values -Runs $runs -Property 'SmallTtftP50') -Precision 1
        Format-Stat -Values @(Get-Values -Runs $runs -Property 'SmallTtftP95') -Precision 1
        Format-Stat -Values @(Get-Values -Runs $runs -Property 'SmallTtftP99') -Precision 1
    )
    $lines.Add("| $($group.Mode) | $(Format-Rate -Rate $group.Rate) | $($cells -join ' | ') |")
}
$lines.Add('')

$lines.Add('### Large class latency (successful requests, ms)')
$lines.Add('')
$lines.Add('| mode | offered req/s | total p50 | total p95 | total p99 | TTFT p50 | TTFT p95 | TTFT p99 |')
$lines.Add('| --- | --- | --- | --- | --- | --- | --- | --- |')
foreach ($group in $sortedGroups) {
    $runs = @($group.Runs)
    $cells = @(
        Format-Stat -Values @(Get-Values -Runs $runs -Property 'LargeTotalP50') -Precision 1
        Format-Stat -Values @(Get-Values -Runs $runs -Property 'LargeTotalP95') -Precision 1
        Format-Stat -Values @(Get-Values -Runs $runs -Property 'LargeTotalP99') -Precision 1
        Format-Stat -Values @(Get-Values -Runs $runs -Property 'LargeTtftP50') -Precision 1
        Format-Stat -Values @(Get-Values -Runs $runs -Property 'LargeTtftP95') -Precision 1
        Format-Stat -Values @(Get-Values -Runs $runs -Property 'LargeTtftP99') -Precision 1
    )
    $lines.Add("| $($group.Mode) | $(Format-Rate -Rate $group.Rate) | $($cells -join ' | ') |")
}
$lines.Add('')

$gatewayGroups = @($sortedGroups | Where-Object { $_.Mode -ne 'direct' })
if ($gatewayGroups.Count -gt 0) {
    $lines.Add('### Gateway scheduler metrics')
    $lines.Add('')
    $lines.Add('| mode | offered req/s | rejected | queue timeouts | skipped ahead | aged barriers | admission wait max ms | completed | cancelled | upstream errors | timeouts | usage missing |')
    $lines.Add('| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |')
    foreach ($group in $gatewayGroups) {
        $runs = @($group.Runs)
        $cells = @(
            Format-Stat -Values @(Get-Values -Runs $runs -Property 'GatewayRejected')
            Format-Stat -Values @(Get-Values -Runs $runs -Property 'GatewayQueueTimeout')
            Format-Stat -Values @(Get-Values -Runs $runs -Property 'GatewaySkippedAhead')
            Format-Stat -Values @(Get-Values -Runs $runs -Property 'GatewayAgedBarrier')
            Format-Stat -Values @(Get-Values -Runs $runs -Property 'GatewayAdmissionWaitMax') -Precision 1
            Format-Stat -Values @(Get-Values -Runs $runs -Property 'GatewayCompleted')
            Format-Stat -Values @(Get-Values -Runs $runs -Property 'GatewayCancelled')
            Format-Stat -Values @(Get-Values -Runs $runs -Property 'GatewayUpstreamError')
            Format-Stat -Values @(Get-Values -Runs $runs -Property 'GatewayTimeout')
            Format-Stat -Values @(Get-Values -Runs $runs -Property 'GatewayUsageMissing')
        )
        $lines.Add("| $($group.Mode) | $(Format-Rate -Rate $group.Rate) | $($cells -join ' | ') |")
    }
    $lines.Add('')
}

$lines.Add('### Error codes (sum over seeds)')
$lines.Add('')
$errorRows = @()
foreach ($group in $sortedGroups) {
    $runs = @($group.Runs)
    $map = @{}
    foreach ($run in $runs) {
        foreach ($class in @('small', 'large')) {
            $errors = if ($class -eq 'small') { $run.SmallErrorCodes } else { $run.LargeErrorCodes }
            if ($null -eq $errors) { continue }
            foreach ($entry in @($errors)) {
                if ($null -eq $entry) { continue }
                $key = "$class|$($entry.outcome)|$($entry.error_code)"
                if (-not $map.ContainsKey($key)) {
                    $map[$key] = [pscustomobject]@{
                        Class = $class
                        Outcome = [string]$entry.outcome
                        Code = [string]$entry.error_code
                        Count = 0
                        Runs = 0
                        RateSum = 0.0
                    }
                }
                $map[$key].Count += [int]$entry.count
                $map[$key].Runs += 1
                $map[$key].RateSum += [double]$entry.rate
            }
        }
    }
    foreach ($entry in $map.Values) {
        $errorRows += [pscustomobject]@{
            Mode = $group.Mode
            Rate = $group.Rate
            Class = $entry.Class
            Outcome = $entry.Outcome
            Code = $entry.Code
            Count = $entry.Count
            Runs = $entry.Runs
            GroupRuns = $runs.Count
            MeanRate = if ($runs.Count -gt 0) { $entry.RateSum / $runs.Count } else { 0.0 }
        }
    }
}
if ($errorRows.Count -eq 0) {
    $lines.Add('No explicit rejections or failures were recorded in any measurement run.')
    $lines.Add('')
} else {
    $lines.Add('`count` is the total over all seeds; `runs` is the number of seeds in which the code appeared; `mean rate %` is the mean per-run share of class requests (including zero-count seeds).')
    $lines.Add('')
    $lines.Add('| mode | offered req/s | class | outcome | error_code | count | runs | mean rate % |')
    $lines.Add('| --- | --- | --- | --- | --- | --- | --- | --- |')
    foreach ($row in @($errorRows | Sort-Object `
        @{ Expression = { $modeOrder[$_.Mode] } }, `
        @{ Expression = { $_.Rate } }, `
        @{ Expression = { $_.Class } }, `
        @{ Expression = { $_.Outcome } }, `
        @{ Expression = { $_.Code } })) {
        $rateText = (Format-Number -Value ($row.MeanRate * 100.0) -Format '0.00')
        $lines.Add("| $($row.Mode) | $(Format-Rate -Rate $row.Rate) | $($row.Class) | $($row.Outcome) | ``$($row.Code)`` | $($row.Count) | $($row.Runs)/$($row.GroupRuns) | $rateText |")
    }
    $lines.Add('')
}

$lines.Add('## Consistency checks')
$lines.Add('')
$leakRuns = @($measurements | Where-Object {
    ($null -ne $_.MockCurrent -and $_.MockCurrent -ne 0) -or
    ($null -ne $_.MockKvUsed -and $_.MockKvUsed -ne 0) -or
    ($null -ne $_.GatewayInFlight -and $_.GatewayInFlight -ne 0) -or
    ($null -ne $_.GatewayQueued -and $_.GatewayQueued -ne 0) -or
    ($null -ne $_.GatewayTokensReserved -and $_.GatewayTokensReserved -ne 0)
})
$usageMissingRuns = @($measurements | Where-Object {
    $null -ne $_.GatewayUsageMissing -and $_.GatewayUsageMissing -gt 0
})
$clientFailureCodes = @('client_timeout', 'stream_abort', 'incomplete_stream', 'sse_parse_error', 'sse_decode_error', 'sse_line_too_long', 'connect_error', 'request_error', 'request_build_failed', 'task_failed')
$clientFailureRuns = @()
foreach ($run in $measurements) {
    $codes = @()
    foreach ($err in @($run.SmallErrorCodes) + @($run.LargeErrorCodes)) {
        if ($null -ne $err -and $clientFailureCodes -contains [string]$err.error_code) {
            $codes += [string]$err.error_code
        }
    }
    if ($codes.Count -gt 0) {
        $clientFailureRuns += [pscustomobject]@{
            Mode = $run.Mode
            Rate = $run.Rate
            Seed = $run.Seed
            Codes = ($codes | Sort-Object -Unique) -join ', '
        }
    }
}
$lines.Add("- Runs with nonzero post-run mock ``current``, mock ``kv_used``, gateway ``in_flight``, gateway ``queued``, or gateway ``tokens_reserved``: $($leakRuns.Count).")
$lines.Add("- Runs with gateway ``usage_missing_total > 0``: $($usageMissingRuns.Count).")
$lines.Add("- Runs with client-side failure codes ($($clientFailureCodes -join ', ')): $($clientFailureRuns.Count).")
if ($leakRuns.Count -gt 0) {
    $lines.Add('')
    $lines.Add('| mode | offered req/s | seed | mock current | mock kv_used | gateway in_flight | gateway queued | gateway tokens_reserved |')
    $lines.Add('| --- | --- | --- | --- | --- | --- | --- | --- |')
    foreach ($run in $leakRuns) {
        $lines.Add("| $($run.Mode) | $(Format-Rate -Rate $run.Rate) | $($run.Seed) | $($run.MockCurrent) | $($run.MockKvUsed) | $($run.GatewayInFlight) | $($run.GatewayQueued) | $($run.GatewayTokensReserved) |")
    }
}
if ($clientFailureRuns.Count -gt 0) {
    $lines.Add('')
    $lines.Add('| mode | offered req/s | seed | client failure codes |')
    $lines.Add('| --- | --- | --- | --- |')
    foreach ($run in $clientFailureRuns) {
        $lines.Add("| $($run.Mode) | $(Format-Rate -Rate $run.Rate) | $($run.Seed) | $($run.Codes) |")
    }
}
$lines.Add('')
$lines.Add('## Anomalies')
$lines.Add('')
$totalRequests = (($measurements | Measure-Object -Property Requests -Sum).Sum)
$totalSuccess = (($measurements | Measure-Object -Property Successes -Sum).Sum)
$totalReject = (($measurements | Measure-Object -Property Rejects -Sum).Sum)
$totalFailure = (($measurements | Measure-Object -Property Failures -Sum).Sum)
$failureCodes = @($errorRows | Where-Object { $_.Outcome -eq 'failure' } |
    Group-Object Code | Sort-Object Name | ForEach-Object {
        $count = (($_.Group | Measure-Object -Property Count -Sum).Sum)
        "$($_.Name) ($count)"
    })
$rejectCodes = @($errorRows | Where-Object { $_.Outcome -eq 'explicit_reject' } |
    Group-Object Code | Sort-Object Name | ForEach-Object {
        $count = (($_.Group | Measure-Object -Property Count -Sum).Sum)
        "$($_.Name) ($count)"
    })
$failureModes = @($measurements | Where-Object { $_.Failures -gt 0 } |
    ForEach-Object { $_.Mode } | Sort-Object -Unique)
$rejectModes = @($measurements | Where-Object { $_.Rejects -gt 0 } |
    ForEach-Object { $_.Mode } | Sort-Object -Unique)
$kvFailureRuns = @($measurements | Where-Object { $null -ne $_.KvFailures -and $_.KvFailures -gt 0 })
$totalKvFailures = (($measurements | Measure-Object -Property KvFailures -Sum).Sum)
$kvPeakRuns = @()
if ($null -ne $kvPoolTokens -and [string]$kvPoolTokens -match '^\d+(\.\d+)?$') {
    $kvPoolLimit = [double]$kvPoolTokens
    if ($kvPoolLimit -gt 0) {
        $kvPeakRuns = @($measurements | Where-Object {
            $null -ne $_.KvPeak -and $_.KvPeak -ge $kvPoolLimit
        })
    }
}
$gatewayRuns = @($measurements | Where-Object { $null -ne $_.GatewayRejected })
$skippedAheadRuns = @($gatewayRuns | Where-Object { $_.GatewaySkippedAhead -gt 0 })
$agedBarrierRuns = @($gatewayRuns | Where-Object { $_.GatewayAgedBarrier -gt 0 })
$totalRejected = (($gatewayRuns | Measure-Object -Property GatewayRejected -Sum).Sum)
$totalQueueTimeouts = (($gatewayRuns | Measure-Object -Property GatewayQueueTimeout -Sum).Sum)
$totalSkippedAhead = (($gatewayRuns | Measure-Object -Property GatewaySkippedAhead -Sum).Sum)
$totalAgedBarrier = (($gatewayRuns | Measure-Object -Property GatewayAgedBarrier -Sum).Sum)
$totalCompleted = (($gatewayRuns | Measure-Object -Property GatewayCompleted -Sum).Sum)
$totalCancelled = (($gatewayRuns | Measure-Object -Property GatewayCancelled -Sum).Sum)
$totalUpstreamError = (($gatewayRuns | Measure-Object -Property GatewayUpstreamError -Sum).Sum)
$totalTimeout = (($gatewayRuns | Measure-Object -Property GatewayTimeout -Sum).Sum)
$totalUsageMissing = (($gatewayRuns | Measure-Object -Property GatewayUsageMissing -Sum).Sum)
$observedClientCodes = @($clientFailureRuns | ForEach-Object { $_.Codes -split ', ' } |
    Sort-Object -Unique)
$lines.Add("- Outcomes over all measurement runs: $totalRequests requests, $totalSuccess successes, $totalReject explicit rejections, $totalFailure failures.")
if ($failureCodes.Count -gt 0) {
    $lines.Add("- Failure error codes: $($failureCodes -join ', '). Modes with failures: $($failureModes -join ', ').")
} else {
    $lines.Add('- Failure error codes: none.')
}
if ($rejectCodes.Count -gt 0) {
    $lines.Add("- Explicit-reject error codes: $($rejectCodes -join ', '). Modes with explicit rejections: $($rejectModes -join ', ').")
} else {
    $lines.Add('- Explicit-reject error codes: none.')
}
$lines.Add("- Mock KV failures: $totalKvFailures total across $($kvFailureRuns.Count) of $($measurements.Count) runs; mock ``kv_peak`` reached the configured pool limit in $($kvPeakRuns.Count) runs.")
$lines.Add("- Gateway scheduler totals over $($gatewayRuns.Count) gateway runs: rejected_total=$totalRejected, queue_timeout_total=$totalQueueTimeouts, skipped_ahead_total=$totalSkippedAhead, aged_barrier_total=$totalAgedBarrier, completed_total=$totalCompleted, cancelled_total=$totalCancelled, upstream_error_total=$totalUpstreamError, timeout_total=$totalTimeout, usage_missing_total=$totalUsageMissing.")
$lines.Add("- Runs with nonzero ``skipped_ahead_total``: $($skippedAheadRuns.Count) of $($gatewayRuns.Count); runs with nonzero ``aged_barrier_total``: $($agedBarrierRuns.Count) of $($gatewayRuns.Count).")
if ($observedClientCodes.Count -gt 0) {
    $lines.Add("- Client-side failure codes observed: $($observedClientCodes -join ', ') in $($clientFailureRuns.Count) runs. No other client-side failure codes were recorded.")
} else {
    $lines.Add('- No client-side failure codes were recorded.')
}
$lines.Add("- Post-run gauges settled (zero mock ``current``/``kv_used`` and gateway ``in_flight``/``queued``/``tokens_reserved``) in $($measurements.Count - $leakRuns.Count) of $($measurements.Count) runs; ``usage_missing_total`` was zero in $($measurements.Count - $usageMissingRuns.Count) of $($measurements.Count) runs.")
$lines.Add('')
$lines.Add('## Notes')
$lines.Add('')
$lines.Add('- Each measurement starts a fresh mock backend (and gateway when applicable), runs one loadgen process, captures `/stats` and `/metrics`, and stops the processes. Raw per-run files are under the raw directory.')
$lines.Add('- `success` requires HTTP 2xx, normal `[DONE]`, and a usage chunk. `explicit_reject` is HTTP 413, 429, or 503. `failure` is any other non-2xx, stream abort/error, incomplete stream, or client timeout.')
$lines.Add('- Latency percentiles use nearest-rank on sorted successful requests. `total_ms` is send to response stream EOF; `ttft_ms` is send to the first non-empty content or reasoning delta.')
$lines.Add('- Goodput is the sum of successful-request completion tokens divided by the loadgen wall window, which runs from run start to the last completion. Per-class rows in the raw loadgen markdown use the same overall wall window.')
$lines.Add('- The summary reports facts only; it does not rank modes or claim causal explanations.')

$encoding = New-Object System.Text.UTF8Encoding($false)
$outDirectory = Split-Path -Parent $outPath
if ($outDirectory -and -not (Test-Path -LiteralPath $outDirectory)) {
    New-Item -ItemType Directory -Force -Path $outDirectory | Out-Null
}
[System.IO.File]::WriteAllText($outPath, ($lines -join "`n") + "`n", $encoding)
Write-Host "wrote $outPath"

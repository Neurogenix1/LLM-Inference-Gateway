#requires -Version 5.1
<#
.SYNOPSIS
  Starts the simulator mock-backend and gateway with the live dashboard enabled.

.DESCRIPTION
  Builds release mock-backend and gateway binaries (unless -SkipBuild), starts a
  fresh simulator mock on a free loopback port, then starts the gateway with
  DASHBOARD=1 on another free loopback port. The mock runs in calibrated
  simulation mode, so no Ollama server or tokenizer file is required.

  Defaults are chosen for the dashboard demo buttons:
    mock:    SIM_PARALLEL=4, KV_POOL_TOKENS=8192
    gateway: MAX_CONCURRENT=2, MAX_QUEUE=3, TOKEN_BUDGET=4096,
             BACKEND_CONTEXT_TOKENS=2048, ALLOW_APPROX_TOKENIZER=1

  The script prints the dashboard URL and keeps both processes running until
  Ctrl+C (or until -RunSeconds elapses), then stops both processes. Logs are
  written under bench/results/raw/demo/.

.PARAMETER RunSeconds
  If greater than 0, stop both services automatically after this many seconds.
  Default 0 waits until Ctrl+C.

.PARAMETER MockPort
  Mock-backend port. Default 0 picks a free loopback port.

.PARAMETER GatewayPort
  Gateway port. Default 0 picks a free loopback port.

.PARAMETER SkipBuild
  Reuse existing target/release binaries instead of running cargo build.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File bench/demo.ps1

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File bench/demo.ps1 -SkipBuild -RunSeconds 10
#>
[CmdletBinding()]
param(
    [int]$RunSeconds = 0,
    [int]$MockPort = 0,
    [int]$GatewayPort = 0,
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$script:RepoRoot = Split-Path -Parent $PSScriptRoot
$script:MockExe = Join-Path $script:RepoRoot 'target/release/mock-backend.exe'
$script:GatewayExe = Join-Path $script:RepoRoot 'target/release/gateway.exe'
$script:LogDir = Join-Path $script:RepoRoot 'bench/results/raw/demo'

function Write-Step {
    param([string]$Message)
    Write-Host ("[{0}] {1}" -f (Get-Date -Format 'HH:mm:ss'), $Message)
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
            throw "$Label exited before $Url became ready (see logs in $script:LogDir)"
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

function Assert-ServiceRunning {
    param([System.Diagnostics.Process]$Process, [string]$Label)
    if ($Process.HasExited) {
        throw "$Label exited unexpectedly (see logs in $script:LogDir)"
    }
}

if ($RunSeconds -lt 0) {
    throw '-RunSeconds must be 0 or greater'
}
if ($MockPort -lt 0 -or $MockPort -gt 65535) {
    throw '-MockPort must be between 0 and 65535'
}
if ($GatewayPort -lt 0 -or $GatewayPort -gt 65535) {
    throw '-GatewayPort must be between 0 and 65535'
}
if ($MockPort -ne 0 -and $GatewayPort -ne 0 -and $MockPort -eq $GatewayPort) {
    throw '-MockPort and -GatewayPort must be different'
}

if (-not $SkipBuild) {
    Write-Step 'building release mock-backend and gateway'
    Push-Location $script:RepoRoot
    try {
        # PowerShell 5.1 turns native stderr into NativeCommandError under
        # ErrorActionPreference=Stop, which would fail a successful build when
        # streams are redirected. Merge cargo output and check its exit code.
        $previousErrorAction = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        try {
            & cargo build --release -p mock-backend -p gateway 2>&1 |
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

foreach ($exe in @($script:MockExe, $script:GatewayExe)) {
    if (-not (Test-Path -LiteralPath $exe)) {
        throw "missing binary $exe; run without -SkipBuild"
    }
}

New-Item -ItemType Directory -Force -Path $script:LogDir | Out-Null

if ($MockPort -eq 0) {
    $MockPort = Get-FreePort
}
if ($GatewayPort -eq 0) {
    while ($GatewayPort -eq 0 -or $GatewayPort -eq $MockPort) {
        $GatewayPort = Get-FreePort
    }
}

$mockEnv = @{
    PORT = [string]$MockPort
    SIM_PARALLEL = '4'
    KV_POOL_TOKENS = '8192'
    RUST_LOG = 'warn'
}
$gatewayEnv = @{
    PORT = [string]$GatewayPort
    BACKEND_URL = "http://127.0.0.1:$MockPort"
    DASHBOARD = '1'
    MAX_CONCURRENT = '2'
    MAX_QUEUE = '3'
    TOKEN_BUDGET = '4096'
    BACKEND_CONTEXT_TOKENS = '2048'
    ALLOW_APPROX_TOKENIZER = '1'
    QUEUE_WAIT_TIMEOUT_MS = '30000'
    SCHEDULER_AGING_MS = '2000'
    RUST_LOG = 'warn'
}

$mock = $null
$gateway = $null
$dashboardUrl = "http://127.0.0.1:$GatewayPort/dashboard"
$metricsUrl = "http://127.0.0.1:$GatewayPort/metrics"
$mockStatsUrl = "http://127.0.0.1:$MockPort/stats"

try {
    Write-Step "starting simulator mock-backend on 127.0.0.1:$MockPort"
    $mock = Start-WithEnvironment -Exe $script:MockExe -Environment $mockEnv `
        -Stdout (Join-Path $script:LogDir 'mock.log') `
        -Stderr (Join-Path $script:LogDir 'mock.err')
    $null = $mock.Handle
    Wait-HttpOk -Url $mockStatsUrl -Process $mock -Label 'mock backend'

    Write-Step "starting gateway on 127.0.0.1:$GatewayPort with DASHBOARD=1"
    $gateway = Start-WithEnvironment -Exe $script:GatewayExe -Environment $gatewayEnv `
        -Stdout (Join-Path $script:LogDir 'gateway.log') `
        -Stderr (Join-Path $script:LogDir 'gateway.err')
    $null = $gateway.Handle
    Wait-HttpOk -Url "http://127.0.0.1:$GatewayPort/healthz" -Process $gateway -Label 'gateway'
    Wait-HttpOk -Url $dashboardUrl -Process $gateway -Label 'gateway dashboard'

    Write-Host ''
    Write-Host ("Dashboard:  {0}" -f $dashboardUrl) -ForegroundColor Cyan
    Write-Host ("Metrics:    {0}" -f $metricsUrl)
    Write-Host ("Mock stats: {0}" -f $mockStatsUrl)
    Write-Host 'Demo limits: MAX_CONCURRENT=2, MAX_QUEUE=3, TOKEN_BUDGET=4096, BACKEND_CONTEXT_TOKENS=2048'
    Write-Host 'Mock mode:   SIM_PARALLEL=4, KV_POOL_TOKENS=8192 (calibrated simulator, no Ollama)'
    Write-Host ("Logs:       {0}" -f $script:LogDir)
    Write-Host ''

    if ($RunSeconds -gt 0) {
        Write-Step "running for $RunSeconds s"
        $deadline = (Get-Date).AddSeconds($RunSeconds)
        while ((Get-Date) -lt $deadline) {
            Assert-ServiceRunning -Process $mock -Label 'mock backend'
            Assert-ServiceRunning -Process $gateway -Label 'gateway'
            Start-Sleep -Milliseconds 200
        }
        Write-Step 'demo window finished; stopping services'
    } else {
        Write-Host 'Open the dashboard URL in a browser. Press Ctrl+C to stop both services.'
        while ($true) {
            Assert-ServiceRunning -Process $mock -Label 'mock backend'
            Assert-ServiceRunning -Process $gateway -Label 'gateway'
            Start-Sleep -Milliseconds 300
        }
    }
} finally {
    Stop-ServiceProcess -Process $gateway -Label 'gateway'
    Stop-ServiceProcess -Process $mock -Label 'mock backend'
}

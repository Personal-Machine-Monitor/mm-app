# Internet speed (Windows): download and upload speed, and the time to reach the test server,
# measured against Cloudflare's speed test (speed.cloudflare.com).
#
# Each run moves about 30 MB (25 down, 5 up), so hourly is about 720 MB a day.
# Arguments: [download MB] [upload MB]
#
# Runs on: Windows
#
#   [[exec]]
#   name = "internet"
#   command = ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "C:\\ProgramData\\mm\\scripts\\internet-speed.ps1"]
#   interval_s = 3600
#   timeout_s = 120
param([int]$DownMB = 25, [int]$UpMB = 5)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'   # the progress bar slows Invoke-WebRequest right down
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$url = 'https://speed.cloudflare.com'

@{ describe = @(
    @{ id = 'download'; title = 'Download speed'; unit = 'bit/s'; kind = 'gauge'; help = 'Measured against speed.cloudflare.com.' },
    @{ id = 'upload'; title = 'Upload speed'; unit = 'bit/s'; kind = 'gauge' },
    @{ id = 'latency'; title = 'Internet latency'; unit = 'ms'; kind = 'gauge'; warn = 100; crit = 300; help = 'Time to open a connection to the speed test server: the best of three.' }
) } | ConvertTo-Json -Compress -Depth 4
if ($env:MM_DESCRIBE -eq '1') { exit 0 }

# TCP connect time, the best of three
$best = [double]::MaxValue
foreach ($i in 1..3) {
    $tcp = New-Object Net.Sockets.TcpClient
    $sw = [Diagnostics.Stopwatch]::StartNew()
    try { $tcp.Connect('speed.cloudflare.com', 443); $best = [Math]::Min($best, $sw.Elapsed.TotalMilliseconds) } catch {} finally { $tcp.Close() }
}
if ($best -eq [double]::MaxValue) { [Console]::Error.WriteLine("can't reach $url"); exit 1 }

$sw = [Diagnostics.Stopwatch]::StartNew()
$down = Invoke-WebRequest -UseBasicParsing -TimeoutSec 60 -Uri "$url/__down?bytes=$($DownMB * 1000000)"
$downBits = $down.RawContentLength * 8 / $sw.Elapsed.TotalSeconds

$body = New-Object byte[] ($UpMB * 1000000)
$sw = [Diagnostics.Stopwatch]::StartNew()
Invoke-WebRequest -UseBasicParsing -TimeoutSec 60 -Method Post -Uri "$url/__up" -Body $body | Out-Null
$upBits = $body.Length * 8 / $sw.Elapsed.TotalSeconds

@{ samples = @(
    @{ id = 'download'; value = [Math]::Round($downBits) },
    @{ id = 'upload'; value = [Math]::Round($upBits) },
    @{ id = 'latency'; value = [Math]::Round($best, 1) }
) } | ConvertTo-Json -Compress -Depth 4

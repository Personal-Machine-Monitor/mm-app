# Ping (Windows): round-trip time and packet loss to each host given. Four pings per host.
# Arguments: hosts (default 1.1.1.1 and 8.8.8.8)
#
# Runs on: Windows
#
#   [[exec]]
#   name = "ping"
#   command = ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "C:\\ProgramData\\mm\\scripts\\ping.ps1", "192.168.0.1", "1.1.1.1"]
#   interval_s = 60
#   timeout_s = 30
$ErrorActionPreference = 'Stop'
$hosts = if ($args.Count) { $args } else { @('1.1.1.1', '8.8.8.8') }

@{ describe = @(
    @{ id = 'latency'; title = 'Ping'; unit = 'ms'; kind = 'gauge'; labels = @('host'); warn = 100; crit = 300 },
    @{ id = 'loss'; title = 'Packet loss'; unit = '%'; kind = 'gauge'; labels = @('host'); min = 0; max = 100; warn = 5; crit = 25 }
) } | ConvertTo-Json -Compress -Depth 4
if ($env:MM_DESCRIBE -eq '1') { exit 0 }

$samples = @()
$ping = New-Object Net.NetworkInformation.Ping
foreach ($h in $hosts) {
    $times = @()
    foreach ($i in 1..4) {
        try { $r = $ping.Send([string]$h, 2000); if ($r.Status -eq 'Success') { $times += $r.RoundtripTime } } catch {}
        Start-Sleep -Milliseconds 250
    }
    $samples += @{ id = 'loss'; labels = @{ host = [string]$h }; value = (4 - $times.Count) * 25 }
    if ($times.Count) {
        $samples += @{ id = 'latency'; labels = @{ host = [string]$h }; value = [Math]::Round(($times | Measure-Object -Average).Average, 1) }
    }
}
@{ samples = $samples } | ConvertTo-Json -Compress -Depth 4

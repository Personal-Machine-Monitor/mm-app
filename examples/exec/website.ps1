# Websites (Windows): whether each URL answers, and how long it takes. A site that's down shows
# red, so it raises an alert straight away. Arguments: URLs
#
# Runs on: Windows
#
#   [[exec]]
#   name = "sites"
#   command = ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "C:\\ProgramData\\mm\\scripts\\website.ps1", "https://example.com"]
#   interval_s = 60
#   timeout_s = 50
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
if (-not $args.Count) { [Console]::Error.WriteLine('give the URLs to check'); exit 1 }

@{ describe = @(
    @{ id = 'down'; title = 'Site down'; kind = 'gauge'; labels = @('url'); min = 0; max = 1; crit = 1; help = '1 when the site gives no answer, or an error (HTTP 400 and over).' },
    @{ id = 'response'; title = 'Response time'; unit = 'ms'; kind = 'gauge'; labels = @('url'); warn = 1000; crit = 3000 },
    @{ id = 'status'; title = 'HTTP status'; kind = 'state'; labels = @('url') }
) } | ConvertTo-Json -Compress -Depth 4
if ($env:MM_DESCRIBE -eq '1') { exit 0 }

$samples = @()
foreach ($url in $args) {
    $u = [string]$url
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $code = $null
    try {
        $code = [int](Invoke-WebRequest -UseBasicParsing -TimeoutSec 15 -Uri $u).StatusCode
    } catch [Net.WebException] {
        if ($_.Exception.Response) { $code = [int]$_.Exception.Response.StatusCode }
    } catch {}
    if ($null -ne $code) {
        $samples += @{ id = 'response'; labels = @{ url = $u }; value = [Math]::Round($sw.Elapsed.TotalMilliseconds) }
        $samples += @{ id = 'status'; labels = @{ url = $u }; text = "HTTP $code" }
        $samples += @{ id = 'down'; labels = @{ url = $u }; value = [int]($code -ge 400) }
    } else {
        $samples += @{ id = 'status'; labels = @{ url = $u }; text = 'no answer' }
        $samples += @{ id = 'down'; labels = @{ url = $u }; value = 1 }
    }
}
@{ samples = $samples } | ConvertTo-Json -Compress -Depth 4

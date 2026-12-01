# Backups (Windows): hours since anything in each folder last changed, and the folder's size. A
# backup that stops running shows amber after 26 hours and red after 48. Arguments: folders
#
# mm-core runs as LocalService, which can't see inside users' folders: give it read access to the
# backup folder (Properties → Security → add LOCAL SERVICE, Read).
#
# Runs on: Windows
#
#   [[exec]]
#   name = "backups"
#   command = ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "C:\\ProgramData\\mm\\scripts\\backup-age.ps1", "D:\\Backups"]
#   interval_s = 900
#   timeout_s = 120
$ErrorActionPreference = 'Stop'
if (-not $args.Count) { [Console]::Error.WriteLine('give the folders to check'); exit 1 }

@{ describe = @(
    @{ id = 'age'; title = 'Newest backup'; unit = 'h'; kind = 'gauge'; labels = @('folder'); warn = 26; crit = 48; help = 'Hours since the newest file in the folder changed.' },
    @{ id = 'size'; title = 'Backup size'; unit = 'By'; kind = 'gauge'; labels = @('folder') }
) } | ConvertTo-Json -Compress -Depth 4
if ($env:MM_DESCRIBE -eq '1') { exit 0 }

$samples = @()
foreach ($dir in $args) {
    $d = [string]$dir
    if (-not (Test-Path -LiteralPath $d -PathType Container)) { [Console]::Error.WriteLine("can't see the folder $d"); exit 1 }
    $files = Get-ChildItem -LiteralPath $d -Recurse -File -Force -ErrorAction SilentlyContinue
    $size = ($files | Measure-Object -Property Length -Sum).Sum
    $samples += @{ id = 'size'; labels = @{ folder = $d }; value = [double]($(if ($size) { $size } else { 0 })) }
    $newest = $files | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1
    if ($newest) {
        $samples += @{ id = 'age'; labels = @{ folder = $d }; value = [Math]::Round(((Get-Date).ToUniversalTime() - $newest.LastWriteTimeUtc).TotalHours, 1) }
    }
}
@{ samples = $samples } | ConvertTo-Json -Compress -Depth 4

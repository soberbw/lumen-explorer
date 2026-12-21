$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Exe = Join-Path $Root 'target\release\lumen.exe'
$Sandbox = Join-Path $env:TEMP 'lumen_bench_sandbox'
$OutFile = Join-Path $env:TEMP 'lumen_bench_out.txt'
if (Test-Path $Sandbox) { Remove-Item -Recurse -Force $Sandbox }
New-Item -ItemType Directory -Force -Path $Sandbox | Out-Null

Write-Host "Running Lumen headless benchmark against $Sandbox ..."
$p = Start-Process -FilePath $Exe -ArgumentList @('--bench', $Sandbox, '--keep') -PassThru -Wait -RedirectStandardOutput $OutFile -NoNewWindow
Get-Content $OutFile -Encoding UTF8

$Dir100k = Join-Path $Sandbox 'bench_100k'
$CopySrc = Join-Path $Sandbox 'copy_src'
$PsCopyDst = Join-Path $Sandbox 'ps_copy_dst'
New-Item -ItemType Directory -Force -Path $PsCopyDst | Out-Null

$null = [System.IO.Directory]::GetFiles($Dir100k)
$dotnetListMs = @()
for ($i = 0; $i -lt 3; $i++) {
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $arr = (New-Object System.IO.DirectoryInfo($Dir100k)).GetFileSystemInfos()
    $null = $arr | Sort-Object Name
    $sw.Stop()
    $dotnetListMs += $sw.ElapsedMilliseconds
}
$dotnetListMs = $dotnetListMs | Sort-Object

$swCp = [System.Diagnostics.Stopwatch]::StartNew()
Copy-Item -Path (Join-Path $CopySrc '*') -Destination $PsCopyDst -Force
$swCp.Stop()

$ProfileDir = Join-Path $env:TEMP 'lumen_bench_profile'
if (Test-Path $ProfileDir) { Remove-Item -Recurse -Force $ProfileDir }
New-Item -ItemType Directory -Force -Path $ProfileDir | Out-Null
$env:LUMEN_PROFILE_DIR = $ProfileDir

$startupMs = @()
$idleMemMb = @()
for ($i = 0; $i -lt 3; $i++) {
    $swStart = [System.Diagnostics.Stopwatch]::StartNew()
    $proc = Start-Process -FilePath $Exe -ArgumentList @($Sandbox) -PassThru
    while ($proc.MainWindowHandle -eq 0 -and $swStart.ElapsedMilliseconds -lt 10000) {
        Start-Sleep -Milliseconds 15
        $proc.Refresh()
    }
    $swStart.Stop()
    $startupMs += $swStart.ElapsedMilliseconds
    Start-Sleep -Milliseconds 1200
    $proc.Refresh()
    $idleMemMb += [math]::Round($proc.WorkingSet64 / 1MB, 1)
    Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 300
}
$startupMs = $startupMs | Sort-Object
$idleMemMb = $idleMemMb | Sort-Object

$expMemMb = [math]::Round(((Get-Process explorer -ErrorAction SilentlyContinue | Measure-Object WorkingSet64 -Sum).Sum) / 1MB, 1)
$exeSizeMb = [math]::Round((Get-Item $Exe).Length / 1MB, 2)

Write-Host ""
Write-Host "=== Same-Machine Comparison Summary ==="
Write-Host "Binary size (lumen.exe): $exeSizeMb MB"
Write-Host "Cold startup to interactive window: median $($startupMs[1]) ms (all: $($startupMs -join ', '))"
Write-Host "Idle Working Set RAM (Lumen): median $($idleMemMb[1]) MB (all: $($idleMemMb -join ', '))"
Write-Host "Current Windows Explorer process(es) Working Set RAM: $expMemMb MB"
Write-Host ".NET DirectoryInfo + Sort (100k warm): median $($dotnetListMs[1]) ms (all: $($dotnetListMs -join ', '))"
Write-Host "PowerShell Copy-Item (2,000 small files): $($swCp.ElapsedMilliseconds) ms"

Remove-Item -Recurse -Force $Sandbox -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force $ProfileDir -ErrorAction SilentlyContinue

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $Root

$ReleaseExe = @(
    (Join-Path $Root 'target-dist\release\lumen.exe'),
    (Join-Path $Root 'target\release\lumen.exe')
) | Where-Object { Test-Path $_ } | Sort-Object { (Get-Item $_).LastWriteTimeUtc } -Descending | Select-Object -First 1
if (-not $ReleaseExe) {
    throw "Release binary not found. Run: cargo build --release -p lumen-app --offline"
}

$DistDir = Join-Path $Root 'dist'
$PortableDir = Join-Path $DistDir 'Lumen-Portable-x64'
$PortableZip = Join-Path $DistDir 'Lumen-Portable-x64.zip'
$SetupExe = Join-Path $DistDir 'Lumen-Setup-x64.exe'

Remove-Item -Recurse -Force $PortableDir -ErrorAction SilentlyContinue
Remove-Item -Force $PortableZip,$SetupExe -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $PortableDir | Out-Null

# 1. Build Portable Package (portable.flag keeps settings & cache next to exe)
Copy-Item $ReleaseExe (Join-Path $PortableDir 'lumen.exe')
Copy-Item (Join-Path $Root 'LICENSE') (Join-Path $PortableDir 'LICENSE.txt')
Set-Content -Path (Join-Path $PortableDir 'portable.flag') -Value '' -Encoding ASCII
Set-Content -Path (Join-Path $PortableDir 'README.txt') -Encoding UTF8 -Value @"
Lumen 文件资源管理器 v0.2.10 (绿色便携版)

使用方法：
1. 直接双击运行 lumen.exe 即可。
2. 由于同目录存在 portable.flag，所有配置文件 (data\) 与搜索/缩略图缓存 (cache\)
   均保存在当前目录中，不会写入系统 AppData，适合 U 盘或独立目录长期使用。
"@
Add-Type -AssemblyName System.IO.Compression.FileSystem
if (Test-Path $PortableZip) { Remove-Item -Force $PortableZip }
[System.IO.Compression.ZipFile]::CreateFromDirectory($PortableDir, $PortableZip, [System.IO.Compression.CompressionLevel]::Optimal, $false)

# 2. Build Self-Contained User Installer + Uninstaller (Lumen-Setup-x64.exe, LZMA preset 9)
$LzmaExe = Join-Path $Root 'target\release\lumen.exe.lzma'
$SetupManifest = Join-Path $Root 'tools\setup\Cargo.toml'
cargo run --release --manifest-path $SetupManifest --bin pack_lzma --offline -- $ReleaseExe $LzmaExe
if ($LASTEXITCODE -ne 0) { throw "LZMA compression failed" }
cargo build --release --manifest-path $SetupManifest --bin lumen-setup --offline
if ($LASTEXITCODE -ne 0) { throw "Setup binary build failed" }
Copy-Item (Join-Path $Root 'tools\setup\target\release\lumen-setup.exe') $SetupExe

$ShaFile = Join-Path $DistDir 'SHA256SUMS.txt'
$Hashes = foreach ($item in @($PortableZip, $SetupExe)) {
    $h = (Get-FileHash $item -Algorithm SHA256).Hash.ToLowerInvariant()
    "$h *$([System.IO.Path]::GetFileName($item))"
}
Set-Content -Path $ShaFile -Value $Hashes -Encoding ASCII

Write-Host "Built packages:"
Get-Item $PortableZip,$SetupExe,$ShaFile | Select-Object Name,@{Name='SizeMB';Expression={[math]::Round($_.Length/1MB, 2)}}

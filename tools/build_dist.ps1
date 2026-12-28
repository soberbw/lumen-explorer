$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $Root

$ReleaseExe = Join-Path $Root 'target\release\lumen.exe'
if (-not (Test-Path $ReleaseExe)) {
    throw "Release binary not found at $ReleaseExe. Run: cargo build --release -p lumen-app --offline"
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
Lumen 文件资源管理器 v0.2.7 (绿色便携版)

使用方法：
1. 直接双击运行 lumen.exe 即可。
2. 由于同目录存在 portable.flag，所有配置文件 (data\) 与搜索/缩略图缓存 (cache\)
   均保存在当前目录中，不会写入系统 AppData，适合 U 盘或独立目录长期使用。
"@
python -c "import zipfile, pathlib; d = pathlib.Path(r'$PortableDir'); z = zipfile.ZipFile(r'$PortableZip', 'w', compression=zipfile.ZIP_DEFLATED, compresslevel=9); [z.write(p, p.relative_to(d)) for p in sorted(d.rglob('*')) if p.is_file()]; z.close()"
if ($LASTEXITCODE -ne 0) { throw "Portable ZIP creation failed" }

# 2. Build Self-Contained User Installer + Uninstaller (Lumen-Setup-x64.exe, LZMA extreme)
$LzmaExe = Join-Path $Root 'target\release\lumen.exe.lzma'
python -c "import lzma, pathlib; raw = pathlib.Path(r'$ReleaseExe').read_bytes(); pathlib.Path(r'$LzmaExe').write_bytes(lzma.compress(raw, format=lzma.FORMAT_ALONE, preset=9 | lzma.PRESET_EXTREME))"
if ($LASTEXITCODE -ne 0) { throw "LZMA compression failed" }
cargo build --release --manifest-path (Join-Path $Root 'tools\setup\Cargo.toml') --offline
Copy-Item (Join-Path $Root 'tools\setup\target\release\lumen-setup.exe') $SetupExe

Write-Host "Built packages:"
Get-Item $PortableZip,$SetupExe | Select-Object Name,@{Name='SizeMB';Expression={[math]::Round($_.Length/1MB, 2)}}

# Lumen 性能基准测试与对照报告

## 1. 测试环境与可复现方法

所有测量均在同一台 Windows 开发机上于隔离临时目录（`%TEMP%\lumen_bench_sandbox`）执行，避免污染任何真实个人文件：

- 构建产物：`cargo build --release -p lumen-app --offline` 生成的 `target\release\lumen.exe`（LTO Thin + strip debuginfo）
- 无头基准命令：
  ```powershell
  .\target\release\lumen.exe --bench "$env:TEMP\lumen_bench_sandbox" --keep
  ```
- 对照脚本：使用 [verify_bench.ps1](file:///C:/Users/sober/.gemini/antigravity/brain/da4257cc-01f2-4072-9254-1d2c0026a9ad/scratch/verify_bench.ps1) 在同一批 100,000 文件与 2,000 小文件数据集上运行 `.NET DirectoryInfo.GetFileSystemInfos() + Sort`、`PowerShell Copy-Item`，并连续 3 次测量冷启动耗时与静默工作集内存，与同机运行中的 Windows Explorer（`explorer.exe`）工作集内存对比。

## 2. 实测数据汇总

| 指标项 | 优化前实测 | 最终 Release 实测（中位值 / 全部样本） | 同机对照基线 | 说明 |
| --- | --- | --- | --- | --- |
| Release 单文件体积 | — | **17.25 MB** | — | 单二进制含 GPU 渲染与全量 ICU 拼音数据 |
| 冷启动至窗口句柄可见 | — | **679 ms**（`561, 679, 917 ms`） | — | 含加载配置、初始化 DX11 窗口与主页加载 |
| 空闲主进程内存 (Working Set) | — | **93.7 MB**（`92.4, 93.7, 95.1 MB`） | Windows Explorer: **534 MB** | 隔离配置启动待机 1.2s 后采样 |
| 十万文件目录枚举 (`FindFirstFileExW`) | 133 ms | **140 ms**（`139, 140, 142 ms`）+ 排序 **5 ms** | `.NET DirectoryInfo + Sort`: **2,175 ms**（`2158, 2175, 2580 ms`） | Lumen 快约 **15 倍** |
| 十万条目索引构建 | 240 ms | **269 ms** | — | 去重名称表 + 预生成多音字拼音表 |
| 拼音首字母 `'sjfa'` 搜索 (100,001 条) | 505.02 ms | **11.49 ms**（`11.33, 11.49, 12.83 ms`） | — | 复用 `NameMatcher` + 零分配 ASCII + 延后路径拼接，提速 **44 倍** |
| 2,000 个小文件拷贝 | 2,553 ms | **3,185 ms**（含 `CopyFile2` + Quick 校验） | `PowerShell Copy-Item`（无校验）: **2,811 ms** | 仅比无校验系统拷贝多约 0.18 ms/文件 |
| 64 MB 大文件拷贝 (`CopyFile2`) | 26 ms | **27 ms**（**2,370.4 MB/s**） | — | 系统页缓存热写吞吐 |

## 3. 未直接量化对比的竞品说明

- `Arke`、`rustyfiles`、`Pulse` 仓库已完整克隆并完成源码级架构研究（见 `docs/DECISIONS.md`）；本次未在本机分别编译运行上述三款第三方完整 GUI 客户端，因此表内“同机对照基线”仅列出了实际在同机测得数据的 `.NET / PowerShell` 与 `Windows Explorer`，其余性能预算参考以实测为准。

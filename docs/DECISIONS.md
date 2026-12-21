# 技术决策记录 (ADR)

## ADR-001：核心技术栈选择（Rust + GPUI + Win32/WinRT 原生 API）

- **背景与研究对象**：
  - 实际克隆并源码分析 **Arke**（Rust + `gpui-pre 0.3.14`）、**rustyfiles**（Rust + `gpui-kit 0.9.0` + `windows 0.62`）、**Pulse**（C++20 + Win32 + Direct2D + DirectComposition），并结合 **Everything / WizTree / QuickLook / Files / Eagle** 架构研究。
- **关键发现**：
  1. **Arke**：使用 `AGPL-3.0-only` 协议（具强传染性与源码公开约束），且依赖自定义 `rust-version = 1.100` 及 3 个本地补丁上游 crate。但其分层结构（`core/formats/platform/index/ui/app`）、设计 Token 约束、静态代码检查及 CLDR 拼音搜索方案极具借鉴价值。
  2. **Pulse**：使用 `Apache-2.0` 协议，Win32 + Direct2D 原生渲染流畅、中文体验优秀（拼音首字母、照片墙、双栏对比），但当前代码库已包含 `ai_host`、`ai_assistant`、`extension_host`、`LumaText` 预编译 DLL 等 25+ 子系统，耦合较重且包含大量本产品明确排除的能力。
  3. **rustyfiles**：使用 `MIT` 协议，在 Windows 文件系统工程上极为成熟：`FindFirstFileExW` 批量流式枚举、免管理员权限 `FSCTL_READ_UNPRIVILEGED_USN_JOURNAL` 增量同步、原子 `$Recycle.Bin` 快速回收站、`CopyFile2` 崩溃安全并行传输、Direct2D/DX11 GPU 加速 `gpui`。但其 `folder_view.rs` 单文件逾 11,500 行，且包含 Dock、天气、截屏、DLL 注入式对话窗等与轻量资源管理器无关模块。
  4. **Files / QuickLook**：`Files`（WinUI 3 / C#）实机内存与加载明显重于原生 Rust/C++ 方案；`QuickLook` 为 `GPL-3.0` + C#/WPF，不宜直接嵌入。
- **决策**：采用 **路线 C（独立模块化架构，MIT 协议）**：
  - **语言与构建**：Rust Edition 2024（`x86_64-pc-windows-msvc` + `+crt-static` 静态链接 C 运行时，免外部 `vcruntime` 依赖）。
  - **UI 与 GPU 引擎**：直接采用 Zed 团队开源的 **`gpui-pre` / `gpui-pre-platform` / `gpui-pre-windows` (`0.3.14`, Apache-2.0)**，绕开 `gpui-kit` 携带的 `lsp-types`/`html5ever`/`reqwest` 等重型冗余依赖，同时获得 DirectX 11 + DirectWrite GPU 加速渲染、原生字体回退与虚拟化列表能力。
  - **平台能力**：通过 `windows = "0.62"` 直接调用 Windows Win32 / COM / WinRT 原生 API，仅依赖独立职责边界，不引入任何进程注入 DLL。
- **收益与成本**：
  - 收益：无 AGPL/GPL 传染约束；极简依赖与低内存占用；完全透明、AI 友好的模块化边界。
  - 成本：需独立实现 `Lumen` 的 UI 组件库与 Win32 封装，不直接继承现成大仓库的全部边角适配。
- **验证方式**：在当前机器实测 `cargo check` / `cargo build` 与实机窗口运行、帧率、内存及基准测试。

## ADR-002：免管理员权限的混合全盘索引策略

- **背景**：Everything 与 WizTree 直接读取 `\\.\C:` 原始 MFT 需要管理员权限或常驻高权限服务。
- **决策**：采用类似 `rustyfiles` 的 **免提权目录并发构建 + NTFS USN Journal 增量追赶**（`FSCTL_QUERY_USN_JOURNAL` + `FSCTL_READ_UNPRIVILEGED_USN_JOURNAL`）+ 运行时 `ReadDirectoryChangesW` 监听，并持久化本地快照缓存；对非 NTFS（exFAT/FAT32/网络盘）自动降级为按需目录枚举。
- **收益**：无需安装常驻高权限服务，无需 UAC 弹窗即可冷启秒级同步磁盘变化；兼顾文件安全与低 CPU/内存占用。

## ADR-003：安全优先的文件传输与回收站机制

- **决策**：
  - 传输引擎基于 `CopyFile2` 实现并发队列与进度/暂停/取消；**覆盖写入先写临时文件再替换**；**跨卷移动在目标写入校验确认后才删除源文件**；权限/占用异常回退 Windows `IFileOperation` 弹出系统 UAC/重试处理。
  - 删除至回收站优先在本地固定 NTFS 卷使用合规 `$I`（v2）/ `$R` 原子重命名（避免 Shell 逐文件遍历导致万级文件数十秒卡顿），遇到非 NTFS、网络盘、OneDrive 占位、占用或配额异常时自动无缝交由 `IFileOperation` 处理。

## ADR-004：无外部重型服务依赖的拼音与预览方案

- **决策**：
  - 中文拼音使用 Windows 10/11 系统自带 `icu.dll` 的 Unicode CLDR `Han-Latin` 转换离线生成极小码表（约 60KB，Unicode License v3）+ 常用多音字补充表，编译期嵌入二进制。
  - PDF 预览调用 Windows 原生 `Windows.Data.Pdf` WinRT API 按页渲染位图；文本与代码使用 `syntect` + 多编码自动识别（UTF-8/UTF-16/GBK）；图片使用 `image` + `jpeg-decoder`（缩略图 1/8 DCT 快速缩放 + EXIF 矫正）；视频缩略图优先系统 `IShellItemImageFactory` 并结合可用解码能力（含本机已检测到的原生/系统或 `ffmpeg` 按需抽帧，无内置大型播放器内核）。

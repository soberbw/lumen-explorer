# Lumen 文件资源管理器

**Lumen** 是一款面向 Windows 的轻量级现代文件资源管理器，基于 **Rust + GPUI (DX11)** 构建，采用 **MIT 开源协议**。

核心设计目标是在保持低内存占用与即时响应的同时，提供真正可靠的文件操作、拼音秒搜与创作者媒体浏览体验。

## 核心特性

- **极速浏览与加载**：基于 Win32 `FindFirstFileExW`（`FIND_FIRST_EX_LARGE_FETCH`）分批枚举 + GPUI 虚拟化列表（`uniform_list`），十万文件目录枚举与自然排序约 **145 ms**；`notify` 实时监听当前目录外部变化并无闪烁同步。
- **文件安全优先**：
  - `CopyFile2` 临时文件原子写入 + `MoveFileExW` 替换，支持 **快速大小** / **SHA-256** 传输校验。
  - 跨卷移动先验证目标完整性再移除源文件；取消操作自动清理残留 `.lumen_tmp`。
  - 冲突统一弹窗（替换 / 跳过 / 保留两者），支持暂停、取消与传输历史。
  - NTFS `$R/$I` 快速回收站与安全撤销栈，不支持安全撤销的操作绝不误导提示。
- **拼音首字母全盘检索**：基于本地 Windows ICU `Han-Latin` 数据生成全量多音字拼音表，支持中文拼音及首字母（如 `sjfa` -> `设计方案`），十万条目检索中位耗时 **11.49 ms**；支持无管理员权限 USN Journal 增量同步。
- **快速预览与创作者视图**：
  - 空格 **Quick Look** 与可折叠右侧预览面板（图片分辨率/视频时长/PDF 逐页渲染/代码语法高亮/Markdown/压缩包清单/文件夹体积）。
  - **Mac 风格分栏视图**（Miller Columns，默认启用，逐级向右展开并带右侧预览列）、详情列表、图标网格（`Ctrl+滚轮` 缩放）、**比例照片墙**（保留原始长宽比对齐排版 + 横屏/竖屏/方形画幅筛选）。
  - 基于 Windows `IShellItemImageFactory` 异步加载全部常见文件与 `.lnk`/`.exe` 的真实系统图标与缩略图。
- **实用整理工具**：双窗格浏览与目录差异对比、批量重命名（正则/查找替换/序列模板/实时重名与循环重命名回滚）、磁盘空间占用分析（Treemap + 大文件榜）、三阶段 SHA-256 重复文件与空文件夹排查、临时文件暂存架、ZIP/7z/TAR 压缩包直接浏览与防路径穿越安全解压。

## 常用快捷键

| 快捷键 | 功能 |
| --- | --- |
| `Ctrl+T` / `Ctrl+W` / `Ctrl+Shift+T` | 新建 / 关闭 / 恢复标签页 |
| `Ctrl+\` / `Alt+C` | 切换双窗格 / 对比左右目录差异 |
| `Space` / `Alt+P` | 空格快速预览 (Quick Look) / 预览面板 |
| `Ctrl+F` / `Ctrl+K` | 当前目录实时过滤（支持拼音） / 全盘搜索 |
| `Ctrl+1` / `Ctrl+2` / `Ctrl+3` / `Ctrl+4` | 详情列表 / 图标网格 / 比例照片墙 / 分栏视图 |
| `F2` / `Ctrl+R` | 重命名（多选自动进批量重命名） |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` / `Ctrl+Z` | 复制 / 剪切 / 粘贴 / 安全撤销 |
| `Delete` / `Shift+Delete` | 移入回收站 / 永久删除（需二次确认） |
| `Alt+Enter` / `Alt+T` / `Ctrl+,` | 属性与 SHA-256 校验与占用进程 / 终端 / 设置 |

## 构建与运行

需要 Rust 工具链（`stable-x86_64-pc-windows-msvc`）与 Windows 10/11 SDK：

```powershell
# 运行全部单元与文件安全测试
cargo test --workspace --offline

# 编译 Release 可执行文件
cargo build --release -p lumen-app --offline

# 启动 Lumen（可传初始路径，也可用 LUMEN_PROFILE_DIR 指定隔离配置目录）
.\target\release\lumen.exe C:\YourFolder

# 构建便携版与自包含安装程序到 dist\
powershell -NoProfile -ExecutionPolicy Bypass -File tools\build_dist.ps1
```

## 便携模式与默认接管

- 在 `lumen.exe` 同级目录放置空文件 `portable.flag`（或直接使用 `dist\Lumen-Portable-x64.zip` 解压目录），配置与索引缓存将完全保存在程序目录下的 `data\` 与 `cache\`，不会写入系统 `%APPDATA%`。
- 在 **设置（`Ctrl+,`）** 中可一键开启/关闭「设为默认文件夹与磁盘打开程序（仅当前用户 `HKCU`，可随时还原）」。

## 实机效果截图

| 分栏视图（深色主题） | 分栏 + 预览面板（浅色主题） |
| --- | --- |
| ![分栏视图](docs/screenshots/09_columns_dark.png) | ![分栏与预览](docs/screenshots/02_details_preview_light.png) |

| 比例照片墙（深色主题） | 图标网格（浅色主题） |
| --- | --- |
| ![照片墙](docs/screenshots/04_photowall_dark.png) | ![图标网格](docs/screenshots/08_grid_light.png) |

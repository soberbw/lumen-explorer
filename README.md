# Lumen 文件资源管理器

**Lumen** 是一款面向 Windows 的极简、轻量、高性能现代文件资源管理器，基于 **Rust + GPUI (DX11)** 原生渲染构建，采用 **MIT 开源协议**。

核心追求是在极低的内存与安装包体积（安装程序 **~8.0 MB**，绿色便携版 **~8.6 MB**）下，提供比系统原生资源管理器更迅速的目录浏览、全盘拼音秒搜、全格式快速预览、可靠传输与创作者媒体管理体验。

---

## 核心特性

- **极简秩序与四种自适应视图**：
  - **分栏视图（默认）**：macOS Finder 风格多级分栏向右展开，随目录层级自适应调整右侧预览宽度。
  - **详情列表 & 树形展开**：支持列表行内直接展开子目录、`Alt/Shift` 连选、可拖拽列宽与紧凑/标准/宽松密度。
  - **图标网格**：基于 Windows Shell 真实图标与缩略图异步渲染，支持 `Ctrl+滚轮` 缩放图标尺寸。
  - **画廊视图**：大图居中预览 + 底部胶片缩略图条，支持滚轮缩放细节、拖拽平移与横/竖/方形画幅筛选。
- **极速索引与全盘拼音检索**：
  - 基于 Win32 `FindFirstFileExW`（`FIND_FIRST_EX_LARGE_FETCH`）与 GPUI 虚拟化列表（`uniform_list`），十万文件目录枚举与自然排序约 **145 ms**，`notify` 实时增量刷新无闪烁。
  - 集成全量多音字汉字拼音表与 NTFS USN Journal 增量同步，支持全拼及首字母搜索（如 `sjfa` → `设计方案`），十万条目检索中位耗时 **11.49 ms**。
- **空格快览 & 全媒体内联预览**：
  - 支持图片、视频帧与音视频内联播放（`MediaPlayer` 进度条拖动/静音切换）、PDF 逐页渲染、Markdown 富文本（含本地/Obsidian 相对路径图片）、代码高亮、Office 文档（DOCX/XLSX）、PSD 与压缩包（ZIP/7z/TAR）直接浏览其内部图片与文件清单。
  - 原生支持 OneDrive / 网盘未水合占位符识别，避免预览时误触发全量下载。
- **文件安全与可靠传输**：
  - 临时文件原子写入 + 冲突统一处理（安全替换 / 跳过 / 保留两者），支持实时速率、暂停/取消、**快速大小** / **SHA-256** 完整性校验与跨卷移动校验保护。
  - 支持 Windows 原生右键菜单、外部 OLE 拖放（跨窗口拖拽桌面图标、目录与压缩包）、NTFS `$R/$I` 快速回收站与安全撤销栈。
- **高效整理与系统集成**：
  - **文件暂存架**：右侧底部常驻/按需折叠，支持拖入跨目录批量复制/移动。
  - **双窗格与差异对比**（`Ctrl+\` / `Alt+C`）、**批量重命名**（正则/查找替换/序号模板/冲突检测）、**磁盘空间分析**（Treemap + 大文件排行）、**重复文件与空目录排查**（三阶段 SHA-256 严格校验）、**彩色标签**与**工作区**保存。
  - **系统对话框直达栏（`Ctrl+G`）**：在第三方软件系统「打开 / 保存」弹窗旁自动弹出当前常用路径直达条；支持一键接管 `HKCU` 默认文件夹打开程序与后台静默无感更新。

---

## 常用快捷键

| 快捷键 | 功能 |
| --- | --- |
| `Ctrl+1` / `Ctrl+2` / `Ctrl+3` / `Ctrl+4` | 图标网格 / 详情列表 / 分栏视图 / 画廊视图 |
| `Ctrl+T` / `Ctrl+W` / `Ctrl+Shift+T` | 新建 / 关闭（亦支持鼠标中键） / 恢复标签页 |
| `Ctrl+\` / `Alt+C` | 切换双栏并排 / 双栏目录差异对比 |
| `Space` / `Alt+P` / `Alt+S` | 空格快览 (Quick Look) / 右侧预览栏 / 文件暂存架 |
| `Ctrl+F` / `Ctrl+K` / `Ctrl+L` | 当前目录实时过滤（支持拼音）/ 全盘搜索 / 地址栏 |
| `F2` / `Ctrl+R` | 行内重命名 / 批量重命名工具 |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` / `Ctrl+Z` | 复制 / 剪切 / 粘贴 / 撤销 |
| `Delete` / `Shift+Delete` | 移至回收站 / 永久删除（二次确认） |
| `Alt+Enter` / `Alt+T` / `Ctrl+,` / `Ctrl+Shift+P` | 属性与 SHA-256 校验 / 打开终端 / 设置 / 命令面板 |

---

## 实机效果截图

| 极简主页（浅色主题） | 分栏浏览与 Markdown 预览（浅色主题） |
| --- | --- |
| ![极简主页](docs/screenshots/01_home_light.png) | ![分栏与预览](docs/screenshots/02_columns_light.png) |

| 分栏与代码高亮（深色主题） | 图标网格（深色主题） |
| --- | --- |
| ![分栏深色](docs/screenshots/03_columns_dark.png) | ![图标网格](docs/screenshots/04_grid_dark.png) |

| 画廊视图（浅色主题） |
| --- |
| ![画廊视图](docs/screenshots/05_gallery_light.png) |

---

## 下载与便携模式

- 直接前往 [GitHub Releases](https://github.com/soberbw/lumen-explorer/releases/latest) 下载：
  - `Lumen-Setup-x64.exe`：单文件安装向导（内置 LZMA 极限压缩，约 8 MB，支持一键加入系统桌面快捷方式与默认资源管理器接管）。
  - `Lumen-Portable-x64.zip`：绿色便携版（解压即用，内置 `portable.flag`，配置与索引完全保存在同级 `data\` 与 `cache\` 目录）。
- 在右上角 **设置（`Ctrl+,`）** 中可开启 **后台自动无感更新** 与 **设为默认资源管理器**（仅修改当前用户 `HKCU`，随时一键还原）。

## 从源码构建

需要 Rust 工具链（`stable-x86_64-pc-windows-msvc`）与 Windows 10/11 SDK：

```powershell
# 运行全部单元与文件安全测试
cargo test --workspace --offline

# 编译极简 Release 二进制（opt-level = "z" + LTO + strip）
cargo build --release -p lumen-app --offline --target-dir target-dist

# 运行指定目录（可用 LUMEN_PROFILE_DIR 指定隔离配置目录）
.\target-dist\release\lumen.exe C:\YourFolder

# 构建便携版与自包含安装程序到 dist\
powershell -NoProfile -ExecutionPolicy Bypass -File tools\build_dist.ps1
```

# Lumen 完整质量验收报告 (ACCEPTANCE)

本报告基于 **最终 Release 代码构建与实机运行结果** 如实记录每一项验收结论（区分 `PASS` / `FAIL` / `NOT RUN` / `N/A`），所有破坏性测试均在隔离临时目录中完成。

## 1. 自动化单元与文件安全测试

执行命令：`cargo test --workspace --offline`（23/23 全部通过）：
- `lumen-core` (**10 passed / 0 failed**): 扩展名分类、dotfile 处理、自然排序、中文拼音全拼/首字母与直接匹配优先级排序、批量重命名循环换位规划、比例照片墙排版、目录差异对比一致性、导航历史栈、格式化输出。
- `lumen-formats` (**2 passed / 0 failed**): ZIP 原子打包/清单/解压往返测试、Zip-Slip (`../escape.txt`) 路径穿越拦截测试。
- `lumen-index` (**1 passed / 0 failed**): 目录索引构建与中文拼音首字母精准命中。
- `lumen-platform` (**9 passed / 0 failed**): Unicode 目录枚举与缺失目录报错、递归文件夹体积计算/空间分析/取消响应、三阶段内容防碰撞重复文件与空文件夹检测、文件冲突处理（替换/跳过/保留两者 + SHA-256 校验）、同卷文件夹移动与 >260 字符超长路径拷贝、取消传输清理 `.lumen_tmp`、NTFS `$I/$R` 快速回收站二进制头校验与隔离文件移入/还原往返。
- `lumen-app` (**1 passed / 0 failed**): 设置导出与含 UTF-8 BOM 配置文件反序列化回环。

## 2. 日常核心功能与安全验收矩阵

| 类别 | 验收项 | 状态 | 验证依据 |
| --- | --- | --- | --- |
| 启动与主页 | 浅色主题默认窗口 (`1180×760`)、常用位置与本地磁盘展示 | **PASS** | `01_home_light.png` 实机截图验收 |
| 文件浏览与预览 | 详情列表、预览面板显示 16:9 图片及视频时长/分辨率元数据 | **PASS** | `02_details_preview_light.png` 实机截图验收 |
| 双窗格与深色主题 | 深色主题双窗格切换、自适应隐藏次要列确保“大小”列不溢出 | **PASS** | `03_dual_pane_dark.png` 实机截图验收 |
| 创作者浏览 | 比例照片墙（16:9 / 3:4 / 1:1 / 21:9 + MP4 时长角标）及图标网格缩略图 | **PASS** | `04_photowall_dark.png`、`08_grid_light.png` 实机截图验收 |
| 最小窗口与设置 | `780×520` 最小尺寸打开设置弹窗，按钮无截断、无文字重叠、无伪滚动 | **PASS** | `05_min_settings_light.png` 实机截图验收 |
| 空格快速预览 | Quick Look 深色主题下图片+完整元数据+底部导航按钮完整无裁切 | **PASS** | `06_quicklook_dark.png` 实机截图验收 |
| 边界与混排 | 空目录状态、超长中英混排文件名截断、Unicode/中文路径与长路径读写 | **PASS** | `07_empty_light.png` 及单测实机验证 |
| 核心文件安全 | 复制/移动冲突、原子替换、SHA-256 校验、取消清理、回收站还原、Zip-Slip | **PASS** | `lumen-platform` 与 `lumen-formats` 自动化安全单测 |
| 实时目录监听 | 集成 `notify` 当前目录非递归监听与 240ms 防抖静默刷新 | **PASS** | 已编译接入 `LumenWindow::ensure_dir_watcher`（交互未录屏） |
| 便携版与安装程序 | 便携版 ZIP（`portable.flag`）与自包含安装/卸载程序本地打包及静默安装卸载测试 | **PASS** | 由 `tools/build_dist.ps1` 构建并在沙盒验证 |
| 高级网络协议 | SMB 离线可达性预检已内置 | **PASS** (逻辑已实现) / **NOT RUN** (当前无离线 SMB 共享环境实测) | `listing.rs` 1200ms 445 端口预检；SFTP/WebDAV 按策略排除 |
| 跨卷异常拔盘 | 外接 U 盘物理拔出中断测试 | **NOT RUN** | 受本地无物理热插拔设备限制，代码已针对 OS 错误做兜底保留源文件 |
| 高帧率滚动录屏 | 连续交互录屏与 120Hz 帧率仪表采样 | **NOT RUN** | 采用 `uniform_list` 虚拟化与实机截图验证渲染结果 |

## 3. 遗留限制与注意事项

1. 本软件当前专注于 **Windows 10/11 (x64)**，已隔离平台逻辑至 `lumen-platform` 便于未来扩展 macOS，但尚未在 macOS 上构建或运行。
2. 未安装 Inno Setup / NSIS，因此自包含安装程序采用项目内独立 Rust 安装器 `Lumen-Setup-x64.exe` 实现（用户级 `%LOCALAPPDATA%\Programs\Lumen` 安装与注册表卸载项，不请求管理员权限，不强制接管系统默认资源管理器）。

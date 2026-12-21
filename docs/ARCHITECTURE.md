# 系统架构说明 (Architecture)

## 1. 模块分层与依赖方向

```
lumen-app (窗口、标签页、双窗格、视图控制器、后台调度)
   ├── lumen-ui (设计 Token、公共控件、图标、动效、文本输入、弹窗)
   ├── lumen-index (去重内存文件名索引、拼音查找、USN 增量追赶、实时监听)
   ├── lumen-platform (Windows Win32/COM/WinRT 适配：高速枚举、CopyFile2、快速回收站、IContextMenu、PDF/缩略图)
   ├── lumen-formats (压缩包直览/解压、文本编码检测、语法高亮、Markdown、EXIF/图片头部探测)
   └── lumen-core (纯领域模型：条目、自然排序、筛选、拼音表、批量重命名规划、Treemap、目录对比、撤销账本)
```

**依赖规则**：依赖严格向下单向流动。
- `lumen-core` 不依赖任何 Windows API 或 GUI 框架，100% 可独立运行纯单元测试。
- `lumen-ui` 不直接操作磁盘、注册表或系统进程，仅依赖 `lumen-core` 与 `gpui`。
- 所有 Windows API (`windows = "0.62"`) 集中于 `lumen-platform` 与窗口外壳极薄适配层，便于长期维护及未来扩展。

## 2. 异步与资源治理原则
1. **UI 线程零阻塞**：目录枚举 (`FindFirstFileExW`)、缩略图解码、媒体信息提取、全文/文件名搜索、文件复制/删除、Shell 右键菜单 (`STA` 专用线程) 全部运行在有界后台线程池或独立 STA 线程。
2. **代际取消 (Generation Cancellation)**：每个窗格/预览/搜索任务持有递增代际版本号与 `AtomicBool` 取消标志；用户快速切换目录、标签或预览目标时，旧任务立即取消并丢弃迟到结果，绝不覆盖新状态。
3. **有界并发与内存预算**：缩略图缓存、文件夹大小缓存、索引内存设置明确上限与 LRU 淘汰；非可见行不触发缩略图解码。
4. **安全传输与恢复**：
   - `CopyFile2` 引擎写盘前记录任务日志，覆盖前先写入临时文件成功后再替换；
   - 跨卷移动仅在目标完整写入并校验大小/可选哈希后才移除源文件；
   - 权限不足/被占用文件自动提供重试或交由 Windows `IFileOperation` 弹出系统 UAC 处理。

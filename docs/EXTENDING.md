# 功能扩展指南 (EXTENDING)

Lumen 通过清晰的内部模块化机制组织扩展点，不引入复杂的外部插件运行时或跨进程 RPC。新增功能应遵循单一职责边界与 `lumen-core -> lumen-formats / lumen-platform / lumen-index -> lumen-app` 单向依赖。

## 1. 新增命令与快捷键
1. 在 `crates/app/src/commands.rs` 的 `CommandId` 枚举中增加新命令，并在 `COMMANDS` 表补充中文名称、快捷键说明与分类（自动出现在 `Ctrl+Shift+P` 命令面板）。
2. 在 `crates/app/src/window.rs` 的 `execute_command` 匹配分支中实现命令处理；若需全局快捷键，在 `handle_key_down` 添加对应键位分支。

## 2. 新增右键菜单或工具菜单项
- 上下文菜单位于 `crates/app/src/window.rs::render_context_menu`（可针对单选、多选、空白处或回收站按需展示）。
- 高级整理工具统一收纳在 `render_tools_dropdown` 下拉菜单中，保持主工具栏轻量整洁。

## 3. 新增设置项
1. 在 `crates/app/src/settings.rs::AppSettings` 添加字段（确保标注 `#[serde(default)]` 以兼容旧配置）。
2. 在 `crates/app/src/dialog_views.rs` 的 `DialogKind::Settings` 渲染开关或选项芯片，并在修改后调用 `this.services.settings.save()`。

## 4. 新增文件预览器
1. 若涉及纯格式/文本解析，在 `crates/formats/src/` 新增解析模块（不引用 Win32 与 GPUI）。
2. 在 `crates/app/src/preview.rs` 扩展 `PreviewContent` 变体，在 `load_preview_sync`（后台线程执行，须检查 `cancel: &AtomicBool`）生成数据，并在 `render_preview_body` 编写 UI 展示。

## 5. 新增后台长任务
- 使用 `cx.spawn` + `cx.background_executor().spawn(...)` 配合 `Arc<AtomicBool>` 取消令牌与 `generation` 代际号过滤过期结果，禁止在 UI 主线程执行阻塞磁盘扫描或文件拷贝。

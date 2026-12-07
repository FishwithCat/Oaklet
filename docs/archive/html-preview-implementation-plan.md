# Oaklet HTML 预览实施计划

在 Files 面板打开 `.html` 或 `.htm` 后，可以在源码和预览之间切换。预览渲染当前编辑缓冲区，包括尚未保存的 HTML。首版支持内联 CSS、内联 JavaScript，以及工作区内通过相对路径引用的样式表、图片、脚本和 ES modules。

## 1. 验证预览隔离

用独立的本地预览源和 `sandbox="allow-scripts"` 的 `iframe` 搭建最小原型。先在 macOS、Windows 和 Linux 的原生 WebView 中验证脚本可以修改预览页面的 DOM，同时无法访问 Oaklet 主界面、调用 Tauri 命令或导航主窗口。验证通过后再接入 Files。[MDN iframe 沙箱](https://developer.mozilla.org/en-US/docs/Web/HTML/Reference/Elements/iframe#sandbox) · [Tauri 权限文档](https://v2.tauri.app/security/capabilities/)

## 2. 加载工作区内的静态资源

通过仅监听回环地址的临时服务提供 HTML 和静态资源。HTML 里的相对路径以 HTML 文件所在目录解析，CSS 中的 `url()` 和 JS 中的相对模块导入以各自文件所在目录解析。按类型返回资源的 MIME，验证启用沙箱后 ES modules 仍能加载。

将预览会话绑定到当前窗口的工作区或 worktree。复用现有的工作区路径校验，只读取允许的静态资源类型，拒绝越界路径和指向工作区外的符号链接。关闭预览或切换文件、工作区时回收会话。[现有文件读取和路径校验](../../packages/core/src/workspace/files.rs)

## 3. 接入 Files 面板

复用现有的「预览 / 显示源码」按钮。进入预览时使用当前编辑缓冲区，刷新预览时重新加载页面与资源并执行脚本。保存和未保存改动提示沿用现有流程。[Files 预览入口](../../packages/desktop/src/features/files/Files.tsx)

## 4. 验收

用一个包含 HTML、CSS、图片和多个 JS 文件的示例，在 macOS、Windows 和 Linux 上验证以下行为。

- 内联 CSS 和本地样式表生效，CSS 的 `url()` 能加载本地图片。
- 内联脚本、本地脚本和带相对导入的 ES modules 能执行。点击页面按钮会更新 DOM，刷新后脚本会重新执行。
- 未保存的 HTML 修改可以预览，回到源码后还能继续编辑。
- 路径越界、指向工作区外的符号链接和预览页面发起的 Tauri 命令调用均被拒绝。关闭或切换预览后，旧会话的资源地址失效。

**预计 2–4 个工作日。** 这是基于现有代码的估算。实际工期取决于原生 WebView 中的脚本隔离和模块加载能否共用一套实现。

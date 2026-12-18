# EntroTect · EntroRelay

简体中文 · [English](README.en.md)

**把项目、对话和原生 Agent 执行器放进同一个桌面工作区。**

EntroTect 是基于 Tauri 2 的 Windows 桌面应用。每条对话可以独立选择 Harness 和模型。内置引擎 EntroRelay 保存对话历史，并为工作台内选中的 Harness 准备续聊内容。

当前版本 **0.9.2 Beta 1**，支持 **Windows x64**，提供简体中文和英文界面。

[下载 Beta](https://github.com/be4e5dc9-ai/EntroTect-EntroRelay-/releases/tag/v0.9.2-beta.1) · [更新日志](CHANGELOG.md) · [反馈问题](https://github.com/be4e5dc9-ai/EntroTect-EntroRelay-/issues) · [Apache-2.0](LICENSE)

![EntroTect 0.9.0 Beta 1 的演示工作区，展示对话活动和文件预览](docs/images/workspace-0.9.0-beta.1.png)

## 在同一段工作中选择合适的执行器

- **分别选择 Harness 和模型**，查看原生模型列表和受支持的思考强度。
- **按项目组织对话**，可打开已有目录或创建新目录，搜索项目和历史会话。
- **跨 Harness 续聊**，本轮结束或暂停保存后，可切换执行器并继续使用已保存的上下文。
- **查看执行过程**，展示 Harness 提供的工具调用、思考内容、斜杠命令、权限请求和运行状态。
- **在侧栏查看结果**，浏览项目文件、图片、Git 差异，以及普通网页和 localhost 开发页面。文件引用支持行号定位。
- **保留后台运行环境**，支持启动预热和本轮结束后复用进程，暂停通过 Harness 的原生取消能力处理。

### Skills 和 MCP（开发版）

在「设置与连接」打开 **Skills** 或 **MCP**。右键项目名选择「管理项目扩展」，可以只调整这个项目。详见[安装、分配与冲突处理](docs/extensions.md)。

## 支持的 Harness

Windows 发布包内置五种 Harness 的初始运行版本。

| Harness | 模型与账号 | 原生接入 |
| --- | --- | --- |
| DeepSeek Harness | DeepSeek 模型、原生账号或 API 配置 | SDK 会话、工具与命令 |
| ZCode | GLM 模型、原生登录或 API 配置 | 官方 CLI 与 agent-server |
| Codex CLI | 原生可用模型、ChatGPT 登录或 API 配置 | 官方 App Server |
| Kimi Code | 原生可用模型、登录或 API 配置 | ACP |
| OpenCode | 已配置 Provider 的模型与凭据 | ACP |

可用模型、登录方式、工具和思考档位取决于对应 Harness 与供应商。模型和服务协议需要匹配。套餐额度及 API 余额会在供应商提供查询能力时显示。

## 开始使用

1. 从 Releases 下载 Windows x64 安装包，运行安装程序。也可以下载便携 ZIP，完整解压后运行其中的 `EntroTect.exe`。
2. 在左侧添加项目，选择你的工作目录。
3. 在「设置与连接 → API 供应商」选一个预设并保存 API Key，或从独立 Harness 导入已保存的 Key。自定义供应商可填写地址、协议与模型。主界面的模型菜单会列出已保存 Key 的供应商，选中模型即可使用对应连接。账号登录在各 Harness 的连接页配置。
4. 在输入框下方选择 Harness 和模型，然后输入任务。
5. 等待本轮结束，或点击暂停并等待保存完成，即可切换模型和 Harness。

应用使用系统 WebView2 Runtime。便携版需要保留同目录的 `runtimes` 和许可文件。首次使用原生登录时，可先在官方工具中完成登录，再检查应用中的数据目录设置。

本体安装包采用 Tauri 更新签名校验。该签名用于验证应用内更新，Windows 发布者证书签名尚未配置。

## EntroRelay 如何续聊

在输入框上方的**上下文**里显示最近一次交接，也能从这里打开**分支、回退与合并**。默认保留磁盘文件。需要还原文件时，先预览差异，再逐个选择。旧对话只能恢复已有快照覆盖的轮次。

- 在**设置 → 通用 → 上下文转换**选择摘要模型。历史超过窗口时，默认尝试来源模型，可能产生 API 费用。无法独立调用时自动在本地精简。
- 项目内的模型可通过只读 MCP 搜索其他有效对话，包括压缩前的原文和工具输出。切换供应商时，有效附件会在下一轮随消息传递。请留意项目和附件中的敏感信息。
- 使用输入框的 **+** 选择文件，也可粘贴图片。原件和有限范围内的项目文件版本会保存在本机资料目录。无法传递的附件会单独提示。

本轮结束或暂停保存后，EntroRelay 从工作台的原生会话生成统一快照。选中另一个 Harness 时，EntroRelay 随即开始切换，优先复用已经保存到当前对话版本的会话。需要转换时，工作台会在目标会话准备完成后启用发送。

```mermaid
flowchart LR
    A[原生 Harness 历史] --> B[EntroRelay 读取与转换]
    B --> C[统一上下文]
    C --> D[完整历史归档]
    C --> E[有效续聊内容]
    E --> F[目标 Harness 原生会话]
    F --> G[继续对话]
```

历史归档与有效续聊内容分别保存。发生上下文压缩后，界面仍可展示已保存的过往消息，模型使用压缩后的有效内容。工具记录、推理内容和系统环境会根据目标 Harness 的格式与能力转换。

跨 Harness 续聊在 EntroTect 的工作台内完成。复用原生登录时，对话也保存在应用的会话目录。此前已加入工作台的对话可以继续使用本地快照。开发细节见[架构说明](docs/architecture.md)。

## 工作区与预览

左右侧栏支持拖动调整宽度，双击分隔线恢复默认。右侧提供三个视图。

| 视图 | 能力 |
| --- | --- |
| 文件 | 按需展开目录，预览文本和 PNG、JPEG、GIF、WebP、BMP，展开大窗口，定位对话中的文件引用 |
| 改动 | 查看新增、修改、删除、重命名和未跟踪文件，展示暂存区与工作区差异 |
| 网页 | 输入网址或点击对话链接，支持 HTTP、HTTPS、localhost、前进后退、刷新与外部浏览器 |

文件预览读取当前项目内的文件。大文本会截断预览，图片预览上限为 4 MiB。网页使用独立浏览会话，网站登录需要在该会话中完成。

外观提供「月之亮面」「月之暗面」和跟随系统，支持切换强调色。输入框上方显示上下文和可查询的账户用量，余额保留两位小数。

## 更新与本地数据

安装版默认自动检查更新，可在设置中关闭。发现新版本后，左下角显示提醒、下载进度和更新日志。安装前验证更新签名，任务完成后可以重启安装。

Beta 安装版使用 Beta 更新清单，正式版本使用稳定版更新源。便携版通过 Releases 下载新包更新。Harness 更新有独立开关，新运行版本准备完成后在下一次启动时启用，并清理本应用管理的旧运行版本。

应用数据默认保存在 `%APPDATA%/EntroTectNative`，包括项目索引、对话、上下文快照和设置。API Key 通过 Windows DPAPI 加密保存。原生登录凭据由相应 Harness 管理。

## Beta 范围与后续计划

Beta 面向 Windows x64。跨 Harness 转换仍在持续完善，供应商服务与原生协议的变化可能影响个别连接。自动回归使用真实 Harness 和本地模型响应服务，覆盖运行、暂停和工作台内续聊。真实付费账号和线上模型效果需要另行验证。

**界面语言**可在「设置与连接 → 通用 → 界面语言」选择。跟随系统时，中文 Windows 使用简体中文，其他系统语言使用 English。保存后立即生效。历史消息和原生 Harness 输出保留原文。

反馈时请提供版本、Windows 版本、Harness、复现步骤和经过脱敏的日志。可从会话菜单查看执行器日志。

## 从源码运行

当前源码使用 Rust 实现桌面工作台和后台，工作台编译为 WebAssembly 并嵌入 Tauri。开发环境需要 Windows x64、Rust stable、Trunk、MSVC C++ Build Tools、Windows SDK 和 WebView2。Node.js 24 与 pnpm 11 用于准备 Harness、打包和运行集成测试。

```powershell
git clone https://github.com/be4e5dc9-ai/EntroTect-EntroRelay-.git
cd EntroTect-EntroRelay-
rustup target add wasm32-unknown-unknown
cargo install trunk --locked --version 0.22.2
pnpm install --frozen-lockfile
pnpm runtime:setup
pnpm desktop
```

构建便携包使用 `pnpm desktop:build`，构建本地安装包使用 `pnpm desktop:installer`。签名发布与更新源配置见[发布说明](docs/releasing.md)。

```powershell
pnpm build
pnpm test
```

桌面回归可设置 `ENTROTECT_TEST_EXE` 指向构建后的程序，再运行 `pnpm test:e2e`。`pnpm test:native` 测试五个原生 Harness 的会话和协议。测试使用独立数据目录及本地模型响应服务。

## 许可证与第三方组件

EntroTect 和 EntroRelay 采用 Apache License 2.0。原生 Harness、依赖库及品牌图标遵循各自的许可与权利声明，发布包附带相关文件。详见 [LICENSE](LICENSE) 和 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。

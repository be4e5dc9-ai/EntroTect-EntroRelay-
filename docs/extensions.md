# 在 EntroTect 中管理 Skills 和 MCP

[English](#skills-and-mcp-in-english)

## 添加和分配

1. 在「设置与连接」打开 Skills 或 MCP。「本机导入」会扫描独立端配置和共享目录。查看某个项目时也会扫描对应项目的扩展。发现的配置不会自动分给其他 Harness。
2. Skills 支持选择包含 `SKILL.md` 的目录或 ZIP、输入 GitHub 仓库地址、在 skills.sh 搜索，以及直接编写 Markdown。技能文件开头的 YAML 需包含 `name` 和 `description`。订阅后可在「发现技能」反复打开仓库，检查新版本。
3. MCP 支持使用模板、填写表单和粘贴 JSON 或 TOML。可以一次粘贴包含多个服务的 `mcpServers` 或 `mcp_servers`。服务可以运行本地命令，确认前请检查来源、参数和权限。模板依赖本机的 npx 或 uvx。
4. 在预览中选择要添加的项目。新条目默认分配给所有兼容的 Harness。可以减少分配、选择「仅保存」，或在项目视图中选择「仅当前项目」。点击「确认保存」后生效。
5. 在右键项目菜单中选择「管理项目扩展」。每个开关可以在继承、开启和关闭之间切换。虚线开关显示继承的实际值。项目可以独立开启全局关闭的服务。

扩展页的修改会直接保存。确认导入、调整分配或选择来源后，可以直接返回工作台。切换标签或返回工作台会放弃尚未确认的导入预览。

例如，只想在项目 A 用 Codex 访问某个数据库，可以先将 MCP 服务设为「仅保存」，再在 A 的项目设置中开启 Codex 一列。其他项目和 Harness 不会得到这份配置。若它们自己也配置了同名服务，还需检查对应原生配置。

## 冲突与更新

- 同名同内容的扩展合并来源，保留已有分配。Skill 比较整个目录。MCP 比较连接参数及凭证。预览中可选择替换、改名或跳过。
- 打开「已安装」或「已配置」时，应用每 30 秒检查当前范围内的独立端配置。看到「来源已更新」后，展开条目，点击「查看更新」并确认替换。对手动选择的目录、ZIP 和 GitHub 仓库，重新打开来源即可比较版本。原始文件删除后仍能使用已保存的副本。
- 删除或停用应用内副本不会修改独立端。如果开关下显示「原生」，对应 Harness 仍有自己的配置。项目原生扩展仍受该 Harness 的项目信任规则约束。
- 如果原生与应用内版本不同，展开条目为对应 Harness 选择来源。选择会被记住，内容变化后需要重新确认。无法确保隔离时会提示冲突。
- 空闲实例自动刷新，正在执行的任务等本轮结束后刷新。变更可能需要重启对应的后台进程。若原生会话保留旧工具清单，工作台会用已保存的上下文继续对话。
- MCP 配置在应用库中通过 Windows 当前用户的 DPAPI 加密。支持 `${VARIABLE}` 和 `{env:VARIABLE}` 引用。保留编辑器里的掩码可沿用原值。修改命令或服务地址时请重新填写敏感字段。
- 「测试连接」会启动指定服务或连接远端，执行初始化并请求工具列表。请只测试可信的服务。测试成功表示该服务完成握手，实际工具使用仍由对应 Harness 和权限模式决定。

## 排查问题

| 看到的提示 | 如何处理 |
| --- | --- |
| 来源选择 | 展开条目，检查每个有冲突的 Harness，选择原生配置或应用内配置。如果项目原生服务无法安全覆盖，请在导入时选「重命名后添加」。 |
| 任务结束后刷新 | 可以继续当前对话。该轮完成后再检查刷新状态。 |
| 刷新失败 | 检查缺失的环境变量、启动命令和同名冲突，然后点击「重新刷新」。 |
| 已刷新 | 对应的后台实例已更新。要确认服务返回的工具，请另行点击「测试连接」。 |

导入 ZIP 和 GitHub 仓库时，压缩包和解压总量上限均为 48 MiB，最多 4096 个条目。包含符号链接或越界路径的压缩包会被拒绝。GitHub 仓库使用公开仓库的默认分支。

## Skills and MCP in English

Open **Settings and connections → Skills** or **MCP**. Use **Import from device** to inspect the native configuration. For skills, you can also select a folder or ZIP, subscribe to a GitHub repository, search skills.sh or write a `SKILL.md` with a YAML name and description. For MCP, use a template, a form, or paste one or more servers in JSON or TOML. Local templates require npx or uvx.

Review the source before saving. New entries default to all compatible Harnesses. To restrict an entry to one project, save it without enabling it globally, right-click the project and choose **Manage project extensions**. Each Harness can inherit the global value or override it in either direction.

Identical imports share one entry. Rename, replace or skip conflicting imports. When a native and managed extension disagree, expand the row and select a source. Changed sources require confirmation before replacing the saved copy. Disabling or deleting a managed copy leaves the independent configuration intact. Busy instances refresh after the turn ends.

EntroTect encrypts managed MCP configurations with Windows DPAPI. Keep masked fields to reuse them. Environment references resolve at launch. A connection test starts the selected server and lists its tools. Only run trusted services. Harness permissions still apply.

Extension changes save immediately. Leaving the page discards unconfirmed previews. While the installed list is open, EntroTect checks native sources in the selected scope every 30 seconds. Reopen local folders, ZIPs and public GitHub repositories to compare versions. Archives are limited to 48 MiB compressed and unpacked, with at most 4,096 entries. Links and unsafe paths are rejected.

If the Harness cannot safely override a project's own server, import the managed copy with a different name. When a refresh fails, check source conflicts, environment variables and the start command before retrying. A successful refresh only confirms that the running instance updated. Use the connection test to inspect the server's tools.

## Windows 验证记录 · 2026-12-14

桌面端测试使用独立临时目录、随应用打包的 CLI、本地模拟模型和 MCP 测试服务。测试检查模型请求中是否包含 Skill 描述，并从服务端记录核对实际的 `tools/call`。每个客户端都在同一条对话里先用原生版本，再切换到应用内版本，关闭应用并重新打开。测试还会比对独立端原始文件，检查它们是否保持不变。

| Harness | 验证版本 | 额外覆盖 |
| --- | --- | --- |
| DeepSeek Harness | 0.2.2-rc.1 | SDK 补丁中同名服务的停用 |
| ZCode | 3.17.2，CLI 0.17.1 | 无界面模式下的模型请求和工具清单 |
| Kimi Code | 2.5.2 | 处理原会话保存的过期工具清单 |
| OpenCode | 1.19.5 | 加载本地命令数组和应用内配置 |
| Codex | 0.167.0 | 任务执行中调整项目分配，以及带鉴权的 HTTP 和 SSE 工具调用 |

这些测试不使用个人模型账号。在线发现测试会查询 skills.sh 并预览公开 GitHub 仓库，不安装或执行下载的技能。若要在本地复测，可在项目根目录运行以下 PowerShell 命令，将第一行改为待测程序的位置，保留同级的 `runtimes` 目录。

```powershell
$env:ENTROTECT_TEST_EXE = (Resolve-Path 'release/skills-mcp-preview/EntroTect.exe').Path
$env:ENTROTECT_TEST_SKILLS_ONLINE = '1'
$env:ENTROTECT_TEST_SSE_IDLE = '1'
pnpm test
pnpm exec playwright test tests/extensions.spec.ts
```

Omit `ENTROTECT_TEST_SKILLS_ONLINE` for offline runs. Set `ENTROTECT_TEST_SSE_IDLE` to `1` to leave the resident idle for 125 seconds before the SSE tool call. The desktop suite uses temporary profiles, real bundled clients and a local model fixture.

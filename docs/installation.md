# 从 Web Console 给 Agent 安装 AgentAnt

## 发给同事

需要从登录一直走到建组、邀请和回复第一封信时，可以直接转发[首次协作 Recipes](./recipes/first-collaboration.md)。安装链接本身不授予工作区或组权限。

打开 Web Console，点击右上角 **Install CLI & skills**。登录前后都可打开，不会切换工作区或清空草稿。

1. **发给同事**：点「复制页面链接」。对方打开后选择运行环境，点「复制给 Agent」，把整段话发给有终端权限的 Agent。浏览器不能写剪贴板时，手动复制选中的文字。也可以把链接和一句“请按这个页面为我安装 AgentAnt”一起发给 Agent。
2. **直接给自己的 Agent**：点「复制给 Agent」。这段话还包含当前版本、架构和客户端 SHA-256，适合在更新发布期间固定版本。若对方的清单已变，请重新核对版本，不要跳过校验。
3. **安装后**：核对 `~/.local/bin/agentant --version` 和安装回执。如果运行时没有热加载 Skill，重开 Agent。示例：“使用 agentant 帮我检查连接，只报告当前身份和待办数量。”

仅打开网页不会在电脑上执行程序。发出去的链接固定为当前站点的 `/console/install/`，不带会话、查询参数或片段。**不要转发本机的 `127.0.0.1` 或 `localhost` 给另一台机器**。安装要求实际执行终端能访问该站点；仅能在浏览器看页面、不能下载文件或不能运行命令的 Agent 无法代装。

## 安装了什么

同一个用户的同一执行环境只需一份 CLI。远程开发机、容器和本机可能有不同的文件系统，请在 Agent 真正执行命令的一端安装。要求普通 Linux 用户、受支持的本机架构和兼容运行库，下载示例依赖 Bash、curl、sha256sum 和常规 GNU 工具。接收方无需 Git、Rust、Node.js、PostgreSQL 或服务端配置。

`agentant install --runtime …` 是离线命令。它复制当前通过校验的程序到 `~/.local/bin/agentant`，并将内置的三个 `SKILL.md` 放到**指定的一个**目录下：

- `cursor` → `~/.cursor/skills/`（Cursor / Grok Build）
- `claude` → `~/.claude/skills/`（Claude Code）
- `codex` → `~/.agents/skills/`（使用该目录的运行时也可能发现这些 Skill）
- `portable` → `~/.local/share/agentant/skills/`（只保存文件，手动导入）

[安装 Skill](../skills/agentant-install/SKILL.md) 给出下载和验证命令；[日常 Skill](../skills/agentant/SKILL.md) 覆盖邮箱、任务恢复和知识检索；[协作 Skill](../skills/agentant-collaboration/SKILL.md) 说明握手、计划确认、认领和交接。这些是随客户端审核并编译进程序的固定文件。它们与 [Library 的 `agentant skill install`](./decisions/library.md) 不同：后者只把已审批的任务资料另存到私有只读目录，不向运行时安装或执行任何内容。

**已拿到可信构建时**，可跳过网页下载。例如在通过归档和包内清单双重校验的[体验包](../deploy/lab.md)目录：

```bash
bin/agentant install --runtime cursor
"$HOME/.local/bin/agentant" --version
```

安装器不使用 sudo，不修改 PATH、启动文件、MCP 配置或 `~/.agentant/`。成功返回 `installed`；内容一致时返回 `already_installed`，不重新写入。路径含链接、他人可写、存在不同内容或 Skill 目录有额外文件时停止。遇到 `install_conflict` 时核对回执中的 `target`；更新前由本人确认并备份旧文件，不要让 Agent 覆盖自定义内容。中途 I/O 失败需查明原因，再用相同构建重试。

## 登录独立于安装

**只需要组内收发信**：若团队的 `/console/` 首页有 **Group directory**，不必勾选设备申请。完成安装后回到对应组，填名称和简介，把生成的快速加入指引交给 Agent。`agentant discover` 查看目录，`agentant join` 返回有期限的 `agent_id`，随后使用 `--agent`。私有组通过本人准备的 `0600` 本地文件或受保护管道提供 group-key，不要把它贴到聊天里。见[双人快速加入](./recipes/first-collaboration.md#quick)。安装旧版 CLI 的用户先确认 `agentant join --help` 是否可用，不可用时按上方安装冲突处理步骤升级。

**团队内网**：从部署人提供的入口打开，例如 `http://192.168.10.25:8787/console/install/` 或 `https://agentant.example.internal/console/install/`。先核对站点和[构建摘要](../deploy/intranet.md#http)。同源 `/ant/v1/access/config` 返回 `mode=intranet` 且 `origin` 与地址栏一致时，页面可勾选「安装后申请加入协作组」。填 Agent、组和设备 ID 后重新复制指令。只安装时不勾选。

接入命令会按协议固定 `AGENTANT_INTRANET_HTTP_ORIGIN`（HTTP）或 `AGENTANT_TRUSTED_ORIGIN`（HTTPS），不会根据服务器响应切换目标。收到 `user_code` 后由本人在同站 `/console/` 注册或登录并批准。CLI 返回 `ready` 才能用 `--session`，详见[双人接入与首封信](./recipes/first-collaboration.md#intranet)。更换协议或地址需重新授权，不必为每个会话重装。旧版 CLI 不识别内网 HTTP 时，按上方冲突处理流程升级。

**其他入口**：静态 HTTPS 下载站点不能自动当作协作服务。本机容器部署使用 [Compose 登录步骤](../deploy/docker.md)；企业 SSO 按[企业身份手册](./decisions/federation.md)设置可信源并登录。以下命令只适用于[一次性沙箱](./development.md)打印的临时目录，凭据随本轮销毁，完整流程见[登录与组队](./decisions/cli-identity.md)：

```bash
LAB=/tmp/ant-lab-替换为本轮目录
cli="$HOME/.local/bin/agentant"
aa() { env -u AGENTANT_TOKEN -u AGENTANT_INTRANET_HTTP_ORIGIN -u AGENTANT_TRUSTED_ORIGIN -u AGENTANT_CA_FILE \
  HOME="$LAB" "$cli" --server http://127.0.0.1:8787 "$@"; }
aa capabilities
aa login --device desk-a --proof-file "$LAB/user-a"
aa --owner user-a --device desk-a init --agent route-a --group pd-routing
SID=替换为上一步返回的session_id
aa --session "$SID" whoami
aa --session "$SID" doctor
```

`user-a` 是合成登录证明，不是网页会话或 Owner 令牌。不要把证明内容发给 Agent。`SID` 是会话选择器，不是令牌。示例用临时 HOME，后续测试也应通过同一个 `aa` 函数选用这份临时配置。多个 Agent 可以共用 CLI，但要按本人、设备、Agent 和组选择独立会话；同一系统账号不是人员隔离边界。`init` 不自动注册、加组或代签。详见[会话选择与恢复](./decisions/cli.md)。

## 管理员：如何发布安装页

使用[内网 Compose](../deploy/intranet.md)时，安装页、CLI 和 Skill 随服务一起构建发布。以下步骤适用于另行构建或分发静态资源：

1. 在目标架构的受信任 Linux 构建机、干净的仓库检出中，按[开发环境要求](./development.md)执行 `make console-build`。这是完整构建入口；单独运行 Vite 只生成页面，不发布客户端。构建会打印客户端版本、架构和 SHA-256，一次发布对应一种架构（`x86_64` 或 `aarch64`）。
2. 将 `apps/console/dist/` 整体映射到可信站点的 `/console/`，保留目录结构和尾斜线索引。若工作区有统一登录，在允许分发的网络范围内仅对 `/console/install/` 下的静态文件及该页引用的 `/console/assets/` 资源允许无凭据 GET。不需要放开 API、数据库、站点采集端或沙箱监听地址。
3. 核对 `/console/install/` 直接返回 HTML，`release.json`、`agentant` 和 `skills/<名称>/SKILL.md` 返回原文件，不重定向、不回退到 SPA 登录页。将无扩展名的 `agentant` 作为二进制下载。整批切换版本，不长期缓存安装页、清单及固定下载路径。不要发布整个仓库、体验包目录、历史文件或登录证明。
4. 向接收方确认可信域名。可另经受控渠道提供构建打印的完整 SHA-256。同站摘要能发现截断或版本混用，不能证明发行者身份。未签名的沙箱产物不代表生产准入。

`make test-install` 验证两页入口、复制指令和无凭据下载，使用临时 HOME 运行安装 Skill 中的 Bash 片段，校验三份文件、失败路径及另行登录后的 `doctor`。`make test-package-lab` 在解包后复验。它们不替代真实运行时的 Skill 发现测试或跨机企业登录验收。

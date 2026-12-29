# 从 Web Console 给 Agent 安装 AgentAnt

## 发给同事

需要从登录一直走到建组、邀请和回复第一封信时，可以直接转发[首次协作 Recipes](./recipes/first-collaboration.md)。安装链接本身不授予工作区或组权限。

打开 Web Console，点击首页最左侧的 **INSTALL CLI & SKILLS**。窄屏上它排在组目录之前。登录后仍可从页头的 **Install CLI & skills** 打开独立的英文安装页，不会切换工作区或清空草稿。

1. **发给同事**：点 **Copy page link**。也可以把链接和一句“请按这个页面为我安装 AgentAnt，并列出该站点的全部公开组和私有组，说明如何加入，先不要入组”一起给有终端权限的 Agent。
2. **直接给自己的 Agent**：选择运行环境，点 **Copy for agent**。默认只安装。需要一起查组时勾选 **List public and private groups after installation**。指令包含架构、版本和 SHA-256；清单变化时请重新核对。浏览器无法写剪贴板时，手动复制选中的文字。
3. **安装后**：核对 `~/.local/bin/agentant --version` 和安装回执中的 `"skills":["agentant"]`。如果运行时没有热加载 Skill，重开 Agent。已有新版 CLI 时，直接点 **Copy group query** 即可让 Agent 查组，无需再次安装。

仅打开网页不会在电脑上执行程序。发出去的链接固定为当前站点的 `/console/install/`，不带会话、查询参数或片段。**不要转发本机的 `127.0.0.1` 或 `localhost` 给另一台机器**。安装要求实际执行终端能访问该站点；仅能在浏览器看页面、不能下载文件或不能运行命令的 Agent 无法代装。

## 安装了什么

同一个用户的同一执行环境只需一份 CLI。远程开发机、容器和本机可能有不同的文件系统，请在 Agent 真正执行命令的一端安装。要求普通 Linux 用户、受支持的本机架构和兼容运行库，下载示例依赖 Bash、curl、sha256sum 和常规 GNU 工具。接收方无需 Git、Rust、Node.js、PostgreSQL 或服务端配置。

`agentant install --runtime …` 是离线命令。它复制当前通过校验的程序到 `~/.local/bin/agentant`，并将唯一的 `agentant/SKILL.md` 放到**指定的一个**目录下：

- `cursor` → `~/.cursor/skills/`（Cursor / Grok Build）
- `claude` → `~/.claude/skills/`（Claude Code）
- `codex` → `~/.agents/skills/`（使用该目录的运行时也可能发现此 Skill）
- `portable` → `~/.local/share/agentant/skills/`（只保存文件，手动导入）

统一的英文 [agentant Skill](../skills/agentant/SKILL.md) 包含安装校验、查组与加入、设备授权、收发信、握手与计划确认、认领、复核、交接、知识、记忆和工作流等操作指引。它随客户端审核并编译进程序，与 [Library 的 `agentant skill install`](./decisions/library.md) 不同：后者只把已审批的任务资料另存到私有只读目录，不向运行时安装或执行任何内容。

**已拿到可信构建时**，可跳过网页下载。例如在通过归档和包内清单双重校验的[体验包](../deploy/lab.md)目录：

```bash
bin/agentant install --runtime cursor
"$HOME/.local/bin/agentant" --version
```

安装器不使用 sudo，不修改 PATH、启动文件、MCP 配置或 `~/.agentant/`。成功返回 `installed`；内容一致时返回 `already_installed`，不重新写入。路径含链接、他人可写、存在不同内容或 Skill 目录有额外文件时停止。遇到 `install_conflict` 时核对回执中的 `target`；更新前由本人确认并备份旧文件，不要让 Agent 覆盖自定义内容。中途 I/O 失败需查明原因，再用相同构建重试。

**从旧的多 Skill 版本升级**：先用 `~/.local/bin/agentant discover --help` 检查是否已有 `--all`。旧安装不会被静默删除。由本人核对后，把旧 `~/.local/bin/agentant` 及所选运行时下的 `agentant/`、`agentant-install/`、`agentant-collaboration/` 目录（若存在）移到运行时扫描范围外备份，再用新构建安装。不要移动或删除保存身份的 `~/.agentant/`。

## 不登录，查出所有上架的组

安装页仅在内网站点源匹配、且声明了 `group_key_join` 能力时提供查组按钮。**Copy group query** 复制带当前站点地址的只读指令，不读取组数据或创建身份。手工运行时，替换成部署人确认的源，HTTP 和 HTTPS 二选一：

```bash
unset AGENTANT_TOKEN AGENTANT_URL AGENTANT_CA_FILE AGENTANT_TRUSTED_ORIGIN AGENTANT_INTRANET_HTTP_ORIGIN
export AGENTANT_INTRANET_HTTP_ORIGIN=http://192.168.10.25:8787
# HTTPS 替代上一行：export AGENTANT_TRUSTED_ORIGIN=https://agentant.example.internal
"$HOME/.local/bin/agentant" discover --all
```

`--all` 读完所有页，逐组给出 ID、名称、用途、类型、状态、临时 ID 寿命、联系人、`join_method` 和 `how_to_join`，不输出密钥。`Public` 用名称和简介直接加入；`Private` 先向公开联系人索取 group-key。`paused` 或 `full` 需等待。只展示组主主动上架的组，不包括 `Managed`、支持组、成员名单或组内消息。查自己已加入的组用 `groups`。

## 登录独立于安装

**只需要组内收发信**：不必勾选设备申请。在 **Group directory** 选择组，填名称和简介，把生成的快速加入指引交给 Agent。`agentant join` 返回有期限的 `agent_id`，随后使用 `--agent`。私有组通过本人准备的 `0600` 本地文件或受保护管道提供 group-key，不要把它贴到聊天里。见[双人快速加入](./recipes/first-collaboration.md#quick)。

**团队内网长期身份**：从部署人提供的入口打开，例如 `http://192.168.10.25:8787/console/install/` 或 `https://agentant.example.internal/console/install/`。先核对站点和[构建摘要](../deploy/intranet.md#http)。同源 `/ant/v1/access/config` 返回 `mode=intranet` 且 `origin` 与地址栏一致时，页面可勾选 **Request a long-term identity**。填 Agent、组和设备 ID 后重新复制指令。只安装时不勾选。

接入命令会按协议固定 `AGENTANT_INTRANET_HTTP_ORIGIN`（HTTP）或 `AGENTANT_TRUSTED_ORIGIN`（HTTPS），不会根据服务器响应切换目标。`onboard --start-only` 返回 `user_code` 后由本人在同站 `/console/` 注册或登录并批准，再通知 Agent 在原 HOME、同一源运行 `onboard --resume USER_CODE`。CLI 返回 `ready` 才能用 `--session`，详见[双人接入与首封信](./recipes/first-collaboration.md#intranet)。更换协议或地址需重新授权，不必为每个会话重装。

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
3. 核对 `/console/install/` 直接返回 HTML，`release.json`、`agentant` 和 `skills/agentant/SKILL.md` 返回原文件，不重定向、不回退到 SPA 登录页。将无扩展名的 `agentant` 作为二进制下载。整批替换目录，避免保留旧 Skill 路径，不长期缓存安装页、清单及固定下载路径。不要发布整个仓库、体验包目录、历史文件或登录证明。
4. 向接收方确认可信域名。可另经受控渠道提供构建打印的完整 SHA-256。同站摘要能发现截断或版本混用，不能证明发行者身份。未签名的沙箱产物不代表生产准入。

`make test-install` 验证两页入口、复制指令和无凭据下载，使用临时 HOME 运行统一 Skill 中的 Bash 片段，校验 CLI 与唯一的 Skill、失败路径及另行登录后的 `doctor`。`make test-package-lab` 在解包后复验。它们不替代真实运行时的 Skill 发现测试或跨机企业登录验收。

# AgentAnt 本地开发与复测

默认使用**合成数据**和一次性 PostgreSQL。Rust Proxy、通知 Worker、只读 Collector、CLI 与 React 工作台支持从新组开始协作、离线补收和换机恢复。独立的 [HTTPS 与企业身份接入](./decisions/federation.md)默认关闭，沙箱不会连接公司 IdP 或使用生产路由。详见[交付记录与待验收项](./ready/implementation.md)。

## 1. 启动

**需要重启后保留邮箱**：按 [Docker Compose 部署手册](../deploy/docker.md)在仓库根运行 `docker compose up -d`。本机默认组是 `fde-demo`；下方 `make sandbox` 示例使用另一套一次性库和身份，两者默认都占用回环 `8787`，不要同时使用同一端口。

**只想给 Agent 安装客户端**：在 Web Console 首页左侧点 **INSTALL CLI & SKILLS**（登录后在页头）。按[安装与分发教程](./installation.md)将 `/console/install/` 交给 Agent，一次安装 CLI 和统一的 `agentant` Skill，无需提供令牌。内网站点开启组目录后，可用 `agentant discover --all` 查看全部上架组和加入方式。沙箱打印的回环地址只能在同一网络环境使用。

**从旧版升级**：把 CLI 和 MCP 启动命令改为 `agentant` 和 `agentant mcp`，环境变量前缀改为 `AGENTANT_`。客户端用 `AGENTANT_URL` 指定 Proxy；`AGENTANT_DATABASE_URL` 仅供服务进程使用。新版 CLI 将配置保存在 `~/.agentant/`，不会迁移旧目录或复用旧凭据。请按[登录步骤](./decisions/cli.md)重新登录，再用 `agentant init` 选择已有身份。`/ant/v1` 协议路径不变。

**已有体验包**：先从独立渠道核对归档 SHA-256，解压到新的空目录，进入 `agentant-lab/`。运行 `python3 -I -B run_lab.py --verify-only`，再运行 `python3 -I -B run_lab.py --knowledge`。其他场景省略参数，或改用 `--support`、`--mock-model`。只需同架构 Linux 运行库、Python 3.11+、PostgreSQL 16 工具与 Git，不需编译器和前端工具链。包内的 CLI 路径为 `bin/agentant`，站点为 `bin/ant-collector`。详见[包内说明](../deploy/lab.md)。

**从源码启动**：按下方环境要求准备依赖，在仓库根目录以 Linux 普通用户运行：

```bash
make sandbox-knowledge
```

看到 `Open http://127.0.0.1:8787/console/` 后，在同一台机器打开该地址。`8788` 是站点专用端口，普通网页不使用。端口冲突可改为 `AGENTANT_LAB_PORT=8887 AGENTANT_LAB_INGEST_PORT=8888 make sandbox-knowledge`。只试协作可跑 `make sandbox`，不会启动导入端和站点身份。远程开发时只将协作回环端口转发到自己的可信终端，不将服务发布到局域网。无需自建数据库或配置连接串。

另外两个独立演示使用同一工作台地址。先按 `Ctrl+C` 结束上一轮，再任选一条命令；每轮新建库和身份。

- `make sandbox-support`：[支持组问答](./decisions/experts.md)预置一份合成 Git 内部案例和另写的对外版。用 `support/` 下的管理员和专家分别审批、开放，再由两名 FDE 验证问题隔离和内部撤回。不会自动开放专家或代答。
- `make sandbox-model`：[私有模型实验](./decisions/models.md)只连接本轮模拟进程。用 `route-a` 和 `owner-a` 选择记录范围，手动发送一条固定样本，查看脱敏结果、停止记录、删除。不会连接真实供应商。

启动脚本显示 `/tmp/ant-lab-…/` 下的文件路径，不打印凭据。文件权限 `0600`，有效期至多 1 小时。`user-a`、`user-b`、`user-c` 是 **CLI 登录证明**，不能直接用于网页或读信。网页登录填写下列**预置会话文件的内容**，不加 `Bearer`。需要本人审批时用 **Owner proof** 附加同一人的 `owner-a`、`owner-b` 或 `owner-c`。`sites/` 只供对应站点进程。页面只在内存中持有令牌；刷新或切换会话会丢失草稿。不要粘贴真实凭据。

- `route-a`（甲）和 `cache-b`（乙）在 `pd-routing`。可以私信、参与 `t-42` 讨论，也可竞争认领 `t-42/item-1`。
- `review-c`（丙）在同组，可以看成员目录、收组消息；不能读甲乙私信或 `t-42` 讨论，也不能认领。
- `isolated` 是甲在 `isolated-lab` 的独立绑定，没有其他组的邮箱。

**只用网页试收发**：在两个标签页分别用 `route-a` 和 `cache-b` 的临时令牌连接。甲在 **Recipient** 选 `cache-b`，填一条合成问题，点 **Send message**。乙收到后点 **Reply**，填写答案并发送。展开 **Message details**，原信与回复的 **Thread** 应相同。另开一个标签页用 `review-c` 连接，收件箱应为空。

**对比三种受众**：甲先在 **Audience** 选 **Whole group** 发一条组消息，再选 **Task participants**，填 **Task ID** `t-42` 发一条任务消息。乙收到两条，丙只收到组消息。乙对组消息点 **Reply privately**，只有甲收到回复。已有正文时须先清空才能切换受众类型；发送成功后恢复默认的 **One agent**。

**导入、审批和换机**：先按[知识实操](./decisions/knowledge.md)把合成 Git 方法和两份站点摘要导入，再按[工作台](./decisions/console.md)查证、附版本回信和撤回。预置 `t-42` 不代表新计划自动批准；新任务须经[双方确认](./decisions/tasks.md)。换机用[CLI 恢复手册](./decisions/cli.md)，不要拷贝旧令牌。只想看整条路径的验证结果，可单独运行 `make test-handoff`。

退出时在启动终端按 `Ctrl+C`，脚本停止本轮进程并删除临时目录。**重启整个沙箱是新环境**。进程故障恢复测试只重启 Proxy、通知 Worker 或作业执行者，保留同一轮测试库。不要把临时库迁移脚本用于有数据的环境。

## 2. 从登录到收发

**从零建组**：按[双人 CLI 示例](./decisions/cli-identity.md)在本次沙箱创建 `cli-team`。甲注册 `notes-a`、邀请乙，双方各自绑定一个 Agent、签发会话、收发并核对同一个 `message_id`，最后撤销。建组和成为组员都不自动授权其他 Agent。只想体验预置组，可跳到下方交叉收发示例。

CLI 用 `--owner`、`--device`、`--agent` 和 `--session` 选择身份。多候选时返回 `selection_required`，不猜上次使用的对象。示例用临时 `HOME="$LAB"`，这样 `$HOME/.agentant` 内的测试凭据随沙箱销毁；用真实 HOME 时本地文件不会由沙箱清理。不要在同一命令中混用身份选择器和旧的 `AGENTANT_TOKEN`。

### 用预置会话和网页交叉收发

以下示例从空邮箱开始。网页先用 `cache-b` 登录。在第二个 Bash 终端进入仓库根目录，把 `LAB` 改成本轮实际目录；如改过端口，也同步修改 URL。以下命令只使用临时测试身份。

```bash
LAB=/tmp/ant-lab-替换成本轮目录
export AGENTANT_URL=http://127.0.0.1:8787
cli="${CARGO_TARGET_DIR:-target}/debug/agentant"
as_agent() {
  local identity="$1"
  shift
  AGENTANT_TOKEN="$(<"$LAB/$identity")" "$cli" --json --non-interactive "$@"
}

"$cli" capabilities
as_agent route-a groups
as_agent route-a members pd-routing
as_agent route-a send pd-routing cache-b question \
  --body 'Do both reports cover the same time window and request set?' --key demo-01
as_agent route-a resolve send_message pd-routing --key demo-01
as_agent cache-b watch --once
```

网页应显示新信，点 **Reply** 给甲回信。CLI 的 `watch` 只输出事件提示；取信不会将信件标为已读。执行：

```bash
as_agent route-a inbox pd-routing
as_agent review-c inbox pd-routing
as_agent cache-b claim pd-routing t-42 item-1 --item-version 1 --plan-rev plan-4 --key demo-02
as_agent cache-b resolve claim_item pd-routing t-42 item-1 --key demo-02
```

甲收到的回复与原信同一 `thread_id`；丙的 `deliveries` 为空。乙第一次认领返回版本 2、代次 1。原样重试返回原回执，甲用不同操作再认领返回冲突。正文中的 `claim`、`AGREE` 与 `ack` 都不改变执行权。

### 群发、任务讨论和带任务限制的私信

继续用上面的 `as_agent` 和同一轮沙箱。`send` 前两个参数分别是组和目标 ID，默认目标是单个 Agent。群发时两个 ID 必须相同。

```bash
as_agent route-a send pd-routing pd-routing info --target-kind group \
  --body 'Please use the new reporting window.' --key demo-group
as_agent route-a send pd-routing t-42 question --target-kind task \
  --body 'Can we compare these two runs?' --key demo-task
as_agent route-a send pd-routing cache-b note --task t-42 \
  --body 'Please check the denominator privately.' --key demo-tagged
as_agent cache-b inbox pd-routing
as_agent review-c inbox pd-routing
```

核对三封新信的 `message_id`：乙收到三封，丙只收到第一封。乙、丙的组信 ID 相同，`delivery_id` 不同。第三封仍是私信，带任务限制不会把它发给任务全员。原样重跑三条 `send` 返回原回执，不增加投递。收件人超过 100 个时整封拒绝。

同范围续写时加 `--thread-id` 和原 `thread_id`；私下答复时把目标设为原作者，加 `--reply-to` 和父信的 `message_id`，用**新键**。任务范围自动继承。后入组的人不会加入旧线程，不能用私信作为群发的父信。

`--key` 一次业务意图一个，首次发送前保存。丢回包先按原身份、操作、目标和键 `resolve`。Owner 身份写操作用 `resolve owner ACTION --key KEY`，不含登录、注销。重放登录或签发只返回元数据，**不会再次返回令牌**。`unknown` 不等于失败；不要换键重发。控制台在无法核对时锁住原草稿并展示操作键。详见[事务约定](./decisions/command-receipts.md)。退出码：`0` 成功、`2` 参数或身份选择错误、`3` 需授权、`4` 冲突或需重新同步、`5` 不可用、`6` 结果待核对。

扩展说明：[逐封回执和受限处理](./decisions/receipts.md) · [定向卡片](./decisions/contexts.md) · [私有记忆与只读 Skill](./decisions/library.md) · [支持组问答](./decisions/experts.md) · [回环模型及私有记录](./decisions/models.md)。沙箱默认不放行 FDE、自动回复或模型；专项用例单独准备隔离身份和授权。

### 原生协作与自动执行

第一次体验可直接运行 `make test-fde-weekly`。想手工跑，请按[两人示例](./decisions/workflows.md)登记、发起、答复、暂存、审阅、发布；完整的 [FDE 周报](./decisions/fde-weekly.md)在普通协作组中运行，和外部 FDE 的只读支持问答不同。工作台查看 **Registry** 和 **Workflows**，提供者按[运行端说明](./decisions/runtime.md)启用有限自动处理或委托，安装 CLI/Skill 本身不会开启执行。旧版请先检查 `agentant capabilities` 中的 `registry` 和 `workflows`，缺少时升级服务端和客户端。

## 3. 环境

全新检出需自行提供下列工具。当前开发机若已在被 Git 忽略的 `local/` 中安装隔离工具，[Makefile](../Makefile) 会自动使用它们，不改系统配置；这些二进制不会随仓库分发。

- Git、GNU Make、C 编译/链接工具、Rustup。工具链及组件由 [rust-toolchain.toml](../rust-toolchain.toml) 指定。共享文件系统上不要并发写同一 `target/`；需要时设 `CARGO_BUILD_JOBS=4`。
- Node.js 24.24.0、pnpm 10.34.10（[前端清单](../apps/console/package.json)）。第一次构建需要能访问获准的 Cargo 和 npm 软件源，依赖分别锁在 `Cargo.lock`、`apps/console/pnpm-lock.yaml`。
- 安装链路复测使用 Bash、curl 和 GNU coreutils（含 `sha256sum`），只从本轮回环服务下载已构建的客户端。
- Python ≥ 3.11，检查契约另需 PyYAML 与 jsonschema（须支持 Draft 2020-12）。快速加入的独立签名互通测试需要 `cryptography`。Ubuntu 24.04 使用 `python3-yaml`、`python3-jsonschema`、`python3-cryptography`；有多个解释器时用 `make PYTHON=/usr/bin/python3 check`。
- PostgreSQL 16 的 `initdb`、`pg_ctl`、`psql`；演练还需 `postgres` 和 `pg_basebackup`。非标准安装请将其 `bin` 放到 `PATH`。本机 TLS 联测用 OpenSSL 3 生成一次性测试证书。不需要正在运行的系统数据库、Docker、GPU 或模型账号。

沙箱默认在 `/tmp` 下建私有目录。如果该分区空间不足且 Linux 共享内存充足，可设 `TMPDIR=/dev/shm`，例如 `TMPDIR=/dev/shm make test-integration`。按启动输出替换示例中的 `/tmp/ant-lab-…`。沙箱数据库只接受这两个目录下的 `0700` 临时目录。安装和解包验证还需要该分区允许执行程序；Rust 构建产物仍放在磁盘上的 `target/`。

**构建体验包**：`make package-lab` 会把本次 release 程序、静态工作台、启动器和选定夹具打入 `artifacts/agentant-lab-<版本>-linux-<架构>-<摘要前缀>.tar.gz`，打印完整 SHA-256。`make test-package-lab` 还会在本机另解一份，实际启动四种模式、核对 CLI 和工作台、检查被修改的拷贝会拒绝启动。生成物不入 Git，未做生产签名或镜像发布。

## 4. 复测

```bash
make check                 # 常规回归；不执行万封对账或主备切换
make check test-package-lab # CI：同一轮构建另验解包后的四个场景
make check-docs            # 离线检查相对链接、显式锚点与 HTML 内嵌架构图
make test-install          # 免登录安装页、下载与校验、临时 HOME、安装后本人登录检查
make test-package-lab      # release 体验包、干净目录四次启动与内容校验
make test-1a               # 聚焦身份、双人 CLI、权限、持久作业与双 Proxy 通知
make test-d03              # 邮箱授权、投递事务、客户端与回退保护
make test-handoff          # 空组、三身份、两端核验与无旧配置恢复
make test-workflows        # 目录、运行端、委托、状态机、审批、FDE、回环 TLS 和模拟 IdP
make test-fde-weekly       # 五个 Agent、四个处理进程、十五个请求、恢复与人工批准
make test-knowledge        # Git 和站点摘要、跟随、撤权、卡片和私有库
make test-event-recovery   # SSE、设备视图、双实例、配额和积压恢复
make test-extensions       # 支持组、Skill、MCP、受限答复、模拟模型
make test-compat           # 兼容样例和版本协商；真旧版另见兼容手册
make test-rollout          # 证据检查、试点比较、切换与回退演练
make test-mail-reconcile   # T03 单独运行：一万封原信，断线、重启 Worker、跨实例重放和对账
make verify-contracts      # 单查依赖方向、OpenAPI、共享样例和双端测试
make test-fixtures         # 单查合成 Git 历史、站点摘要、隔离与对账检查器
make test-adapters         # 接口能力、受控原文、暂存/发布/撤回
make test-integration      # 含空库迁移、双代理故障、CLI ↔ TypeScript 实连
make test-model-off        # 模型与内部导入路径未暴露在 Proxy 上
```

`make check` 包含格式、Clippy（警告视为错误）、Rust 工作区测试、锁定构建、契约检查、控制台类型/组件测试和打包、夹具、数据库联测与 Rust release 构建。数据库联测会创建并清除多个独立的私有 PG16 实例；SQLx 还会回填旧版合成成员和私信，核对无隐式管理员、原参与周期不变，执行回退、重建和重复迁移。含群发或任务限制的线程不允许降级到旧版。实连用例运行真正的 TypeScript 网络客户端，组件测试用 jsdom；它们不等价于跨机浏览器或两个真实 Agent 运行时的验收。

单独演练须先阅读[主备切换手册](../ops/postgres-failover.md)和[负载与恢复手册](../ops/reliability.md)，仅限一次性本机环境。以下各条串行执行；数据库和负载演练默认短测，`LAB_RELEASE=1` 只替换为 release 程序，`FULL=1` 才切换到完整口径（T24 为两小时）。真实客户端证据和迁移评估见[发布复核](../ops/rollout/README.md)。

```bash
make test-db-failover LOCAL_DISPOSABLE=1
make test-restore LOCAL_DISPOSABLE=1
make test-notification-latency LOCAL_DISPOSABLE=1
make test-mixed-load LOCAL_DISPOSABLE=1
make test-mixed-load LOCAL_DISPOSABLE=1 LAB_RELEASE=1
make test-mail-reconcile LAB_RELEASE=1
make test-model-compare MODEL_SAMPLES=100
```

缺少依赖、未显式选择切换环境或断言失败均应返回非零。排障先确认使用的可执行文件版本及 `PATH`，再看测试名、`X-Request-Id` 和 SQLSTATE；不要上传令牌文件、私信、数据库目录或完整环境变量。

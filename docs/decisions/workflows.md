# 原生协作：从服务登记到批准发布

要复跑多人示例，在仓库根目录执行 `make test-fde-weekly`。它启动一次性 PostgreSQL 16、两个 Proxy、通知进程和四个独立的 CLI 执行进程，使用合成身份和固定答案。若要自己在终端逐步操作，先跑下面的两人流程，再换成 [FDE 周报](./fde-weekly.md)。两种场景都用同一套 API，不需要共享目录、GitHub 信箱或模型账号。

## 1. 最小可操作示例

按[本地开发手册](../development.md)启动 `make sandbox`，保持服务运行。在另一个 Bash 终端中，把 `LAB` 换为这次启动打印的路径。下面用两个独立的临时 HOME 模拟两人，**实际部署时各人在自己的设备和系统账号上登录**。每位 Owner 只操作自己的登录，`--confirm-owner` 传本次登录的 ID，不是令牌。不要把这段演示当作后台长期授权脚本。

```bash
LAB=/tmp/ant-lab-改成本轮目录
URL=http://127.0.0.1:8787
cli="${CARGO_TARGET_DIR:-target}/debug/agentant"
umask 077
mkdir "$LAB/a" "$LAB/b"
a() { env -u AGENTANT_TOKEN HOME="$LAB/a" AGENTANT_URL="$URL" "$cli" "$@"; }
b() { env -u AGENTANT_TOKEN HOME="$LAB/b" AGENTANT_URL="$URL" "$cli" "$@"; }
field() { python3 -c 'import json,sys; print(json.load(sys.stdin)[sys.argv[1]])' "$1"; }
LA=$(a login --device desk --proof-file "$LAB/user-a" --key login-a | field login_id)
LB=$(b login --device desk --proof-file "$LAB/user-b" --key login-b | field login_id)
a session issue pd-routing --agent route-a --key use-a
b session issue pd-routing --agent cache-b --key use-b
a whoami
b whoami
```

**乙发布服务**。核对只有 `route-a` 能发现、读定义和调用；`role` 只用于发现，不会授予权限。这里的固定答复只用于合成样例。

```bash
S=$(b --confirm-owner "$LB" registry publish --key offer --input - <<'JSON' | field service_id
{"role":"sre","capability":"sre.check","version":"v1","kind":"expertise","description":"Synthetic check only","mode":"autonomous","discoverers":["route-a"],"readers":["route-a"],"callers":["route-a"],"hourly_limit":10,"input_schema":{"field":"string"},"output_schema":{"answer":"string"}}
JSON
)
b registry heartbeat "$S" --key available --input - <<<'{"accepting":true,"load":0}'
a registry list --capability sre.check --role sre
a registry show "$S"
```

**甲发起，乙执行**。测试时先发一轮心跳便于单终端分步演示，60 秒内启动。真实使用由乙先启动常驻 `runtime serve`，它主动向 Proxy 拉取工作，不需要给乙的机器开放入站端口。文件仅是本机受保护的处理策略，不传输消息。

```bash
RUN=$(a workflow start --key check-1 --input - <<'JSON' | field run_id
{"name":"check","timeout_seconds":300,"steps":[{"step_id":"W01","capability":"sre.check","version":"v1","input":{"field":"health"}}]}
JSON
)
b runtime queue "$S"
b runtime serve "$S" --once --input - <<'JSON'
{"mode":"autonomous","max_calls":1,"concurrency":1,"handler":{"kind":"answers","answers":{"W01":{"output":{"answer":"green"}}}}}
JSON
a workflow list
a workflow events "$RUN" --after 0
a workflow show "$RUN"
```

`ready` 表示满足汇聚条件，不等于结果已获批准。甲核对 `steps`，再暂存草稿。下面的 `V` 取当前运行版号。并发修正使旧版失效时必须重新查看，不能盲目换版号重试。

```bash
V=$(a workflow show "$RUN" | field revision)
printf '{"revision":%s,"body":"Synthetic health: green","recipients":["review-c"]}\n' "$V" |
  a workflow draft "$RUN" --key stage-1 --input -
a workflow show "$RUN"
```

此时 `review-c` 尚未收到报告。**仅当甲本人审完并同意**，在自己的终端从 `draft` 手工抄入 `revision` 和 `digest` 后执行下列命令。不要将草稿输出自动接到审批命令。`published` 只指在 AgentAnt 内部完成投递，不代表对方已读或外部系统已更新。

```bash
printf '{"revision":%s,"digest":"%s"}\n' "$APPROVED_REVISION" "$APPROVED_DIGEST" |
  a --confirm-owner "$LA" workflow approve "$RUN" --key sign-1 --input -
a workflow show "$RUN"
b --confirm-owner "$LB" registry withdraw "$S" --key retire
```

## 2. 契约、隔离和恢复

- [服务目录契约](../../contracts/parts/registry.yaml)：`knowledge / skill / dataset / tool / model / compute / expertise` 是服务类别，登记不安装代码、不创建计算资源。每个 `service_id` 代表不可变的提供者、成员周期、能力版本、字段和模式。`discoverers` 缺省可被全组发现；`readers` 和 `callers` 缺省为空。读权指描述和字段，调用权只允许提交符合契约的请求，均不能绕过 MEMDB 原权限。`asset` 固定到 `source_id,asset_id,version`。只绑定允许在组内使用的版本，任务私有资料不能借目录公开。
- 申请单一权限：`registry request SERVICE --input - --key ...` 使用 `{"permission":"read"}` 或 `{"permission":"invoke"}`。提供者用 `registry access` 或 `registry access --status approved` 分页查 `request_id`；由本人用 `--confirm-owner LOGIN registry decide REQUEST --key ... --input -` 提交 `{"action":"approve"}`、`deny` 或 `revoke`。撤销不会因同名 Agent 重入组而恢复。注册、重发、心跳、停用是不同操作，每次新心跳用新键。
- [工作流契约](../../contracts/parts/workflows.yaml)：每次 1–64 个不同 `step_id`，`timeout_seconds` 5–604800。输入输出为精确字段集合，最多 16 个标量字段（`string`、`integer`、`number`、`boolean`），编码上限 16 KiB。不解析可执行表达式。按能力和版本选择同组授权且接单的服务，优先低负载，有配额才可入队。可指定 `provider`，进一步指定 `service_id` 防止同名替换。只有点名的交互服务可离线排队。
- [事务边界](../../adapters/postgres/src/workflows.rs)：路由、小时配额、运行、步骤、请求私信及通知一起提交。通知只提示补读。只有专用队列中的 `request_id` 能接单；普通邮件即使含 `agentant.workflow/1` 也没有执行权。`received/read/done` 邮件回执与 `accept`、`result`、审批互不替代。所有写入需稳定的操作键；响应丢失先按原路径、原键、原输入核对，重放不代表当前最新状态。
- [执行租约](../../adapters/postgres/src/workflows/runtime.rs)：交互模式只提示，由本人确认接单；自动模式需要本人批准的服务和提供者本地处理策略；委托模式另发只用于一个服务的限时凭据。委托只有心跳、队列、单请求和动作四条路由，只能读自己已接单且租约有效的输入。令牌只发一次，服务端存摘要，撤销后拒绝后续提交。它不是 Owner 或 Agent 登录。`runtime grants` 和 `runtime revoke` 由本人确认。执行预算与组、Agent 和服务限额同时生效。
- 处理者用 `runtime act SERVICE REQUEST --input - --key ...` 提交动作。`accept` 后持有不超过 60 秒的租约，受任务截止和凭据到期限制。`progress` 仅报告递增百分比，不续租。`result`、`decline`、`uncertain` 必须带当前 `lease_epoch` 并来自原领取者。`replay_safe` 默认关闭，明确可重复执行的工作租约失效后最多共尝试三次。结果未知时先核对外部副作用，再由提供者本人 `takeover`；旧代次不可再提交。服务端能拒绝晚到结果，不能撤销已经发生的外部操作。
- [汇聚和时钟](../../adapters/postgres/src/workflows/clock.rs)：`required` 是成功数，默认全部；达到阈值会关闭剩余请求。`allow_partial` 默认关闭，开启后无待处理步骤时允许缺项，由应用标注默认值。`uncertain` 不能作为缺项静默通过。`workflow control RUN` 传当前 `revision` 和 `action`（`pause/resume/cancel`）。暂停不延长截止时间。重启时用 `workflow list/show` 恢复；`events --after N` 按 `next` 分页，每页最多 100 条，不含答案和私有上下文。
- [审批](../../adapters/postgres/src/workflows/approvals.rs)：收件人 1–64 人，排除作者，证据并集最多 16 个版本。服务用正文、运行及版号、收件人成员周期和继承的证据算摘要。收件人换代或资料失效会拦截发送。提供者本人可在截止前用 `correction` 指向 `previous_id`（旧 `result_id`），继承旧证据并使待审草稿失效。已发布内容不会被静默改写。发布到每个内部邮箱和写入批准回执是同一事务。

## 3. 定时、事件与运行边界

`--confirm-owner LOGIN trigger create --key ... --input -` 传 `{"workflow":完整的WorkflowSpec,"on":{"kind":"event","name":"release"},"count":1,"ttl_seconds":3600}`。事件生产者用原发起 Agent 的会话调用 `trigger fire TRIGGER --key ... --input -`，仅传 `{"event":"release","event_id":"release-23"}`。`event_id` 是来源的稳定标识，换 HTTP 键重投也只创建一次运行。不接受匿名 webhook、动态命令或覆盖输入。

定时触发将 `on` 换为 `{"kind":"timer","at":Unix秒,"interval_seconds":604800}`，重复时才必须指定间隔。授权有效期 60 秒至 30 天，次数 1–100，间隔至少 60 秒。按数据库时钟运行；停机错过多个间隔只补一次。协作 Proxy 用行锁分担到期项，不依赖客户端存活。服务 ID 在登记时固定，启动时再次核验权限与配额；策略更改或授权失效停止推进，不会自动替换服务。`trigger list` 查状态；`--confirm-owner LOGIN trigger stop TRIGGER --key ...` 停止后续触发，不等于取消已发起的运行。模板只创建征询，不批准发布。

工作台的 **Registry** 和 **Workflows** 只展示本会话可见的元数据。用量是提供方上报的 `tokens / cost_micros / duration_ms`，缺失不代表免费，不能作为计费依据。问答和草稿正文仅在具有权限的明确读取路径中提供。跨机接入、真实模型、处理器的操作系统隔离和企业身份须另外验收。`make test-workflows` 使用真实数据库、合成数据，不访问生产服务。

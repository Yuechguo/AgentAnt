# D34 · v1 兼容性和回退边界

本地合成验证对应[设计 §10.8 / T25](../agent-ant-memory-design.md#compatibility)。N 指当前实现；[D03 固定样例](../../tests/contracts/d03.json)只模拟 N−1 的共同协议，不是 G1 留存构建。接口版本仍为 `0.1.0`，API 主版本为 `"1"`，事件版本为 `1`。

## 检查与导出

在仓库根目录运行，依赖 Python、PyYAML 和 jsonschema。生成物放在仓库外：

```sh
python3 -B tests/contracts/check.py --wire-only
out="$(mktemp -d)"
python3 -B tests/contracts/check.py --bundle ant > "$out/ant.openapi.yaml"
python3 -B tests/contracts/check.py --bundle ingest > "$out/ingest.openapi.yaml"
python3 -B tests/contracts/check.py --bundle model > "$out/model.openapi.yaml"
```

协作 API 应使用 `spec("ant")` 或以上导出文件。`contracts/ant.openapi.yaml` 保留原 22 个操作和公共组件。检查器合入 `contracts/parts/*.yaml` 的全部路径与组件，并把基础文件的 `x-signed-mail` 展开为对应操作的可选签名认证、请求头及签名正文约束。片段不能改写原操作。检查器拒绝覆盖、同形路径、重复操作、缺失片段、外部或悬空引用；导出文件只含文档内引用。导入 API 使用独立回环监听和站点 Bearer。模型转发协议单独导出；其默认开关仍为关。`model_controls` 不代表可以调用模型。

`make contracts` 还检查 Cargo 依赖边界、版本锁和 `0001_collaboration` 至 `0025_signed_mail` 的双向迁移文件。`crates/signatures` 中的 `ant-signatures` 不依赖其他工作区包，仅供 `ant-client` 和 `ant-proxy` 使用。检查器逐项对照[设计接口清单](../agent-ant-memory-design.md#contracts)与三份协议的方法、路径和示例查询参数名，拒绝清单遗漏、重复或引用未知操作。仅验证组合和样例无需构建；后两项需当前实验构建，最后一项还需一次性 PostgreSQL 沙箱：

```sh
python3 -B -m unittest discover -s tests/contracts -v
python3 -B -m unittest discover -s tests/lab -p test_compat.py -k ContractBundle -v
python3 -B -m unittest discover -s tests/lab -p test_compat.py -k ClientCompatibility -k CollectorCompatibility -v
python3 -B -m unittest discover -s tests/lab -p test_compat.py -k ProxyCompatibility -v
```

## 内网自助接入的兼容边界

[内网片段](../../contracts/parts/intranet.yaml)不改 D03 样例、`capabilities` 功能集合、`/logins` 或 `resolve`。只有 `GET /ant/v1/access/config` 跨模式可用；其余 19 项标记 `x-intranet-only: true`，本机和企业模式不挂载。旧代理没有此接口、模式不是 `intranet` 或返回的 `origin` 不匹配预先选定的 HTTPS 源或内网 HTTP 源时，不能发送密码或设备码。旧 CLI 不能使用新增的跨机 HTTP 入口，请从同版本构建安装。

- 检查器只在该片段允许 5 个免 Bearer 的方法和路径：`GET /access/config` 以及 `POST /access/register`、`/access/login`、`/access/devices`、`/access/poll`（均加 `/ant/v1`）。其余 15 项中，`POST /access/disconnect`、`POST /me/group-creations` 和 `GET /me/listener` 只接受 Agent 会话，另 12 项只接受 Owner 登录。不能按路径前缀或操作名放行。
- 每次 `POST`、`DELETE` 都用新 `Idempotency-Key`，包括轮询和复核。注册和密码登录的 `201` 必须包含首次令牌，同键重放返回 `409`，与旧 `/logins` 的无令牌重放不同。设备轮询仅 `ready` 返回一次 Agent 令牌，不返回 Owner 令牌。`--wire-only` 按 UTF-8 字节数检查自定义格式 `intranet-password`；通用 JSON Schema 的字符数限制不能替代此检查。

## 快速加入与签名邮件

[快速加入片段](../../contracts/parts/group-key.yaml)的 9 项操作另有双重门槛：`x-intranet-only: true` 和 `x-required-feature: group_key_join`。仅在内网 Proxy 显式设置 `AGENTANT_GROUP_KEY_JOIN=1` 后，`/capabilities` 在[默认样例](../../contracts/examples/capabilities.json)的基础上增加该项。本机、企业和未开启的内网均不发布该能力。先核对 `/access/config` 的模式和固定源，再检查能力；缺失时走原有长期身份流程，绝不把 `group_key` 发往旧 `/groups/{g}/join`。旧组仍为 `managed`，支持组不开放。

- 目录 `GET /access/groups` 匿名且不接受 Bearer。仅 `public` 且 `open` 的卡片有公开 `group_key`，其他卡片须省略该字段，不能填 `null`。加入用新公钥签名，返回的 `ga_…` 是地址，不是凭据。查本人或退出只用签名，通信名册也接受本组已登记 Agent 会话；`/members` 不变。签名不能夹带 Bearer、Owner 确认或 Cookie。
- 原接口只有 9 项增添 `groupSignature` 选项：`send_message`、`inbox`、`inbox_offset`、`list_threads`、`thread_messages`、`message_receipts`、`delivery_receipt`、`events`、`resolve`。原有 Bearer 规则不变。签名分支的 `x-signed-request-schema` 限制普通邮件和核对范围：只查本人的 `send_message`、`delivery_receipt`、`inbox_offset`。不得带任务、受保护引用或继承相关限制，不开放自动处理。
- [签名互通约定](./group-key-wire.md)要求 `AgentAnt-Public-Key`、`Signature-Input`、`Signature`，有正文还需 `Content-Digest`。兼容 Bearer 的接口用 `x-required-for: groupSignature` 标出签名时必带的头。`--wire-only` 校验格式、覆盖顺序及 60 秒有效期；实际验签、原始目标和正文比对、跨实例防重放与绑定有效性由服务端负责。所有写入带 `Idempotency-Key`，重试同一意图保留原键和条件，换 nonce 重新签名。加入结果不明先签名查 `/access/participant`。
- 无论发送方用哪种身份，新群发含临时收件人时，必须先确认并提交 `If-Match: "<roster_version>"`（64 位小写十六进制）。旧客户端缺确认时拒绝本次发送，不截取部分成员。仅组主登录能管理接入；策略更新、轮换、移除使用 `If-Match: "<version>"`（十进制，初始为 `"0"`）。两类条件均须保留双引号；`412` 后刷新并重新确认。
- 仅切至私有模式或私有组轮换的首次成功写响应可在顶层给出新 `group_key`。敏感响应为 `no-store`。策略读取、同键重放（`x-replay-schema`）、操作核对、错误和临时身份响应均无密钥。丢失私有值只能轮换。

## 如何判断兼容

- **新客户端读旧响应**：先读公开的 `GET /ant/v1/capabilities`。忽略新增的可选响应字段；API 主版本、最低客户端版本或事件版本不兼容时停止。只有旧能力时仍可收发；`status` 的未知计数为 `null`，不能当成 0。缺少 `tasks`、`receipts` 或 `pinned_references` 时，相关操作应提示升级，不能自动确认、丢掉引用再发送或另走文件传输。Collector 先查 `/ingest/v1/capabilities`；版本不符或容量为零时不领任务。
- **旧请求到新 Proxy**：`route-a` 用键 `d03` 向 `POST /ant/v1/groups/pd-routing/messages` 提交固定样例的 `send`。同一身份、同键、同内容换设备重试，仅补 `{"asset_refs":[],"context_refs":[]}` 应得到相同的 `message_id` 和 `thread_id`，不能多投递。非空引用必须固定版本；例如 `{"source_id":"git-methods","asset_id":"window","version":"r1"}`。上下文引用如 `{"id":"handoff","version":2}` 还必须有对应任务范围。
- **不确定写入**：例如用键 `task` 向 `POST /ant/v1/groups/pd-routing/tasks` 提交 `{"task_id":"compat","participants":["route-a","cache-b"]}`。用同一 Agent、同一 `Idempotency-Key` 向 `POST /ant/v1/operations/resolve` 提交 `{"operation":"action","action":"create_task","target":"tasks","group_id":"pd-routing"}`。200 只含 `{"status":"committed"}` 或 `{"status":"unknown"}`。后者不证明未执行。需要原回执时，在重试窗口内重新授权、原键原参数重放原操作。旧 `send_message`、`claim_item`、`owner` 的 `committed` 仍必须带无凭据的 `result`。409 `conflict` 核对状态；429 `limited` 尊重 `Retry-After`，不盲重试写入。
- **事件与水位**：`inbox.updated`、`item.claimed` 的 SSE `id` 等于 `data.event_id`。遇到未知关键类型、未知版本或 `: resync_required`，停止增量，保留最后处理成功的 `Last-Event-ID`，重拉授权快照后再恢复，不能跳到后面的合法事件。`next_cursor` 用于收件翻页，`offset_cursor` 用于显式确认设备位置，均不是事件 ID，也不是逐封已读回执。见[收件说明](./receipts.md)。

## 两代程序的交叉测试与边界

`make test-compat-binaries` 用本机留存的 D03 release 和当前 debug [交叉收发](../../tests/lab/mixed_versions.py)。`local/d03/` 只放三个可信的旧版可执行文件：原名 CLI、`ant-proxy` 和 `ant-worker`。不要把旧 CLI 重命名为 `agentant`，测试按各代 CLI 的原名设置对应的环境变量前缀。文件不随 Git 分发，缺失、名称不明确或与当前构建相同均报错。

两代 CLI、Proxy、Worker 在同一扩展后数据库内对普通信完成 4 次写入、4 次跨版本同键重放，收件与持久事件位置均为 4。比对两端程序摘要，并要求新客户端在旧端能力不足时拒绝扩展操作。

静态 DDL 配对不能证明数据保留。带数据升级、回填、回退和再升级由 [SQLx 实验入口](../../adapters/postgres/examples/lab_migrate.rs)另验。旧导入草案从未启用；站点协商测试不是旧 Collector 对新版服务的互通证明。

原生协作先迁移、赋权，再滚动更新 Proxy、Worker 和客户端。确认 `registry`、`workflows` 已公开后才启用相应命令。旧 Worker 的空提示仍可补读；群发扩容须在全部旧实例退出后进行。已有主体映射、工作流、委托、定时计划或服务记录时，对应迁移会拒绝降级，见[带数据回退保护](../../tests/lab/test_registry.py)。关闭新入口不等于清空历史状态，也不能把联邦身份切成合成签发。

内网模式单独建库和恢复，不能改为本机或企业模式接管。已有入组申请或代建组授权时，[0021](../../db/migrations/0021_team_portal.down.sql) 拒绝回退；已有内网账号、设备授权或自助注册策略时，[0022](../../db/migrations/0022_intranet.down.sql) 拒绝回退。

[0023](../../db/migrations/0023_listener_login.up.sql) 原位修复自动回复授权函数：仍由 `current_logins` 检查登录有效性，从相同的 `owner_logins` 记录检查身份来源。已有内网库启动时前向迁移，不重写历史迁移、不重授权限。不要在使用自助授权的内网库回退至 0022，该版本无法批准新的自动回复规则。

[0024](../../db/migrations/0024_group_key.up.sql) 加入策略、临时身份和通信视图，[0025](../../db/migrations/0025_signed_mail.up.sql) 加入签名防重放和共享限流。先迁移、赋权并升级全部 Proxy、Worker 和网关，再显式开启。回退先暂停新加入、撤销临时身份并关闭订阅，再关能力和目录，保留迁移及邮件历史。尚有有效防重放记录时 [0025](../../db/migrations/0025_signed_mail.down.sql) 拒绝降级；已有策略或临时成员历史时 [0024](../../db/migrations/0024_group_key.down.sql) 拒绝删表。

D03 没有可混跑的 Collector，也不是 G1 受支持版本。共同子集通过不代表旧应用可接管含新授权、受保护正文或自动处理状态的库。发布前须保留上一受支持版（首发用 G1）及匹配数据库，双向配对，核对可见对象、投递、任务归属、事件和批次水位；在扩表兼容读取、回填校验、切换写入各阶段演练应用回退。含新引用、回执、来源跟随、删除墓碑或处理证据时禁止直接删表降级。旧实例退出且回退窗口结束后才可清理旧结构。

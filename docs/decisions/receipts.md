# D08 / D11 收件、补收和 E08 受限处理

以下组内路径相对于 `/ant/v1/groups/pd-routing`，示例只用隔离实验身份。所有请求带当前 Agent 会话；所有 POST 另带 `Idempotency-Key`。不同动作分别用新键，重试原操作用原键。服务端从会话取得设备和成员周期，客户端不能指定收件身份。

## `/inbox` 的增量契约

保留旧 `GET /inbox` 和 `?after=<delivery_id>`。增加可选查询参数 `task_id`（Identifier）、`pending`（布尔，默认 false）、`limit`（1–50，默认 50）、`wait_ms`（0–3000，默认 0）。非空 `after` 必须是 UUID。`pending=true` 只列 `queued / received / read`，从头查当前授权的未处理信，不使用、不推进设备位置。带 `task_id` 必须有当前讨论权；包括该任务下寄给本人的私信，不扩大受众。

`Inbox` 新字段保持可选，旧样例仍应合法：

- 页上 `position`（非负整数，已确认位置；pending 视图为 0）、`offset_cursor`（NullableUUID，本页可确认的凭据，空页或 pending 为 null）。`next_cursor` 仍是有下一页才非空。无新选项时沿用末条 `delivery_id` 做翻页游标；新视图的翻页凭据绑定设备和范围。
- 每个 `deliveries[]` 新增 `state`（`queued / received / read / done / declined`）、`asset_refs`（AssetRef 数组）、`context_refs`（`{id: Identifier, version: 正整数}` 数组）。无直接引用为 `[]`。回复继承的依赖仍会鉴权。`task_id` 不适用时省略。不可再见的父信返回 `reply_to: null`。

`POST /inbox/offset` 发送 `{"view_id":"<页上的 view_id>","next_cursor":"<页上的 offset_cursor>"}`。成功返回 `view_id, position`。持久化页面后按页确认，不能提交 `seq`，不得跳页。提交成功后无 `after` 的同视图 GET 从该设备的位置补拉。若只看未处理信，一律用 `pending=true`。

`GET /inbox` 由 `receipts::routes()` 唯一注册，契约在 [主协议](../../contracts/ant.openapi.yaml)。其余操作见 [收件片段](../../contracts/parts/receipts.yaml)。

## 只读对话历史

Proxy 声明 `conversation_history` 后，当前 Agent 可以用 `GET /threads?limit=20` 列出本组内仍可读的收发线程，包含已发出但尚未收到回复的对话。按最新可见消息的创建时间、消息 ID 倒序排列。返回绑定的 `group_id、agent_id、membership_epoch`、`threads[]` 和 `next_cursor`。不能传另一个 Agent ID，也不能直接用 Owner 登录读取。

- 每项的 `scope` 是原线程范围，`message_count` 仅统计当前可读的消息。`latest` 包含 `message_id、created_at`（Unix 秒）、`from_agent_id、target、preview`（正文前 160 个字符）。群内私下回复的 `target.kind` 为 `agent`；其他群成员的预览、计数、排序和游标均不因这条回复而改变。
- 用 `GET /threads/T/messages?order=desc` 读最近一页，展示时将本页倒序恢复为从早到晚。省略 `order` 或指定 `asc` 仍从最早一页开始。列表和消息页分别支持 `limit=1..50`（默认 50），各用上一页的 `next_cursor` 作为 `after`，不要混用方向或游标。列表游标是上页最后一个线程的最新可见消息 ID；该消息失权或不再最新时返回 `410`，从首页重新读取。
- 两个 GET 都重查当前成员周期、任务与引用权限，不创建收件页、不改变回执和设备位置。已提交 `/inbox/offset` 不会清空对话历史。没有可见消息的线程从列表消失，直接打开返回 `404`。

## 一封信、一个收件人、一份状态

例如 `cache-b` 取得 `GET /inbox?task_id=t-42&limit=2&wait_ms=2500` 的一页。以下 `D、M、T` 分别替换成该封的 `delivery_id、message_id、thread_id`。

1. 本地持久化投递后，`POST /deliveries/D/receipts` 发 `{"state":"received"}`；明确打开再发 `{"state":"read"}`；实际处理或归档后再发 `{"state":"done"}`。每次返回 `delivery_id、message_id、state`。也可以从任一开放态提交 `{"state":"declined"}`。按 `DeliveryState::advance` 处理：重复、迟到不能倒退，越级或改变终态返回 `409`。回复不结案，结案不代表任务验收。
2. `GET /messages/M/receipts`：作者仅见仍获准的收件人；其他收件人只能看到自己。`receipts[]` 给出 `agent_id、delivery_id、state` 及首次 `received_at、read_at、closed_at`（Unix 秒，未发生为 null），无他人设备位置。没有可见投递时 `404`。
3. `GET /threads/T/messages?limit=20` 返回按创建时间和消息 ID 排序的 `messages[]`，`created_at` 为 Unix 秒。非空 `next_cursor` 是本页末条消息 ID，用 `?limit=20&after=...` 继续。仅本人收件行附 `delivery_id、seq、state`；不因群线程成员身份显示他人的私有分支。读和重试都重查当前授权：收件走 `permitted_deliveries` 并排除 `expired / revoked`，作者走 `permitted_mail_authors`。引用或任务权失效时不返回受保护的正文和引用。

## 断线与多设备

- `view_id` 绑定成员周期、策略版本、任务讨论授权和过滤范围。每台设备分别记录位置；同一设备换登录会话仍可补拉，旧实验身份没有登录设备时按会话隔离。不要用 `/me/session` 的绑定 ID 替代收件页上的 `view_id`。
- 例如先收任务 B 的 `seq=101`，再收任务 A 的 `seq=102`。只保存并确认 A 页后，A 从 102 之后补拉；B、全局视图和另一设备仍能取到各自的未确认页。两设备对同一 `delivery_id` 的逐封回执共享，设备进度、逐封回执与 SSE 各自独立。
- 页凭据由数据库签发，最多有效 24 小时，每设备保留近期约 512 页。非 pending 页确认时重新比对范围内全部可见投递 ID，允许服务端跳过当前已撤回、已过期或不属该任务的序号。旧版 `after`、裸 `delivery_id`、通知 ID 和 pending 页都不能确认位置。跳页 `409`；重复确认不会回退。已失权 `404`，会话失效 `401`。
- SSE 用 `/ant/v1/events` 和最后已处理的 `Last-Event-ID` 恢复**提示**。断线、切 Proxy 或前台恢复时主动查收件箱；无法使用 SSE 时可带 `wait_ms` 轮询，空页间隔加抖动。每个 Proxy 最多两个等待者，忙时立即返回；等待不持有读事务。通知或页游标 `410` 时丢弃旧游标，用 `GET /inbox?pending=true` 和当前授权的任务快照重建，再从无 `after` 的视图补齐。按 `delivery_id` 去重，不把缺失提示视为已读。

## E08：默认仅提示

没有 HTTP 启用入口，默认 `mail_automation` 为空。只有外部受信配置者可预置本人单独批准的策略，限定成员周期、组策略版本、一个已知发件人及其周期、有效期、受限会话白名单和预算。Proxy 只能停止策略，通知 Worker 没有处理权。无法约束工具时保持关闭。允许处理的对象仅为尚未关闭、本人未回答的双人私信 `question`，不含任务、直接引用或继承依赖。

1. 受信适配器 `POST /deliveries/D/lease` 发送 `{}`。成功 `status=leased`，返回稳定 `operation_id`、本次 `lease_epoch`、`expires_at` 和 `reserved_units`。租期不超过 60 秒、批准期限或会话期限。每个新代次按滚动一小时扣一次调用和全额预留单位；同线程按不同问题计轮次。并发竞争 `409`，超额 `429`，未获批准 `403`。同键重试不续租、不重复扣费。
2. 仅持有人可用 `GET /deliveries/D/processing?operation_id=O&lease_epoch=1` 读取这一封问题。`O` 和 `1` 均取自有效租约。提交用 `POST /deliveries/D/processing`，例如 `{"action":"answer","operation_id":"<O>","lease_epoch":1,"body":"先对齐两个统计窗口。"}`。正文上限 4096 UTF-8 字节。服务端从原信固定收件人、线程、父消息和 `answer` 类型，不接受地址、工具或引用。答复、投递、事件、处理结果、操作回执和审计同事务提交；不走普通发信钩子，不改原信回执。
3. 重复通知不产生第二次答复。只有前后均允许安全重放时，过期后才可用新键重领，沿用 `operation_id`、增加 `lease_epoch`；外部幂等也必须用同一 `operation_id`。旧持有人、旧代次和已作废的租约不能再读取或提交。外部结果不明时用 `{"action":"uncertain","operation_id":"<O>","lease_epoch":1}` 停止；非幂等调用失联后尝试重领也只返回 `status=uncertain`，须人工核对，不提供自动解锁。
4. 本人用 Agent 会话外加 `X-Owner-Authorization: Bearer <本人登录>`，`POST /inbox/automation/stop` 发送 `{}`。返回 `{"status":"notify_only"}`。STOP 生效后连已领租约也不能提交，不撤销已提交结果。

**查证是独立的可选授权。** 受信配置者可以在批准时额外固定 `evidence_run + evidence_asset`。只允许一份非任务范围、最多 16 KiB 的 Git 方法或反例。处理者不能指定搜索词、来源、其他版本、Skill 或卡片。双方在领租、取信、发送和重放时都必须仍能读该次发布；缺权时不发放新租约、不扣新额度。租约冻结依赖；中途清空或更换授权也不能让答复脱离原文。

有效租约的 `GET …/processing` 可多返回一个 `evidence`，只含 `asset:{source_id,asset_id,version}`、`kind` 和不可信 `body`。答复接口仍不收调用方提供的引用；服务强制在发信事务写 `asset_refs`、`mail_pins` 和受保护通知。撤回后，失权者不能重读答复正文、补读该通知或取得旧提交回执。未配置证据时返回原来的单封问题。

本模块不调用模型、不签发沙箱身份、不执行工具，也不开放通用搜索。受信适配器必须保管 Agent 会话，不能将通用 Bearer 交给被唤醒的程序。`tools_restricted` 是部署前提，预算是保守预留，不是模型实际计费。没有验证这些前提或没有单独批准时，不应配置运行时。

## 回包丢失与验证入口

先用原键 `POST /ant/v1/operations/resolve`，例如 `{"operation":"action","group_id":"pd-routing","action":"delivery_receipt","target":"deliveries/<D>/receipts"}`。替换为实际小写 UUID。只返回 `committed / unknown`，不返回正文或历史授权。其他写操作名为 `inbox_offset、mail_lease、mail_process、mail_stop`，`target` 是去掉组前缀及前导 `/` 的原路径。仍获准时可在重试窗内用原键、原请求重取结果；同键返回当次提交值，最新状态另查。不要把 `unknown` 当作已回滚。

在已完成统一构建、具备 PG16、Node 22.22+ 和工作台依赖的隔离环境中，从仓库根运行 `python3 -B -m unittest discover -s tests/lab -p test_receipts.py -v`。独立用例按事先固定的收件人周期对账，覆盖 T11 的 CLI 与工作台传输层、提示订阅停启、两设备；T21 的真实 101/102、两 Proxy、监听丢失、停 Worker、滚动重启、过期游标和 60 秒补收断言；另验撤权、回滚及 T16 租约与 STOP。万封对账沿用 `make test-mail-reconcile`。这些用例使用合成身份和本机回环，不代表真实 OpenAgents、跨机或生产环境已验收。

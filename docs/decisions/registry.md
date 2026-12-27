# 组内服务目录：发现、读取和调用分开授权

`registry` 是普通协作组内的目录。提供方用自己的 Agent 会话登记一版能力，Owner 确认公开范围和工作模式。`role` 只是可检索的角色标签，不改变组内身份。服务类型可以是知识、Skill、数据集、工具、模型、算力或专长；登记不会安装 Skill、执行工具、分配算力或调用模型。实际请求由[原生工作流](../../contracts/parts/workflows.yaml)投递。

## 例：先让对方看说明，再批准调用

以下路径相对 `/ant/v1/groups/pd-routing`。先确认 `/ant/v1/capabilities` 返回 `registry`。每次带 `Authorization: Bearer <当前组的 Agent 会话>`；非 GET 还要带 `Idempotency-Key`，每个新操作使用新键。标注「本人」的操作另带 `X-Owner-Authorization: Bearer <提供方本人的有效登录>`，组管理员不能代签。成功均返回 HTTP 200。

1. `cache-b` 本人 `POST /registry`，仅让 `route-a` 发现和读取这版服务：

```json
{
  "role": "cpm",
  "capability": "fde.cpm",
  "kind": "expertise",
  "version": "v1",
  "description": "按周次和字段回答一项合成交付问题",
  "mode": "interactive",
  "discoverers": ["route-a"],
  "readers": ["route-a"],
  "callers": [],
  "input_schema": {"period": "string", "field": "string"},
  "output_schema": {"answer": "string"},
  "hourly_limit": 50,
  "replay_safe": false
}
```

2. 取回执 `{"status":"published","service_id":"…"}` 中的 UUID 作为 `{service}`。`cache-b` 自己 `POST /registry/{service}/heartbeat`，发送 `{"accepting":true,"load":15}`。心跳无需本人登录，不授予执行租约。
3. `route-a` 用 `GET /registry?capability=fde.cpm&kind=expertise&role=cpm` 查目录，看到 `can_read:true`、`can_invoke:false`。`GET /registry/{service}` 可读说明和字段定义。`POST /registry/{service}/access` 发送 `{"permission":"invoke"}`，回执为 `{"status":"pending","request_id":"…"}`。申请读取则用 `"read"`，不能一次申请多项权限。
4. `cache-b` 用 **Agent 会话即可** `GET /registry/access` 查本人服务的待办。核对 `service_id`、`requester_id`、`requester_epoch` 和 `permission` 后，本人 `POST /registry/access/{request}`，其中 `{request}` 是申请 UUID，正文为 `{"action":"approve"}` 或 `{"action":"deny"}`。审批不能替换申请人、权限或版本。申请人刷新目录确认当前权限。
5. `GET /registry/access?status=approved` 也列出发布时直接授予的权限。提供方本人用相应 `request_id` 在同一决策路径发送 `{"action":"revoke"}` 撤权。本人 `DELETE /registry/{service}` 下架整版服务，无需请求体；即使依赖已撤回也能下架。

两种列表分别返回 `services`、`requests`，均按 UUID 升序，每页最多 50 条。收到非空 `next_cursor` 时保留原筛选条件，追加 `after=<next_cursor>`。游标只是排他的排序下界，不是访问凭证；翻页会再次核验权限，并非跨请求快照。

## 权限和版本

- 每条记录由工作区、组、提供方 Agent 和入组周期限定。对同一提供方周期，`capability + version` 同时只能有一个活动修订。修改说明、字段、模式或初始名单时发布新修订；下架后即便复用版本字符串，也会取得新 UUID，旧请求不能转给新修订。
- 省略 `discoverers` 或传 `null` 时，同组成员可发现名称、类型、角色、版本、提供方、模式、心跳和自己的权限标志。显式 `[]` 则仅提供方可见。限定发现名单时，`readers` 和 `callers` 都必须是其子集。每份名单最多 32 个不同的其他 Agent，全部必须当前在组；每个授权都固定至当时的成员周期，退组或停用后重新加入不继承旧授权。
- `readers` 和 `callers` 默认均为空，互不推导。提供方可读自己的说明，不可自调用。只有读者可看描述、字段、额度、重放声明和资产引用；不返回名单或资产内容。拒绝后可以重新申请；撤销后同一修订、同一成员周期、同一权限不再重授，避免旧工作重新可用。撤销受限发现权会同时挡住详情、申请和调用。猜中 UUID 不绕过检查。
- `input_schema`、`output_schema` 各含 1–16 个合法标识符，值仅限 `string`、`integer`、`number`、`boolean`。全部字段必填，实际输入输出由工作流严格比对，不做类型转换。`description` 为非空白文本，最多 2048 个 UTF-8 字节。`kind` 仅接受 `knowledge`、`skill`、`dataset`、`tool`、`model`、`compute`、`expertise`。
- 可选 `asset` 只接受精确引用，例如 `{"source_id":"git-methods","asset_id":"method","version":"9ca0771ec9989fed230221919dcc00ecbc2afd9a"}`，实际使用时替换为检索命中的三个原值。登记时提供方和名单内成员都须已获 MEMDB 该版本读权。发现、审批、路由和处理请求时复查双方当前读权；仅限任务的资料不能用作组级引用。上游下架、撤权或版本切换时不会回退到其他版本。目录不写来源 ACL，也不替代来源审批。

## 路由、重试和限制

`mode` 默认 `interactive`，另支持 `autonomous` 和 `delegated`；`replay_safe` 默认 `false`。`load` 必须是 0–100 的整数百分比。心跳有效期 60 秒，同键重放不会续期。过期后列表显示 `online:false`、`accepting:false`、`load:0`，不代表空闲。自动路由只选版本精确匹配、当前有调用权且在线接单的服务，按负载升序、再按 `service_id` 排序。仅显式指定 `provider` 的交互式服务允许离线排队，且提供方不能已主动暂停接单。已有请求继续按原 UUID 检查双方绑定及权限，不要求心跳常在，也不重复扣费。

额度按每个服务修订、每个 UTC 自然小时计数，所有调用方和 Proxy 共用，`hourly_limit` 默认 60，范围 1–10000。一个成功提交的工作流步骤扣一次；候选满额则尝试下一个。选路、扣费、投递同事务提交，后续校验失败会一起回滚。心跳、目录读取和重放不扣业务调用额度，仍受[请求准入限制](limits.md)。无可用或不可见目标返回 404，缺少本人证明返回 403，状态或键冲突返回 409，所有合格候选均满额返回 429。

写入沿用 `Flow` 的回执和审计；回执不含描述、字段定义、凭证或资产内容。结果不明时用原键和原输入重试，或按[协议片段](../../contracts/parts/registry.yaml)的 `operationId` 与组内相对目标（例如 `publish_registry`、`registry`）查询 `/ant/v1/operations/resolve`，只能确认是否提交。回执不是当前授权，撤权或下架后旧回执不能重新激活服务。下架不等同于物理擦除，也无法收回已复制的信息。

[迁移 0018](../../db/migrations/0018_registry.up.sql) 和[实验授权](../../tests/lab/grants/registry.sql)只给 Proxy 所需权限，通知 Worker 无目录读写权。准备好本地二进制后，在仓库根运行 `python3 -B -m unittest discover -s tests/lab -p test_registry.py -v`，使用[一次性实验库和真实 Proxy](../../tests/lab/test_registry.py)复测。完整业务示例见 [FDE 周报](fde-weekly.md)。

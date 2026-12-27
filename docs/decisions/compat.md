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

协作 API 应使用 `spec("ant")` 或以上导出文件。`contracts/ant.openapi.yaml` 仅含原 22 个操作和公共组件。检查器合入 `contracts/parts/*.yaml` 的全部路径与组件，拒绝覆盖、同形路径、重复操作、缺失片段、外部或悬空引用；导出文件只含文档内引用。导入 API 使用独立回环监听和站点 Bearer。模型转发协议单独导出；其默认开关仍为关。`model_controls` 不代表可以调用模型。

`make contracts` 还检查 Cargo 依赖边界、版本锁和 `0001_collaboration` 至 `0020_federation` 的双向迁移文件。它逐项对照[设计接口清单](../agent-ant-memory-design.md#contracts)与三份协议的方法、路径和示例查询参数名，拒绝清单遗漏、重复或引用未知操作。仅验证组合和样例无需构建；后两项需当前实验构建，最后一项还需一次性 PostgreSQL 沙箱：

```sh
python3 -B -m unittest discover -s tests/lab -p test_compat.py -k ContractBundle -v
python3 -B -m unittest discover -s tests/lab -p test_compat.py -k ClientCompatibility -k CollectorCompatibility -v
python3 -B -m unittest discover -s tests/lab -p test_compat.py -k ProxyCompatibility -v
```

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

D03 没有可混跑的 Collector，也不是 G1 受支持版本。共同子集通过不代表旧应用可接管含新授权、受保护正文或自动处理状态的库。发布前须保留上一受支持版（首发用 G1）及匹配数据库，双向配对，核对可见对象、投递、任务归属、事件和批次水位；在扩表兼容读取、回填校验、切换写入各阶段演练应用回退。含新引用、回执、来源跟随、删除墓碑或处理证据时禁止直接删表降级。旧实例退出且回退窗口结束后才可清理旧结构。

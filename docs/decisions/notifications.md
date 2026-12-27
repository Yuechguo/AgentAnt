# 阶段 1A · D30：多实例通知与恢复

**版本说明**：以下保留 D30 初版决策和实测。自 `0017_notifications` 起，普通消息改为[按成员周期定向唤醒](./targeted-notifications.md)，空提示仍用于撤权、恢复和旧版兼容。每实例 128 条订阅为默认值，不再是固定上限。

**决定：用 PostgreSQL 保存顺序和重放位置，空通知只唤醒 Proxy。** 复用 [0001](../../db/migrations/0001_collaboration.up.sql) 的 `inbox_heads` 和 `event_outbox`，不新增表、消息队列、业务入口或共享消费游标。范围为隔离原型的事件分发，对应[设计 §7.6](../agent-ant-memory-design.md#event-stream) 和 §11.4。

## 提交和提示

- 业务事务锁定 `(workspace, group, agent, membership_epoch)` 对应的计数行，分配 `last_position`，同事务写事件。该周期内按 `position` 补读，不能按 UUID、创建时间或 Worker 领取顺序推算。`event_id` 是可跨实例重放的稳定 UUID，不是 `delivery_id`、收件视图游标或已读回执。
- [Worker](../../apps/worker/src/main.rs) 每 250 ms 由独立事务 `FOR UPDATE SKIP LOCKED` 领取至多 128 个未提示的事件 ID。`ant_worker` 无权读收件人、组、正文和会话。它也不负责执行消息中的动作。
- [PostgreSQL 通知适配器](../../adapters/postgres/src/signals.rs) 在实际发布路径调用 `NotificationSink` v1。同步 `notify` 只接收本批稳定 ID，按 ID 去重；`Call` 的范围是内部 `event_outbox`，主体为 `ant_worker`，端口的接收方固定为代理监听通道 `ant_wakeup`。这不是用户授权，最小权限由数据库角色执行。检查 `Notify` 能力、截止时间和取消状态，不把业务收件人引入 Worker。
- 只对端口接受的 ID 更新 `hinted_at`，核对行数，再执行一次空载荷 `pg_notify`。两者一起提交或一起回滚；发送失败、取消或重启都无需重新执行业务。提交结果不明时仍以表内状态为准。提示成功不删除事件，也不说明有任何人已收到。
- 人员或会话撤销不走业务投递。Proxy 先持久化撤销和审计，再用至多 250 ms 尝试唤醒各实例做权限复核。这个提示没有待确认的投递，失败时依靠定期复核，不能因此回滚撤销。

## 每个实例如何恢复

1. 每个 Proxy 一个 `LISTEN` 连接和一个可合并的本地 `watch` 信号。监听成功后立即唤醒，断开后间隔 1 秒重新安装监听，再唤醒所有本地订阅。通知内容不参与选人、排序或游标计算。
2. [SSE](../../apps/proxy/src/http/sse.rs) 先订阅、再查首屏；发送 HTTP 200 前验证会话及 `Last-Event-ID`。每页走 `db.events`，按当前授权和成员周期独立查询。非空页继续补到空页，不等下一次通知；空页等待本地信号，最长 2 秒再查，故 Worker 暂停、监听失效和静默撤权也能处理。
3. 事件只带 `event_id`、`type`、`schema_version`、`position`。断线只用客户端最后处理成功的 UUID 重连，未消费的缓冲不算已收。过期、跨范围的游标或不能解释的事件返回 `410 resync_required`；流已开始时尽力发 `: resync_required` 注释和带抖动的 `retry`，随后结束。控制帧不带 `data` 和 `id`，不会推进进度。权限失效则停止发送，重连须重新鉴权。
4. 客户端遇到 `410` 先按当前授权重建收件状态，不能跳过未知事件，必要时升级。流内的 `: resync_required` 也触发同样处理：[Rust 客户端](../../crates/client/src/events.rs) 返回 `ResyncRequired`，CLI 退出码 4；[控制台](../../apps/console/src/api.ts) 清除旧事件位置并刷新收件箱。正常 `: draining` 不清除位置。按任务的 `pending`、设备视图与交接快照不是 D30 的交付。

## 有界缓冲与滚动退出

- 每实例最多 128 个 SSE 订阅，满时返回带 `Retry-After` 的 `503`。短读最多并行 3 个，与单个监听合计最多占用 8 槽池中的 4 槽；等待唤醒或等待下游时不持有事务。
- 每连接队列最多 **128 条、256 KiB，先到为准**。按完整 SSE 帧的 UTF-8 字节数计费，出队返还额度。单次数据库读取最多 50 条，预留半个队列容纳下一页；不能及时腾出空间时停止预取。1 秒仍无空间则丢弃未发送的本地缓存，单独通知流结束并要求重连。控制帧也写不出时再给 1 秒，随后关闭阻塞的 TCP 连接。该实现针对 Linux 回环 HTTP/1，每个 TCP 连接保留一个可用于关断的描述符；队列预算不含内核和 HTTP 传输缓冲。
- `SIGINT` / `SIGTERM`：Proxy 停止接入，唤醒订阅做最后一轮授权补读、排出队列，尽力发无 ID 的 `: draining` 和 `retry`。整个进程最多等 4 秒，超时由另一实例或重启后的实例继续重放。Worker 停止新批次，最多等 2 秒。回退时可先停 Worker，仅依赖持久补读；无需倒退业务数据。

## 复测与边界

在仓库根目录按[开发手册](../development.md) 准备 Rust、Python 和 PG16，使用同一 `CARGO_TARGET_DIR` 串行构建和运行：

```bash
cargo test --locked -p ant-postgres -p ant-proxy -p ant-worker --lib --bins
cargo build --locked -p ant-postgres -p ant-proxy -p ant-worker --bins --example lab_migrate
python3 -m unittest discover -s tests/lab -p test_notifications.py -v
python3 -m unittest discover -s tests/lab -p test_service.py -v
```

`make test-1a` 和 `make test-integration` 也会发现[进程测试](../../tests/lab/test_notifications.py)。只对一次性本机 PG16 和真实 Proxy、Worker 进程注入故障：双端持续在线、实际断开监听、丢提示、暂停和强制重启 Worker、发布失败回滚、并发领取、跨页乱序写入、切换实例、游标过期、未知版本、满额和慢读、两种退出信号。慢读端在握手前限制 TCP 分段和接收窗口，以实际阻塞写出。合法 v1 元数据很小，字节上限的精确边界另由队列单测验证。

本地轮次 `D30-20261225T111958Z`（Linux、Rust 1.101.0、PG 16.16）：3 项 Rust 单测、6 项 D30 进程测试和 15 项 `test_service` 回归通过；三个包的全目标 Clippy（`--no-deps -D warnings`）和改动模块的格式检查通过。首轮仅限制接收窗口，12 秒时发送队列约 2.1 MB，未填满内核的 4 MiB 缓冲；调整慢读客户端的握手参数后复跑通过，未改变服务端上限。

这覆盖 T21 的分发与恢复子集和 T22 的通知适配器，不等于两个任务视图交错、跨机负载、全局额度、跨版本升级或数据库主备切换验收。未在此引入留存清理策略；过期游标由测试删除旧重放记录模拟。

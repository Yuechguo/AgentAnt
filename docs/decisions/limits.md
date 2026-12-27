# D33 · 多副本配额与过载保护

适用于共享同一 PostgreSQL 16 写主的合成实验。**业务额度由数据库决定，短请求排队由各 Proxy 限制。** [limits.yaml](../../deploy/limits.yaml) 是可复核的容量样例，不是进程启动时读取的第二套配置。改业务限额用下述策略表；改本机并发、队列或超时需同步调整[中间件](../../apps/proxy/src/http/limits.rs)和样例。

## 哪些请求共用额度

- `mail`：收发、回执、任务、Context 等，单进程 4 个执行位、96 个等待位，最多等 500 ms。默认全组每秒补 2,000 个请求、最多攒 4,000 个、同时在途 12 个；每个 Agent 分别为 1,000、2,000、8。一次群发算一个请求，原有正文和收件人数上限仍生效。数值为 T03 留出突发空间，不是实测吞吐。
- `knowledge`：来源、检索、资料、个人记忆、审阅及模型设置等，1 个执行位、8 个等待位，最多等 150 ms，handler 最长 4 秒。`control`：身份、操作核对、撤销、取消导入及停止自动处理等，2 个执行位、32 个等待位，最多等 500 ms。各类独立排队，外层统一 8 秒截止。
- `/ant/v1/events` 不进上述队列或扣短请求额度。每进程默认 128 条 SSE，见[定向唤醒与容量设置](targeted-notifications.md)；每连接仍限 128 帧或 256 KiB。`/capabilities`、健康检查不收费。`/ingest/v1` 使用独立进程和角色；`/model/v1` 转发不属于这里的短请求，启用时必须单独核算流式并发和连接。

[初始准入函数](../../db/migrations/0014_limits.up.sql)用会话摘要关联 `current_sessions` 和 `current_bindings`。[原生工作流迁移](../../db/migrations/0019_workflows.up.sql)将有效服务委托也计入对应组和提供方 Agent 的同一额度，个人设备离线不会重置额度。设备、路由参数、请求头声明的 Agent 都不能换桶。没有有效 Agent 绑定的 Owner 登录、签发凭证和失效会话不扣组额度，仍由原 handler 判定。准入成功不代表有业务权限，handler 仍须重验。

每类按 `(workspace, group)` 和 `(workspace, group, agent, membership_epoch)` 分别计费。数据库时钟连续补充令牌；只锁本组本类一行，锁等待上限 150 ms。两级速率和并发都通过才扣费并插入在途票据。单次 SQL 提交后即归还连接，不持锁收请求体。每次获准尝试都计费，包括重放和后续业务失败；**不**在业务事务中改限额。正常返回时按服务端请求 ID 释放票据；释放失败只告警，取消或进程退出留下的票据在 10 秒后失效，同组同类下次准入时回收。

## 一次拒绝和恢复

只在一次性实验库以管理员执行。下面给 `pd-routing` 的 `route-a` 第 1 次入组周期单设每分钟 1 次、突发 1 次、同时 1 次。全组限额仍是上限。组级覆盖在 `request_limits` 插入带具体工作区和组的完整行；两个 ID 都为 NULL 的行是默认值。`group_active=0` 可暂停这个组的对应流量。应用角色不能改策略。

```sql
INSERT INTO request_agent_limits
    (workspace_id, group_id, agent_id, membership_epoch, lane, rpm, burst, max_active)
VALUES ('lab','pd-routing','route-a',1,'mail',1,1,1);
```

1. 在新库通过 Proxy A 用甲会话 `GET /ant/v1/groups/pd-routing/inbox`，返回 `200`。马上通过 Proxy B 换甲的第二台设备，带 `Idempotency-Key: d33-demo`，`POST /ant/v1/groups/pd-routing/messages`，请求体为 `{"target":{"kind":"agent","id":"cache-b"},"type":"question","body":"请核对窗口"}`。
2. 预期 `429`，`code=limited`、`retryable=true`、`Retry-After: 1`，另有服务端请求 ID 和安全提示。不会写信、回执、审计或事件；乙仍能取信。`Retry-After` 是最短退避提示，不保证一秒后有额度。用原键向 `/ant/v1/operations/resolve` 提交 `{"operation":"send_message","group_id":"pd-routing"}` 应为 `unknown`。
3. 等一分钟补足令牌，或在实验库删除这条覆盖并按恢复后的速率补足，再用原键发送，预期 `201 accepted`。改策略不重置已有桶，也不强杀在途请求。准入数据库错误或超过 750 ms 返回 `503`；业务事务错误保留原响应。对结果不明的写入先核对，勿盲目换键重发。

## 扩容与告警

- 单 Proxy 的 8 个 SQLx 连接已包含 1 个监听、至多 3 个 SSE 短读。知识请求至多占 1 个；邮箱、授权和撤销共享余量，准入及释放复用原池。执行位不是额外的数据库连接，也不是每组独占连接。通知和导入各有独立的 8 槽池。
- 样例起步：2 个 Proxy、1 个导入、1 个通知、1 个单连接作业执行器，合计 `2×8+8+8+1=33`。仅扩至 4 个 Proxy 时为 49；全部角色达到峰值时 `4×8+2×8+2×8+8=72`，组和 Agent 的额度不乘副本数。滚动替换要把新旧实例都算进去。[实验授权脚本](../../tests/lab/grants/limits.sql)设置跨进程角色连接上限并检查 `72+8 < max_connections − superuser_reserved_connections − reserved_connections`，另留 8 个恢复连接。若还有其他业务池，应先扣除再核算。
- stderr 的 `ant_limit` 按进程、流量类最多每 5 秒告警一次。`reason` 区分组/Agent 速率或并发、队列满或等待超时、数据库错误等。`attempts`、`rejected` 是进程内累计准入尝试和拒绝数，`max_queue_ms`、`max_pool_ms` 是上次输出以来的峰值，后者只测准入取连接。安静 5 秒后下一次成功请求输出 `recovered`；同进程可用 `elapsed_ms` 差值看恢复耗时。不记录路径、身份、正文、凭证或幂等键。
- 运维可另跑样例中的 `oldest_unhinted_sql`，最老未提示事件超过 60 秒时核查通知 Worker、池等待与持久积压；这不是丢信判定。先收紧非关键流量，保留核对与撤销，勿删除未提示事件。样例未接外部告警平台。

## 复测与回退

在仓库根目录准备好[开发环境](../development.md)和最新实验构建后，运行 `python3 -m unittest discover -s tests/lab -p test_limits.py -v`。覆盖多实例抢首个令牌、加副本、改策略、双设备和新周期、慢请求体、排队拒绝、事务及释放故障、过期恢复和预算核算。另跑原有 D30、`make test-mail-reconcile`；T04/T24 的 100 会话时延及两小时混合负载需独立验证。

先迁移再切流。未安装中间件的旧实例不会计费，不能把混跑当作严格总额验证。回退前停接并排空所有使用此函数的实例，保存策略后执行配对降级；降级只移除配额表和函数，不回退已接受的业务。角色连接上限由实验授权脚本设置，不随业务迁移变更。

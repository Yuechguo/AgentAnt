# 定向唤醒与单封群发上限

本决定更新 [D30](./notifications.md) 的空通知广播和 [D03](./command-receipts.md) 的固定收件人数。消息、投递、审计和重放位置仍只以 PostgreSQL 的提交记录为准。

## 通知只触发补读

- 先部署 [0017](../../db/migrations/0017_notifications.up.sql) 和[列级授权](../../tests/lab/grants/notifications.sql)。`pending_wakeups` 只投影待提示的 `event_id` 和路由标签。按工作区、组、Agent、成员周期关联原绑定，即使已停用也不把旧事件转给新周期。标签为 `SHA-256("ant-wakeup-v1:" || 原绑定随机 UUID 的 16 字节)`。Worker 不读成员表、收件人、会话、线程或正文。
- [Worker](../../adapters/postgres/src/signals.rs) 每批锁定至多 128 个事件，核对实际标记行数，将去重排序后的 32 字节标签拼接、Base64 编码，加 `v1:` 前缀，向 `ant_wakeup` 发一次提示（最多 5,467 字节）。`hinted_at` 和 `pg_notify` 同事务提交或回滚，不代表送达。**NOTIFY 不保密，也不证明身份**：旁观者能关联同一标签和时间，不能凭标签读信。载荷不含原 UUID、游标或业务字段；不识别的非空载荷整批忽略。
- 每个 [Proxy](../../apps/proxy/src/http/sse.rs) 只有一个 `LISTEN`。先鉴权并按绑定注册本机订阅，再查首屏；同一绑定的窗口合并唤醒，各自按 `Last-Event-ID` 从持久事件重新验权、按位置补到空页。旧 Worker 的空通知、撤权提示和监听重连触发全量复核；旧 Proxy 收到新提示仍按广播处理。空闲流每 2 秒兜底补读。失权停流，过期或不可见游标按 `410` / `resync_required` 重建当前授权快照。

## 容量由运维显式设置

- `AGENTANT_SSE_MAX_STREAMS` 每实例默认 128，可设 1–1,024。满额返回带 `Retry-After` 的 `503`。首屏和补读合计最多并行 3 次，连接池仍为 8；每流仍限 128 帧及 256 KiB。扩容前核对文件描述符、传输缓冲、周期补读和排空时间。
- `AGENTANT_MAIL_MAX_RECIPIENTS` 每封组信或任务信默认 100 个收件人，不计发件人，可设 1–1,024。超限整封拒绝，不拆批、不截断；线程受众冻结、讨论授权、引用权限、锁顺序和行数核对不变。下调后仍能按原受众重新鉴权、查回执和幂等重放；续写按新上限检查。大群发仍是一次业务事务，会增加锁持有时间和通知积压。

两项配置越界或格式错误均回到默认值，修改后重启 Proxy。先升级所有读写实例再提高群发上限；老版本无法完整读取超出 100 人的回执。一次性 PG16 用例见[通知](../../tests/lab/test_notifications.py)和[群发](../../tests/lab/test_mail.py)，覆盖 256 条流与 256 人发信，非吞吐承诺。

# 1A · D29：合成作业租期和恢复

**边界**：1A 实验只验证 [§5.8](../agent-ant-memory-design.md#ingest-jobs) 中的调度与恢复。这里的 `published` 是一个合成 UUID 指针，不是已发布的知识。实验没有 HTTP、站点身份、审批、来源、真实对象存储、索引服务或常驻执行器，不能以此签收完整 T20。1B 起另由 `ant_ingest` 处理 `/ingest/v1`，见[实际导入和发布流程](./knowledge.md)。

## 队列和提交点

[Rust API](../../adapters/postgres/src/jobs.rs) 接收调用方的 SQLx `Transaction<Postgres>`。每个操作用一个短 `READ COMMITTED` 事务，工作在事务外执行。客户端用 `Connection::transaction` 等待提交或回滚后再答复：仅丢弃事务会把回滚排队，客户端等下一条指令时可能仍占着行锁。

实验的 `ant_jobs` 是独立的可信调度进程账号；`holder` 是执行实例 UUID，不是认证凭据。通知 Worker 和 Proxy 不持有此账号。

1. `enqueue(run_id, digests)` 固定 0–128 个有序槽位。相同 ID 和清单返回已有进度，改变清单报冲突。实验清单摘要将各批 SHA-256（每批 64 个小写十六进制字符）依次拼接后再取 SHA-256；实际来源的审批清单另由 D04 定义。
2. `claim(Upload | Index, holder)` 在数据库按就绪时间用 `FOR UPDATE SKIP LOCKED` 领取。`queued → uploading` 和 `staged → indexing` 是两次独立领取；`lease_epoch` 跨阶段单调递增。返回 30 秒租期、数据库给出的 Unix 微秒截止时间、已收回执与缺口。`renew` 从数据库当前时间续租。执行者操作先锁作业，再用数据库时钟检查持有者、代次、阶段、期限；同一持有者重启也不能使用过期代次。
3. `put_batch` 对非空、最大 256 KiB 的合成输入重算 SHA-256，核对申报摘要和固定槽位。按 `(run_id, batch_no)` 只记首次验收代次，不存正文。有效新租期重传相同内容得到原回执；不同内容报冲突，不改账、不自动重放。确认来源已损坏时用 `fail(integrity)` 终止本轮。`progress` 从同一快照列出 `received` 和 `missing`，重启只补缺口。
4. `complete` 核对清单、数量和完整性；写成 `staged` 即在同一事务排好唯一索引工作。每次索引领取分配独立的 `(run_id, lease_epoch)` 临时资源。`publish` 只允许本次执行的资源，状态和唯一结果指针一起提交。原成功租期原参数重放只读回执，不授予新执行权；取消后不重放。临时资源不出现在进度结果中。

## 失败与回收

- 每阶段最多领取三次。`claim` 每次先核对至多 32 个过期租期，未耗尽的可立即重领，耗尽转 `failed`。`fail(source_unavailable)` 只用于已知可安全重试的故障，前两次分别退避 5 秒、10 秒，外加 0–25% 抖动；保留已收批次和当前阶段。权限拒绝、版本变化、完整性或输入错误不自动重试。
- `cancel` 锁同一行并废止未完成租期，重复取消无副作用；不能取消已发布、已失败或待人工核对的结果。外部状态无法确认时用 `fail(outcome_unknown)` 进入 `needs_review`，禁止重领、迟到发布及自动删除该代资源。
- `reconcile` 每次锁定并删除至多 64 个孤立的合成资源。跳过活跃代次、发布指针、历史保留期和待人工核对的资源；发布指针还有外键保护。实验中资源就是 PostgreSQL 行，崩溃重领无外部副作用。接真实后端前还须持久化外部任务 ID、先查上游再决定是否重放、按新授权和旧指针条件发布，并验证外部删除结果。失败告警、人工处置与定时轮询也不在此客户端内。

## 复测和回退

按[开发环境](../development.md)准备 Rust、Python ≥ 3.11 和 PG16。仓库根目录运行 `make test-integration` 会自动发现 [test_jobs.py](../../tests/lab/test_jobs.py)。若 PostgreSQL 16 工具已在 `PATH`，可单独复测：

```bash
cargo build --locked -p ant-postgres --example lab_migrate --example lab_jobs
python3 -B -m unittest discover -s tests/lab -p test_jobs.py -v
```

每例用 `disposable()` 创建私有 Unix socket 和一次性 PG16；[lab_jobs](../../adapters/postgres/examples/lab_jobs.rs) 只接受该实验目录，逐行处理 JSON。测试杀死上传进程，在保持同一数据库时换进程重领；仅由夹具移动租期或就绪时间，不直接改作业状态。还覆盖多进程竞争、故障触发器回滚、旧回调、取消与保留引用。迁移测试从空库执行 up → down → up → no-op；[0003 回退](../../db/migrations/0003_jobs.down.sql) 会删除全部作业数据，仅用于空库隔离演练。角色与授权仅在 [jobs.sql](../../tests/lab/jobs.sql)，退出后随临时实例销毁。

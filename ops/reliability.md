# D22 / D23：本地负载、切换与恢复

只在本机新建的 PG16、合成身份和回环 HTTP 上运行。调用真实 `ant-proxy`、`ant-worker`，不接现有服务。`local_pass` 只代表本轮、本机、所选口径；不代表生产时延、跨故障域 RPO/RTO、整站恢复或 G0/G3 放行。本页是复跑说明，不是实测报告。

## 入口

在仓库根目录用普通用户、Linux `/proc`、Python ≥ 3.11 标准库。先准备可信的 PG16 `initdb`、`postgres`、`pg_ctl`、`psql`；切换和恢复还需 `pg_basebackup`、`pg_verifybackup`、`pg_waldump`，恢复另需 `pg_receivewal` 和 `/bin/cp`。如使用仓库内已解包的 PG16，直接运行 Python 前设置：

```bash
export PATH="$PWD/local/pg/usr/lib/postgresql/16/bin:$PATH"
export LD_LIBRARY_PATH="$PWD/local/pg/usr/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
```

离线检查驱动本身（不构建、不起库、不联网）：

```bash
python3 -B -m unittest discover -s tests/load -v
```

**短调试**也会真实启停临时服务；HA 命令会对本轮临时库注入故障。逐条选跑，不并发。以下 Make 目标自动构建，默认 `--small`。另加 `LAB_RELEASE=1` 仅改用 release 应用，方便与解包的构建摘要比对；只有 `FULL=1` 才是完整本地口径：

```bash
make test-notification-latency LOCAL_DISPOSABLE=1
make test-mixed-load LOCAL_DISPOSABLE=1
make test-application-failover LOCAL_DISPOSABLE=1
make test-restore LOCAL_DISPOSABLE=1
make test-mixed-load LOCAL_DISPOSABLE=1 LAB_RELEASE=1  # 仍为缩量，target_met 为空
make test-mail-reconcile LAB_RELEASE=1                # T03 为独立固定万封场景
```

`make test-db-failover LOCAL_DISPOSABLE=1` 先执行 [D35 最小事务](postgres-failover.md)，再执行应用切换。只复测本页的 T26 用 `test-application-failover`。若直接调用脚本，构建与测试用同一份源码和 `CARGO_TARGET_DIR`：

```bash
make build
python3 -B tests/load/workload.py t04 --local-disposable --small
python3 -B tests/load/workload.py t24 --local-disposable --small
python3 -B tests/ha/application.py failover --local-disposable --quick
python3 -B tests/ha/application.py restore --local-disposable --quick
```

**完整本地口径**的脚本参数是 `--full`。这里为两个负载入口额外加上 `--samples`，便于逐槽复核；Make 默认只输出汇总。

```bash
make build release
python3 -B tests/load/workload.py t04 --local-disposable --full --samples
python3 -B tests/load/workload.py t24 --local-disposable --full --samples
python3 -B tests/ha/application.py failover --local-disposable --full
python3 -B tests/ha/application.py restore --local-disposable --full
```

`--small` 与 `--quick` 同义，默认 debug；`--small --release` 的输出标为 `release-small`、`reduced:true`；`--full` 总是用 release 应用。`--release` 单独使用不能选择时长或代替 `--local-disposable`。独立的 `tests/lab/mail_reconcile.py --release` 则使用 release 对账万封。以上均经 `sandbox.disposable()` 新建库，用 `make build` 生成的 debug `examples/lab_migrate` 和 `seed.sql`、`jobs.sql`、`tests/lab/grants/*.sql`，不用单测模板。T24 另需本地 Git，`ant-collector` 与 Proxy 使用同一构建模式。对照 `build` 与包检查的 `unpacked_build` 时分别核对应用和迁移程序。拒绝外部 URL、连接配置、令牌参数和选项缩写；子进程沿用沙箱的环境白名单，PG 只监听私有 Unix socket，HTTP 只用 `127.0.0.1` 动态端口。

## D22：读数与断言

- **T03**：`make test-mail-reconcile` 在本机另起两个 Proxy 进程。乙收到第一条提示后断开，停 Worker 后提交 1,000 封双收件人组信。`event_gap_ms` 从启动新 Worker 前计时，直到乙用第二个设备身份从原游标补齐、丙读到全部提示，且 2,000 条离线事件的待提示积压归零。三项合计不得超过 60 秒。之后再发其余单收件人私信，最后逐条比对所有提示 ID、投递和原信。该值是特定中断场景的恢复时间，不是 T04 的逐封时延。
- **T04**：单 Proxy、一个 Worker。先连好 100 个指定收件会话，另设发件身份；每秒 10 次单收件人私信，轮转目标。预热 60 秒后独立统计 600 秒、6,000 个计划槽。按绝对单调时间调度，不用迟到补发美化吞吐。普通、热点发送分别最多 8、2 个在途。错过槽、客户端队满、非 201、传输失败都在分母内。
- **两段时间**：同一主机实时时钟的微秒值。起点为本机客户端发请求前，含回环建连和准入，**不是**服务端入口埋点。提交用本轮启用的 `pg_xact_commit_timestamp(messages.xmin)`，不是事务开始时间、HTTP 回包或刷盘完成时间。提示用指定 SSE 端首次收到完整有效帧的时间，以成员周期、位置和持久事件 ID 关联。重复只计一次，Worker 的 `hinted_at` 不算送达。记录 PG 读钟往返的最窄偏移区间及墙钟相对单调钟的采样漂移；时间倒序失败。
- **逐窗判定**：最近秩 `ceil(p × N)`；失败阶段记 `"inf"`，缺提示或提交后超过 10 秒的提示不算成功。提交 P95 < 300 ms、P99 < 800 ms；通知 P95 < 2 s、P99 < 5 s。201 且提交后 **≤ 10 秒**收到有效提示至少 5,994 次。HTTP 结果不明但查到写入时仍检查其投递，不补算成功。预热只排除在统计窗外，仍参与投递对账。
- **T24**：同一临时 PG、两个 Proxy、一个 Worker。预热后连续 12 个 10 分钟窗，各自判普通组 T04。另一组每窗前 60 秒每秒一次 50 人群发。每人两路订阅，100 路一起断开，证实断开期间有 201 后携原游标切到另一 Proxy；另一路暂停读取覆盖突发。逐端核验缺口中那条持久事件在重连起 60 秒内补到。整窗内按计划换发有效期一小时的合成会话，轮换先连后关。每轮另用热组零并发限额身份从两个 Proxy 各探测一次 429，不混入群发拒绝率。突发结束 60 秒内清空热点和当时普通组前缀的未提示积压，末尾再查全库为零。
- **导入边界**：热点组 `pd-routing` 每两秒在本轮生成的 Git 仓库提交一个新版本。合成 Owner 请求同步，站点进程 `ant-collector preview` 只报清单。驱动逐项比对受众、路径、大小和源文件摘要，再以合成 Owner 身份批准该清单。`ant-collector upload` 经独立的 `ant_ingest` 入口传三批：方法、反例、只读 Skill。完整模式方法正文 16 KiB。发布后另一位读者必须按提交读回相同正文；超过该两秒槽、累计发布或审批审计对不上均失败。导入身份独立轮换，不继承邮件会话。字节数是传输的原文总量，不是存储增量。只覆盖本站合成 Git 与受控目录，不是外部索引或企业仓库实测。
- **导入计时**：`git_imports.slowest` 记录最慢一次的槽号、总毫秒数和各段耗时。`dispatch` 从原定槽起点算到实际执行，`refresh` 仅在换发身份时出现。`git / sync / preview / verify / approve / upload / publish / readback / return` 分别对应本地提交、同步请求、Collector 预览、核验、审批、Collector 上传、轮询至发布、另一身份读回、回到调度器。启动时已经错过整个槽或整轮耗时达到 2 秒，输出 `git_slot_missed` 并失败。毫秒只在输出时舍入；失败不补发、不移后下一槽。
- **对账**：固定收件快照，比对 `(message_id, agent_id, membership_epoch)` 缺失、多余和重复；核对原信、线程、受众、回执、审计、投递和事件总数，所有收件箱通过 HTTP 逐页核对顺序、内容和 ID。另跑 `make test-mail-reconcile` 的 T03 万封场景及 `make test-event-recovery` 的双设备、监听中断与游标场景；本脚本不替代 T03/T11/T21 全项。
- **缩小口径**：6 路普通订阅、每秒 5 次，预热 1 秒，每窗 8 秒；T04 一窗、T24 两窗，后者 4 人、8 路集中重连、另一路暂停、每窗突发 4 秒，Git 方法正文 256 字节。要求计量窗全部及时收到，`target_met` 为空，不判完整性能目标。

## D23：实际应用路径

客户端在库外按请求顺序保存意图、实际成功的请求 ID 和结果，未读到回包的请求单列。真实 HTTP 覆盖来源登记、任务私信、逐封 `received → read → done`（均 200）、`t-42 / plan-4` 工作项认领、持久事件补读和在线退组。核查发件端回执、待办、未读、负责人、版本与认领代次；被撤销的长连接须关闭，旧凭证不能重读正文或订阅，原发件人也不能借旧键取回失权结果。模型转发入口始终须为 404。

**T26 / T18**：完整模式每轮新建 A、B、C，串行三轮。A 以 `remote_apply` 同步到 B，C 级联跟随 B。故障点分别为：

1. `before_commit`：持 `event_outbox` 表锁，确认实际 `ant_proxy` 事务正阻塞在事件插入，再立即停止 A；不能收到成功。恢复后原键应为 `unknown`，业务快照无半笔写入。
2. `after_commit_no_reply`：独立观察者看到事务回执已提交，客户端不读 HTTP 回复即断开。验证的是客户端未获回执，不保证服务器还未向内核写出响应。恢复后必须能原键查到结果。
3. `accepted`：客户端实际收到 201 再停 A。恢复前后的成功回执和业务结果不能丢失或重复。

故障前保存业务表快照，并从 A 的 `pg_stat_replication` 取唯一同步 B 的 `flush_lsn` 和 `replay_lsn`。A 本机的 `pg_current_wal_flush_lsn()` 仅作诊断，可能含未确认的后续字节，不能作为 B 已回放的事务位置。确认旧主进程停止、PID 文件和 socket 消失后，要求 B 仍在恢复中，接收落盘和回放位置分别覆盖此前的两项反馈；再在**只读备库上**逐表核对业务快照。任一条件缺失、冲突或超时都不提升。

提升后等 B 同步到 C 才开启新 Proxy。先再次比较完整业务表快照，再由第二设备查询不明操作；重放同键不得改变业务、审计或事件。只在本封闭夹具证实原请求未执行后才允许原键补发。重启 Worker、补收并新增探针写入，核对 B/C；从注入故障到可验证读写及对账结束不得超过 300 秒，已确认写入丢失数必须为零。另停 C，观察 `SyncRep` 等待；准入本身也可能阻塞，观察期仅接受 503 或无成功回包。恢复同步后按原键查明，不能从超时推断回滚。`--quick` 把三类请求合在一次切换中，非三次独立注入。

**T10 / 独立备份恢复**：

1. 用只读 `ant_proxy` 连接验证发送和认领均返回 503 且业务不变。用没有工作台静态文件的子进程工作目录验证 `/console/` 为 404、API 仍可用。只改变本轮子进程，不动已有构建。
2. 先启动 `pg_receivewal`，用 `pg_basebackup` 留旧物理副本并用 `pg_verifybackup` 校验。之后在独立的本地导入端关闭发布，实际预览、审批并上传一批合成内容；202 后停在 `staged`、引用不可读，仍能收发和认领。恢复发布后须为 `published`、版本和摘要准确、越权读取失败。另模拟继承来源离线，搜索降级、拒读引用，普通信仍可收发；恢复后发送带版本引用的信。
3. 先让丙读到一份合成文档，再撤销丙的来源权限；即使上游重新授予，也不可看旧版本。停通知 Worker，短模式再投 2 封、完整模式 24 封。HTTP 和 SSE 均可补收，但不能清掉未提示标志；重启后 60 秒内清空。丙退组后将成员、绑定和来源读者三条撤销记录独立导出到 PGDATA 之外，客户端留摘要。再制造一次已提交但未读回包的请求，封存到命名恢复点的完整 WAL 段并关闭原库。
4. 旧副本只从备份和归档恢复。开 HTTP 前先验证坏摘要会拒绝；正确清单与 WAL 不得冲突。在保存点内还原过时的活动标志并移走撤销行。先只回放来源拒读，验证丙仍是成员但文档已不可见；再回放身份撤销，验证成员失效。回滚该探针，再幂等合并清单、对账并复验拒读、引用和新写。备份、清单虽分离，仍在同一主机，不是独立故障域或 PRE07 整站恢复。

## 预算、留证和失败处理

- 临时空间按沙箱所在文件系统计，建库后短负载至少余 192 MiB，完整 T04 至少 512 MiB、T24 至少 2 GiB，HA 至少 384 MiB。负载采样余量低于 128 MiB 或 HA 收尾采样达到 500 MB 均失败；这些是保护检查，不是实时磁盘配额。另预留建库、编译及证据空间。不要在空间不足时启动。
- 短负载总超时 240 秒；完整 T04、T24 分别 1,200、9,000 秒。短切换及两种恢复 480 秒；三轮完整切换合计 1,500 秒。上限含初始化与对账，不含构建。HTTP、子命令、复制和就绪另有限时。正常退出、失败或可捕获中断均按本轮句柄清理，清场可能另需时间。不要批量杀进程或通配删除；不可捕获的终止后先人工核实本轮归属。
- 退出 2 表示参数不合规，其他非零或缺少最后的 `local_pass` 均不能判通过。按 `run_id` 保存退出码、构建摘要、版本和完整事件（迁移程序可能穿插文本，不能把整份 stdout 直接当 JSONL）。负载重点看 `ordinary_window`、`hot_window`、`git_imports`、`delivery_diff`、`recovered`、`resources`；可选 `--samples` 另输出普通组逐槽微秒时间，不含正文或凭证。`resources` 含驱动和常驻应用各进程 CPU 秒与峰值 RSS，不含短命 Git 和 Collector 子进程；另报连接和积压采样峰值，排队与 SQLx 准入池等待只取 D33 告警披露的最大值，空值不是零。
- HA 保留 `base_copy`、`sync`、`fenced`、`candidate`、`unknown`、`resolved`、`reconciled`、`read_write_reconciled`、`no_sync` 或恢复路径的 `worker_recovered`、`archived`、`fences_verified`、`backup_reconciled`。失败后保留脱敏证据，从新目录整轮复跑，不降同步级别、不补数据库行。真实跨机网络、外部工作台、MEMDB、运行时及启用模型后的流式负载另验。依据：[执行计划 §6.2](../docs/agent-ant-memory-execution.md) · [设计验收项](../docs/agent-ant-memory-design.md#checks)。

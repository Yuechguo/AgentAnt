# 离线候选核对、试点证据与阶段 3 演练

对应[执行计划 §5–6、§9](../../docs/agent-ant-memory-execution.md#acceptance)与[设计 §12](../../docs/agent-ant-memory-design.md#rollout)。从仓库根目录运行，Linux、Python 3 标准库，无需 Cargo、数据库、网络、容器或凭据。**这里没有真实放行、部署、取信、运行 Agent 或连接模型的入口。** 不能把本地测试、文件哈希、环境变量或手填的审批引用用作 G0–G3、R08、T17、T27 的签字。

所有 JSON 输出均为 `admitted:false`。`review` 永远非零：1 缺项、未验证、合成、失败或已过期，2 输入无效/不可读，3 外部记录形式完整但仍需独立验真。其他命令 0 仅表示完成该项离线操作，1 表示已记下负结果、比较未达标或演练拒绝，2 表示输入/文件错误。不要把 `verify` 或 `compare` 的退出码当作发布许可。

## 一次可复跑的合成演练

以下是 Bash 命令。新目录里只有合成占位字节和脱敏结构，**唯一生成的 D36 示例为未实测**。不复用旧目录。

```bash
python3 -B -m unittest discover -s tests/rollout -v
demo="$(mktemp -d)/example"
python3 -B -m tests.rollout.examples "$demo"
python3 -B -m ops.rollout manifest "$demo/release"
python3 -B -m ops.rollout requirements D36
record=$(python3 -B -m ops.rollout collect "$demo/release" "$demo/D36-not-run.json") || test "$?" -eq 1
pin=$(python3 -B -c 'import json,sys; print(json.load(sys.stdin)["head_sha256"])' <<<"$record")
python3 -B -m ops.rollout verify "$demo/release" --head "$pin"
python3 -B -m ops.rollout review clients "$demo/release" --head "$pin"   # 预期退出 1
```

`verify` 提示 `negative_runs:1`；`review clients` 至少报告 `synthetic`、`unverified:D36` 和 `missing:D21`。演练中的 `pin` 只展示如何取字段，验真时必须从独立留档取得预期链头。

```bash
python3 -B -m ops.rollout compare "$demo/comparison.json"
python3 -B -m ops.rollout switch "$demo/comparison.json" "$demo/switch.json" --snapshot "$demo/index-state.json"
python3 -B -m ops.rollout switch "$demo/comparison.json" "$demo/switch-back.json"
python3 -B -m ops.rollout migrate "$demo/comparison.json" "$demo/migrate.json" --snapshot "$demo/mail-state.json"
python3 -B -m ops.rollout migrate "$demo/comparison.json" "$demo/migrate-back.json"
python3 -B -m ops.rollout advance "$demo/comparison.json" "$demo/batch.json" "$demo/batches"
```

例中 **人为构造** 20 题，手工 Git 与选定检索的首次正确交接中位数分别为 1095 和 876 ms，证据正确率均 1，恰好下降 20%；不是任何产品实测。切换和回退分别输出 `switched`、`rolled_back`。再次用同一批次运行 `advance` 应拒绝。样例结构与造数方法见 [examples.py](../../tests/rollout/examples.py)，正反例见 [test_evidence.py](../../tests/rollout/test_evidence.py)、[test_stage3.py](../../tests/rollout/test_stage3.py)。

## 候选和证据归档

1. 在可信、私有、不可并发修改的本地目录 `B` 准备 `build.json` 和 `artifacts/`。`manifest B` 按[清单规则](release.py)要求同提交、release、版本、API 主版 1、服务器平台、终端平台列表、配置/策略/迁移版本、启用路径、上游版本和构建出处摘要。`artifacts/` 必须恰好包含 `proxy worker proxy.oci worker.oci console.tar migrations.tar contracts.tar Cargo.lock pnpm-lock.yaml config limits`，另为每个目标放 `ant-<target>`、`collector-<target>`。文件为非空普通文件，配置必须是去密后的有效配置快照。`packages` 以这组文件名为键，逐个声明 `commit/version/api`。逐文件流式计算 SHA-256 和字节数，生成 `manifest.json` 与空 `runs/`，不覆盖已有清单。OCI 文件哈希是本地归档字节的哈希，不是注册表签名。
2. 每轮独立执行后，只接收获准的脱敏 JSON。`python3 -B -m ops.rollout requirements D24` 可换成任一工单号，列出所需断言、签署角色、前置引用与停止项。公共字段见 [validate](evidence.py)，专用字段见 [observe](observations.py)。`origin` 为 `synthetic` 或 `external_record`，必须与候选相同；后者也只是**未认证的外部记录声明**。`candidate_sha256` 绑定整份清单，`policy_rev` 单独复核。每轮有唯一 `run_id`、环境、样本摘要、开始/持续/失效时间、不同的执行和复核人、脱敏档案编号 `evidence_id` 及其 `evidence_sha256`。外部档案不自动打开。
3. `collect B report.json --head SHA` 重新计算制品和既有链，核对字段后独占新建 `runs/00000001.json` 等；返回本轮 `report_sha256` 及新 `head_sha256`。只有合成示例可省略预期**上一个链头**，第一轮用 `manifest` 返回的初始链头。后继轮的 `prerequisites` 用工单号映射到对应的 **report** 摘要，不是链头。`observed` 必须每项 `expected=actual=met`、停止项全部为 0、签署人与执行人不同、各角色的 `by/approval_sha256` 齐备。`failed/not_run` 对未满足项填写 `missed/not_run`，`detail:null`、空签署与空前置，必须有 `follow_up.owner/retest_ms`；非零退出但保留本轮。未通过格式检查的原始输入不归档，须另交脱敏失败记录。不要手改、补写或删除失败轮次。
4. 独立保存每次链头；`verify B --head SHA` 复算清单、所有记录与前向链接，可发现换包、改配置、断链或相对固定链头截短。`review TARGET B --head SHA` 还核对依赖闭包、有效期、最新前置记录和时间先后。未给链头始终阻塞。重测前置项须重做依赖它的记录；相关历史轮次出现越权、非授权出站、丢信、重复动作、双重认领、撤销失效或恢复后扩权，即使后轮正常仍阻塞该候选，按[停止与回退规程](../../docs/agent-ant-memory-execution.md#release)处理。

协议约定：UTF-8 JSON 单份至多 16 MiB，禁止重复键、额外字段、浮点数和非有限数。ID 为不含原始身份的 32 位小写十六进制别名，SHA-256 为 64 位小写十六进制，Git 提交为 40 位，均非全零。版本用 2–4 段数字。绝对时间为 Unix 毫秒，持续时间和轮内偏移为整数毫秒。结构摘要采用 `common.digest`（按键排序、紧凑、ASCII 转义的 JSON，无末尾换行）；制品按文件原字节。不得输入凭据、原始命令、私有路径、正文、客户日志或模型请求；别名映射和审批原件另管。仅限可信本地父目录，拒绝末级符号链接和多硬链接文件；新记录权限 0600。校验和与独占新建不等于不可篡改存储，离线工具无法证明提交归属、外部签字、采集完整性、原始档案与脱敏效果。

## 哪些记录不可替代

`review` 的 `TARGET`：

- `clients`：G0/PRE04 的两种运行时、版本、各自 Owner 与原模型授权，G1 留档及 D34 N−1，D21 自动化和 D36 独立组；不允许缺任一端。D36 的 `calls` 是两位 Agent 和换机后的甲按 [CALLS](observations.py) 提交的有序关键调用摘要，`mode=agent_json_non_interactive`，记录请求和返回对象别名，不录 argv。相同标签须对应同一对象，Git/摘要别名须含版本，复验重试、离线补收、引用回复、新机发现和丙隔离。人只能给目标、选身份、批准或独立复核。人工运行两套 CLI、搬 ID、复制配置、缺一类运行时均记未验证。
- `sources`：经 G2 的 D24。分别检查 Git `inherit` 与站点 `approved_snapshot` 的审批、Owner、受众、期限、撤回联系人、清单与各启用适配器。外部记录限定 `approved` 或 `approved_redacted`。四个时间均为轮内偏移，继承权限对账 ≤300 秒，平台撤销后清理 ≤900 秒；立即拒读、在途查询、来源故障、旧索引、负例、Skill 只读仍须另有断言。
- `admission`：G0/G1/G2、D18/21/22/23/24/34/36 与 1D 合成冒烟和关闭开关，覆盖 T01–07、09–12、14 关闭、18–27。D22 逐项检查投递总数、延迟窗口和 12 个混合窗口；D23 三个故障点、整站恢复与撤销重放分开。这里只核对脱敏汇总，不重跑原始实验。D22–24 同环境不得重叠。
- `pilot`：再加 D25，限定 1D 的单一白名单组、同一双运行时、实际问题审批引用、步骤、帮助、失败、恢复时间及纠正次数。`decision`：再加 D26，要求甲乙、丙、运维和试点验收人分别留下签署引用，核对配置、预算、回退构建、恢复点及覆盖整个决策有效期的主备值守、升级联系人。未决风险带责任人和复测日期。回退决定不允许继续；保留或限期延长也不授权扩组。
- `r08-mcp`：独立的双客户端 SDK/协议与逐工具正反例引用。`r08-openai`、`r08-a`、`r08-token-factory`：逐条核对 PRE10 和获准接口引用。共同要求短期授权、取消、错误映射、正文日志关闭和无额外采集。R08 不阻塞首版，也不替代 D36 或实际路由验收。

## L01–L04 的计算与边界

- `compare` 先用同一后端比较两种工作台，再用同一入口比较手工 Git 与所选索引；可选第三组必须覆盖全部题目，未测不排名。按 [controls](value.py) 核对每次观测的候选、代理、模型、Git、范围、权限、时间预算、题目、任务、卡片、审批、入口和后端。每次必须新会话。标准答案、证据版本集合、已知失败条件均由独立评审在受控侧规范化为不透明标识，脚本不理解自然语言。首答和首份引用各自计正确率，后续纠正不改写首答；已有计划且答案、全部引用正确、无已知条件遗漏才计首次正确交接。未完成按无穷大参与中位数，不可得的中位数输出 `null`。`--paired` 按原题序给出逐题结果。门槛为 ≥20 题、无权限/盲审/历史/派单/回执违规、逐条投递无差异、证据率不降且所选后端较手工 Git 中位数降低 ≥20%。只给出数值判定，不能验证 G3 签字或证明统计稳定。
- `switch` / `migrate` 只接受 `synthetic`，重新算 L01 和输入摘要。每次从冻结前开始在内存模拟一个组；`-back` 样例是**带回退的完整独立运行**。需 Owner 对精确范围的审批引用、检查项证明、唯一旧写端、稳定水位、无在途写、冻结快照摘要、独立 `oracle` 与完整目标回读。程序由源数据生成受限索引或关系化邮箱，逐项比对后才执行 `old → off → new`。可选 `--snapshot` 只在成功切换或回退后新建当前合成状态文件，不覆盖旧文件。样例用同一个模拟器构造回读，仅用于故障注入；真实验收的独立读端和见证人不能由此替代。
- L02 仅切换发布指针；核对 T22、按版本原文与定位、反例、只读权限、成员周期、逐人搜索结果和撤回。邮箱只带不变摘要，不导入会话。L03 保留成员、现行计划、在办、所选历史、原标识/时间/出处、每个收件人周期和状态；重算未读、可见集合及完整投递三元组，不搬游标、不产生历史通知或自动动作。
- 回退先停新写，再核对连续增量、头水位、撤销日志与新旧端完整回读。支持新信、顺序回执、成员撤销、索引换版与撤下；其他增量（如在线修改计划）拒绝。旧端不能执行当前权限、增量缺失或回读不一致则保持 `read_only`，不自动切回。索引回退不冻邮箱。没有真实分布式锁、数据复制、故障切换或产品驱动。
- `advance` 只追加一条本地合成批次。`source_class:null` 仅新增一个组；`git/site_summary` 仅给已有组增加一种来源。首批 `previous_sha256` 为 L01 输入摘要，其后为上批链头。每批带责任人、复核人、来源批准、退出办法及针对先前状态的新恢复/撤权证据。根据旧后端和旧信箱类型重跑适用的 L02/L03，拒绝只贴成功状态、已回退、跨组混用、旧链头和复用检查点。只在同一个演练目录内约束顺序，不是部署系统的并发锁。

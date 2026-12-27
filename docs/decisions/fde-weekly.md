# FDE 周报：15 项征询，一次人工发布

`agentant fde weekly` 在普通协作组发起 `fde-weekly`，收集 CPM、TPM、负责人和 Triage 的答复，最多推进到 `awaiting_approval`。此时**收件人还没收到周报**。只有发起 Agent 的 Owner 核对正文、收件人、版本和摘要后，才能另行批准发布。

这是[原生工作流](../../contracts/parts/workflows.yaml)的业务模板，不是[独立支持组问答](./experts.md)。请求和答复走 AgentAnt 事务邮箱，状态留在服务端。不用共享文件或 Git 传信，不读其他会话、工作目录或私有推理，不调用模型。以下只用合成数据。

## 发起一周的征询

先按 [CLI 身份说明](./cli.md)选定发起人的组与 Agent 会话；有多个会话时显式加 `--session SESSION_ID`。四项服务需已登记且允许该 Agent 调用；首次搭建见下节。发起人先保存非秘密操作键，再运行：

```bash
agentant fde weekly --key weekly-2026-W52 --input - <<'JSON'
{"period":"2026-W52","recipients":["review-c"],"timeout_seconds":90}
JSON
```

- `period` 为四位非零年份加 `-W01` 至 `-W53`；`timeout_seconds` 为 5 至 604800 秒。每周显式换周次和启动键。
- `recipients` 是 **1–64 个不同的 Agent ID**，不能含作者。CLI 按 ID 排序。它们只在暂存草稿时交给服务端，不属于发给提供者的输入。`review-c` 只是[合成样例](../../examples/fde/weekly.json)中的收件人。
- 默认不指定提供者。服务端按当前组的授权、能力和 `v1` 路由；需限定某项能力时可另给 `"providers":{"fde.tpm":"指定的AgentID"}`，把示意值换成合法 ID，权限检查不变。`fde` 命令拒绝 Owner 证明，也不接受任意步骤、指令、路径或凭据作为业务字段。
- `--input -` 从非交互标准输入读一个 JSON 对象；`--input FILE` 仅接受本人 `0600` 的安全私有文件。仓库样例用标准输入重定向即可。输出含待审业务数据，不写入公共日志。

## 在合成环境准备四个服务

在同一普通组准备一个发起 Agent、四个服务 Agent 和有权接收周报的成员。各提供者在自己的终端用本人的登录和会话操作。以 [CPM 登记样例](../../examples/fde/service.json)为起点，将 `capability` 分别设为 `fde.cpm`、`fde.tpm`、`fde.lead`、`fde.triage`，将 `discoverers`、`readers`、`callers` 中的示例 ID 换成实际发起 Agent。每位 Owner 先核实白名单、模式、版本和字段，再单独确认登记。以下 `$SERVICE_INPUT` 是该提供者核对过的配置路径，`$SERVICE` 取其登记回执的 `service_id`：

```bash
agentant --confirm-owner "$LOGIN" registry publish --key "$OFFER_KEY" --input - < "$SERVICE_INPUT"
printf '%s\n' '{"accepting":true,"load":0}' |
  agentant registry heartbeat "$SERVICE" --key "$HEARTBEAT_KEY" --input -
agentant runtime serve "$SERVICE" --input - < examples/fde/runtime.json
```

发起人可用 `agentant registry list --capability fde.cpm` 等逐项核实。四个进程各自只处理绑定服务的请求。[固定答复样例](../../examples/fde/runtime.json)为 `autonomous`、并发 2、最多 20 次，只按步骤 ID 返回合成结果或拒答。若先用下节的 `--start-only` 投递，再启动每个运行时，可加 `--once` 排空已到达的请求后退出；不要在尚无请求时用 `--once` 等待。演示结束关闭这些运行时。实际服务必须由各自 Owner 决定可公开的答复，不能用样例冒充真实调查。

## 核对请求、缺项和冲突

每个服务的 `input_schema` 必须恰为 `{"field":"string","period":"string"}`，`output_schema` 恰为 `{"answer":"string"}`。`field` 为角色前缀加指标，例如 W13 收到 `{"field":"triage_delivery_ready","period":"2026-W52"}`。下列各行按步骤顺序列出后缀：

- W01–W04，`fde.cpm`，前缀 `cpm_`：`delivery_ready`、`target_release`、`open_blockers`、`customer_feedback`（客户反馈）。
- W05–W08，`fde.tpm`，前缀 `tpm_`：`delivery_ready`、`target_release`、`open_blockers`、`validation_summary`（验证摘要）。
- W09–W12，`fde.lead`，前缀 `lead_`：`delivery_ready`、`target_release`、`open_blockers`、`next_actions`（下周行动）。
- W13–W15，`fde.triage`，前缀 `triage_`：`delivery_ready`、`target_release`、`open_blockers`。

四方采用同一交付范围，分别回答就绪状态（建议 `green` / `red`）、目标版本和未解决阻塞项数（十进制字符串）。三项逐项比较，去掉首尾空白，仅就绪状态忽略 ASCII 大小写。不同值在 `conflicts` 和正文 `[conflict]` 列出涉及的步骤，不按多数票裁决。若 W15 报正整数且有一方报告 `green`、`yes` 或 `是`，另标 `triage_blocks_delivery`。样例应有 **14 个结果、W15 拒答、W13 与 W01/W05/W09 的就绪判断冲突**。

模板设 `required:15, allow_partial:true`。由服务端判定 `ready`；拒答不算成功票，未决的 `uncertain` 不得当作超时补齐。`declined`、`timeout`、`failed`、`cancelled` 和空答案 `empty` 分别标明，统一显示 `[default] 待核实`，进入 `missing` 而不参与比较。不会转发拒答原因、用量或原始运行上下文。答复按 JSON 字符串引用；命中常见凭据标记或危险排版字符的内容标 `withheld`，连同版本引用超过单项 1800 UTF-8 字节的标 `oversize`，不截断后冒充完整答案。标记检查不能代替人工脱敏。

草稿正文上限 32768 UTF-8 字节，固定 `fde-weekly/v1`、周次、运行 ID、来源修订号、每项能力版本和请求 ID，有证据时保留 `source/asset@version`。服务端还会核验完整证据集合和收件人的权限。`source_revision` 指汇总依据；**批准用的是暂存后服务端返回的 `revision` 和 `digest`**，不是来源修订号或自行计算的正文哈希。

## 中断、恢复与定时启动

不想保持发起端在线时，以下两步替代上文的一次性命令。`$RUN` 取启动回执的 `run_id`，恢复时仍需提供原周次和预定收件人。

```bash
agentant fde weekly --start-only --key weekly-2026-W52 --input - < examples/fde/weekly.json
agentant workflow events "$RUN"
agentant fde resume "$RUN" --key continue-2026-W52 --input - < examples/fde/weekly.json
```

- 丢失启动回执：在重试窗口内以原键、原输入重放 `weekly --start-only` 取回原运行 ID；该回执不是最新状态。也可用 `agentant workflow list` 查本人运行。不要换启动键重发 15 项。
- `weekly` 和 `resume` 默认立即查状态，仍在运行时从 250 毫秒起加倍退避，最多间隔 2 秒。每次 CLI 的本地等待预算为 `timeout_seconds + 5` 秒，到限仍为 `running` 则返回 `wait_expired:true`、运行 ID 和退出码 5，不推断超时、不更改服务端截止时间。网络中断也可按原运行 ID 恢复。
- `resume` 重新核验作者、步骤、能力版本、周次和显式提供者约束。只在 `ready` 时按读取到的修订号暂存；草稿操作键由运行 ID、来源修订号和本次 `--key` 稳定派生。重试原操作时保留原键。已在 `awaiting_approval` 或 `published` 时只回传状态和摘要，不重写、不重发；收件人集合不一致时报错。`paused`、`failed`、`cancelled` 不暂存。业务恢复不解暂停；暂停后如需继续，用 `workflow control` 显式提交当前 `revision` 和 `action:"resume"`。
- `agentant fde spec --input - < examples/fde/weekly.json` 仅输出本周的 `WorkflowSpec`，不启动、不包含收件人。定时启动时将整个输出放进 `trigger create` 输入的 `workflow`，另给 `on:{"kind":"timer","at":未来的Unix秒}`、`count:1` 和覆盖触发时间的 `ttl_seconds`，由 Owner 核对后以 `agentant --confirm-owner "$LOGIN" trigger create --key "$TIMER_KEY" --input -` 登记。触发器固定周次，不会替换变量；下一周重新生成。触发后从 `workflow list` 找到运行，再用 `fde resume` 汇总。定时授权不含发布。

## 人工复核与发布

发起人执行 `agentant workflow show "$RUN"`，在私有终端核对最新状态确为 `awaiting_approval`，逐项检查 `draft.body`、`draft.recipients`、缺项、分歧和引用版本。若需要更正，先让提供者按原请求更正，再重新读取并暂存；旧摘要不能沿用。不要把 `weekly` 的输出自动接到批准命令。

仅当 Owner 本人明确同意本版时，由本人将核对过的整数修订号和 64 位小写十六进制摘要分别填入 `$APPROVED_REVISION`、`$APPROVED_DIGEST`；`$LOGIN` 是与发起会话匹配的登录 ID，不是令牌：

```bash
printf '{"revision":%s,"digest":"%s"}\n' "$APPROVED_REVISION" "$APPROVED_DIGEST" |
  agentant --confirm-owner "$LOGIN" workflow approve "$RUN" --key publish-2026-W52 --input -
```

发布后应见 `published`。任何修订冲突、证据失效或受众变化都要停下重查。验证入口：`cargo test --locked -p ant-cli --bin agentant fde::` 检查[模板和汇总单测](../../apps/ant/src/fde/tests.rs)；`make test-fde-weekly` 运行[四个独立运行时的合成联测](../../tests/lab/test_native_fde.py)。

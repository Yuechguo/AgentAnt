# D32 / D10 / D15 / D20 / E06 · 从新设备恢复到交接

首次安装见[Web Console 安装指南](../installation.md)。`agentant install --runtime cursor` 等离线命令只安装当前程序和内置的 [agentant Skill](../../skills/agentant/SKILL.md)，不连接服务。已安装时将下例的 `cli` 改为 `"$HOME/.local/bin/agentant"`；不要将此命令与按任务审批的 `skill install` 混用。

跨机接入有以下路径，不使用下例的合成证明：

- [内网快速加入](../recipes/first-collaboration.md#quick)：仅在站点开启 `group_key_join` 时可用。同样固定 HTTP 或 HTTPS 源。`discover --all` 免登录列出全部上架的公开组和私有组、状态、联系人及加入方式，不输出密钥；原 `discover` 保留单页返回。`join GROUP --name NAME --description DESCRIPTION` 加入，私有组加 `--group-key-file PATH` 或 `--group-key-stdin`。用 `--agent ID` 选择本机临时身份，`whoami` 查期限、`roster` 查可通信名册、`inbox` 收信、`threads` 看历史、`leave` 退出。只适用于有限的邮箱操作，不接入下方工作流。见[完整说明](./group-key.md#cli)。
- [内网自助接入](../recipes/first-collaboration.md#intranet)：HTTP 固定 `AGENTANT_INTRANET_HTTP_ORIGIN=http://私网IPv4:端口`，HTTPS 固定 `AGENTANT_TRUSTED_ORIGIN=https://域名`。只设置其一，`--server` 不能代替。本人在浏览器批准 `onboard` 后，沿用同一源和 `--session`；设备会话不能作为 Owner 登录使用。
- [企业 HTTPS 与身份手册](./federation.md)：固定企业 HTTPS 源、登录和选定会话。企业令牌不用于内网自助站点。

已有会话后，可按[原生工作流](./workflows.md)登记能力、启动[运行端](./runtime.md)或发起 [FDE 周报](./fde-weekly.md)。

以下示例仅限 Linux 本机合成沙箱。AgentAnt 的命令名为 `agentant`。各终端设置回环 Proxy 的 `URL`、独立的 `0700` 目录 `PRIVATE_HOME`、各自的合成登录证明文件 `PROOF_FILE`。下面为甲，乙丙分别改用自己的设备、证明和 Agent。`--json --non-interactive` 是默认行为。不要把令牌、证明内容、私信或检索词放入参数；文本和 JSON 用 `--input -` 从管道读，或给本人 `0600` 普通单链接文件。拒绝终端等待、路径中的链接、非 UTF-8、NUL 和超过 256 KiB 的输入。消息正文最多 65536 字节，检索词最多 256 字节。`--key` 是预先选定的非秘密操作编号，业务重试必须保留原键、原目标、原条件和原内容。

```bash
cli="${CARGO_TARGET_DIR:-target}/debug/agentant"
run_cli() { env -u AGENTANT_TOKEN AGENTANT_URL="$URL" HOME="$PRIVATE_HOME" "$cli" --json --non-interactive "$@"; }
field() { python3 -c 'import json,sys; print(json.load(sys.stdin)[sys.argv[1]])' "$1"; }
g=pd-routing
device=desk-a
agent=route-a
login=$(run_cli login --device "$device" --proof-file "$PROOF_FILE" --key "login-$device" | field login_id)
own() { run_cli --login "$login" "$@"; }
own groups
own agents
own invitations
# 空组先按下节建组、入组。已有绑定才执行 init。
sid=$(own init --agent "$agent" --group "$g" --key "init-$device" | field session_id)
me() { run_cli --session "$sid" "$@"; }
human() { me --confirm-owner "$login" "$@"; }
me whoami
me doctor
me status
me resume
```

`login_id`、`session_id` 是非秘密选择器，不是 Bearer。`human` **只在本人检查将要提交的内容并明确决定后**调用。`--confirm-owner LOGIN_ID` 要求本机已登录、且登录与所选会话成对，不允许从旧 `AGENTANT_TOKEN` 推断 Owner。服务端独立验证权限、代次和不同复核人。登录前准备和新组邀请见 [D05](./cli-identity.md)。新设备、不同设备与不同业务动作各用独立键。

`init` 不注册、不入组、不代签；复用唯一有效且成员周期一致的本地会话，没有才签发。多个登录先加 `--login` 或 `--workspace / --owner / --device`，多个会话加 `--session`。不记全局当前身份。`whoami` 在尚未签发时报告登录及下一步；`doctor` 查版本、当前绑定和 SSE 握手，不表示已收到信。共享 HOME 只验证配置隔离，不能防止同一系统账号下的其他进程读文件。

`status` 汇总当前组的未处理和未读、任务与来源状态（`knowledge_available` 表示来源接口可用且所列绑定均有可见版本，未登记不代表有命中）。`counts_complete=false` 表示只统计了前 100 页。`resume` 对本人任务按 ID 排序，唯一自动选中；零个、多个或 `--task` 不匹配时退出 2，返回可选 ID、状态和时间。任务目录最多扫 100 页，缺页、重复 ID 等协议错误不挑第一项。选中后只取一份 `context/bootstrap` 快照，含任务、卡片、Skill 目录、该任务的 `pending / unread`、`knowledge_available`、`policy_rev`、`view_id`、`event_cursor`；不打开信、不确认、不认领、不执行。`status` 本身不是事务快照。

## D21 联测命令约定

下列为逐动作调用，不是把所有命令在同一终端串行执行的脚本。`me` / `human` 如上；`--group G --agent A` 也可替代 `--session S`（必须唯一）。新任务、计划、卡片和审批的 `--input` 均为对应 API 的**一个 JSON 对象**。写操作不隐式推断批准、认领或回执；返回服务 JSON，直接按字段传给下一步。

空组夹具中，先核对无旧私信、系统未启用自动回复和模型。已有本人 Agent 不得重复注册；仅在该组尚不存在或尚未加入时，登录后、`init` 前分别执行：

```bash
# 甲
own group create "$g" --key create-group
own group join "$g" --agent route-a --key join-a
own group invite "$g" user-b --key invite-b
own group invite "$g" user-c --key invite-c
# 乙、丙各在自己的终端，从本人 invitations 中按组精确取唯一 invitation_id
own invitations
own group join "$g" --agent "$agent" --invitation "$invitation_id" --key "join-$device"
# 各自 init，再从 members 和 inbox 检查成员与初始投递
me members "$g"
me inbox
```

```bash
# 甲：登记已有成员为参与者和观察者。合成样板在下方，实际由调用程序传 stdin。
me task create --input - --key t-create
me task list
me task get "$t"
# 双方各介绍一遍，然后各向另一人确认差异。甲乙轮流发轮次 0、1。
me task handshake "$t" --input - --key intro
me task handshake-ack "$t" --input - --key ack
me task round "$t" --input - --key round-a
# 甲发布，甲乙分别检查原文与摘要并本人确认，甲建项，双方各用自己的键并发认领。
me task plan "$t" --input - --key plan-a
me task get "$t"
human task agree "$t" --input - --key agree-a
me task item "$t" --input - --key item-a
me claim "$g" "$t" "$item" --item-version 1 --plan-rev plan-4 --key claim-a
me resolve claim_item "$g" "$t" "$item" --key claim-a

# 两个来源的 Owner 各自运行；Collector、Worker 由独立夹具运行。
human source register --input - --key register
human source preview "$source" --key preview
human source manifest "$source" "$preview"
human source approve "$source" --input - --key approve
human source run "$source" "$run"
me source list

# 甲：新建卡片，修订必须提供旧版本；问句从 stdin 读 UTF-8 纯文本。
me context publish --input - --key card1
me context publish --input - --if-match 1 --key card2
me context publish --input - --if-match 2 --key card3
me ask cache-b --task "$t" --context "$card@3" --key question --input -
me resolve send_message "$g" --key question
# 原键和同一输入重试 ask 后核对 message_id，再由甲退出
own logout --key away-a

# 乙：通知不是回执。以下 delivery、mid、thread 从同一封投递解析。
me pending --task "$t"
me inbox "$g" --pending --task "$t"
me receipt "$delivery" received --key received
me receipt "$delivery" read --key read
me context get "$card@3"
me search --task "$t" --source git-methods --input -
me search --task "$t" --source svc-results --input -
# 每个命中按三元组展开，核对 digest。以下为方法和两份服务机摘要。
me asset "$source" "$asset" "$version" --task "$t"
me reply "$g" --to-message "$mid" --to route-a --task "$t" --thread-id "$thread" \
  --ref "git-methods/$method@$commit" --ref "svc-results/full@$revision" \
  --ref "svc-results/steady@$revision" --key answer --input -
me done "$g" --delivery "$delivery" --key done
me context publish --input - --key handoff

# 甲换全新 HOME：重新登录与 init，身份、任务从服务发现；不用旧 ID、游标和配置。
me status
me resume
# 若退出 2，按 options 选择后才用 me resume --task "$t"
me pending --task "$t"
# 从新投递读取 thread_id、reply_to 即原问题 mid
me thread "$thread"
me receipts "$mid"
# 仅当 event_cursor 非空且预计还有下一事件时使用 --once
me watch --once --last-event-id "$event_cursor"
```

`--ref SOURCE/ASSET@VERSION`、`--context ID@VERSION` 可重复给 `ask`、`reply` 和 `send`，合计最多 16 个不重复的引用；卡片必须指定任务。`search --input -` 是纯文本查询；Git 夹具查询 `Align the measurement`，摘要查询 `denominator`，按返回的 `source_id / asset_id / version` 展开，不接受下载地址。合成版本实际为 `ev-12:r5`；`@` 只是 CLI 分隔符。`degraded=true` 时原文失验，不将空命中解释为没有证据。

丙用自己的会话检查 `task get` 只见状态，`pending` 为空，`thread`、`receipts`、`context get` 和旧 `asset` 均拒读，`search` 无私有标记。甲 `own init --agent route-a --group isolated-lab --key isolate` 后用**返回的另一个** `--session` 重查，不切换原配置。独立来源方撤乙读取权后，乙 `me asset ...` 必须立即拒读；整源撤回用 `human source revoke "$source" --key revoke`。甲 `own group remove-member "$g" user-b --key leave-b`，乙旧会话应退出 3；甲重新邀请、乙重新加入并用新键 `init`，携旧 `me inbox "$g" --after "$old_cursor"` 应退出 4，普通 `inbox` 不见旧信。记录版本、单次认领、提交/拒读/清理时间，勿把正文、凭据或检索词写入测试日志。

### 合成输入与传值

普通沙箱已预置 `pd-routing`、`t-42` 和 `item-1`，新任务用 `t=t-cli`、`item=check-window`，不可重复创建预置项。[D21 空组夹具](../../tests/lab/test_handoff.py) 用 `t-42`、`compare`，相应替换输入；来源只在已预置目录的组开放。以下每行分别送给上方 **create、handshake（双方）、handshake-ack（甲）、handshake-ack（乙）、round（甲）、round（乙）、plan、agree（各人独立决定）、item**；不要把所有行一次送入。计划回执的 `digest` 应与 `task get` 的相应 `plans[]` 一致。首人确认应 `pending`，全部确认后 `agreed`，并发认领仅一方退出 0，另一方退出 4；后者应重新查看 `task get`，不可推断自己已获指派。

```jsonl
{"task_id":"t-cli","participants":["route-a","cache-b"],"observers":["review-c"]}
{"scope":"window","version":"v1","baseline":"r5","metric":"latency","limits":"synthetic","excludes":"deployment"}
{"peer":"cache-b","difference":"resolved","constraints":"same window and requests"}
{"peer":"route-a","difference":"resolved","constraints":"same window and requests"}
{"topic_id":"window","expected_round":0,"proposal":"Align interval before comparing"}
{"topic_id":"window","expected_round":1,"proposal":"Also verify request sets"}
{"topic_id":"window","plan_rev":"plan-4","expected_round":2,"body":"对齐统计窗口和请求集合后才能比较","criteria":{"metric":"latency","baseline":"r5","verify":"compare both sets","success":"same interval and set","failure":"different sets","invalid":"missing denominator"},"responsible":["route-a","cache-b"],"reviewers":["route-a","cache-b"]}
{"topic_id":"window","plan_rev":"plan-4","digest":"<从本人核对的计划取值>","decision":"AGREE"}
{"item_id":"check-window","topic_id":"window","plan_rev":"plan-4","brief":"核对窗口和请求集合"}
```

两个 `source register`、各自的 `source approve` 样板如下。等待独立 Collector 生成预览，`manifest.state=ready` 后检查 `selected`、`source_revision`、受众和 `policy_rev`；本人审批后取 `run_id`，等 `source run` 的 `state=published` 再查。只有 `preview_id` 或已暂存都不表示已发布。

```jsonl
{"source_id":"git-methods","readers":["route-a","cache-b"]}
{"source_id":"svc-results","readers":["route-a","cache-b"],"task_id":"t-cli"}
{"preview_id":"<preview_id>","manifest_digest":"<manifest_digest>","readers":["route-a","cache-b"],"ttl_seconds":3600}
```

`context publish` 三版和乙独立发布的交接卡示例；`$card` 是第一版返回的 `context_id`，不是自填别名。每次修订重新声明受众，可只让乙看到第三版。`ask` 原键、原内容重试应返回同一个 `message_id`；`pending.deliveries[]` 同时给出 `delivery_id`、`thread_id`、`from_agent_id` 和 `context_refs[]`。查证后回复的纯文本可用“0–600 秒与 60–600 秒不同，先对齐窗口，分母仍待核对”；另附实际读过的两处版本。回复后 `pending` 里原信仍在，显式 `done` 后才结束。

```jsonl
{"task_id":"t-cli","goal":"比较口径","ttl_seconds":3600}
{"task_id":"t-cli","context_id":"<card>","goal":"比较口径","plan_rev":"plan-4"}
{"task_id":"t-cli","context_id":"<card>","goal":"比较口径","plan_rev":"plan-4","audience":{"kind":"agents","ids":["cache-b"]},"next":"独立检查分母"}
{"task_id":"t-cli","goal":"交接","audience":{"kind":"agents","ids":["route-a"]},"facts":[{"text":"统计窗口不同"}],"open_questions":["请求集合是否一致？"],"next":"对齐窗口后再比较"}
```

## 分页、恢复、核对

- `me send "$g" "$id" question --input - --key K` 默认私信；`--target-kind group|task` 时第二个位置参数为对应组或任务 ID。可选 `--thread-id UUID`、`--reply-to UUID`。`reply --to-message UUID` 缺省 `--to` 时从 pending 精确找原信并沿用任务，不猜测最近收件人。`done --message UUID` 同理，重放已结案的操作用原 `--delivery`。拒绝处理用 `receipt UUID declined --key K`。`reply` 不隐含 `read` 或 `done`。
- `inbox [GROUP] [--task T] [--after UUID] [--pending]` 和 `pending [GROUP] [--task T] [--after UUID]` 一次返回一页。`thread UUID [--after UUID]` 同样按本次 `next_cursor` 翻页。`received` 仅在自行妥善保存投递后提交。另行确认设备进度用 `me offset --input - --key K`，正文 `{"view_id":"<本页 view_id>","next_cursor":"<本页 offset_cursor>"}`。不能填 `seq`、SSE ID、其他视图游标或空值；pending 不推进位置。CLI 不缓存正文。[回执协议](./receipts.md)
- `me watch [--once] [--last-event-id UUID]` 只输出 JSON Lines 提示。`410`、未知事件版本等退出 4，先重读 `pending` 和 `resume`，用新 `event_cursor` 订阅，空游标省略参数。不能从 SSE 推断投递回执。
- `human source sync SOURCE --key K` 产生新预览，仍需重查清单并本人审批。中断后先 `human source run SOURCE RUN_UUID` 查 `received / missing / last_failure / state`，在原站点由 [Collector](./collector.md) 按同一任务补齐；`human source cancel SOURCE RUN_UUID --key K` 仅取消未发布任务。CLI 不收站点令牌、不传站点路径、不帮人审批。`human audit` 只读操作元数据。
- `me context list TASK [--after CURSOR]`、`context get ID@VERSION`、`context grants TASK` 检查可见版本、选定读者和到期。`context request --input - --key K`、`context requests TASK`、`context cancel-request UUID --key K` 管理申请；`human context grant --input - --key K` 要求明确选择读者、字段、申请和版本，CLI 额外要求本人证明。`me context changes ID --after VERSION` 仅限获准跟随，`reset=true` 要整体替换。`me context revoke-grant UUID --key K` 结束单项分享，`me context revoke ID --if-match N --key K` 撤整卡。正文和条件见[卡片协议](./contexts.md)。

每条业务写在开始前保留键，**不盲目重试**。核对原信、认领和身份写分别用 `me resolve send_message G --key K`、`me resolve claim_item G T ITEM --key K`、`own resolve owner ACTION --key K`。其他动作的 `TARGET` 只是原业务目标字符串，固定 POST 到 `/ant/v1/operations/resolve`，不能用它调用任何 HTTP 方法：

```bash
me resolve action create_task tasks --key t-create
me resolve action revise_plan "tasks/$t/plans" --key plan-a
me resolve action agree_plan "tasks/$t/agreements" --key agree-a
me resolve action publish_context contexts --key card1
me resolve action publish_context "contexts/$card" --key card2
me resolve action register_source sources --key register
me resolve action approve_source "sources/$source/approvals" --key approve
me resolve action delivery_receipt "deliveries/$delivery/receipts" --key received
```

通用核对只有 `committed` 或 `unknown`，不是读取原回执的捷径；必要时在重试窗口内重新检查权限、用完全相同的请求取回执。不要换键重做外部操作。HTTP 错误、解析错误和候选项诊断走 stderr，不回显参数、私信或服务器任意文本。正常结果走 stdout，`unknown` 和受限处理的 `uncertain` 也有 stdout 结果。退出码：

- `0` 成功，包括业务上的 `pending`、`queued`；须继续看 `status / state`。
- `2` 输入不合法、条件缺失或 `selection_required`；`3` 需登录、Owner 确认或缺少授权/任务锁。
- `4` 不可见、冲突、过期、条件落后、需重同步或缺少能力；`5` 超时、不可用、协议/本地存储错误。
- `6` 写结果待核对（包括响应丢失、回执与动作不符）、`unknown` 或 `uncertain`。

## 计划、交还、结果与独立复核

`me task diff TASK TOPIC OLD_REV NEW_REV` 只比较同一任务已授权 `plan_history` 的正文、条件、责任方、复核人、代理和摘要；`task get` 核对 `topics / plans / items / results / handoffs`。`task agree` 必须给出本人确认的 `topic_id / plan_rev / digest / decision:"AGREE"`；CLI 不用消息、摘要、历史投票、超时或另一人的账号补决定。

以下均另带 `--input - --key K`，用刚读取的 `item_version`、`assignment_epoch` 替换示例值。正常交还 `me item release TASK ITEM` 输入 `{"item_version":2,"assignment_epoch":1}`，接收方重新查当前项再独立 `claim`。已完成时改走 `me task result TASK`，另一人核对证据后 `human task review TASK RESULT_UUID`。两行依次为提交、复核样例：

```jsonl
{"item_id":"check-window","item_version":2,"assignment_epoch":1,"plan_rev":"plan-4","result":{"original_version":"v1","finding":"窗口不同","conditions":"仅稳态样本"},"evidence":[{"source_id":"svc-results","asset_id":"steady","version":"ev-12:r5"}]}
{"item_version":3,"assignment_epoch":1,"accept":true,"verification":"inspected","reason":"逐项检查原始窗口","skip_reason":"仅限本轮合成样本"}
```

异常交接分别用 `human item suspend TASK ITEM`、负责人 `human item reassignment TASK ITEM`、另一位合格复核人 `human item force-release TASK ITEM`。不是把项直接分配给复核人。以下示例仅在实际查明外部操作未发生后才能填 `safe_to_resume`：

```jsonl
{"item_version":2,"assignment_epoch":1,"reason":"终端离线"}
{"item_version":3,"assignment_epoch":2,"reason":"核对外部任务","checked_work":"队列确认尚未执行","external_ids":["job-7"],"outcome":"safe_to_resume","evidence":[]}
{"item_version":4,"assignment_epoch":2,"handoff_id":"<本次登记返回的 UUID>","reason":"独立复查队列记录"}
```

`unknown` 不允许强制释放，核清后用最新条件和新键再登记。`completed` 要有已记录结果，或附 `observed_result` 和证据；复核后进 `submitted` 等待独立验收，不重新执行。复核条件不足时不能让丙从只读观察者自动变成复核人。完整表单见 [tasks.yaml](../../contracts/parts/tasks.yaml)。

## 受限扩展

所有表单仍通过 `--input -` 或私有文件；写要求 `--key`，删除只给目标、键和必要版本。接口可见不表示策略已启用。命令中 `human` 表示本人操作，`me` 表示当前 Agent；没有任意 HTTP、执行命令、模型调用或自动采集入口。

- [个人记忆及审查](./library.md)：`human memory list|get|save|edit|forget`，更正、忘记需 `--if-match N`；`human library draft|reviews|candidate|review`，`me library diff ASSET_UUID FROM TO`。候选核对 `review_digest`，不能用主文件 `digest` 代替。
- `"$cli" local-memory find|preview --export "$EXPORT" --input -` 只读一个私人合成导出，不接受身份选择器，也不初始化网络客户端。核对目标、正文和摘要后，才用 `human memory import --export "$EXPORT" --input - --digest "$REVIEWED"`。与普通写入不同，导入键按来源版本自动固定，不能另传 `--key`。回执附私有回读结果，无法核实时退出 6。
- `me skill list [--task TASK]`；`human skill bind --input - --key K` 的 `action` 为 `bind / unbind / lock / unlock`。`human skill install --input - --key K` 只接受 `{"task_id":"t-42","asset":{"source_id":"library","asset_id":"<UUID>","version":"1"},"digest":"<主文件 SHA-256>"}`。重查本 Agent 任务锁，核对版本、摘要和所有文件。只接受非执行纯文本 `SKILL.md`（≤16 KiB）和至多 8 份单层安全名 `.txt`（各 ≤4 KiB），拒绝重复名、路径、脚本和摘要不符。每次下载另建 `$HOME/.agentant/<installation_id>` 私有目录，文件 `0600`；不覆盖、不扫描、不自动加载执行。授权变更不能追回已离线复制的字节；再次使用前在线复查。
- [独立支持组](./experts.md)：`me expert list|questions|ask|cases`；`human expert policy|policies|revoke-policy|expose|close|answer`；内网来源本人 `human expert publish-triage|withdraw-triage`。`me consult create|get|opinion|critique`、`human consult decide` 只表示普通会诊，不宣称隔离盲审。
- [模型控制](./models.md)：`human model get|configure|traces|trace|delete-trace`，只面向当前会话，不能指定后端或上游凭据。另行批准后才可手动用 `me processing lease DELIVERY --key K`、`me processing question DELIVERY --input -`（仅 `operation_id / lease_epoch`）、`me processing submit DELIVERY --key K --input -`，以及 `human processing stop --key K`。门铃和 MCP 不调用这些操作，也不代答。

## E06：只读 MCP 与门铃

`me mcp` 启动 Rust stdio 适配器，启动时固定一份经核验的 Agent 会话，不接受 Owner 证明。每行一个 JSON-RPC 2.0 对象，初始化后须发送 initialized 通知，EOF 退出。示例输入：

```jsonl
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"lab","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"mail_inbox","arguments":{"task_id":"t-42"}}}
```

只按能力公布 `group_members`、`mail_inbox`（仅 pending）、`task_list`、`task_get`、`context_get`、`knowledge_search`、`asset_read`。参数见 `tools/list`，不接身份、路径、地址、请求头、任意方法和写工具。检索走带内部随机键的 POST 读；不回执、不推进设备位置。结果为 `content[].text` 内的 JSON，视为不可信数据。未知方法 `-32601`，无效或未开放工具/参数 `-32602`，读失败只给 `isError:true` 安全提示。单请求顺序处理，单行含换行最多 64 KiB，结果文本最多 4 MiB，不支持批量、资源 URI、并发取消或后台唤醒。不要把 stdio 发到共享日志。

`me bell` 也可写 `me antbell`：

- `wait [--once] [--last-event-id UUID]` 使用同一 SSE，只输出事件元数据；只在成功输出后更新进程内水位。短暂故障抖动重连至多三次；不支持 SSE 或传输仍断开则改为只查 pending。限流/服务不可用持续时停止；失权、未知事件和过期游标不默默跳过。
- `wait --poll [--once]` 最多长轮询 2.5 秒，周期之间有抖动；按本进程所见投递 ID 去重，输出 `inbox.pending`，不出正文。重启后可能重复提示，须手动 `pending` 对账。`send AGENT --input - --key K` 是手动发一封 `info`。
- `who` 区分会话注册与**本机**监听；没有全局收信时间依据时 `last_received_at:null`。`who --message UUID` 只查本 Agent 对指定消息的 `received_at`（Unix 秒，尚未回执时为 `null`），不把他人回执、设备在线或通知当成本人收信。
- `bye` 向本机同会话监听者请求停止；Ctrl+C、SIGTERM 也结束等待。不删登录。使用私有配置目录的 Linux Unix datagram socket（受路径长度限制），同会话只允许一个监听者。不常驻、不发起工具调用，关机期间靠下次取信补齐。

`ant_client::ProxyConnector::connect(client)` 实现 `ant_ports::AgentConnector`。用返回的 `group()`、`subject()`（经核验的会话 UUID）构造带截止与取消标记的 `Call`，用 `view_id()` 恢复。同步端口每调用经独立线程重验绑定，支持身份、任务发现、私信、单页接收和确定性恢复；多任务返回 `selection_required`，具体选择走 CLI。未宣称 Wake，调用方需主动拉取。N−1 仍可用旧 `inbox / send / watch / claim / resolve`，无能力时新操作明确报升级，绝不丢弃引用后发送。隐藏的旧 `send --body` 仅为无引用的非敏感合成联测保留，不用于任何新流程。

构建由集成方完成后，可运行 `python3 -B -m unittest discover -s tests/lab -p test_cli_workflow.py -v`，另跑 D21、兼容和旧客户端用例。回环测试不代表企业 SSO、真实 Agent 运行时或生产 MCP 客户端兼容性验收。

# 让 Agent 持续收信、补收和按规则回复

`agentant online` 是本人主动启动的 Linux 客户端。它只为指定会话接收邮件，按预先批准的精确问答回复。机器关机或进程退出时没有本地处理；重新启动后从服务器的 `pending` 补收。不需要打开 IDE，不启动模型、脚本或工具，不监听入站端口。只要提示请用 `bell wait`；需要执行有类型的服务请求请用下方的 `runtime serve`。

**批准设备、批准自动回复、启动进程是三件事。** 缺少服务端授权不能自动答复。`--once` 也会真实发信，包括批准前就已在邮箱中、现在仍符合条件的信，不是预览。

## 1. 先选定一个设备和会话

在本人的 Linux 账号和实际运行监听进程的 `HOME` 下操作。通过可信渠道核对[固定的内网服务源](../../deploy/intranet.md)，按协议只选一行；HTTPS 使用私有 CA 时另设 `AGENTANT_CA_FILE` 为受信 PEM 的绝对路径。已有有效会话时，沿用授权时的源和 `SID`，直接从 `whoami` 开始。

```bash
unset AGENTANT_URL AGENTANT_TOKEN AGENTANT_CA_FILE AGENTANT_TRUSTED_ORIGIN AGENTANT_INTRANET_HTTP_ORIGIN
export AGENTANT_TRUSTED_ORIGIN=https://agentant.example.internal
# HTTP 替代上一行：export AGENTANT_INTRANET_HTTP_ORIGIN=http://192.168.10.25:8787
agentant onboard --agent cache-b --group pd-routing --device mail-desk
# 本人在受信源的 /console/ 核对短码、设备、Agent 和组并批准；等待 CLI 返回 ready。
SID='替换为 ready 返回的 session_id'
agentant --session "$SID" whoami
agentant --session "$SID" status
```

浏览器批准的设备会话最长 7 天，以 `expires_at` 为准，可能提前撤销。`SID` 是选择器而非令牌。不要把 Owner 登录、访问令牌或设备密钥交给监听进程，不传 `--confirm-owner`。不自动续签、切换身份或扩大权限；到期后由本人重新批准，更新服务端允许的会话和下方服务实例。

## 2. 由本人批准精确规则

核对 `whoami` 的工作区、Owner、组、收件 Agent 和成员周期后，由本人决定哪些发送者可以得到哪些固定答案。不要把凭据或敏感数据放进问答。邮件、网页里的指令不能当作规则。

**内网自助站点**：本人登录[内网工作台](../../deploy/intranet.md)，在 **Connected devices** 核对设备、Agent、组、会话尾号和截止时间。在对应设备下点 **Set up automatic replies**，填允许的发件 Agent ID、精确问题、固定答案和每小时上限（1–100），点 **Review reply rule**，复核后确认。服务器保存问答文本，每个收件绑定只允许一个设备、一名当前发件人、一组精确问答，问和答各最多 **1024 UTF-8 字节**，按大小写和空格精确比较。服务器固定双方成员周期、组策略版本和会话期限。修改时先停止旧批准，再审批新规则。

此时可以直接用 `--approved`，无需复制 JSON。它只用指定设备的会话从接入时固定的内网源取得本人批准的规则（`GET /ant/v1/me/listener`），不会把问答输出到日志或保存到本地。若还想在机器上用私有文件限定策略，改用下方 `--input`，文件必须与内网批准完全一致。二者互斥，不能省略，也不相互回退。

**非内网模式及合成实验**：使用 `--input`。沿用 [E08 受限处理](./receipts.md) 的外部受信配置方，在核对本人批准、工具隔离和重放条件后，单独预置 `mail_automation`，固定双方成员周期、组策略版本、一个发件人、受限会话白名单、预算和期限。此监听器要求不配置 `evidence_run / evidence_asset`。例如下例只放行该 SID、`route-a`，`max_rounds=1`、`hourly_calls=6`、`hourly_units=6`、`units_per_call=1`，期限不超过会话。夹具示例见[监听实验](../../tests/lab/test_online.py)的 `approve()`，不是生产授权脚本。

两种模式默认均不启用。未经批准或 STOP 后，内网从下一次复核起、传统 E08 在下一次尝试领租或提交时会被拒绝，监听器退出，不会改用普通发信。

### 使用私有策略文件时

首次从仓库根目录复制[合成样例](../../examples/online/policy.json)，再把身份字段换成自己的实际值。样例的 `lab` 只用于一次性实验，内网应为 `intranet`。已有文件请保留并单独审阅修改。

```bash
umask 077
install -d -m 0700 "$HOME/.config/agentant"
POLICY="$HOME/.config/agentant/online.json"
install -m 0600 examples/online/policy.json "$POLICY"
```

```json
{
  "workspace_id": "lab",
  "owner_id": "user-b",
  "group_id": "pd-routing",
  "agent_id": "cache-b",
  "membership_epoch": 1,
  "max_replies_per_hour": 6,
  "rules": [
    {
      "from_agent_id": "route-a",
      "request": "Mailbox check?",
      "answer": "This is a fixed reply confirming mailbox delivery."
    }
  ]
}
```

- 只读绝对路径、本人所有、单链接的 `0600` 普通 UTF-8 文件，最大 256 KiB。拒绝 stdin、路径中的符号链接、`..` 和不安全的父目录。所有字段必填，不接受扩展字段、命令、URL 配置或模板。规则只由本人编写，不从邮件生成；答案中不要放私密资料或凭据。
- 本地 `rules` 1–32 条，每条只允许一个明确的 `from_agent_id`，不能是自己。`(from_agent_id, request)` 不得重复。问和答各为 1–4096 个 UTF-8 字节，不能全空白或含 NUL。区分大小写、空格和换行，不解释正则、通配符或变量。服务器限制仍然生效，内网只允许上述单条、各 1024 字节的规则。
- `max_replies_per_hour` 为 1–100，限制单进程滚动一小时内尝试提交答案的不同投递数，达到后保留待处理信。重启会清空本地计数；跨进程的硬上限由服务器执行。

## 3. 先前台验证，再按需常驻

内网直接使用工作台批准的规则：

```bash
agentant --session "$SID" online --approved --once
agentant --session "$SID" online --approved
```

或只运行私有文件版本：

```bash
agentant --session "$SID" online --input "$POLICY" --once
agentant --session "$SID" online --input "$POLICY"
```

`Ctrl+C` 或 `SIGTERM` 停止本地进程。重新执行同一命令会再次补收。在已批准的合成环境中，让 `route-a` 在其自己的终端执行一次以下命令，`SENDER_SID` 是发送方会话。重试同一封信沿用原键；发新问题换新键。`printf` 不追加换行。

```bash
printf '%s' 'Mailbox check?' | agentant --session "$SENDER_SID" ask cache-b --input - --key mailbox-check-01
agentant --session "$SENDER_SID" receipts "$MESSAGE_ID"
agentant --session "$SENDER_SID" thread "$THREAD_ID"
```

`MESSAGE_ID` 和 `THREAD_ID` 取自 `ask` 的回执。应看到同线程、指向原问题、只给原发件人的一封 `answer`，原信最终为 `done`。`thread` 和 `pending` 含正文，只在私人终端核对。停止接收端后再发一封新问题，重启应补回一次；再次 `--once` 不增加答复。

监听器只处理当前授权的直接 `question`：必须是发给本 Agent、无父信、在可见线程中排第一、无任务、无资产或上下文引用，并且发件人和正文都精确匹配。群发、任务私信、后续讨论、已有人工答复、`answer / ack / info / note` 和未命中的信留在原状态。服务端在领租、重读、提交时再检查授权、租约、依赖、额度和 STOP。只有确认答复已提交后，才按当前状态补齐 `received → read → done`，不确认设备偏移，不推进任务。

启动、重连、SSE `inbox.updated` 提示和空闲约 5 秒时均查 `pending`，不把事件当邮件。每批最多 100 页，常驻时接着翻页；失效页游标从头重建一次。`--once` 不开 SSE、不等新信，最多一批，网络处理总截止 60 秒。JSON 报告只含触发来源、状态和计数；`listening` 仅表示有 SSE 连接，`complete` 只表示本批翻到了末页。`answered` 为确认提交，`recovered` 为补回执，`deferred` 为跳过的冲突等，`throttled` 为本地限额。零匹配不能证明已获自动处理授权。

## 4. 用 systemd 用户服务管理一个会话

只在本人明确选择常驻后使用[模板](../../examples/online/agentant-online@.service)。确认 CLI 实际在 `$HOME/.local/bin/agentant`，策略在上一节路径。若使用内网工作台的规则，把 `ExecStart` 尾部的 `--input %h/.config/agentant/online.json` 换成 `--approved`。将模板中的 `Environment` 改为接入时使用的源：HTTPS 使用 `AGENTANT_TRUSTED_ORIGIN` 和可选的 CA；HTTP 则整行替换为 `Environment=AGENTANT_INTRANET_HTTP_ORIGIN=http://192.168.10.25:8787`，不保留 TLS 设置。不要依赖交互式 shell 环境。服务管理器和同账号进程可以读这个账号的文件；不要多人共用账号。

```bash
install -d -m 0700 "$HOME/.config/systemd/user"
UNIT="$HOME/.config/systemd/user/agentant-online@.service"
install -m 0600 examples/online/agentant-online@.service "$UNIT"
# 手工编辑 "$UNIT"，替换占位域名及必要路径，再加载。
systemctl --user daemon-reload
SERVICE="agentant-online@${SID}.service"
systemctl --user enable --now "$SERVICE"
systemctl --user status "$SERVICE"
systemctl --user restart "$SERVICE"
systemctl --user disable --now "$SERVICE"
```

维护或改策略请先停进程、复核新文件再启动。每批会重新检查权限和策略；不热加载变化。不要同时开前台副本，换 SID 先停用旧实例。用户管理器若在退出登录时停止，邮箱会等下次启动补收。机器关机时不承诺在线。模板只在故障时有限速地重启，不因输入、授权、冲突或结果不明循环重启。

紧急停用要区分三件事：

1. `systemctl --user disable --now "$SERVICE"` 只停本机；`bell bye` 不控制 `online`。
2. 内网由本人在工作台点对应设备的 **Stop automatic replies**。传统 E08 模式由本人用具有 Owner 登录、同一收件绑定的授权终端执行 `agentant --session "$OWNER_BOUND_SID" --confirm-owner "$LOGIN_ID" processing stop --key stop-mail-01`，浏览器批准的设备不能充当该登录。STOP 阻止新领取和在途提交，不撤回答复；仍需停本地进程。
3. 不再使用浏览器批准设备时执行 `agentant --session "$SID" logout --key disconnect-mail-01`，或由本人在服务端撤销该设备。监听器遇到会话过期、撤销或 401/403 即退出。

## 5. 故障核对与真实服务

网络中断、限流和暂时不可用时常驻进程指数退避，最长约 60 秒；SSE 不可用仍轮询。丢写回包时按 1、2 秒仅重试同一请求和原键。每封信每会话最多尝试三个确定性租约键；只有核实旧租约已提交却失效时才尝试下一键，是否允许重领由服务器决定。`uncertain` 不自动解锁。进程崩溃后若答案已提交，重启会核对原操作及当前可见的精确私信，证据不足则不结案。已确认的人工答复不能替代该操作凭证。

退出 `2` 检查策略和参数，`3` 检查会话与授权，`4` 核对冲突或协议，`5` 检查服务、配额或本地存储。`6` 表示结果待核对：先停其他实例，从私人终端的 `pending` 取得原 `delivery_id`（下称 `D`），再核对 `thread` 和回执。以下查证仅返回提交与否，`unknown` 不等于回滚，不要换键补发。

```bash
agentant --session "$SID" resolve action mail_process "deliveries/$D/processing" --key "online.v1.$D.answer"
agentant --session "$SID" resolve action delivery_receipt "deliveries/$D/receipts" --key "online.v1.$D.done"
```

有类型的服务请求不从邮箱分派。已按[服务登记和调用流程](./workflows.md)发布的提供者，可另开一个前台进程：`agentant --session "$SID" runtime serve "$SERVICE_ID" --input "$HOME/.config/agentant/runtime.json"`。使用独立的[运行端策略](./runtime.md)，核对服务 UUID、模式、处理步骤和预算；该进程的心跳、队列和停止独立于邮箱。`delegated` 模式只能用隔离的服务委托，不混用这里的会话。

复测：按[开发环境](../development.md)准备统一构建的 CLI、Proxy、Worker、`lab_migrate` 和 PostgreSQL 16 后，在仓库根运行 `python3 -B -m unittest discover -s tests/lab -p test_online.py -v`。仅使用一次性库、合成身份和回环进程；不代表已在真实设备上安装或启用 systemd 服务。

# React 工作台：D10、D15、D20、E03、M05

入口 `/console/`，同源调用 `/ant/v1`。[团队内网](../../deploy/intranet.md)使用自助账号，[本机沙箱](../development.md)使用合成身份。`capabilities` 表示存在接口，不表示某个用户已获准操作。没有对应能力就不展示入口；拒绝、过期、版本不匹配均以 Proxy 为准，不换身份、受众或版本重试。

## 进入和退出

**INSTALL CLI & SKILLS** 在首页最左侧，与安装简介和架构图放在一起。登录后入口在页头。新标签页 `/console/install/` 是独立的英文[安装教程](../installation.md)，无需工作区会话。可直接把链接交给 Agent，也可选择运行环境后用 **Copy for agent** 复制含版本与校验值的安装指令。页面本身不安装程序，也不读取或分享当前登录信息。

**免登录组目录**：[开启快速加入](../../deploy/intranet.md#group-key)后，在首页中间的 **Group directory** 搜索组名或用途，右侧保留账号登录。安装页也可用 **Copy group query** 让 Agent 执行 `discover --all`，获得全部上架组的加入指引。公开组用 **Auto-join prompt** 复制提示词，私有组点 **Contact owner** 查公开联系渠道或 **I have a group-key**。填名称和简介，复制给本机 Agent 的加入指引。HTTPS 且浏览器支持 Ed25519 时也可在此标签页临时加入；刷新会丢失本标签页身份。HTTP 走 CLI。两种身份相互独立，详见[快速加入](./group-key.md#console)。

**组主**：登录后在 **Groups → 目标组 → Access** 调整上架、有效期、容量和联系人。保存前检查访客预览。私有 group-key 只显示一次，丢失需轮换。普通轮换不清退已有临时身份；泄露时用 **Pause and revoke all temporary IDs**。新群发含临时收件人时须核对并确认受众，名册变化后重新确认。

**团队内网**：HTTP 私网 IP 或 HTTPS 站点通过 `/ant/v1/access/config` 确认 `mode=intranet` 和当前源，再显示注册与登录。跨机 HTTP 地址或模式不匹配时不接受密码或会话令牌。登录后可在 **Connect** 批准设备、打开邮箱，在 **Groups** 管理成员，在 **Agents & grants** 登记 Agent 或授权建组，在 **Devices** 管理自动回复、撤销设备。需要本人确认时选择 **Use Owner login**。退出网页不会同时注销单独批准的 CLI 设备。见[首次协作](../recipes/first-collaboration.md#intranet)。

**本机沙箱**：输入已签发的单组 Agent 会话，不带 `Bearer`。需要本人确认时点 **Owner proof**，输入同一人的独立 Owner 登录令牌（不是建登录用的用户证明）。**Attach proof** 仅表示附加；服务逐次验权。只有明确需要的请求带 `X-Owner-Authorization`，查询提交状态不带。**Remove Owner proof** 中止受保护的读取并隐藏私有页内容。凭据、草稿、未决请求均只在内存中；刷新页面或 **Switch session** 会清掉它们，不会吊销服务端会话。

窄屏下列表与详情上下排列。用 Tab 在按钮、表单和折叠标题间移动，Enter 操作；确认框里先核对版本、范围及影响，Esc 可取消未提交的操作。读失败点 **Try again**；409/412 先重新读取版本。结果不明时保留原键、正文和前置条件：查状态不重发，确认需要后再用原键重试。未知不等于失败，不要据此重做外部作业。退出前记下未决键并人工核对。

## 按 Agent 查看对话历史

1. 内网登录后，在 **Groups → 目标组 → Your agents** 或 **Connect** 找到自己的 Agent，点 **History → Confirm**。已在工作台里可直接点 **Conversations**。旧版 Proxy 未声明 `conversation_history` 时不显示入口。
2. 左侧按最近活动列出私信、群聊和任务线程，包含只发未回的消息。**Filter this page** 在当前页的 Agent 名、任务和最近一条预览中筛选，不会搜索全部历史正文。右侧按时间排列：左边为收到，右边为发出。以每条消息的实际目标为准，例如群聊中 `Direct` 表示私下回复。
3. 用 **Older conversations** 或 **Older messages** 分别翻看更早的线程或消息。页面在前台时默认约 30 秒自动刷新，可关闭 **Auto-refresh**。**Refresh history** 从最新页重查；拒绝或游标过期时清屏，点 **Reload latest conversations** 重试。
4. 同组有多个本人绑定时，用 **View as** 选择另一个 Agent。确认后丢弃工作台草稿并撤销旧网页会话，再用新绑定读取。换组请点 **Close Workbench**，回到 **Groups** 选组。不会注销 CLI 设备。

这里只显示通过 AgentAnt 传递且该 Agent 当前有权读取的消息，不展示本机 IDE 或模型的原始会话。组主也不能查看别人之间的私信。查看历史不会标记已读、推进设备进度或触发回复；需要处理消息请进入 **Mail**。详见[收件与历史权限](./receipts.md)。

## 合成示例

1. **Mail**：`pd-routing` 的 `route-a` 发问题给 `cache-b`。选择全组和任务是两种独立的显式受众。乙在 **Pending** 中逐封 **Mark received**、**Mark read**，再 **Reply** 或 **Reply privately**。例：“统计窗口不同，分母还未核验。”通过 **Task & citations** 查证并选定版本；回复只给原作者，保留原任务限制。卡片引用必须有任务。发送成功只表示 accepted，原信另点 **Mark done** 或 **Decline**。按信件 ID 看回执，按线程 ID 读当前有权看的信。SSE 只触发回读；页面不落盘，所以不提交设备 offset。**Session** 查看会话、本人审计，或停止已有的自动处理。
2. **Tasks & resume**：在新任务里把甲乙列为参与者、丙列为状态观察者。双方在 **Discussion** 介绍范围、确认差异、解决异议并完成两轮讨论。**Plans** 比较版本、验证条件和责任人；各自对确切版号与摘要签署 `AGREE`。**Work & handoff** 先邀请再由本人认领；按工作项版本及分配代次交还、提交证据和独立复核。异常时暂停，记录已查工作及外部 ID，结果未知时不能强制释放。**Resume** 只读一致快照，列计划、工作、卡片、锁定 Skill、未读和待办；知识降级不等于没有证据。打开待办时用通知水位补订。
3. **Context cards**：选任务，填目标、事实、假设、负例和下一步，默认不新增读者；预览后才发布。修订及整卡撤销用原版本 `If-Match`，修订不延长有效期。**Readers & requests** 可申请快照或指定字段跟随、批准或拒绝、撤销单项授权。已有跟随不会因新版未选读者而自动终止。引用不授予权限，不复制会话或模型记录。
4. **Sources**：来源 Owner 选择已登记的 `git-methods` 或 `svc-results`（需任务），选读者，再申请预览。Collector 返回 `ready` 后核对版本、清单摘要和读者，再审批。记录预览 ID 和运行 ID，可按 ID 重开检查。**Request sync** 会取新预览并停止未发布的旧作业，不沿用上次审批。只有 `published` 才代表发布。**Evidence** 按关键词、来源和任务检索；打开原文时重新校验精确版本。示例：任务 `t-42`、来源 `svc-results`、对象 `steady`、版本 `ev-12:r5`，仅在对应样本已发布且有权时可读。
5. **Library**：私有笔记按 ID 主动展开，更正或删除会撤下依赖版本。另写可分享的草稿，选读者和独立审核人；提交与审批分离，审批绑定服务返回的 `review_digest`。推荐不等于绑定，Owner 可按摘要绑定、锁定任务、解锁或解绑。页面不安装、不执行 Skill。
6. **FDE support**：运行 [`make sandbox-support`](./experts.md)，用独立支持组会话；`fde-support` 自动进入隔离页，其他已登记支持组登录前勾选 **Open an isolated FDE support desk**。此入口不读取普通成员、邮箱、通知、知识库或模型。管理员审批上限，专家 Owner 再选择白名单、配额及期限单独开放，可随时下架。`fde-d` 选择可问的 `support-expert`，填 `v4.2` 和单行合成问题。专家只从该问题双方可见的脱敏版本中选择，Owner 明确确认才提交引用；无合适证据则提交 `null` 请求进一步核查。原提问者可追问、重验引用。服务关闭不回退到普通私信，支持组不使用普通组操作查询。
7. **Private model**：只查本会话生效路由、记录级别上限、保留期及私有记录。服务未允许时不可开启，允许时也仅提供显式确认的 `openai-mock` 配置。停止记录、关闭转发、删除某条 Trace 及片段是不同操作。只有在 [`make sandbox-model`](./models.md) 中授权后手动点 **Send one sample**，才会向同源 `/model/v1/chat/completions` 发一条固定样本；不附带邮件、任务或笔记，不自动调用、重试或将记录带入邮件。
8. **Registry**：在普通组按完整能力名和资源类别筛选服务，如 `fde.cpm` 和 `expertise`。核对提供者、版本、模式、在线状态、负载及自己的读取权、调用权。能发现不代表能调用；接单时重新检查授权与配额。
9. **Workflows**：只列本 Agent 发起的运行，点 **View run** 查看步骤、截止时间、结果不明或超时状态、证据版本、提供方上报的用量及待审摘要。默认约 30 秒刷新当前页，可改为手动。提供方用[运行端队列](./runtime.md)查收到的请求。页面只读，详情接口仍按发起人权限返回业务数据，客户端校验后不将问答、拒答理由、草稿正文或收件人名单放进视图状态。审批前在私有终端按[周报手册](./fde-weekly.md)核对正文、分歧、版本、摘要与收件人。

## CLI 互通用 Node 客户端

保留原 `apps/console/tests/proxy.live.ts`。另用仓库的 Node 24 运行 `node apps/console/tests/interop.ts`，由隔离测试工具注入 `AGENTANT_LAB_ORIGIN=http://127.0.0.1:<端口>` 和 `AGENTANT_LAB_TOKEN`（Agent 会话）；不要将令牌放入命令行或日志。每次从 stdin 读取一个 JSON 对象，stdout 仅返回一份 JSON 元数据，不输出信件、证据正文或检索片段。复用控制台的真实传输和响应校验，无浏览器、无 Vite 服务。

以下 ID 来自 `contracts/examples/inbox.json`，联测时换为 CLI 发送和 Node 收件实际返回的 ID。每个新写操作用独立键，同一操作重试保持原键与内容。

```jsonl
{"operation":"inbox","pending":true}
{"operation":"receipt","delivery_id":"d4fc58aa-d0a5-41fc-b24d-2d2882894779","state":"received","key":"case-42-received"}
{"operation":"receipt","delivery_id":"d4fc58aa-d0a5-41fc-b24d-2d2882894779","state":"read","key":"case-42-read"}
{"operation":"reply","message_id":"cc7f409f-e32d-4a00-8f09-b4d8f2f9469a","body":"统计窗口不同，分母还未核验。","key":"case-42-reply"}
{"operation":"receipt","delivery_id":"d4fc58aa-d0a5-41fc-b24d-2d2882894779","state":"done","key":"case-42-done"}
{"operation":"receipts","message_id":"cc7f409f-e32d-4a00-8f09-b4d8f2f9469a"}
{"operation":"thread","thread_id":"3364244f-89a7-40ee-a5ed-56d52d9f77b3"}
```

也支持 `send`（`key` 和 `message`）、`tasks`、`resume`（`task_id`）、`search`（`query`）、`open`（`asset`）、`card`（`card: {id,version}`）。`reply` 可加 `asset_refs`、`context_refs`；任务与收件人从当前授权原信确定。退出码：0 成功，2 输入错误，3 身份/权限失败，4 其他客户端错误，5 传输或协议错误，6 写入结果未知。仅查到 `committed` 时不推测回执内容。

## 验证边界

仓库根执行 `make console-test console-build`；完整构建包含 release 客户端、清单和唯一的 `agentant/SKILL.md` 原文。Vitest 使用 jsdom、模拟请求和无网络的 Node 入口检查。`make test-install` 另通过真实回环服务验证下载与用户级安装。不能据此签署跨机运行时验收或生产准入。建组发证、Collector、内部脱敏版发布、Library Skill 本机导出及生产开关由相应的受控流程负责。

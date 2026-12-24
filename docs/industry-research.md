# Agent Mem Hub 业界调研与选型建议

> 2026-12-24 · 内部立项评审 · 基线 `23b8bc8` · [架构设计](./agent-ant-memory-design.md) · [执行计划](./agent-ant-memory-execution.md) · [总体架构图](./agent-ant-architecture.svg) · [仓库首页](../README.md)
>
> 研究问题：能否采购或复用一套现成产品，让不同成员的 Agent 在保留各自客户端和模型的前提下，可靠地交接工作、共用经过批准的知识，并能向 FDE 开放有限的专家问答？

**阅读路径**：[结论](#decision) · [如何比较](#method) · [整套路线](#routes) · [协作与协议](#collaboration) · [记忆后端](#memory) · [知识与 FDE](#knowledge) · [可靠性与技术栈](#engineering) · [模型代理](#gateway) · [计划复核](#delivery) · [G0 验证单](#g0) · [效果评估](#evaluation) · [成本与退出](#cost) · [出处与复核](#evidence)

<a id="decision"></a>
## 1. 立项结论

**建议先批准三周的阶段 0，保留 Rust + PostgreSQL 的协作服务，把工作台、知识检索和模型转发作为三个可以单独拒绝的选项。** 在核对的方案中，没有找到一份能同时证明以下行为的现成契约：两个不同 Owner 的异构 Agent 可首次互发私信、逐封独立处理、换机找回原任务，且撤权后旧引用失效、关闭记忆或模型服务仍能收信。这个结论限定于所查版本，不代表市面上没有可定制的产品。

可以用一个问题筛掉大多数不等价的替代方案：**甲在同一线程给乙和丙发两封信，乙只办完第二封后关机。换机时，能否准确显示乙的第一封仍待办、丙的两封均未处理，且不触发任何任务重做？** 线程已读位置、一次工具调用成功、对话已归档、向量已入库，都无法单独回答它。

建议评审会作出五项决定：

1. **自研到业务事实为止。** 平台负责身份与成员周期、收件人与逐封回执、计划实名确认、唯一认领与异常交还、批准发布和撤回。复用企业身份、数据库、对象存储、检索引擎和已有模型连接，不重造聊天客户端、通用运行时或向量数据库。
2. **冻结最小可用组合。** CLI、轻量网页、Proxy、分角色 Worker、Collector、同步持久化的 PostgreSQL 和受控原文目录。OpenAgents 先证实可只做入口；OpenViking 先证实能按权限检索并追溯版本。两者都不是收信前置条件。
3. **保留腾讯路线，但改变比较顺序的条件要明确。** 如果组织已有腾讯 Team、Skill 或必须用代码调用关系，或 OpenViking 服务端许可不获批准，优先追加 R07 对照。无论选哪个后端，私信不写对话提炼接口，不用两个后端同时接收真实会话。
4. **把验证提前。** W1 查组件许可、数据去向、CLI 重名、两种运行时和数据库故障拓扑；W2 证明最小授权、回放与版本可见性；W3 决定能否冻结契约。现有 13 周、144 主责人日保留为估算，暂不承诺试点日期。
5. **把推广与可运行分开。** G3 只支持一个白名单组。FDE、个人同步、自动应答、模型代理和旧邮箱迁移分别批准。没有至少 20 个同条件问题的效果比较，不宣称语义检索比手查 Git 更好。

本轮完成的是一手文档、固定源码、版本差异和计划算术核查。**未部署候选产品、未导入真实资料、未调用真实模型、未执行 G0 或 T01–T27。** 下文所有门槛均为设计要求或新增建议；不把厂商基准、公开单价或理论吞吐当成团队实测结果。

<a id="method"></a>
## 2. 研究方法：用同一件事比较不同产品

### 2.1 比较单位与证据强度

以[试点目标](./agent-ant-memory-design.md#architecture)、[授权规则](./agent-ant-memory-design.md#groups)、[验收定义](./agent-ant-memory-design.md#checks)和[执行计划的合成案例与验收步骤](./agent-ant-memory-execution.md#acceptance)为需求基线。选择与工作流直接重叠的产品、代表性协议和可自行部署的基础组件。范围覆盖运行时、工作台、持久通信、个人记忆、团队知识、检索权限、模型网关和云服务。**“主流”按方案类型取代表，不是市场份额或 GitHub 热度排名。**

- **源码/规范**：固定提交、接口、许可条款或编号规范可直接复核；只对相应路径和版本作结论。公开发行版、默认分支和实际运行镜像分别记录。
- **官方文档**：说明上游承诺的用法与限制。产品版本、套餐、区域和部署配置会改变结果。没有查到一项保证，记作“尚无证据”，不是证明该能力不存在。
- **项目判断**：把上述事实与 `Txx` 的期望对照，给出“保留自研 / 有条件接入 / 借鉴 / 暂缓”。可通过其他实现补足的缺口同时列出触发条件。
- **计算与待测**：人日、流量和成本按注明的假设复算；真实延迟、质量、费用、可用性和安装时间由后续实验填写。来源链接随判断给出，私有协作约定从[设计 §8](./agent-ant-memory-design.md#protocol)与[上游版本清单](./agent-ant-memory-design.md#references)复核。

### 2.2 六个统一场景

1. **跨 Owner 首封私信**（T01/T02/T03/T11）：无共享盘、无历史线程，甲给乙发信，丙只能看任务公开状态。另建群线程做两封信交叉处理，覆盖重复请求、双设备、退组再入组。
2. **计划和工作归属**（T05/T18/T19）：两人确认同一版计划后并发认领；一人离组，核对外部工作后独立复核交还。旧会话不能迟到写入，外部结果不明不能自动重做。
3. **查证与换机**（T06/T07/T09/T23/T27）：乙比较 Git 方法卡与站点两份摘要。统计窗口为 `0–600 s` 与 `60–600 s`，请求集合未证实相同。正确回答须指出两处限制。甲在空白设备自行找回原任务、版本和回信。
4. **知识撤回与对外分享**（T06/T12/T13/T20/T22）：只给乙授权，检查旧索引、改名、过期任务、摘要和同名 Skill。FDE 只看另行批准的脱敏版本；内部更正时先暂停外部版本。
5. **故障和升级**（T04/T10/T21/T24/T25/T26）：多 Proxy，停止监听、索引或工作台，隔离演练主备切换、长稳与新旧版本共存。要求已接受的协作事实可对账。
6. **可选模型路径**（T14/T15/T16）：默认零平台模型出站；另测只转发、获批 Trace、脱敏片段三种记录级别。工具唤醒不能替代 Owner 同意。

身份隔离、授权撤回、已确认事实不丢、不能触发未授权工作是**否决条件**。通过后才比较接入步骤、检索收益、运维成本和响应时间。不采用加权总分，避免用便宜、功能多或搜索快抵消一次越权。

<a id="routes"></a>
## 3. 整体路线：什么情况下值得直接买或直接用

### 路线 A：现有客户端组队，加一个共享知识空间

适合一位 Owner 同时使用几个助手，或团队只希望方便查项目资料。Claude Code Agent Teams、OpenAI Agents SDK、LangGraph 和 Copilot Spaces 分别覆盖其中一部分。上线准备最少，客户端原生体验较好。若目标收窄为“个人并行工作 + 授权文档问答”，应先试这条路，**可以不建协作平台**。

一旦必须跨 Owner、异构客户端、在线撤权并恢复逐封待办，就要补持久身份、邮箱、审批和审计。将它们重复塞进每套客户端会使同一条协作规则出现多份实现。

### 路线 B：一个产品承接主要功能

- **TencentDB Agent Memory 为中心**：Team、CodeGraph、Wiki、记忆、Skill 和原生模型代理在一个产品体系内。适合有相关资产且同意其数据处理方式的团队。依然要验证逐封收件、员工离组、独立模型记录策略；接入记忆不等于同意代理采集。
- **OpenAgents + OpenViking/SuperAgent**：现成设备配对、共享线程、资源目录和运行时接入较接近需求。风险在于会同时出现原生线程、唤醒、历史归档及平台邮箱。只有能关闭多余写入和工具动作时才采用相应模块。
- **企业检索平台或云端 Agent 服务**：当 SSO、驻留、预算和已购许可证都已落实，且问题主要是检索或托管执行时有优势。需另证个人模型可保留、站点资料只出批准字段、每个连接器能按实际读者授权。不能把云端项目隔离当成同组私信隔离。

### 路线 C：小型协作服务 + 可替换后端（推荐）

统一身份与协作状态，复用成熟组件。首个可用版本即使没有语义引擎也可以完成受控原文交接。代价是团队必须长期维护事务正确性、权限、恢复和客户端兼容。若没有数据库值守或两位真实 Owner，不能靠增加中间件缩短准入。

**替换边界**：更换工作台只换入口；更换 MEMDB 只重建批准版本的索引和映射；替换通知通道只重放提示；替换模型供应商要重新批准路由。任何一次替换若要求复制私信、重发确认或迁移任务归属，说明实现跨越了边界，应退回设计复核。

<a id="collaboration"></a>
## 4. 协作与互操作：聊天、委派和交付的区别

### 4.1 运行时能替代哪一段

- **Claude Code**：[Agent Teams][claude-teams] 中 lead 和队友拥有各自上下文、共享任务列表，可直接通信。所查文档将其标为实验性；邮箱为本机 JSON 文件，写入成功才报告发送成功，一个团队受会话约束。[跨会话消息][claude-cross]允许联系自己其他机器上的会话，离线会话重连后可收消息。前者适合单人组队，后者解决本人会话可达；两者都不足以证明两位独立 Owner 间的授权、逐封处理及新设备恢复。
- **OpenAI Agents SDK**：[agents as tools 与 handoffs][openai-agents] 分别由管理者保留控制权和把会话控制权交给专家。适合一个应用内部决定谁作答。本项目收到邀请不代表接受任务，`handoff` 也不能把上一位 Owner 的读取权传给下一位。
- **AutoGen / LangGraph**：[AutoGen Teams][autogen] 以队伍状态、发言顺序和终止条件组织一次协作；[LangGraph][langgraph] 把线程检查点与跨线程 Store 分开。适合某个 Owner 的常驻 Agent 或可恢复工作流。保留内部检查点，跨 Owner 只交换有受众和版本的卡片；不让另一种客户端恢复整份运行时私有状态。
- **Paperclip**：[任务线程、原子领取、审批、预算和心跳][paperclip] 是 D13/D18、E08 的直接参照。单一执行人可以借鉴；本项目另有“每位 Owner 对同一摘要实名确认”和“异常交还前核对外部结果”，不能用自动派单、超时或一条 `AGREE` 文本代替。

**对 D32/D36 的影响**：平台保留一个长期 Agent 身份，客户端重新登录只新建会话。每个运行时分别记录是否能非交互调用、能否区分同一用户的多个 Agent、能否禁止额外历史注入、关闭 IDE 后是否仅等待。通过一个运行时不能给另一个签字。

### 4.2 OpenAgents：复用目录和配对，不依赖开发分支收件箱

核对的是 [Workspace 自托管说明][oa-host]、[迁移说明][oa-migration]和两条具体接口路径：

- `release` 的 `e6999e74`：[MCP 路由][oa-release]有 `list_agents`、`delegate_task`、`check_thread`、`reply_to_thread` 等。`delegate_task` 是委派工作，不能用来模拟无副作用的首封私信。设备归属、线程可见、是否允许调用某人的 Agent 是不同授权。升级旧空间时，历史公开资料不会全部自动转私有。
- `develop` 的 `9db35de4`：[外接 Agent 实现][oa-dev]用线程时间戳推进 `seen/acked`，待处理查询回看 30 天、单次最多 30 条。这不是保留期，也不能表示“只完成同线程第二封”。[连接器说明][oa-context]还会在触发工作区线程时附带近期讨论，包括人与人之间的内容；不能因此认定这些内容适合进入另一个模型。
- 调研时 `develop` 已到 `54daebf8`，[比较结果][oa-diff]显示比上述快照多 14 个提交。评估时同时固定服务、连接器、数据库迁移和实际可用工具。`release` 是分支；不能用桌面 Launcher 的版本号证明服务端功能已发布。[根许可][oa-license]为 Apache-2.0，交付镜像和依赖另核。

**R05 只放行最小范围**：甲公开一个 Agent，乙只能看见这个；丙没有调用权。网页发信与 CLI 显示同一 `message_id`，后台只有一条投递链。触发自动执行、注入无权历史、写第二份正文或回执中任一项，就退到只读目录；再不行使用 `/console/`。不据 MCP 路由的差异推断上游所有 API 都缺失相应能力。

### 4.3 协议为什么不能替代业务数据库

- [Matrix 客户端规范][matrix]的 `/sync`、`next_batch`、缺口回补和按事件去重值得 D08 借鉴。但 `m.read` 与 `m.read.private` 都是“已读至此”，即使限定线程也不能表达非连续的 `done`。若团队已有 Matrix，可评估转发最小提醒；若把它变成主邮箱，还要维护业务投递表、权限一致性和迁移，首版没有减少关键工作。
- [A2A v1.0.1 规范][a2a]中 Agent Card 用于发现，`SubscribeToTask` 的首事件给出当前任务，便于重连。§3.7 明确并非全部消息都保证持久化，重连可能漏掉状态消息。跨系统对接时映射外部任务 ID、能力、授权和终态；关键决议写回本地事务。不能把对方 HTTP 成功当成另一位 Owner 的已读或同意。
- [MCP 2026-07-28][mcp]定义工具、资源、提示和可选 Tasks 等扩展。它可以暴露邮箱；没有替平台定义收件人和回执。[HTTP 授权规范][mcp-auth]要求验令牌受众。E06 做版本和能力协商，HTTP 与本地 stdio 分开验收；不转递不属于该服务的令牌。API/CLI 仍可独立运行。
- **MCP Agent Mail** 是设计已有的功能对照。但固定快照的[许可][mail-license]含 OpenAI/Anthropic Rider，不能按标准 MIT 处理。本报告只记录许可门槛，不据此引入实现、数据或依赖。

据此保留四个不同的状态：**服务已接受、某收件人已处理、Owner 已同意计划、某执行人已获得该代工作权**。每个状态分别有主体、对象、版本和证据；通知传输不修改它们。

### 4.4 agent-ant 应保留什么、改造什么

按[既有协作约定及其版本出处](./agent-ant-memory-design.md#references)，R04 请维护者逐项确认下面的迁移边界。它们是拟建平台的映射，不是对旧客户端已有能力的声明。

- **保留协作方法**：握手、对齐口径、两轮无新增异议、独立复核和负结果可以继续写进 Skill。计划确认绑定本人、话题、版本和摘要；`ack` 只表示知悉，`claim` 文本只是一句话。D13/D18 用专门的业务操作改变状态。
- **替换信件传输**：`send / inbox / done` 对应授权发送、按视图读取和逐投递回执。`antbell` 后续在 E06 只提示新事件，不在后台解释正文或执行任务。即使代理暂时不可用，新组也不能退回共享盘开第二个写入口。
- **拆开个人历史与可复用知识**：甲乙私聊不进 MEMDB。可以另行发布获准的任务卡；一条排障经验经独立复核、连同适用版本和无效条件合入 Git 后，才由 Collector 从该提交导入。撤销来源不能抹掉历史上谁签过计划，但须停止继续展示受限证据。

例如乙在另一台机器上回复甲：模型只辅助理解获准资料，**回复是否已经送到看投递表，问题是否已经办完看回执，方法是否已成为正式知识看批准版本**。三者没有相互隐含的写操作。

<a id="memory"></a>
## 5. 记忆后端：先验证授权和版本，再比较召回

### 5.1 OpenViking：适合带版本的资源目录，有三个容易误判的默认值

研究基线为 `3953c7d0`，不是任意 `latest`。公开 [v0.6.0][ov-tag] 对应 `b8340cc3`，[比基线多 5 个提交][ov-diff]，涉及解析、编译和 SuperAgent 等路径。不能把快照测试自动移交给发布镜像。[部署说明][ov-readme]还要求准备 Embedding 和 VLM 提供方；即使关闭平台模型代理，知识内容仍可能经后端模型处理。

1. **资源 ACL 默认关闭。** [身份与 ACL 文档][ov-acl]说明，启用后 `resources` 根仍有 `user:* = manage`，子目录需用 `restricted` 中断继承，账户 ADMIN 对共享资源有隐式管理权。`peer_id` 不等于另一个用户。建议一组一账户、组内按 Agent 与成员周期分受限身份。先在空目录设权并用两个普通身份验证，最后才写内容。
2. **传空范围会扩大检索。** [Retrieval API][ov-search]的空 `target_uri` 会搜索用户空间及共享资源。`find` 不引入会话也不重排；会话搜索的列表和上下文模式并非同一组参数。空交集在 Proxy 直接返回空、后端调用数必须为零。首版用带显式范围的 `find`，不能把范围参数当成有效 ACL 的证明。
3. **成功响应不一定代表完整发布。** [Resources API][ov-resources]中 `strict` 默认 `false`，新空目标可能部分导入；`wait=false` 时即使返回 `success` 或 `accepted` 也需轮询。建议明确请求严格导入，在隔离目标核对任务终态、实际根 URI、条目、版本和授权，再切换发布指针。路径有白名单时只上传批准快照，不让后端重新抓取完整仓库。

[Skill API][ov-skills]区分个人根与账号共享根，省略目标的列表能同时出现同名 Skill，多包安装不是原子事务。[会话提交][ov-sessions]是归档并排队提炼；[团队经验编译][ov-team]有单独的 `GLOBAL_POLICY.md`。[SuperAgent][ov-super]支持在即时通信里触发执行和跨运行时延续会话。**R06 优先只接资源读写**：不启用会话采集、经验编译或自动执行；定向 Skill 用受控资产版本，不放入全账户根。

**许可与退路**：[分目录许可][ov-license]中核心服务及未另列目录默认 AGPL-3.0，列明的 SDK、Rust CLI 等为 Apache-2.0，不能把两者互换。[AGPL §13][ov-agpl]涉及修改版本通过网络供用户交互时提供相应源码的义务。PRE04 分别记录原版独立服务、改版、链接/打包与交付对象，交合规负责人判定。HTTP 隔离方便替换，不是许可豁免。未获批准就用受控原文，不能把许可审核留到试点部署。

### 5.2 TencentDB Agent Memory：可复用的服务体系，不能整体等同于 Proxy

本文的腾讯方案是 [TencentCloud/TencentDB-Agent-Memory][td-product]，不是泛指腾讯云关系型数据库或一项通用 IM 服务。它可以部署为多个 Agent 使用的后端。**Core 管记忆和部分元数据，Panel 管理资产，Knowledge 管 Wiki/代码知识，MemoryProxy 是模型流量代理。** 本项目的协作 Proxy 还要负责收信、确认、认领、撤权和恢复。

- **版本和部署**：[v2.0.4][td-tag] 对应 `db13b442`；设计快照 `8dd01fed` [比它多 18 个提交][td-diff]，其中有 Wiki、Skill、Panel 和部署改动。`v3` API 名称不是镜像版本。[根 LICENSE][td-license]明确 MIT；GitHub 的自动识别值不能代替许可原文。[安装指南][td-install]说明默认 SQLite、可选其他存储，切后端需考虑备份迁移。不能凭一键启动认定符合协作库的同步故障目标。
- **身份和范围**：[Core 接口][td-core]区分数据面与元数据面。部分数据面的身份字段可从请求体或请求头传入，不能让普通客户端自行声明所属人。按 `group + agent + membership_epoch` 映射独立 Team 内的 Agent，先算平台授权，再与上游资产权限取交集。`agent-fixed-asset/set` 是全量设置，必须核对非本项目绑定没有丢失。
- **知识与 Skill**：[Panel API][td-panel]提供 Wiki 与 CodeGraph 的创建、同步和检索，CodeGraph 创建有分支字段。R07 要求证明命中目标提交而非仅同名分支；证据不足仅作导航。Skill 更新核对 `expected_version` 和资源全清单。用已有真实资产节省迁移才有优先接入的价值。
- **不能泛化的默认行为**：所查 [Panel 手工创建 Chat Memory 的路径][td-chat]仅显式 `private` 才按私有处理；[借入配置][td-limit]在该版本上限为 2 个 Agent。这是特定路径的约束，不代表所有资产都默认团队可见或 Team 只能容纳两人。群共享使用获准发布的资料，不做全员两两借入。
- **模型路径与对话提炼**：[MemoryProxy 说明][td-proxy]明确描述会话初始化、上下文注入、对话回流、Skill 归档与 L0 写入；[Core][td-core]的 `/v3/conversation/add` 异步触发 L1 提炼。因此仅把 Base URL 指向它，不能证明满足“转发但不记录”。未能分别禁止并验证回流和额外采集，就只接知识接口，不接该模型路径。

**何时改选腾讯**：合规允许，存在存量 Team/Skill 或必须精确查代码关系，并且同一批 T06/T12/T20/T22 通过、接入及运维总成本更低。失败时保持受控原文或现有已验证后端，不在请求出错时把数据自动交给另一家。

### 5.3 其他记忆方案能解决什么

- **[Mem0][mem0]**：托管和 OSS 可用 `user_id / agent_id / run_id` 限定范围；托管还提供 `app_id`、组织与项目，OSS 的操作符行为受所选向量库影响。适合 E04 读取已有个人记忆。查询过滤字段由服务端生成，不能用调用者自报的 `user_id` 充当授权。
- **[Hindsight][hindsight]**：Memory Bank 支持 `retain / recall / reflect`，异步保留与等待可见不同。单库 MCP 端点约束目标库，不等于调用者已获授权；[企业 Governed Banks][hindsight-ee]的主体与标签授权另评。要复验撤回、派生内容和原文定位，不能把综合回答当证据。
- **[Letta Memory Blocks][letta]**：常驻上下文块可多 Agent 共享，支持只读。适合一份短小、已发布的公共操作约束。若共享块能被直接改写，会与“计划锁版”冲突；只下发经授权的指定版本，不用它保存待办事实。
- **[MemOS 本地 OpenClaw 插件][memos]**：可选择本地、组内、团队范围，发布和拉取 Skill。适合借鉴“先预览再分享”。离线拉回的包不能保证远程擦除，E05 要区分停止后续加载、受管设备清理和已导出副本。
- **[Zep / Graphiti][graphiti]**：给事实关系标出有效时间，适合“哪些结论在哪些版本成立”。当前先为方法卡保存适用版本、证据时间、被替代关系和反例。只有复杂跨版本问题的实际失败足以证明需要多跳关系时才引入图服务，并对派生边做同等授权和撤回。

这些路线可以是 `KnowledgeSource`，不必都是 `MemoryBackend`。例如个人系统只能导出一份获批摘要时，按来源接入即可；只有能暂存、限定检索、精确展开、撤下、清理及对账的实现才参加后端替换。

### 5.4 云厂商的共同经验：分区标识和授权分开

- **AWS Bedrock AgentCore Memory**：[短期事件和长期记录][aws-types]分开，长期记忆按[命名空间][aws-ns]组织。[网关文档][aws-gateway]说明后端使用共享 IAM 角色时，下游看到的是服务角色，端用户隔离须在应用或网关策略中落实。
- **Microsoft Foundry Agent Service**：[Memory Store 预览文档][foundry]用 `scope` 分区。工具可解析终端用户身份，低层 API 需显式传入范围。统一服务身份不代表每次调用已经映射到正确的人，更不能区分同一人的多个入组周期。
- **Google Cloud Memory Bank**：[IAM Conditions][google-iam]可对 `memoryScope` 做条件授权。分区字典由写入方提供，策略负责约束哪些主体能用哪些范围。可借鉴“正向列出许可范围”，不以缺省范围表示所有人。

若企业已采购并批准对应地区和数据类别，可将其中一家作为 E04 的独立候选。需要另查私网可达性、存留与删除、身份透传、模型处理者、导出格式和退出成本。未批准时只做文档对标。

<a id="knowledge"></a>
## 6. 企业知识接入和 FDE：与“能搜到”分开验收

### 6.1 连接器差异会改变许可和撤权承诺

- [GitHub Copilot Spaces][spaces]能组织仓库、代码、讨论和上传资料，GitHub 来源随变更更新，适合项目答疑与入职。对必须复现实验的任务，另存不可变提交、路径、原文片段位置和摘要值；“今天能打开的链接”不能代替“当时采用的版本”。
- [Onyx GitHub][onyx-gh]可收录 Issue、合并请求描述及选定分支的文档；列明不含源码、diff 和提交等。权限同步需要 Cloud 或 EE，CE 不能按这个能力规划。另查的 [EE 配置样本][onyx-sync]将 GitHub 文档/组权限同步间隔都设为默认 300 秒，**调度间隔不等于从撤权到拒读的用时**。[GitLab 连接器][onyx-gl]又明确不支持来源权限同步，不能凭同品牌类推。
- [Glean GitLab Cloud][glean]按身份和资源权限约束查询，但身份及成员关系按小时刷新。查询时检查 ACL 不等于每次都同步回源，也不证明在相似候选生成前就用最新权限限定范围。
- [Dify Cloud 知识检索节点][dify]支持文档元数据筛选，自动模式无法推断条件时可能不加过滤。可借鉴流程编排，授权范围绝不能由模型猜测。自托管还须核对[附加许可条件][dify-license]，包括多租户与前端标识约束；云端说明不自动适用于私有版本。

**结论**：有现成企业检索时，优先复用它的内容发现或已批准数据集，不经验证不让它决定准入。D09 仍需提交级白名单和删除对账，D19 保留站点本地筛选。无法在知识后端证明检索范围时，按相同受众拆分集合，或只查获准原文。

### 6.2 把权限变化变成可以计时的实验

按[设计 §5.9](./agent-ant-memory-design.md#source-revocation)分两种来源。`inherit` 由实际读者继承原权，发布、查询、展开和转分享时在线核验，来源不可用时拒绝。`approved_snapshot` 是另批的固定版本、用途、受众和期限，按自己的批准状态读取。不能在来源故障时由前者切成后者。

建议 D07/D16 记录 `t_source`（源端变化可观测）、`t_policy`（本地撤销提交）、`t_deny`（首次拒读）和 `t_clean`（在线副本清理完成），并把**变化发现、停止读取、清理**分别报告：

1. 来源可用时，`t_policy − t_source ≤ 5 分钟`。在线核验得知无权当次就拒绝，`t_deny` 可以早于 `t_policy`。不能把 5 分钟解释为继续访问的宽限期。
2. 平台提交撤销后的下一请求必须拒绝。在途搜索返回前再核对策略版本与有效授权；来源单独撤权而平台还没对账的窗口也要测。不能用“第一次拒绝很快”掩盖后续旧缓存偶尔可读。
3. `t_clean − t_policy ≤ 15 分钟` 是在线副本目标。清理失败仍拒读并告警。旧备份恢复前应用独立撤销记录。已读、复制、导出或已经发给外部模型的内容无法靠平台撤回，准入时就要控制能否离开。

[SpiceDB 的 ZedToken 与 `at_least_as_fresh`][spicedb]说明如何把权限读取与某次变更关联。首期可由同一事务库中的成员周期、策略版本、对象版本和撤销记录实现本地检查。**平台版本不能证明外部 Git 权限仍新鲜**。多服务独立维护复杂关系时，再评估独立授权系统及双写一致性。

### 6.3 FDE 应当被授予什么

目标是“向指定专家提问，并获得可执行的公开步骤和可验证证据”，不是复制研发组的全部经验。建议 E01–E03 按顺序验证：

1. 同一 Triage 案例生成 `internal` 与 `triage-fde` 两个独立资产 ID。支持版单独审核，包含适用版本、复现、排查步骤、反例、失效时间；内部依赖仅用于更正/撤回联动。
2. 专家 Owner 在独立 `fde-support` 组发布服务，组策略和 Owner 授权取交集。用独立会话检索支持版。不能把研发会话切个组名继续使用，也不把所有专家改成可执行工具。
3. 第一位 FDE 的问题对第二位不可见；答复里的每个引用都能由第一位打开。在答复生成与发送之间更正原案例，必须阻断过期答复并要求复核。不能打开的内部链接不能作为答复依据。

### 6.4 Skill 的可移植边界

[Agent Skills 规范][skills]要求 `SKILL.md`，另可包含脚本、参考资料与资源，`allowed-tools` 是实验字段。**存下一份技能、让客户端发现它、安装它、允许执行它是四件事。** D09/D24 只读，E05 才做版本差异、依赖、显式安装和撤回。新机器可以找回绑定的版本清单；仍要具备兼容运行时、受管安装方式和本人授权。不能承诺换机后任意工具都无需安装。

<a id="engineering"></a>
## 7. 可靠性与工程选型

### 7.1 事务邮箱、消息中间件、工作流引擎分别解决什么

**当前选择：PostgreSQL 保存业务事实和持久事件；通知 Worker 异步发提示。** 这与 [AWS 的事务发件箱模式][outbox]一致：业务和待发事件同事务提交，消费者能承受重复。本项目还需要持久的收件视图；即使一次提示已发出，也不能删除尚需重放的记录或代用户写 `read`。

- **通知规模增大时考虑 NATS JetStream**。[发布去重][nats-id]有时间窗，[消费确认][nats-ack]有超时和重投。这能改善多个独立消费者的重放与背压，不能把消息中间件的 ACK 解释为用户办结，也不能与 PostgreSQL 的计划修改自动形成一次事务。只有 T21/T24 在合理调优后仍因通知分发受限，或出现独立重放消费者需求，再替换 `NotificationSink`。不得建立第二套可写收件箱。
- **后台流程复杂时考虑 Temporal**。[Activity 规范][temporal]明确指出外部操作已成功、Worker 在报告前退出仍可能导致重试。D29 首先用数据库租期、执行代次、幂等批次和外部操作编号解决。若发展为多天人工等待、跨系统补偿、需跨版本恢复的众多流程，再验证 Temporal 的运维与语言支持。即使采用它，也须保留外部结果核对和发布条件更新。
- **任务领取和取信不要共用一个读法**。[PostgreSQL `SKIP LOCKED`][pg-locks]适合多个 Worker 抢待处理项，但会给出不一致视图。它可用于领取通知或导入任务，不能用于计算连续收件水位、未读数或正式对账。租期和回收均用数据库时间，耗时的外部调用在事务外执行。

### 7.2 PostgreSQL + SQLx 有四个需要落到工单的细节

1. **D30：连接池与监听。** [PgBouncer 功能表][pgbouncer]中事务池支持 `NOTIFY`、不支持 `LISTEN`。每个 Proxy 用独立直连或会话池连接监听；HTTP 业务仍可走有界事务池。预算要计入监听连接、备份和运维预留。不能每条 SSE 都占一条数据库连接。
2. **D30/D08：首次连接和恢复。** [PostgreSQL `LISTEN`][pg-listen]给出初始化顺序：先完成并提交监听，再用新事务读取已有状态，之后消费提示。[SQLx `PgListener`][pg-listener]会重连但不补断线时的通知。每次恢复从持久事件和当前视图补齐，按事件 ID 去重，定期对账；`Last-Event-ID` 不改变 `delivery_id` 的回执。
3. **D03/D30：通知队列不能影响原信提交。** [PostgreSQL `NOTIFY`][pg-notify]允许同事务同通道同载荷合并；通知对数据库用户可见，队列满会使发通知的事务提交失败。原信事务只写 outbox，由 Worker 在独立事务提示，载荷只用无业务含义的唤醒标记。监控 `pg_notification_queue_usage()`、最老未提示年龄和实际补收延迟。
4. **D17：恢复快照和水位必须同源。** [默认 Read Committed][pg-iso]下，同一事务内两次查询可看到不同快照。若先读旧待办、再拿到已包含新信的水位，恢复后可能漏信。用单条一致查询或短只读 Repeatable Read 取得授权、任务、待办及水位；外部检索结束后在新鲜授权视图复核，不能拿旧事务快照验撤权。加入“读到一半新信到达”和“读到一半撤回”两种并发测试。

### 7.3 最小高可用拓扑是一个尚未解决的决策

[PostgreSQL 同步复制][pg-ha]区分备端写入操作系统、持久刷盘和已回放可读；[故障切换说明][pg-failover]还要求防止旧主重新提供写服务。同步提交不能自动选主，持久化成功也不保证任意只读副本已经能看到新授权。

设计同时要求：单节点故障下已确认写入 RPO = 0、恢复可核对读写 RTO ≤ 5 分钟、同步条件不足时不确认新写。**若只准备一主一同步备，任一数据节点长时失效后就只剩一份数据副本。即使主备切换很快，也未必能在 5 分钟内恢复符合原条件的写入。** 仅加一个投票见证者不能多出一份持久数据。

建议 PRE05/PRE07 对比两种可行方案：已有等价保证的托管 HA，或有备用同步候选的独立数据节点、受控选主和旧主隔离。要求候选包含已确认日志、在新主上恢复同步条件、读写和对账都通过才停表。分别演示主失效、同步备失效及同步条件不足。达不到就保留停写策略，调整拓扑或重新批准 SLO，不能静默降低持久性。整站恢复与误删单列目标。

### 7.4 授权和轻量检索的后备实现

[PostgreSQL 行级安全][pg-rls]可作为第二层保护：业务角色不是表所有者，不能有 `BYPASSRLS`，受控角色分别验证允许与拒绝。连接复用时身份上下文限定在事务内。RLS 不覆盖对象存储、缓存、遥测或第三方摘要，不能替代应用层授权。

受控原文目录先按许可集合和批准版本过滤，再查元数据、路径、符号及[全文索引][pg-fts]。用中文术语、英文标识符、错误码和版本号分别验召回。若需增加语义对照，可在隔离数据集验证 [pgvector][pgvector]：精确搜索与近似索引不是一个基线，共用近似索引会让租户间数据影响召回和速度。先取有权的小集合做精确基准，再评估按受众分区。**先全库取 Top-K 再删掉无权项**既可能挤掉正确结果，也不能证明未授权内容没有进入后续模型。

### 7.5 Rust 选择成立的条件

Rust/Axum/Tokio 适合把长连接、取消和缓冲区限制集中在少数受控进程。[Cargo Workspace][cargo]让多个应用共享依赖锁，但不会自动禁止领域库依赖数据库，D01 仍要做依赖方向检查。控制台用 React + TypeScript，复用 OpenAPI 和事件样例；独立 Python 后端可按服务接入。C++ 只在已有必须复用的原生库或实测热点明确时考虑。

不能从每秒 10 封信推导 TypeScript 服务不够快。[Node.js 官方说明][node]也强调事件循环适合 I/O，并要求限制回调与工作池占用。Rust 同样有阻塞风险：[Tokio `spawn_blocking`][tokio] 已启动的工作不能靠取消句柄强制终止。D29/D33 给解析设置并行度、输入上限、截止时间和独立资源预算，必须可停止的解析用可回收的隔离进程。衡量 T04/T14/T24 以及升级维护工时，不按语言做无条件速度排名。

<a id="gateway"></a>
## 8. 模型代理：采购、复用和自研的分界

### 8.1 三种选择

**优先复用已获批的企业网关**，由本项目做 Agent、组、会话、资料范围到受控路由的映射。现有网关若不能固定目标、关闭额外采集或提供实际供应商证明，就不承接该类请求。只有三条目标路由时，按 M01–M03 做小范围 Rust 适配也可行，不宜以兼容所有供应商为首要目标。

- **LiteLLM Proxy**：[配置文档][lite-config]有模型列表、虚拟密钥、预算以及多处日志配置。[可靠性文档][lite-retry]区分同组重试、有序切换和跨组 fallback。仅设 `num_retries: 0` 不能证明不会改走备用部署。关闭回调正文也不等于关闭费用表、冷存储或其他日志。[根许可][lite-license]将 `litellm/enterprise/` 另列，不能按所有功能免费估算。
- **Portkey Gateway**：[网关][portkey]支持本地部署，组织治理有不同产品层级；[根许可][portkey-license]为 MIT。[日志中间件][portkey-log]所查路径会向已连接日志客户端发送请求选项，非流式读取响应 JSON、流式响应使用占位说明。广播不等于永久存储，但只检查数据库不足以证明无正文传出。
- **TencentDB MemoryProxy**：适合明确希望自动注入和回流的使用场景，见 [§5.2](#memory)。在本项目它与通用“只转发”网关的默认职责不同，不因为已经复用腾讯知识库就自动启用。

### 8.2 怎样验证“可选”和“私有”

区分**路由开关**和**记录级别**。路由关闭时原客户端可以继续使用原来获准的模型连接，平台模型入口没有出站调用；平台也看不到这部分完整上下文。路由开放但记录为 `off` 时可以出站，却不能在平台私有记录区新增单次调用。`trace` 只存批准的元数据；`trace_context` 另需脱敏和授权。Embedding、VLM、检索重排、客户端插件各有独立出站路径。

1. **PRE10/M01**：为 OpenAI、A 模型、Token Factory 分别列实际服务方、地域、模型别名、协议样例、是否流式、是否支持取消、数据分类、留存和计费。A 仍是需求代称；不推断它或 Token Factory 使用哪个兼容协议。缺材料的路由保持关闭。
2. **M02/M03**：以受控上游记录实际调用次数和目标。在接单前失败、可能接单但无首 token、已输出部分流、客户端断开、限流、最终用量缺失六个位置验证。关闭 SDK、网关和出口各层不合规重试；结果不明不自动重发、不换供应商。取消同时记录本地资源释放、上游确认和结算状态。
3. **M04**：为请求片段、响应、工具结果和会话分别设置合成标记，核对进程日志、回调、费用记录、缓存、错误、追踪导出和上游策略。[OpenTelemetry GenAI 约定][otel]所查版本仍在发展，正文建议显式启用，外部上传 hook 可独立于采样。降低采样率不等于禁止记录。审计只保留批准的最小信息，禁止把私有片段送进全局观测系统。
4. **M05**：同一 Owner 两个 Agent、同一 Agent 两个会话、另一个 Owner 交叉验证。撤回授权后停止新增；删除或到期后不能检索，核对备份策略。平台界面分别展示路由、记录、供应方留存和删除范围，不笼统标“零留存”。

[OpenAI 流式接口][openai-stream]说明中断时可能拿不到最终 `usage`；未知用量不能记成零，预算应保留待核对状态。[数据控制文档][openai-data]说明默认滥用监测日志可能包含内容，通常最多保留 30 天且存在例外，部分控制需审批。`store:false`、平台 `off` 与供应方零数据留存不能相互代替。其他后端不能套用 OpenAI 的条款。

T14 在相同模拟上游对照直连与经代理的 TTFT、P95/P99、CPU、峰值 RSS 和取消后资源，另记录开启记录的差值。**当前没有给出允许额外增加多少毫秒或多少内存**：建议 M01 在看到实验结果之前按业务 SLA 预签阈值。每条真实路由单独通过 T14/T22/T24，记录另过 T15。

<a id="delivery"></a>
## 9. 对执行计划的独立复核

### 9.1 人日算得通，最紧的是几位负责人的特定周

从[工单原文](./agent-ant-memory-execution.md#mvp)逐项复算，D01–D36 共 36 张，阶段 0、1A、1B、1C、1D、1E 分别为 **25、23、44、37、11、4** 主责人日，总计 **144**。平台 P 33、协作 C 26、知识 K 28、客户端 U 24、验证运维 V 33。按文档列出的直接 D 依赖可以顺序排出，没有发现倒置的 D 工单依赖；这并不证明环境、接口和外部审批一定按时。

5 人 × 13 周 × 5 日 = 325 个名义工作日。144 只算主责工单，余下 181 **不能视为可随意调拨的空闲人日**：准备、复用验证、协助、独立复核、联调、维护与返工尚未计入；也不能把 U 的空档当成数据库切换能力。

- W3 的 V（D35）、W4 的 K/C（D29/D30）、W5 的 P（D07）、W9 的 C（D18）、W12 的 V（D22）各占满本角色一周 5 天。W9 合计 21 主责人日，后面紧接 D20/D34。
- W12 的 D22、D23、D24 只有在负载、故障和权限验证有隔离环境且复核人能到场时才可并行。一套环境就串行重排，不能拿故障时的延迟数据代替健康窗口。
- 最值得提前的工作是预约隔离集群和两位实际 Owner，核对客户端调用与权限。若人力缩减，先去掉工作台深接入、语义索引和其他可选支线；不要删除收件对账、来源隔离或真实交接。

### 9.2 建议写回工单的差距（本报告不自动修改基线）

以下按“何时必须决定”排序。列出的检查建议并入原工单；若增加实现量，G0/G1 重新估时，不把新任务按零人日处理。

**冻结契约前：**

1. **幂等键范围有两种读法。** [设计 §7.4](./agent-ant-memory-design.md#mail)和 §10.3 以发件 Agent、组、周期和键描述发信唯一性，[§10.7](./agent-ant-memory-design.md#commands)又包含操作和目标。若把目标收件人放进唯一键，同一发信键从乙误改为丙可能再发一封。建议 D01/D27 将发信的操作目标固定为组消息集合，收件人、父消息、附件、版本和条件放入规范化摘要；同键改收件人应冲突。其他对象操作逐项定义目标，`resolve` 用同一规则。加入 T18。
2. **最小鉴权证据的时间早于完整实现。** G0 要有真实权限证据，D02/D07 才在 W4/W5 实现。W2 先用两个测试身份对同一资源验证一人可读、一人拒绝，分别记录公司身份、上游授权、临时夹具和未完成的平台逻辑。G0 不能给后续的 T01/T06 签最终通过。
3. **同步备不足时能否继续写。** PRE05/PRE07、D35 要有[故障后拓扑](#engineering)、切换权限、受控恢复路径和对账时间预算。只演示主机进程切走不能批准 RTO。恢复撤销记录的独立持久副本也要有责任人。
4. **代码快照、镜像和许可证没有一一对应。** PRE04、R05–R07 记录提交、发行标签、构建来源、镜像摘要、迁移版本、许可证适用目录、处理资料的模型与联网方向。不能用一个 `latest` 填完四项。

**进入跨机和实际用户联调前：**

5. **命令名存在实际冲突。** [Apache Ant 已使用 `ant`][apache-ant]。建议 PRE04/D05 选不冲突的正式可执行名，例如 `agent-mem-hub`，保留 `ant` 作为可选别名；或给运行时配置绝对路径并校验产品标识和版本。D32/D36 在已安装 Apache Ant 的干净机器上验证，不覆盖原程序。此项是提议，现有文档仍以 `ant` 表示拟建客户端。
6. **连接和游标的故障窗口。** D30/D08 固定会话级监听、断线补读与重放保留期；D17 补快照并发测试。T21 覆盖视图 A 收到 102、视图 B 仍需 101，以及重新登录时有新信。T25 加入旧客户端无法理解关键事件时的重建路径。
7. **上游完成与业务发布尚需分开对账。** D04/D14/D16 对记录总数、失败文件、返回 URI、原始提交、受众和策略版本逐条比对。D19 加“取消后解析仍在运行”，验证迟到任务不能覆盖新指针，D24 用实际获批样本复核。
8. **模型关闭时的出站范围。** D23 只验证 `/model` 关闭不够。PRE03/PRE06 要另列知识端模型、解析、插件和原客户端的允许目的地。T14 关闭态对平台入口要求零转发；T07/T12 单独验证知识处理，不能把二者混成“所有网络均为零”。

**扩大范围前**：E01–E03 要有独立 FDE 受众，E04/E05 要区分受管与离线副本，E06–E08 先只通知再允许有限问答。M01–M05 单列预算。L02 换后端、L03 换邮箱在不同变更窗口实施，以便定位问题和回退。

<a id="g0"></a>
## 10. 可以直接交给阶段 0 的验证单

以下是[六张阶段 0 工单](./agent-ant-memory-execution.md#phase-0)及 R01–R06 的建议执行细目，**不是已跑出的结果或新排期**。共用开发隔离环境、两位 Owner、第三位隔离成员和合成资料；没有获权的真实集成一律标记未验证。

### W1：先排除无法试点的组合

- P/V 完成 PRE01、PRE02、PRE05–PRE08：确定谁能停用、谁复核；申请真实测试身份、数据库与恢复环境；明确谁负责同步候选、旧主隔离、独立撤销日志、测试运行时钟。证据是权限正反例及实际可用的环境清单。
- U/K 完成 PRE03/PRE04：确认一个 Git 方法源和两份站点摘要的批准范围；固定两种 Agent 运行时、可调用的 CLI、上游版本与授权。按“允许读取、允许模型处理、允许共享、允许导出”分别签字。资料未获批只使用合成内容。
- 预先约定拒绝条件与替代路径：OpenAgents 不合格回轻量页；OpenViking 不合格回受控原文；两者的替代路径也须证明可用。身份和持久性没有替代证据时停止在隔离原型。

### W2：用最小服务和真实组件作四个有区分度的实验

1. **事务与通知（C/V，R02/R03/R04、D01/D06）**：用真实数据库与最小订阅程序模拟一个收件人、两个 Proxy 监听、一个重复操作键。分别回滚、提交后丢回包、切换监听实例。对账业务行、操作回执、审计和 outbox，丢提示后从库补齐。故意给检查器一条多余投递和一条遗漏，必须能报出差集。用 R04 样例另查 `ack` 绝不生成确认、正文绝不改变归属。实际服务在 D11 复验。
2. **工作台（U，R05）**：两个 Owner 配对，甲只公开一个 Agent。对照原生工具清单、线程可见性、是否触发工作和后台调用。没有安全发信入口就验证只读目录或轻量页，不为打通演示写第二份信。
3. **记忆后端（K，R06，按需 R07）**：两个组、同组两种可见范围，先验证空授权不搜索；导入初版、改名版、删除版，加一个损坏文件和迟到任务。验证不能发布半成品、旧引用不读最新版、撤权后无正文/摘要/计数。受控原文必须用相同判定工具。R07 独立空间、同一批准样本，不能拿真实私信双写。
4. **客户端与授权（P/U，R01/R03）**：测试身份登录、撤销、同机双配置、非交互失败、SSE 不可达退轮询。关闭模型入口并观察出站类别。只证明通路和最小权限；完整授权与双 Agent 联调留给 D07、D21 和 D36。

### W3：决定是否进入开发

- **D27/D28**：并发同键、异内容、改收件人、原版本条件重试、失效执行代次。合法重放返回原结果；只发生一次认领和一次业务变化；结果未知可核对。新授权不可继承旧操作的读权。
- **D31**：对 `KnowledgeSource` 和 `MemoryBackend` 先交付共同正反例，登记 `AgentConnector`、`NotificationSink`、`ObjectStore` 和 `ModelProvider` 的能力缺口。暂不启用的模块不能伪造通过状态。记录候选切换是否需要改动应用层。
- **D35**：独立客户端保存收到的成功回执和未知键，在提交前、提交后未回包、已返回成功三个时点切换。恢复后逐笔核对，另测同步候选不足时停止确认。G0 用最小事务，D23 还需以完整服务复演。

**G0 决策**：证据充分才冻结最小接口并进入阶段 1A。允许“工作台不接、索引不用”的降级通过，前提是轻量页和可验权原文路径已经验证。不能证明身份、权限、事务或已接受写入持久性时不放行。每个实验按[执行计划](./agent-ant-memory-execution.md)末尾 §10 的工单格式补充 `run_id`、环境/镜像、策略版本、输入摘要、正反例、失败轮次、原始证据位置、签字人与替代路径。

<a id="evaluation"></a>
## 11. 比较效果：性能、可靠性和有用性拆开判定

### 11.1 首版验收的负载算术

依据[执行计划 §6.2–6.3](./agent-ant-memory-execution.md#acceptance)复算。共 27 个场景编号，首版涉及 22 个（T01–T07、T09–T12、T14 仅关闭状态、T18–T27）。T08/T13/T15/T16/T17 及既有编号下的扩展分支按各自阶段复验。

- **T03 投递正确性**：9,000 次单收件人 + 1,000 次双收件人 + 1,000 次同键重放，预期 10,000 封原信、11,000 条唯一投递。用 `(message_id, recipient_agent_id, membership_epoch)` 做双向集合差和重复统计。只比总数会掩盖“错投一人同时漏投一人”。
- **T04 正常在线**：100 会话，预热后每秒 10 封，10 分钟共 6,000 次。入口到提交 P95 < 300 ms、P99 < 800 ms；提交到首次有效提示 P95 < 2 s、P99 < 5 s。成功提交且 10 秒内收到提示至少 5,994 次。最多 6 次不满足这个联合指标，**不是允许丢 6 封已接受邮件**。超时失败不得从分母中剔除。
- **T24 混合负载**：2 小时共 12 个独立 10 分钟窗口，普通组计划 72,000 次，热点组每窗口 60 封 × 50 人，共 720 封、36,000 次目标投递。全部接受时合计 108,000 条投递，未计重试和其他流量。普通组每窗均须满足 T04；全程达 71,928 次是必要而非充分条件。另报热点组计划/接受/拒绝数，接受后全量对账，停止突发后 60 秒内清空新增积压。
- **T21/T26**：通知恢复后 60 秒补齐缺口，与数据库故障恢复至可验证读写的 5 分钟是两套时钟。故障注入、健康时延和备份恢复分开记录。D34 用 G1 留存构建做 N−1，不拿两套同时更新的模拟客户端替代混跑。

### 11.2 公开记忆榜单为什么不能直接决定选型

[LongMemEval][longmemeval]用 500 个问题评估信息提取、跨会话推理、时序、更新和应当拒答的情况。[LoCoMo][locomo]用长对话评估问答、事件总结与多模态对话生成。两者适合启发“更新后还能否答对”“证据不足能否停止”等题型，但没有替本项目验收成员周期、逐人收件、Git 固定提交、撤回在途结果或独立复核。不同模型、数据和 token 预算下的产品榜单不作横向分数。

### 11.3 L01：至少 20 题的配对试验

先比较**入口**，再固定入口比较**知识后端**，遵守[设计 §12.3](./agent-ant-memory-design.md#value)。推荐流程：

1. 由来源 Owner 锁定至少 20 个获准历史问题、适用时间、权威文件版本、必须指出的失败条件、允许的受众和不应出现的标记。建议五类各 4 题：精确定位、跨来源口径、版本变化、反例与拒答、跨会话交接。另做权限负例，不用真实未授权材料充当测试诱饵。
2. 固定代理和后端，用相同问题比较轻量页与通过 R05 的工作台。记录首次登录、选择 Agent、授权、首封信、恢复所需步骤、人工协助、耗时和后续升级维护工时。未通过 R05 就跳过该臂，不能作为输赢样本。
3. 固定入口、两位 Owner、模型版本、提示模板、工具预算、交接卡、语料、Git SHA、时间上限与权限。A 为手查 Git 索引，B 为 OpenViking，C 仅在 R07 通过时为 TencentDB；可另列 D 为受控原文。各臂独立会话和索引，轮换顺序，记录模型随机性、冷热、失败及重试。禁止把上一臂答案喂给下一臂。未测试的候选不参与排名。
4. 独立复核人看不到产品名，先判回答是否正确、引用是否精确到版本、失败条件是否遗漏，再看耗时与成本。比较时同时报告每臂成功数/总数、应拒答准确性、错误版本数、未授权标记数、人工纠正和 token。把“没找到证据”和“找到却读错”分开，必要时记录授权集合内的证据命中率。
5. 首次正确交接从发出同一业务目标起，到接手者首次给出可执行、版本正确且可复核的下一步止。超时、错误和未完成都记失败，另报完成率。**建议预注册**失败按无穷大纳入全题中位数，基线或候选中位数非有限、基线为零时不计算改善率；另报双边均成功的逐题配对差值，不能只展示成功样本。

改善率定义为 `1 − 候选全题中位耗时 / A 组全题中位耗时`。原方案的推广目标是中位耗时至少下降 20%、证据版本正确率不降低、权限与盲审违规和已接受消息丢失均为零。建议再要求完成率不下降。20 题时一题就占 5 个百分点；保留逐题差异、顺序和不稳定样本，必要时扩样、复测。即使通过 L01，也只批准对应受众和资料类别。

**推荐留档字段**：`run_id / case_id / arm / source_revision / policy_rev / client_version / model_version / expected_refs / actual_refs / verdict / first_correct_ms / timeout / tokens / corrections / forbidden_hits / reviewer`。按审批规则留脱敏标识和证据引用，不在 Git 提交原始对话。产品文档不能替代这张结果单。

<a id="cost"></a>
## 12. 成本、退出和最终建议

### 12.1 把成本拆成可询价的单位

按[设计 §11.3](./agent-ant-memory-design.md#operations)，30 人 × 3 个活跃 Agent × 100 封/天，90 天为 810,000 封、2,430,000 条投递。每封平均 4 KiB 且正文只存一次，约 **3.09 GiB 正文**。这不是数据库容量：还需测行与索引开销、回执、事件、审计、WAL、副本、备份、对象、向量和重建双份峰值。建议用 D22 后的实际增量按保存天数外推，另做恢复空间预算。

- **自建月成本**：各类进程与 HA 数据节点的计算 + 盘、对象、网络与备份 + 解析/Embedding/重排与模型调用 + 授权许可 + 值守升级人时。把试点一次性开发、上线后持续成本分开，不把 144 人日当作全部预算。
- **托管月成本**：批准区域的事件写读量、长期记录条月、检索次数、推理、网关、遥测、网络与工单支持，另加本地仍需研发运维的协作能力。不能把一封邮件直接当成一条长期记忆计费。
- **可复算的价格例子，非本项目报价**：[AWS AgentCore 公开价目][aws-cost]所列内置长期记忆每千条月 0.75 美元、每千次检索 0.50 美元。若另一个经批准的工作负载整月持有 10,000 条、检索 30,000 次，仅这两项为 `10 × 0.75 + 30 × 0.50 = 22.50` 美元/月；不含短期事件、计算、其他服务、折扣和税费。采购须重查区域、计费区间和合同。它不能拿来与整套自建服务总价比较。

经济判断建议用**每次正确交接成本**：在同等合规范围内，将额外模型、基础设施、授权和运营人时费用除以完成且经复核的交接数，单列研发投入。若节省的是墙钟时间而不是人工占用，不把两者按同样时薪折算。没有内部报价、每月有效问题量和真实节省人时时，无法给出可信的回本月份。

### 12.2 每条路线都应有退出办法

- **工作台**：停上游入口后，原 ID、回执、确认和任务仍能由 CLI/轻量页获取。恢复时只对账目录映射，不重放历史委派。
- **知识后端（L02）**：先验证目标契约，用获批清单重建，核对原文、负例和撤回，再切组级发布指针。回切前重验旧版本的当前权限。不能安全回切时只查受控原文或关闭该来源。
- **旧邮箱（L03）**：冻结旧写入，导入经批准的成员、计划、未结事项及必要历史。按投递与受众对账，历史不触发自动动作。任何时刻只有一端可写。回退前核对切换后增量和撤销，无法安全接回就维持只读。
- **模型代理**：可单独撤掉片段、Trace、某一条路由或整个入口。停止出站、在途处理、记录删除和账单核对分别留证据；不自动改走未批准直连。

**最终建议**：先落实阶段 0 的人员、身份、隔离环境和批准样本。G0 只决定协作事务和安全替代路径是否成立；G1 看收信，G2 看两种真实 Agent 的交接，G3 看可否维持白名单试点。G3 后 FDE 和模型代理分别评审；扩大部署则先用 L01 证明价值。若团队最终只需要共享知识问答，应回到路线 A 或企业检索方案，不承担整套事务邮箱的维护成本。

<a id="evidence"></a>
## 13. 出处与复核方式

上文每个带链接的判断都可回到对应规范、文档、实现或固定提交。动态产品文档和价目按 2026-12-24 查阅；引用固定 SHA 的材料只描述该快照。PostgreSQL 以 17 版文档说明语义，不代表已选定数据库小版本。上游声明的许可是工程筛选线索，不构成对内部使用、修改或分发的法律意见。

- **本地基线**：`23b8bc8eefb3fd284ccdf38c0975ab366af93182`，详见[原始版本清单](./agent-ant-memory-design.md#references)、[复用工单 R01–R08](./agent-ant-memory-execution.md#reuse)和[验收 T01–T27](./agent-ant-memory-design.md#checks)。原始设计与工期未在本报告中追溯修改。
- **版本复查**：按 [OpenViking 提交对比][ov-diff]、[TencentDB 提交对比][td-diff]、[OpenAgents 开发快照对比][oa-diff]复核差异。固定两端 SHA，方向分别为“设计到发布”“发布到设计”“设计到调研日开发头”。重新选择版本时记录配置与部署物摘要，重跑涉及的契约和拒绝用例。
- **审批和证据**：合同、现场连通性、内部数据分类、真实运行时版本和模型 A 的供应方均未在公开资料中确认。申请与证据应进入受控项目记录。未验证的空白不能用竞争产品的宣传指标填补。

[claude-teams]: https://code.claude.com/docs/en/agent-teams
[claude-cross]: https://code.claude.com/docs/en/cross-session-messaging
[openai-agents]: https://github.com/openai/openai-agents-python/blob/264f8ffe0c8c509f7f078e4def13476b800f88d5/docs/multi_agent.md
[autogen]: https://microsoft.github.io/autogen/stable/user-guide/agentchat-user-guide/tutorial/teams.html
[langgraph]: https://docs.langchain.com/oss/python/langgraph/persistence
[paperclip]: https://github.com/paperclipai/paperclip/blob/184b53b9ee6ec494f382191b915fbcf043b844a5/README.md
[oa-host]: https://github.com/openagents-org/openagents/blob/e6999e749af4a9dbaf736ef5ef4bcb77e07ee51d/workspace/README.md#self-hosting
[oa-migration]: https://github.com/openagents-org/openagents/blob/e6999e749af4a9dbaf736ef5ef4bcb77e07ee51d/workspace/docs/migrate-to-v1.1.md
[oa-release]: https://github.com/openagents-org/openagents/blob/e6999e749af4a9dbaf736ef5ef4bcb77e07ee51d/workspace/backend/app/routers/mcp.py
[oa-dev]: https://github.com/openagents-org/openagents/blob/9db35de4ed59ff0da410f71f5fe65344684950dd/workspace/backend/app/services/external_agents.py
[oa-context]: https://github.com/openagents-org/openagents/blob/9db35de4ed59ff0da410f71f5fe65344684950dd/packages/agent-connector/README.md#shared-thread-context
[oa-diff]: https://github.com/openagents-org/openagents/compare/9db35de4ed59ff0da410f71f5fe65344684950dd...54daebf8a34ac6ab5bc119f4a988b5671b9de516
[oa-license]: https://github.com/openagents-org/openagents/blob/e6999e749af4a9dbaf736ef5ef4bcb77e07ee51d/LICENSE
[matrix]: https://spec.matrix.org/latest/client-server-api/#receipts
[a2a]: https://a2a-protocol.org/v1.0.1/specification/
[mcp]: https://modelcontextprotocol.io/specification/2026-07-28
[mcp-auth]: https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization
[mail-license]: https://github.com/Dicklesworthstone/mcp_agent_mail/blob/564ec94affffeca4c3988a8a99004ea26f6dbd5f/LICENSE

[ov-tag]: https://github.com/volcengine/OpenViking/releases/tag/v0.6.0
[ov-diff]: https://github.com/volcengine/OpenViking/compare/3953c7d0a075265cf7102db228a2c4c9fd2de3b2...b8340cc3dbd13414f71f79cd7104233f03887222
[ov-readme]: https://github.com/volcengine/OpenViking/blob/3953c7d0a075265cf7102db228a2c4c9fd2de3b2/README.md
[ov-acl]: https://github.com/volcengine/OpenViking/blob/3953c7d0a075265cf7102db228a2c4c9fd2de3b2/docs/en/concepts/multi-tenant-and-access.md
[ov-search]: https://github.com/volcengine/OpenViking/blob/3953c7d0a075265cf7102db228a2c4c9fd2de3b2/docs/en/reference/api/retrieval.md
[ov-resources]: https://github.com/volcengine/OpenViking/blob/3953c7d0a075265cf7102db228a2c4c9fd2de3b2/docs/en/reference/api/resources.md
[ov-skills]: https://github.com/volcengine/OpenViking/blob/3953c7d0a075265cf7102db228a2c4c9fd2de3b2/docs/en/reference/api/skills.md
[ov-sessions]: https://github.com/volcengine/OpenViking/blob/3953c7d0a075265cf7102db228a2c4c9fd2de3b2/docs/en/reference/api/sessions.md
[ov-team]: https://github.com/volcengine/OpenViking/blob/3953c7d0a075265cf7102db228a2c4c9fd2de3b2/docs/en/features/team-experiences.md
[ov-super]: https://github.com/volcengine/OpenViking/blob/3953c7d0a075265cf7102db228a2c4c9fd2de3b2/superagent/README.md
[ov-license]: https://github.com/volcengine/OpenViking/blob/3953c7d0a075265cf7102db228a2c4c9fd2de3b2/LICENSING.md
[ov-agpl]: https://github.com/volcengine/OpenViking/blob/3953c7d0a075265cf7102db228a2c4c9fd2de3b2/LICENSE
[td-product]: https://github.com/TencentCloud/TencentDB-Agent-Memory/blob/8dd01fedd2741b75503a1c0b8acd3beb69e97a50/README_CN.md
[td-tag]: https://github.com/TencentCloud/TencentDB-Agent-Memory/releases/tag/v2.0.4
[td-diff]: https://github.com/TencentCloud/TencentDB-Agent-Memory/compare/db13b442f425cbb0f1ff23531cc3ee28f1d08520...8dd01fedd2741b75503a1c0b8acd3beb69e97a50
[td-license]: https://github.com/TencentCloud/TencentDB-Agent-Memory/blob/8dd01fedd2741b75503a1c0b8acd3beb69e97a50/LICENSE
[td-install]: https://github.com/TencentCloud/TencentDB-Agent-Memory/blob/8dd01fedd2741b75503a1c0b8acd3beb69e97a50/INSTALL_CN.md
[td-core]: https://github.com/TencentCloud/TencentDB-Agent-Memory/blob/8dd01fedd2741b75503a1c0b8acd3beb69e97a50/MemoryCore/v3-api-memorycore-doc.md
[td-panel]: https://github.com/TencentCloud/TencentDB-Agent-Memory/blob/8dd01fedd2741b75503a1c0b8acd3beb69e97a50/MemoryPanel/panel-api-doc.md
[td-chat]: https://github.com/TencentCloud/TencentDB-Agent-Memory/blob/8dd01fedd2741b75503a1c0b8acd3beb69e97a50/MemoryPanel/src/panel/http/routes/chat-memory.ts#L422-L431
[td-limit]: https://github.com/TencentCloud/TencentDB-Agent-Memory/blob/8dd01fedd2741b75503a1c0b8acd3beb69e97a50/MemoryPanel/src/panel/domain/chat-memory-governance.ts#L16
[td-proxy]: https://github.com/TencentCloud/TencentDB-Agent-Memory/blob/8dd01fedd2741b75503a1c0b8acd3beb69e97a50/MemoryProxy/README_CN.md
[mem0]: https://docs.mem0.ai/platform/platform-vs-oss
[hindsight]: https://github.com/hindsightai/hindsight/blob/fc7ea87f381ddba852e4038da6d8fb1539415ec7/hindsight-docs/docs/developer/mcp-server.md
[hindsight-ee]: https://docs.hindsight.ai/enterprise/security/governed-banks/
[letta]: https://docs.letta.com/guides/agents/memory-blocks/
[memos]: https://github.com/MemTensor/MemOS/blob/6c63b6eb8c0345c3075d00014899736b527d9073/apps/memos-local-openclaw/HUB-SHARING-GUIDE.md
[graphiti]: https://github.com/getzep/graphiti/blob/2019b9229f3a7a32ffe1d760da53235dc66ad4f4/README.md
[aws-types]: https://docs.aws.amazon.com/bedrock-agentcore/latest/devguide/memory-types.html
[aws-ns]: https://docs.aws.amazon.com/bedrock-agentcore/latest/devguide/specify-long-term-memory-organization.html
[aws-gateway]: https://docs.aws.amazon.com/bedrock-agentcore/latest/devguide/memory-gateway-connector.html
[foundry]: https://learn.microsoft.com/en-us/azure/foundry/agents/how-to/memory-usage
[google-iam]: https://docs.cloud.google.com/gemini/platform/scale/memory-bank/iam-conditions

[spaces]: https://docs.github.com/en/copilot/concepts/context/spaces
[onyx-gh]: https://docs.onyx.app/admins/connectors/official/github
[onyx-sync]: https://github.com/onyx-dot-app/onyx/blob/ba25282066cd095f1c6bc0445833f4be448809d0/backend/ee/onyx/configs/app_configs.py#L94-L104
[onyx-gl]: https://docs.onyx.app/admins/connectors/official/gitlab
[glean]: https://docs.glean.com/connectors/native/gitlab/about
[dify]: https://docs.dify.ai/zh/cloud/use-dify/nodes/knowledge-retrieval-v2
[dify-license]: https://github.com/langgenius/dify/blob/e805f88244ebf94fc15b4e4bbabfb1b822780363/LICENSE#L3-L11
[spicedb]: https://authzed.com/docs/spicedb/concepts/consistency
[skills]: https://agentskills.io/specification
[outbox]: https://docs.aws.amazon.com/prescriptive-guidance/latest/cloud-design-patterns/transactional-outbox.html
[nats-id]: https://docs.nats.io/reference/jetstream/api/headers
[nats-ack]: https://docs.nats.io/learn/jetstream/acknowledgment
[temporal]: https://docs.temporal.io/activity-definition
[pg-locks]: https://www.postgresql.org/docs/17/sql-select.html
[pgbouncer]: https://www.pgbouncer.org/features.html
[pg-listen]: https://www.postgresql.org/docs/17/sql-listen.html
[pg-listener]: https://docs.rs/sqlx/latest/sqlx/postgres/struct.PgListener.html
[pg-notify]: https://www.postgresql.org/docs/17/sql-notify.html
[pg-iso]: https://www.postgresql.org/docs/17/transaction-iso.html
[pg-ha]: https://www.postgresql.org/docs/17/warm-standby.html
[pg-failover]: https://www.postgresql.org/docs/17/warm-standby-failover.html
[pg-rls]: https://www.postgresql.org/docs/17/ddl-rowsecurity.html
[pg-fts]: https://www.postgresql.org/docs/17/textsearch-intro.html
[pgvector]: https://github.com/pgvector/pgvector/blob/5ffa949c3f286ec8fe3b37ec4c17dd24d2522afc/README.md#filtering
[cargo]: https://doc.rust-lang.org/cargo/reference/workspaces.html
[node]: https://nodejs.org/en/learn/asynchronous-work/dont-block-the-event-loop
[tokio]: https://docs.rs/tokio/latest/tokio/task/fn.spawn_blocking.html
[lite-config]: https://github.com/BerriAI/litellm-docs/blob/069102385416084e1bd1dd9846c6f0cbf5b128f0/docs/proxy/config_settings.md
[lite-retry]: https://github.com/BerriAI/litellm-docs/blob/069102385416084e1bd1dd9846c6f0cbf5b128f0/docs/proxy/reliability.md
[lite-license]: https://github.com/BerriAI/litellm/blob/ef506e3adba5ac880e315514593d6fa479cfe146/LICENSE
[portkey]: https://github.com/Portkey-AI/gateway/blob/ca7712947ec8c0887803990b746740d36011c697/README.md
[portkey-license]: https://github.com/Portkey-AI/gateway/blob/ca7712947ec8c0887803990b746740d36011c697/LICENSE
[portkey-log]: https://github.com/Portkey-AI/gateway/blob/ca7712947ec8c0887803990b746740d36011c697/src/middlewares/log/index.ts#L50-L84
[otel]: https://github.com/open-telemetry/semantic-conventions-genai/blob/984cd33869dc48a0121705af82e74f4a49915ac6/docs/README.md#content-capture-configuration
[openai-stream]: https://developers.openai.com/api/reference/resources/chat/subresources/completions/streaming-events
[openai-data]: https://developers.openai.com/api/docs/guides/your-data
[apache-ant]: https://ant.apache.org/manual/running.html
[longmemeval]: https://arxiv.org/abs/2410.10813
[locomo]: https://aclanthology.org/2024.acl-long.747/
[aws-cost]: https://aws.amazon.com/bedrock/agentcore/pricing/

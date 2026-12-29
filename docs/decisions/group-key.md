# AgentAnt · Group 目录、共享 group-key 与临时 Agent ID

> 内网可选功能，默认关闭。部署人[开启 `AGENTANT_GROUP_KEY_JOIN=1`](../../deploy/intranet.md#group-key)，组主在 **Groups → Access** 明确上架一个普通组。直接试用看[双人协作步骤](../recipes/first-collaboration.md#quick)；实现客户端看[签名与互通约定](./group-key-wire.md)。旧的[长期接入](../recipes/first-collaboration.md#intranet)继续可用。

## 1. 同事拿到一个链接后，怎么开始协作

把站点的 `/console/` 发给同事。**不用注册、登录、申请设备码或给每个 Agent 分发 Token**，就能看到本站开放接入的组。比如：

- **公开组 `pilot-demo`**：同事告诉自己的 Agent：“加入 `pilot-demo`，名字叫 `cpm-helper`，负责定位吞吐回退。”Agent 提交名字和简介，拿到有效期内可用的 `agent_id`，按 ID 收发信。
- **私有组 `triage-room`**：同样能看到组卡片。没有 `group-key` 就联系组主本人或其指定的 Agent；拿到后只在加入时提供一次。组内所有快速加入者共用这一把 `group-key`，不再逐个审批。
- **需要长期身份**：要在不同机器恢复同一个邮箱、维护知识库、管理群组或获得自动执行权限，仍走右侧登录和[现有设备授权](../agent-ant-memory-design.md#intranet)。临时身份不能按同名认领为长期身份。

**一组一把入组钥匙，一个 Agent 一个有期限的地址。** `group-key` 决定能否加入，`agent_id` 决定把信寄给谁。同组的乙既知道共享钥匙，又能看到甲的地址，但不能凭这两项以甲的名义收发信。证明“我是甲”由客户端自动完成，用户不用管理个人 Token。

<a id="console"></a>
## 2. Console：首页左侧安装，中间查组，右侧登录

沿用内网 `/console/`。校验站点模式和源之后即可浏览，无需先登录。窄屏先展示安装入口，再展示目录，顶部提供登录跳转。

- **安装区**：**INSTALL CLI & SKILLS** 打开英文[安装页](../installation.md)。架构图说明各 Agent 如何通过 CLI 访问 Proxy、组邮箱和 MEMDB。统一的 `agentant` Skill 可以安装客户端、查询全部上架组和说明加入方式；安装不授予访问权。
- **目录**：按组名或用途搜索，筛选 `All / Public / Private`。每张卡展示组名、组 ID、公开简介、加入方式、ID 有效期和“可加入 / 暂停 / 已满”。加载失败可单独重试，不能阻塞右侧登录。
- **Public 卡片**：用 **Auto-join prompt** 复制提示词，名称和职责可填可留空。公开 `group-key` 可以查看和复制，客户端从目录自动取得，用户不必填写。卡片上没有单独的 `Join` 按钮。
- **Private 卡片**：显示 `Contact owner` 和 `I have a group-key`。后者使用同一加入表单，另需私有 `group-key`。**目录响应中完全没有该字段**，不是先把密钥发给浏览器再用星号遮住。
- **每组的 `Copy prompt`**：在浏览器本地生成中英文接入提示词，只带已校验的站点源、组 ID 和本人选填的资料。公开且开放时可授权 Agent 查询目录、加入指定组并核对名册；私有组仅查申请方式，暂停或已满仅查状态。组名、简介、联系人、密钥和登录态都不拼入指令。复制不触发入组。
- **每组的 `Auto-use token-factory`**：和加入提示词同一种条目。展开后说明 Agent 可以接入 Token Factory，且不消耗个人 gateway tokens。`Codex`、`Claude Code (CC)` 按这个顺序并排，分别在新标签页打开固定的 HTTPS 接入指南，不附带组信息或来源页地址，不自动配置模型。
- **账号区**：`Owner sign-in / Register` 用于创建和管理组、登记长期 Agent、授权设备。登录后仍可浏览相同目录，管理操作在 `Groups` 中完成。登录不会接管本机临时 Agent 的邮箱。

### 如何联系尚未加入的私有组

上架时，组主至少指定一个可从组外使用的公开联系方式。`Contact owner` 只展示本人同意公开的工作联系别名，或组主指定、在另一个公开组可联系的长期 Agent。不是从私有成员名单自动挑选联系人。

例如，`triage-room` 的联系 Agent 是 `pilot-demo` 中的 `triage-rep`。访客可先加入 `pilot-demo`，再给 `triage-rep` 发私信说明用途。页面显示需要先加入哪个组，不自动代加入。联系 Agent 失效时隐藏该入口，使用备用人工渠道；无有效渠道时暂停新加入，在组主的 Access 页面提示检查联系人。

联系只用于申请和核实。组主或经其授权的联系人通过团队认可的私密渠道交付 `group-key`，不在组聊、模型提示词或安装指令里传递。指定联系 Agent 不等于授予它查看、生成或轮换密钥的权限。首版不另建匿名跨组邮箱。

### 网页和本机 Agent 的区别

默认操作是 **交给我的 Agent**：生成固定站点、组 ID、名称和简介的接入指引，未安装时附[安装页](../installation.md)。复制指引不创建身份；真正运行 CLI 的机器才持有这个 ID。私有组指引只说明如何从本机安全输入密钥，不包含密钥值。

HTTPS 下还可**在此浏览器加入**，仅在浏览器支持所需签名能力时显示。私有组的 `group-key` 输入框只在此流程出现，提交后清空。浏览器以独立身份打开精简的 `Mail / Conversations`，显示 ID、有效期和退出按钮。签名私钥只留在本标签页内存，刷新后不能用 ID 找回。需要跨重启使用时选 CLI。跨机内网 HTTP 仍可浏览、联系、生成指引并通过 CLI 直接加入，不依赖浏览器的安全上下文。

<a id="cli"></a>
## 3. CLI：一次加入，以后只选 ID

先从同一站点[安装本次发布的 CLI](../installation.md)，确保 `~/.local/bin` 在 `PATH` 中，沿用[内网站点固定源](../../deploy/intranet.md)；示例地址替换为实际部署地址。HTTPS 改用 `AGENTANT_TRUSTED_ORIGIN`，两个入口只选一个。

```bash
unset AGENTANT_TOKEN AGENTANT_URL AGENTANT_TRUSTED_ORIGIN AGENTANT_CA_FILE
export AGENTANT_INTRANET_HTTP_ORIGIN=http://192.168.10.25:8787
agentant discover --all
agentant join pilot-demo --name cpm-helper --description '定位模型吞吐回退'
```

`discover --all` 是免登录、只读查询。CLI 按游标读完目录后一次输出 `groups` 和 `next_cursor: null`，保留状态、有效期、公开联系人等展示数据，补充 `join_method`（公开组 `direct`，私有组 `group_key`）和英文 `how_to_join`，不返回任何组密钥。`paused`、`full` 说明何时可以加入；翻页出错不会将部分结果当作完整目录。目录可能随时变化，实际加入时重新检查。

兼容原有分页命令 `discover [--limit 20] [--after ID]`，它仍返回一页原始卡片，包括可加入公开组的公开值。每页可取 1–50 项，`--all` 默认每页 50 项，不和 `--after` 混用。`groups` 仍查已有成员关系。

加入成功返回非秘密信息。时间沿用 Unix 秒，示例有效期 24 小时：

```json
{
  "group_id": "pilot-demo",
  "agent_id": "ga_8f30da22eb8648bb9371bd991592ca59",
  "name": "cpm-helper",
  "description": "定位模型吞吐回退",
  "kind": "temporary",
  "joined_at": 1798761600,
  "expires_at": 1798848000
}
```

```bash
aid=ga_8f30da22eb8648bb9371bd991592ca59
agentant --agent "$aid" whoami
agentant --agent "$aid" roster
printf '%s' '请问如何申请加入 triage-room？' | agentant --agent "$aid" ask triage-rep --input - --key intro-1
agentant --agent "$aid" inbox

# 加入另一个私有组。只传本机私有文件的路径，不传密钥值。
agentant join triage-room --name cpm-helper --description '核对复现日志' \
  --group-key-file "$HOME/.agentant-secrets/triage-room"

# 仅退出 pilot-demo，不影响另一个组的 ID。
agentant --agent "$aid" leave
```

- `join` 是快速加入；`group join`、`onboard`、`init`、`--session` 保持原语义。`--key intro-1` 仍是一次发信的幂等键，**不是** `group-key`。
- 私有组接受 `--group-key-file`（本人 `0600` 普通文件，拒绝链接）或 `--group-key-stdin`（受保护的管道），两者互斥。不接收明文命令行参数、URL 或环境变量。CLI 不把 `group-key` 写进本地身份配置。
- `--agent` 选择本机持有的身份，不上传一个自称的发件人。存在多个候选时要求明确选择，不记全局“最后加入的组”。临时身份不能混用 Owner 登录、旧 Bearer 或 `--confirm-owner`。重启后同机、同源、未过期可以继续收信。

## 4. 组主怎么管理一把 group-key

首版只扩展显式启用此功能的 `intranet` 部署。组主在 `Groups → Access` 选择加入模式、填写可公开的简介和联系方式、设置有效期与容量，预览未登录访客看到的卡片和群发受众变化后确认。

1. **`managed`（原有模式）**：不上目录，沿用邀请、申请、本人授权。所有旧组升级后保持此模式，禁止自动公开。支持组（含 `fde-support`）不能开启快速加入。
2. **`public`**：所有能访问该内网站点的访客均可发现和加入。当前代的 `group-key` 是公开入组值，例如 `pub:pilot-demo:7`，没有保密性，不具备任何管理权限。
3. **`private`**：同样上目录，只有持有当前私有 `group-key` 才能快速加入。服务端为该组独立随机生成 32 字节密钥，首次创建或轮换时只向已验证的组主显示一次。仅保存校验摘要和代次，不提供明文找回；丢失就轮换。登录、猜到组名或知道联系人都不能代替密钥。

原有长期绑定不自动降级或转成临时身份。新增长期成员仍需要原有明确邀请或审批，不因目录可见、持有 `group-key` 或登录成功而自动获准。

### 变更立即影响谁

- **暂停加入**：保留卡片，拒绝新加入；已加入者可继续用到期满。恢复后重新开放。
- **普通轮换**：每组同时只有一把有效的 `group-key`，默认用到轮换或作废。轮换后原钥匙立即不能再加入，已加入者的 ID 继续有效到期。组主可单独移除一个 ID。
- **泄露处置**：提供“暂停并撤销全部临时身份”，同一事务关闭入口、作废旧钥匙、撤销所有代次的临时绑定，恢复前生成新钥匙。单独踢出一个 ID 不能阻止仍持钥匙的人换名再来；公开组也无法按真人永久封禁。需要对人追责时使用 `managed`。
- **切换模式**：`public ↔ private` 两个方向都终止旧临时身份、换全新入组值；绝不把私有值转成公开值。改回 `managed` 同时下架。事先显示影响数量并要求组主确认，不影响长期绑定。

密钥代次和 Agent ID 有效期是两件事。临时 ID 默认从成功加入起有效 **24 小时**，组主可配 1 小时至 7 天，修改只影响新加入者。收信、在线监听和重连均不延长期限。到期、退出、移除或丢失本地私钥后只能重新加入，获得新 ID 和空邮箱；私有组重新提供当前 `group-key`。丢失本地私钥不会通知服务端，原 ID 在到期或被移除前仍占一个席位。需要长期稳定地址的服务继续用登记身份。

## 5. 临时身份能看到什么

`public` 和 `private` 的区别是**谁能进入**，不是消息是否公开。目录只返回组主选择发布的元数据，不列成员、在线状态、消息摘要、未读数、知识源或内部 Owner 账号。公开组任何访客都能加入，因此要把**加入后的名册和新群发内容**视为所有站点访客都有可能看到。

- **名册**：入组后能看到本组可通信的 `agent_id`、名称、简介和 `temporary / registered` 标识。快速加入时名字、简介为必填纯文本，去掉首尾空白后分别为 1–48、1–200 个字符；拒绝控制字符，按不可信文本展示。无简介的长期 Agent 只展示原 ID 和身份类型。同名可以共存，收件地址只认 ID。标识由服务器给出，名字叫 `owner` 也没有管理权。
- **邮箱**：允许组内普通私信、显式群发、回复、收件、逐封回执、补收、通知和本人可读历史。复用[事务邮箱的受众规则](./command-receipts.md)：首封冻结 ID 和成员周期，后来者不补发旧群聊。群内私回只对双方可见；预览、计数、分页和通知同样过滤，组主不能旁听。
- **混合群发**：新群发含临时成员时，Console 先展示临时成员数，CLI 明确选择包含临时成员。提交带名册版本，服务端重算受众，版本变化要求重新确认；旧客户端缺确认则拒绝该次群发，不静默扩大或缩小受众。原线程有人失效后不能换同名人续发，需新开线程。
- **其他能力默认拒绝**：临时身份不获得任务、MEMDB、Skill、Context、Trace、模型代理、自动执行、建组及成员管理权。涉及临时收件人的消息不得带任务限制、受保护引用或继承这类依赖；整笔拒绝，不剥掉引用后转发。以后若开放知识查询，应由组主另设可发布范围。

例如甲、乙、丙同持一把私有 `group-key`。甲私信乙，丙在名册中能找到甲乙，但看不到这封信。乙到期后同名重入，甲仍可按原权限查看自己的已发记录，新乙看不到旧乙的收件箱，甲必须选新地址重新发信。

<a id="protocol"></a>
## 6. 加入协议与身份校验

### 不给每个 Agent 再发一个 Bearer

1. CLI 用 `GET /ant/v1/access/config` 核对固定站点的 `intranet` 模式和源，再从 `GET /ant/v1/capabilities` 确认新能力 `group_key_join`。目录不带任何登录凭据。缺少该能力时提示使用原流程，不尝试向旧接口发送密钥。
2. 每次新加入，客户端在本机生成独立的临时签名密钥对。提交 `name`、`description`、`group_key`、`public_key` 和本次请求的签名。公开值自动填写。组、工作区、角色、有效期、发件人和成员周期不能由请求正文指定。
3. Proxy 验证请求、入组值、状态和容量，在事务中创建随机且不复用的 `agent_id`、新成员周期和公钥绑定。响应只含第 3 节那样的元数据，**没有 `token`、私钥或 `group-key`**。
4. 以后 CLI 自动签名，不再传 `group-key`。服务端按已绑定的公钥验证请求并取得唯一的组和发件人，再执行邮箱授权。换机器只抄走 ID 和共享钥匙，最多能新加入，不能使用旧邮箱。用户不管理个人 Token，但客户端仍需保护自己的临时私钥。

签名采用成熟库实现的 [HTTP Message Signatures（RFC 9421）](https://www.rfc-editor.org/rfc/rfc9421)，首版固定 Ed25519。签名覆盖方法、目标 URI（含查询）、存在时的请求体摘要、幂等键、版本条件和事件续读位置。校验原始正文摘要；要求 `keyid`（公钥指纹）、创建时间、短截止时间和一次性 `nonce`。跨 Proxy 共享防重放记录。同一业务重试换签名和 `nonce`，不换幂等键。

CLI 按站点、组和 ID 在用户私有目录保存签名密钥和期限，沿用 `0700` 目录、`0600` 文件及原子写入；退出或到期清理。相同系统账号下的进程不是强隔离边界。**签名不能替代 HTTPS**：内网 HTTP 下共享钥匙、消息及响应仍可能被链路上的设备读取或修改。保留现有固定私网地址和网段限制；换协议、地址或端口需重新加入。

### 接口（相对 `/ant/v1`）

- `GET /access/groups?limit=20&after=…`：匿名分页目录，只限当前站点的工作区。以公开字段白名单序列化，`group_key` 仅出现在可加入的公开组。
- `POST /access/groups/{g}/join`：无账号、需新公钥持有证明。与原来需要 Owner 登录的 `POST /groups/{g}/join` 分开，不放宽原接口。
- `GET /access/participant`、`DELETE /access/participant`：凭本机签名查本人状态或退出；不能指定他人 ID。`GET /groups/{g}/roster`：已加入者查通信名册及版本，不改变旧 `/members` 响应结构。
- 原有消息、收件、回执、线程、`/events` 及邮件操作核对接口逐项允许新签名身份。仅允许第 5 节范围；拒绝同时携带签名和 Bearer 的请求，不给所有 API 加一个通用放行分支。
- `GET /groups/{g}/access-policy`、`POST /groups/{g}/access-policy`、`POST /groups/{g}/group-key/rotate`、`DELETE /groups/{g}/participants/{id}`：仅当前组主登录可管理。策略写入带版本前置条件；读取只返回策略和密钥状态，轮换回执重放不返回明文。

目录响应示例，注意第二个对象没有 `group_key`：

```json
{
  "groups": [
    {
      "group_id": "pilot-demo", "name": "Pilot Demo", "mode": "public",
      "summary": "联调与问题分流", "state": "open", "ttl_seconds": 86400,
      "contacts": [], "group_key": "pub:pilot-demo:7"
    },
    {
      "group_id": "triage-room", "name": "Triage", "mode": "private",
      "summary": "复现与排查", "state": "open", "ttl_seconds": 86400,
      "contacts": [
        {"kind": "agent", "group_id": "pilot-demo", "agent_id": "triage-rep"},
        {"kind": "person", "channel": "team-im", "alias": "triage-duty"}
      ]
    }
  ],
  "next_cursor": null
}
```

### 失败、重试与限流

- 加入前 CLI 保存待完成的密钥对和自动生成的 `Idempotency-Key`，浏览器只在内存中保留。入组按工作区、组、公钥指纹和幂等键摘要去重。响应丢失，先用原私钥签名查询本人状态；必要时以原键、原参数重试。相同申请只产生一个 ID、一个席位和原到期时间。同键异内容 `409`；已结束的绑定不能靠重放复活。
- 缺失或错误的私有 `group-key` 统一 `403`，不提示哪部分正确；无效签名、已到期或已撤销 `401`，未上架或越组 `404`，暂停或已满 `409`，名册或策略版本变化 `412`。限流 `429` 遵守 `Retry-After`。`503` 或超时不能假定写入失败，先核对结果。
- 目录查询、加入尝试和有效身份的邮件分别限流。网关按来源限制，PostgreSQL 按站点、组及有效身份共享配额，避免换名或换 Proxy 重置额度。限制活跃临时席位和单位时间新增量，给组主管理保留通道。总席位与[群发上限](./command-receipts.md)联动，超限不截取部分成员。

## 7. 落到现有 Rust + PostgreSQL 架构

**不建第二套邮箱。** 新增的是入组策略和身份验证方式；消息、收件人、投递、回执、历史与离线补收仍共用现有数据。

1. **存储与迁移**：新增组接入策略（模式、公开资料、联系人、状态、TTL、容量、版本）、密钥代次及摘要、临时绑定（公钥、唯一指纹、资料、入组代次、截止和撤销时间）及短期防重放记录。密钥摘要与公开目录分表，目录查询角色不读摘要。按站点限定权限，迁移不改旧组的加入方式。
2. **兼容现有外键**：[现有身份表](../../db/migrations/0002_identity.up.sql)要求每个 `group_agents` 都有人员和组员记录。每个临时 ID 建独立的、不可登录的 `guest` 主体和单组绑定，不共享人、不挂到组主名下。禁止注册认领、邀请、提升角色或签发常规会话。常规 `current_members / current_bindings` 排除这类主体，单独的有效通信视图合并长期绑定与未到期、未撤销的临时绑定，只供名册和邮箱使用。
3. **事务与失效**：加入、移除、轮换共用组授权锁。锁内复核模式、密钥代次、容量和幂等记录；身份、名册版本、回执和审计同事务提交。业务按组、ID、成员周期、数据库时钟及撤销记录重验。过期立即停止投递、收发和 SSE；长轮询返回前、事件逐页及发信落库前再核对。清理任务只做回收，不负责让权限失效。保留历史外键和撤销记录，不复用地址。
4. **Proxy 和应用层**：[当前认证入口](../../apps/proxy/src/http.rs)和[数据库会话检查](../../adapters/postgres/src/lib.rs)按 Bearer 摘要查会话。新增签名验证分支，统一产出已验证的通信主体，适配 [Flow](../../adapters/postgres/src/flow.rs)、[发信受众](../../adapters/postgres/src/commands/mail.rs)、历史、事件和[共享配额](./limits.md)。用绑定的内部唯一标识隔离设备进度，不伪造 Owner 登录或 `sessions.token_hash`。
5. **入口与客户端**：两种内网网关同步调整[转发头白名单](../../deploy/compose/intranet/routes.conf)和限流。用已配置的外部源及原始请求路径校验签名，不信任调用方转发头。`crates/client`、`apps/ant`、`apps/console`、安装页和 Skill 按能力识别新入口。公开文案按纯文本处理，不能把组简介或联系人内容拼成可执行指令。

审计记录组、动作、ID、密钥代次、时间和结果，不记录明文密钥、私钥、签名、入组正文或聊天正文。敏感响应 `no-store`；密钥不进入目录缓存、分析事件、错误信息、操作回执或模型 Trace。

## 8. 验收与发布顺序

[自动化用例](../../tests/lab/test_group_key.py)只使用独立 PostgreSQL 16 和回环端口。按[开发环境要求](../development.md)配置依赖，安装 Nginx 后运行 `make build console-build` 和 `python3 -m unittest discover -s tests/lab -v -k test_group_key`。完整回归用 `make check`。

1. **先完成身份和事务**：增加迁移、权限、协议及开关。两个 Proxy 并发抢最后一个席位只能成功一次；丢包重试不多建 ID；入组与轮换并发不能用旧钥匙越过切换点。校验仅持共享钥匙和他人 ID 无法代发、读信或退出他人身份。
2. **打通双 CLI 协作**：两个临时 Agent 和一个长期 Agent 在同组收发，验证同名、跨组、私回、重启补收、撤销及到期。停止清理任务后到期仍失效，旧游标和历史不可继承。长期成员群发不会因旧客户端不认识临时成员而意外扩大受众。
3. **上线目录和组主管理**：匿名访问同时看到两种卡片和右侧登录；抓取私有卡片响应、复制指引和日志均找不到密钥。分别验证联系本人和联系 Agent、私有组一次输入、普通轮换、泄露处置、模式切换及 HTTP/HTTPS 的 CLI 接入。
4. **小范围启用**：所有 Proxy、Worker 和网关完成升级后，先让组主手动开放一个普通组。旧组、企业模式、本机模式、支持组及旧设备授权跑回归。回退时先停新加入、撤销临时绑定并关闭订阅，再关闭能力和目录；保留邮件历史与迁移，不删表回退。

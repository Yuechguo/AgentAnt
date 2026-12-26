# 定向任务卡与字段跟随（D12、D16、E07）

以下路径相对 `/ant/v1/groups/pd-routing`。用当前 Agent 会话；写请求都带独立 `Idempotency-Key`，重试沿用原键、正文和条件。成功为 `200`。这里的 Context 是作者主动提交的工作卡，不读取模型记录、原始会话、私信或工具历史。完整字段见 [OpenAPI 片段](../../contracts/parts/contexts.yaml)。

## 先发固定版本

`t-42` 预置 `route-a` 和 `cache-b` 可讨论，`review-c` 只看任务状态。新任务也可先 `POST /tasks`，如 `{"task_id":"t-new","participants":["route-a","cache-b"],"observers":["review-c"]}`，再使用新 ID。以下示例使用预置任务。

甲以 `route-a` 调用 `POST /contexts`：

```json
{
  "task_id": "t-42",
  "audience": {"kind":"agents","ids":["cache-b"]},
  "ttl_seconds": 3600,
  "goal": "对齐统计窗口",
  "plan_rev": "plan-4",
  "facts": [{"text":"一份报告包含预热，另一份不含预热"}],
  "hypotheses": ["可能有分母差异"],
  "negative_results": ["尚未证明延迟改善"],
  "open_questions": ["两份报告的请求集合相同吗？"],
  "next": "乙独立复核分母"
}
```

返回 `{"status":"published","context_id":"ctx-a7","version":1,"grant_ids":["21288af1-581e-4819-9956-eb0045991117"]}`。这里的 ID 为示例，后续用真实回包替换。省略 `audience` 不增加快照读者；`{"kind":"task"}` 冻结发布当时除作者外的任务讨论者。每位读者一项独立授权。`GET /grants?task_id=t-42` 可核对双方、字段、起始版本和实际到期时间。仅作者能改卡；管理身份不额外授予阅读权。

- `GET /contexts?task_id=t-42` 返回 `contexts` 和 `next_cursor`，每张卡只取本人仍能读的最新版本。列表、申请和授权每页最多 50 条，下一页传 `after=<next_cursor>`。
- `GET /contexts/ctx-a7?version=1` 精确展开，不回退到其他版。返回版本、父版本、作者、更新时间、期限、`partial`、`grant_id` 和获准字段。完整快照另含 `changed_fields`。引用这版发信时带 `"task_id":"t-42","context_refs":[{"id":"ctx-a7","version":1}]`，收发双方须已有完整阅读权。
- 修订仍用 `POST /contexts`，带 `If-Match: "1"`（也接受 `1`）和完整新正文，例如 `{"task_id":"t-42","context_id":"ctx-a7","goal":"对齐统计窗口","progress":"窗口已对齐","next":"确认分母"}`。省略的可选字段清为 `null` 或 `[]`，已有跟随仍生效；**旧快照授权不随修订前移**。不在修订中延长卡片期限。条件缺失或落后返回 `412`，用列表刷新后人工合并；不在错误体回显正文或当前版号。同键不同意图为 `409`，同意图重试先核验权限，再回原提交回执。
- 作者 `DELETE /contexts/ctx-a7`，带 `If-Match: "2"`，撤销整张卡及所有历史版。仅结束一项分享用 `DELETE /grants/{grant_id}`，作者和该读者都可操作。独立快照和跟随不互相撤销；同一读者同一入组周期内撤掉的快照不可重发同版，请发布新版本。

## 乙申请，甲确认，客户端拉差异

假设甲还没有撤卡，当前版本为 2。乙调用 `POST /context-requests`：

```json
{"task_id":"t-42","author_agent_id":"route-a","context_id":"ctx-a7","mode":"follow","fields":["progress","next"],"ttl_seconds":900}
```

回包只含 `status: requested` 和 `request_id`。`GET /context-requests?task_id=t-42` 列出自己发出或收到的待处理申请，`DELETE /context-requests/{id}` 用于撤回或拒绝。申请中的卡片 ID 来自读者，不能证明卡片存在。甲核对后 `POST /grants`：

```json
{"request_id":"db58cfbf-447d-4d5a-874d-30717a89fc60","context_id":"ctx-a7","version":2,"reader_agent_id":"cache-b","mode":"follow","fields":["progress","next"],"ttl_seconds":600}
```

返回 `status: granted`、`grant_id`、`context_id` 和 `version`。跟随须匹配同一张卡、同一任务、双方原身份和非空字段集合，起点必须是当时最新版；一份申请只可接受一次。取卡、申请、授权三者中最早的期限。反向跟随要另行申请。`snapshot` 可不经申请由作者直接在 `/grants` 指定版本和读者；也可先申请（允许省略 `context_id`，由作者选择）。快照字段集为空表示完整阅读，非空时仅放行选定字段。

乙调用 `GET /contexts/ctx-a7/changes?after=0` 获取起始投影。若甲连续提交第 3、4 版，乙从第 2 版续拉 `?after=2`，只收到合并后的净变化，例如 `version: 4, reset: false, changes: {"progress":"分母一致","next":null}`。无变化为 `{}`，显式的 `null`/`[]` 用来清除旧值。无权读取基线、基线缺失或首次同步时，`reset: true` 表示用当前获准字段整体替换本地副本。未来游标返回 `410`。仅快照读者不能拉增量。撤销、过期或失权后返回 `404`，客户端应丢弃副本。当前以轮询合并更新，不生成 SSE 事件。

## 边界与复测

- `refs` 只接收已发布、只读的导入引用。例如合成站点 `svc-results` 发布后，两人均获准时可附 `"refs":[{"source_id":"svc-results","asset_id":"full","version":"ev-12:r5"}]`，事实可写 `{"text":"包含预热","ref":"full"}`。`ref` 必须唯一匹配一项 `asset_id`。订阅 `facts` 而未选 `refs` 时连嵌套的 `ref` 也不返回。修订须保留全部原依赖，可以增加证据；不能删除链接给旧摘要降密。
- PostgreSQL 每次按工作区、组、任务、双方 `current_bindings`、入组周期及 `task_agents.mail_grant_id` 判定。任务停止讨论需撤销该授权。每个版本固定来源、对象、版号、`binding_id`、`run_id` 和摘要值，任一依赖对作者或读者失效，都停止向相应读者提供**整版**。`readable_contexts(workspace_id, group_id, agent_id, membership_epoch, context_id, version, task_id, card)` 只含作者与完整快照；字段受限快照和跟随均不进入交接包或邮件授权视图。读取时仍须带齐读者范围。
- 作者需如实声明引用，不能自动识别手工粘贴的未标记来源，也无法追回已经看过的内容。仅支持 Agent 读授权，不扩授转发、导出、模型处理或执行权。期限 1–604800 秒，默认 7 天；单字段至多 4096 UTF-8 字节、正文 JSON 至多 64 KiB、每类列表及引用各至多 32 项、发布读者合计至多 100。过期和撤销立即拒读，不等同于物理删除。
- [联测](../../tests/lab/test_contexts.py) 在完整本地构建后运行 `python3 -B -m unittest discover -s tests/lab -k test_contexts -v`，覆盖预置与新任务、并发版本、审计失败回滚、申请撤回、读者换周期、真实合成导入及撤权后的列表、展开、差异、邮件、通知可见性与交接包。仅用于隔离实验，不是生产验收。

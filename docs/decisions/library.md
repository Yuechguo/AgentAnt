# E04 / E05：私有记忆、受审资产与只读 Skill

仅供回环隔离实验，以下均为合成数据。前缀 `/ant/v1`，`G=/groups/pd-routing`。用当前 Agent 的 `Authorization: Bearer …`；除读绑定和版本差异外，还需同一人的 `X-Owner-Authorization: Bearer …`。非 GET 都带 `Idempotency-Key`，重试保留原键、内容和前置条件。写操作仅返回标识、版本与状态，不能用回执代替当前授权。

## 从本机筛选一条笔记

`antcolony local-memory` 是纯离线命令，在创建网络客户端前返回。它只读本人指定的一个 `0600` 普通文件，拒绝链接，不枚举目录、不读取 IDE 状态、不需要令牌。文件为 UTF-8 JSON，最多 256 KiB、512 个条目、每条至多 128 个片段。`source`、项目、对象、修订号使用非敏感别名；同一文件中同项目、对象、修订号不能重复。以下使用合成导出，不要以原始历史替代它。

```json
{"format":1,"source":"lab-history","entries":[
  {"project":"pd","id":"window","revision":"r1","at":100,"parts":[
    {"summary":"Compare steady windows."},{"private":"hidden fragment"},
    {"tool":{"stdout":"hidden output"}},{"summary":"Check request sets."}
  ]}
]}
```

将以上内容放到本轮沙箱目录的私有文件 `$EXPORT`。用[CLI 手册](./cli.md)中的 `cli` 和 `human`，`human` 只在最后一步用。`find` 要指定项目，`since`、`until` 是可选的 Unix 秒，前闭后开；不带 `query` 只列 ID、修订和时间。带查询只在可保留摘要中做字面匹配。`private` 和 `tool` 整段丢弃，可疑凭据等明显标记会过滤对应摘要；**不能替代本人检查最终正文**。不含任何有效摘要时不能导入。

```bash
"$cli" local-memory find --export "$EXPORT" --input - <<'JSON'
{"project":"pd","since":100,"until":101,"query":"steady"}
JSON

# 以下为 lab 中甲的首次成员周期，换人或重新入组应按本人 whoami 结果重新预览。
pin='{"source":"lab-history","project":"pd","id":"window","revision":"r1","workspace_id":"lab","owner_id":"user-a","group_id":"pd-routing","agent_id":"route-a","membership_epoch":1}'
"$cli" local-memory preview --export "$EXPORT" --input - <<<"$pin"
# 核对 preview.pin、body、omitted 与去重键，决定只留在本机时到此为止。
# 仅在本人核准后将本次 digest 设置为 REVIEWED，向上述私有范围保存一条笔记。
human memory import --export "$EXPORT" --input - --digest "$REVIEWED" <<<"$pin"
```

`memory import` 重读导出，核对预览摘要、当前身份和成员周期。只上传预览中的 `body` 和 `scope:private`；本机路径、目录、查询和被排除片段不上传。不创建组资产、卡片或模型记录。成功还须按返回 ID 读回相同正文、私有范围和版本 1，输出只含 `id`、`key`、`committed` 和 `verified`。

操作键从来源、项目、对象和修订号稳定派生，同一绑定在回执窗口内跨会话重放只对应一条笔记。同版异文冲突，不能换键覆盖。已更正或忘记后重放不恢复旧正文；已提交但回读无法确认时 `verified:false`、退出 6。用 `me resolve action save_memory me/memories --key "$KEY"` 核实提交，再由本人查看当前版本。不要将过期回执、另一个成员周期或另一组当作原导入继续重试。[实测](../../tests/lab/test_cli_workflow.py)覆盖断网配置、过滤、清单歧义、变更、换人、回读、重放和忘记。

## 保存与忘记

- 甲 `POST /me/memories`：`{"body":"合成私有笔记 A","scope":"private"}`。`scope` 可省，不能是团队范围。响应 `{"id":"…","version":1,"status":"private"}`。
- `GET /me/memories` 仅列本人当前绑定周期的 ID 和版本，`GET /me/memories/{id}` 读取或导出。列表每页 50 条，传 `?after=<next_cursor>` 续读。
- `PATCH /me/memories/{id}`：带 `If-Match: "1"` 和 `{"body":"合成更正 B"}`。`DELETE /me/memories/{id}` 带当前 `If-Match`，无正文。版本过旧返回 412。更正、删除都会在同一事务撤下并清空依赖旧笔记的草稿和已发布版本。删除保留无正文的墓碑以核对重试。

## 发布与独立审核

甲 `POST G/assets/drafts`，下例的 `memory.id` 换为保存所得 UUID。引用只用于失效联动，不拼接、展示或索引私有笔记。`body` 必须是本人另写、确认可分享的文本。

```json
{
  "kind": "skill", "name": "检查窗口", "trigger": "对比窗口不一致",
  "body": "先核对统计区间，再对比时间窗口。",
  "verification": "同一批合成样本的区间应相同。",
  "counterexample": "采样频率不同时不能直接对比。",
  "resources": [{"path": "example.txt", "body": "样本区间为十秒。"}],
  "allow_bind": true, "allow_install": true,
  "audience": ["route-a", "cache-b"], "reviewer": "cache-b",
  "memory": {"id": "00000000-0000-4000-8000-000000000001", "version": 1},
  "dependencies": []
}
```

- 返回 `asset_id`、字符串 `version` 和 `status:"draft"`。后续版本在同一请求体增加 `asset_id`、`base_version:"1"`，新版本从私有草稿重新开始；同一资产不能换作者或类型。新版本可更新证据版号，但不能去掉上版的记忆 ID 或导入依赖。
- `memory` 可省。`dependencies` 最多 8 个，用当前导入版本，例如 `[{"source_id":"git-methods","asset_id":"window","version":"1111111111111111111111111111111111111111"}]`。不接收仅限任务的证据，不得用 `library` 二次转发。引用导入资料时必须关闭 `allow_install`。发布对象还可为 `summary`、`method`、`counterexample`，不接受绑定、安装或附加文件。默认没有绑定和导出权限。
- 甲 `POST G/reviews`：`{"asset_id":"…","version":"1","action":"submit"}`。只有提交后，指定的另一位 Owner 才能核对固定审查副本。`GET G/reviews` 列自己的候选和待自己审核的提交；`GET G/reviews/{id}/versions/{v}` 取 `candidate` 和 `review_digest`。不向审查人提供个人笔记 ID 或原文。
- 乙 `POST G/reviews`：`{"asset_id":"…","version":"1","action":"approve","review_digest":"…"}`，也可 `reject`。`audience` 必须显式包括作者和审核人。审批针对单版；新版本不会替换旧任务。组管理员可对自己可见的已批准可绑定版本用同一路由 `recommend` / `unrecommend`，推荐不等于绑定。作者、指定复核人或组管理员可紧急 `withdraw` 已公开的版本；撤回不可复活。
- 已批准版本用 `source_id:"library"` 参与受控检索和展开。`GET G/assets/{id}/versions/2/changes?from=1` 只比较本人当前能读的两版，列出变化字段、文件、权限和验证条件。

## 绑定与显式拉取

`B=G/agents/cache-b/bindings`。只操作会话自己的 Agent；下面使用乙的身份。`GET B` 返回 `skills` 和 `recommended`，每项列表最多 100 条。目录项只有 `source_id,asset_id,version,digest,name,trigger`。`digest` 为主文件 UTF-8 字节 SHA-256，小写十六进制；`review_digest` 另行封存整份审批材料和发布代次。`asset` 仅包含目录项前三个字段。

1. `PUT B`：`{"action":"bind","asset":{"source_id":"library","asset_id":"…","version":"1"},"digest":"…"}`。按版启用，`unbind` 同形并取消该版的任务锁。
2. `PUT B`：在同一请求体把 `action` 改为 `lock` 并增加 `task_id:"t-42"`；对应 `unlock` 可显式解锁。需要该任务的当前讨论权。同一任务、同一资产只能锁一版。`GET B?task_id=t-42` 的 `skills` 和 bootstrap 只返回生效的锁定目录，不含正文、脚本或自动执行指令。
3. `POST B/install` 是带幂等键的**显式读取**。不写安装回执、不选择客户端目录，也不接受客户端路径、脚本、Hook 或执行参数。

```json
{"task_id":"t-42","asset":{"source_id":"library","asset_id":"…","version":"1"},"digest":"…"}
```

```json
{
  "source_id":"library","asset_id":"…","version":"1","task_id":"t-42","digest":"…",
  "executable":false,
  "files":[
    {"path":"SKILL.md","body":"先核对统计区间，再对比时间窗口。","sha256":"…"},
    {"path":"example.txt","body":"样本区间为十秒。","sha256":"…"}
  ]
}
```

客户端须复核锁、摘要和每份 UTF-8 内容。主文件固定 `SKILL.md`（≤16 KiB），另可有至多 8 个单层 `[a-z][a-z0-9_-]{0,47}\.txt` 文件（每份 ≤4 KiB，不许设备保留名）。只落入独立私有目录，不跟随链接、不覆盖、不装到共享根、不授执行权。再次使用前在线复验；已下载或已复制的离线字节无法由服务追回。

## 授权边界

每版固定作者、读者、独立复核人的成员周期，组策略版本、30 天有效期、关联笔记版本和导入证据的绑定、版本、摘要与 `run_id`。任一读者失去任一依赖、导入同名重发、到期或撤回时，整版停止提供。任务讨论权重新授予也不继承旧锁。直接导入的 Skill 只有目录读授权；可另建引用它的候选并逐版批准绑定，不据此获得导出权。

这里不扫描机器、不接实际个人历史、Webhook 或外部服务，不代替来源侧脱敏和人工审查。私有范围比跨设备个人空间更窄：按工作区、组、Agent、成员周期和本人登录隔离。拒绝明显脚本语法，文本仍是不可信资料，不应交给解释器或当作工具授权。仅验证服务内逻辑失效与正文删除，不承诺备份擦除或生产放行。

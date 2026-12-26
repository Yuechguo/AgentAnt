# E01–E03 · 独立支持组与人工复核问答（合成实验）

默认关闭。只有显式设置 `ANTCOLONY_FDE_LAB=1` 的实验 Proxy 才允许下列调用；这不是 G3、PRE09 或 T13 放行。支持组由受控 `support_groups` 登记，不靠名字判断。内网操作使用内网会话；支持组只通过专用 API 问答，不向普通邮箱、事件流、任务、模型、检索或索引投递正文。

## 直接试一次问答

先退出其他沙箱，在仓库根目录执行 `make sandbox-support`。启动器在一次性 Git 仓库生成内部案例，使用真实 Collector 和独立导入端，经合成来源负责人核对清单、审批和发布。只预置该固定案例与另写的合成脱敏版；**尚未开放任何专家，也没有代答**。没有模型路由，未接入真实 Triage。

打开启动器打印的 `/console/` 地址，用不同标签页粘贴本轮 `support/` 下相应的会话文件内容。下文的 Owner 文件也在该目录，用 **Owner proof → Attach proof** 附上。只供本机一人扮演合成角色，不是多人共用凭据的部署方式。

1. `support-admin` + `owner-support-admin`：**Service approvals → Support administrator · new approval**，专家填 `support-expert`，服务名填 `Latency`，范围填 `Warmup`，提问人填 `fde-d,fde-e`，每人 4 次、期限 3600 秒。核对并确认。这时 `fde-d` 的专家目录仍为空。
2. `support-expert` + `owner-support-expert`：**Service approvals**，选择上一步的两名提问人，设每人 2 次、期限 900 秒，核对后开放。期限从当前时刻算，不能超过上一步剩余时间。
3. `fde-d`：点 **Refresh desk → Ask this expert**，版本 `v4.2`，问题“首字延迟升高先检查什么？”；确认发送。另开 `fde-e` 检查，不能看见这条问题。
4. `support-expert`：刷新，点 **Check jointly readable cases**，核对版本、假设、步骤、验证和反例，选择 **Review this answer** 并确认。`fde-d` 刷新后可看到 `triage-fde/latency@public-1`。改问其他版本只能等待核查。
5. `case-owner` + `owner-case-owner`：进入研发侧 **Sources**，选 `triage-internal`，点 **Withdraw source** 并确认。回到 `fde-d` 刷新，旧答复变为 `withdrawn`，不能展开。专家另可 **Stop service** 关闭全部问题；管理员可撤销批准。`Ctrl+C` 清场。

启动、精确清单和案例发布见[演示夹具](../../tests/lab/support_lab.py)，完整流程另有[启动器联测](../../tests/lab/test_clients.py)。重复演示请从全新沙箱开始。

## 控制台接入

下文支持组路径均相对 `/ant/v1/groups/fde-support`。实验夹具在 `lab` 中另建 `support-admin`、`support-expert`、`fde-d`、`fde-e` 四个 Agent（分别由同名人员持有），与原试点身份无关。每人单独登录、签发本 Agent 的该组会话；不沿用研发会话、缓存或历史。`Authorization: Bearer <Agent 会话>` 必填；带「本人」的操作还须 `X-Owner-Authorization: Bearer <该人的有效登录>`。非 GET 另带 `Idempotency-Key`。成功均为 200；写回执不含正文。时间为 Unix 秒。

1. 支持组管理员本人 `POST /experts/policies` 批准职责、数据集和上限：

   ```json
   {"expert_id":"support-expert","service":"首字延迟排查","scope":"统计窗口与预热","dataset":"triage-fde","requesters":["fde-d","fde-e"],"quota":8,"ttl_seconds":7200}
   ```

   返回 `{status:"approved", policy_id, expires_at}`。管理员或专家本人 `GET /experts/policies` 取 `{policies:[{policy_id,expert_id,service,scope,dataset,requesters,quota,expires_at,exposure_id,exposure_expires_at}]}`；专家只能看自己的授权，未开放时最后两项为 `null`。管理员本人 `DELETE /experts/policies/{policy_id}` 撤销。
2. 专家本人 `POST /experts/exposure`，例如 `{"policy_id":"<上一步 UUID>","requesters":["fde-d","fde-e"],"quota":3,"ttl_seconds":3600}`，返回 `{status:"opened",exposure_id,expires_at}`。只能收窄受众、每个提问人的额度和期限。专家本人 `DELETE /experts/exposure/{exposure_id}` 立即下架。
3. FDE `GET /experts` 取 `{experts:[{expert_id,exposure_id,service,scope,quota,remaining,expires_at}]}`。只显示对本人开放的目录；剩余额度仅计本人的问题。`POST /experts/questions`：

   ```json
   {"exposure_id":"<目录中的 UUID>","product_version":"v4.2","question":"升级后首字延迟升高，先检查什么？"}
   ```

   返回 `{status:"pending",question_id,thread_id}`。追问同一专家可加 `reply_to`（本人已获答的 `question_id`），仍占用一次额度。
4. 双方 `GET /experts/questions` 取 `{questions:[{question_id,thread_id,reply_to,exposure_id,expert_id,requester_id,product_version,question,status,answer}],next_cursor}`。每页最多 50 条，最新在前；`next_cursor` 非空时用 `?after=<next_cursor>`。`reply_to` 首问为 `null`。`status` 为 `pending`（待审核）、`answered`（`answer` 是下方完整 `case`）、`needs_review`（显示“待研发核实”）、`withdrawn`（依据失效，不再显示旧答复）；除 `answered` 外 `answer` 为 `null`。管理员不代读。
5. 专家 `GET /experts/questions/{question_id}/cases` 取 `{cases:[case]}`，仅列双方当前可读、版本精确匹配的候选。专家本人查看具体内容后，`POST /experts/questions/{question_id}/answer`：

   ```json
   {"reviewed":true,"evidence":{"source_id":"triage-fde","asset_id":"latency","version":"public-1"}}
   ```

   不能确认时发 `{"reviewed":true,"evidence":null}`。返回 `{status:"answered"|"needs_review",question_id}`。只有显式传 `null` 才表示「待研发核实」；这项写入和重放仍核对本人、当前专家授权和问题归属，但不查询案例库。带引用的答复必须查验双方读权，案例不可用时拒绝提交，不自动改成「待研发核实」。

   不接受任意答复正文、工具、收件人或内网引用；服务端只展示复核过的版本。FDE 点击证据时也取上述 `/cases`，仅返回本题已答复、仍有效的一版。刷新时替换整份列表；不可见或失效时清掉已展示内容。

## E01 · 来源本人批准独立版本

仅在普通组，使用来源负责人的 Agent 会话和本人登录 `POST /ant/v1/groups/triage-core/triage/releases`。实验中 `case-owner` 在 `lab/triage-core` 持有 `triage-internal`：要同时满足受控 `triage_publishers` 映射、实际 `source_catalog` 负责人和 0006 `readable_assets` 的当前精确 `basis`。不接受任务专用资料或 Skill。合成快照使用 `armory/pd/core-12.md`；下面的 40 位修订号在实用时换成本次批准并已发布的版本。对外版须**另写**，内网关系不在 `case` 里：

```json
{
  "basis":{"source_id":"triage-internal","asset_id":"core-12","version":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
  "support_group_id":"fde-support",
  "readers":["support-expert","fde-d","fde-e"],
  "approved":true,
  "ttl_seconds":3600,
  "case":{
    "evidence":{"source_id":"triage-fde","asset_id":"latency","version":"public-1"},
    "symptom":"升级后首字延迟升高",
    "product_version":"v4.2",
    "environment":"合成服务压测",
    "reproduction":"使用同一请求集合分别统计全程和稳态",
    "cause_status":"hypothesis",
    "cause":"可能混入了预热请求",
    "steps":["排除前 60 秒预热","核对请求集合和统计窗口"],
    "fix":null,
    "verification":"同一请求集合在同一稳态窗口重算",
    "counterexample":"已排除预热且请求集合一致时不适用",
    "maintainer":"性能支持组"
  }
}
```

返回 `{status:"published",release_id,expires_at}`。`cause_status` 为 `verified` 时 `fix` 必填，`hypothesis` 时不得给出修复结论。来源本人 `DELETE /ant/v1/groups/triage-core/triage/releases/{release_id}` 下架。内部撤回、更正、重新导入或撤权后旧引用失效，不能复用原对外版号；必须重新脱敏、审批并发布新版本。

## 判定、限制和复测

- 授权和消息按工作区、组、双方 Agent 和成员周期绑定。支持组管理员和专家不能是同一人。来源批准的 `readers` 也冻结到对应周期；预览、复核、读答复、展开引用均检查双方的独立读权及产品版本，内部依赖复查 `binding_id + run_id + pin + digest`。没有候选时可人工回复“待研发核实”，不生成建议。
- 每组最多 32 份当前专家策略、32 份在用脱敏版。每份名单最多 16 个 Agent；每位提问人每个策略周期 1–25 次，重新开放不重置。期限 1–604800 秒，开放期限不超过管理员期限，对外版期限不超过依据。问题限 4096 UTF-8 字节，纯文本单行；案例 1–8 个步骤，字段最多 512 字节，维护人和服务名最多 128 字节。
- 同一支持组的写入通过数据库事务锁串行，判权后才取幂等回执；关联写入与审计同步提交或回滚。撤销或过期后旧开放的**问答整条不可读**，在途复核不能新发，重开不迁旧问题。`403` 检查开关、本人登录或审批上限，`404` 目标不可见，`409` 版号或状态冲突，`410` 视图失效需重取，`429` 检查本人额度。写响应不明先查本人目录、策略或问题列表，勿换键自动重发。
- 限合成资料、精确版本和人工审核。字段白名单与明显路径、凭据等拦截不能证明脱敏充分，须由来源负责人检查；系统不能收回已复制的内容。无自动答复、模型调用、跨组转信、普通邮箱逐封已读、支持组 SSE 或生产留存清理策略。停用是授权失效，不是物理擦除。
- 复测：[独立测试](../../tests/lab/test_experts.py) 用 `lab.proxy(ANTCOLONY_FDE_LAB="1")`，在一次性库中单独生成登录、会话和站点令牌。`publish_basis` 经真实预览、审批、传批、发布进入 `readable_assets`，然后演练两人隔离、下架、跨实例额度、内部更正与撤回。先按[开发手册](../development.md)准备本地工具链与二进制，再在仓库根运行 `python3 -B -m unittest discover -s tests/lab -p test_experts.py -v`。协议见[OpenAPI 片段](../../contracts/parts/experts.yaml)。

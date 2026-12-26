# D04 / D09 / D14 / D16 / D19：从导入两份资料到撤回

这条路径使用真实 Git、Rust Collector、两个回环 HTTP 入口和一次性 PG16。身份、资料与上游权限均是本轮生成的样本，退出即销毁。无需模型、OpenViking、TencentDB 或共享邮箱目录。非交互验证用 `make test-knowledge`；含两人审批、真实收发和换机恢复用 `make test-handoff`。

## 1. 启动并分清身份

在仓库根目录运行 `make sandbox-knowledge`，保留这个终端。浏览器打开 `http://127.0.0.1:8787/console/`。若端口已占用，分别用 `ANTCOLONY_LAB_PORT`、`ANTCOLONY_LAB_INGEST_PORT` 指定两个不同的可用端口，并同步修改下面的地址。仅转发给自己的受信终端；导入端只需要供同机站点使用。

- 甲在一个标签页输入本轮 `route-a` 的文件内容，进入 `pd-routing`，点 **Owner proof**，附上 `owner-a`。乙在另一个标签页用 `cache-b` 和 `owner-b` 操作自己的站点。丙只使用 `review-c`。不要混用登录证明 `user-a`、本人确认 `owner-a` 与 Agent 会话。
- 站点只持有 `sites/git-methods` 或 `sites/svc-results`。不能用站点令牌收信，也不能以个人会话上传。页面无需知道站点路径或站点凭证。目录权限为 `0700`，凭证文件为 `0600`；本地演示的同一系统账号不是生产隔离边界。
- 在第二个 Bash 终端进入仓库根目录，照启动输出填写以下变量。禁用命令跟踪，不打印令牌。`REPO` 必须是启动器生成的临时 Git 根，不能是 AntColony 本身或个人仓库。

```bash
LAB=/tmp/ant-lab-替换成本轮目录
REPO=/tmp/synthetic-git-methods-替换成本轮目录
INGEST=http://127.0.0.1:8788
collector="${CARGO_TARGET_DIR:-target}/debug/ant-collector"
site() {
  local alias="$1" root="$2" action="$3"
  shift 3
  ANTCOLONY_SITE_TOKEN="$(<"$LAB/sites/$alias")" ANTCOLONY_INGEST_URL="$INGEST" \
    "$collector" "$action" --source "$alias" --root "$root" "$@"
}
"$collector" scan --source git-methods --root "$REPO"
"$collector" query --source svc-results --root tests/fixtures/svc-results --text denominator
```

`scan` 和 `query` 不接触站点接口。临时 Git 仓库的 `main` 指向改名后的提交，工作树不是发布依据。扫描应见方法、反例和只读 Skill，不含 `private/`；站点 `query` 是原地读取，不能据此认定协作组已经能查到。

## 2. 预览只交清单，审批才允许上传

1. 甲进入 **Sources → New source**，选 `git-methods`，读者选 `route-a` 和 `cache-b`，本例不填任务。若要验证变化提案，另选 **Follow Git changes**。点击 **Review registration → Confirm**。乙在自己的会话登记 `svc-results`，读者相同，任务填 `t-42`。来源管理员的上限与任务讨论授权必须同时满足。
2. 各自在对应来源点 **Request preview → Confirm**。先不要审批。在站点终端分别执行：

```bash
site git-methods "$REPO" preview
site svc-results tests/fixtures/svc-results preview
```

3. 对应页面点 **Refresh preview**。核对 `preview_id`、`source_revision`、路径、大小、每项摘要、清单摘要、读者和有效期。Git 是固定提交，摘要版本是 `ev-12:r5`。预览不含正文。审批前执行 `upload` 不会得到已批准的任务。读者不对时撤销绑定重新登记，不能临时扩大。
4. 本人明确同意才点 **Review approval → Confirm**，记下页面的 `run_id`。站点分别执行：

```bash
site git-methods "$REPO" upload
site svc-results tests/fixtures/svc-results upload
```

5. `staged` 只表示已交齐；点 **Refresh run**，等到 `published` 再查询。若只有一份上传成功，整批都不发布。CLI 等价命令见[完整操作链](./cli.md)，独立协议见[站点 OpenAPI](../../contracts/ingest.openapi.yaml)。

## 3. 查证、引用与卸载

乙从 **Evidence** 搜索 `Align the measurement`，应打开 `armory/pd/alignment.md`；搜 `cannot establish` 可核对反例。选任务 `t-42` 和 `svc-results`，搜 `denominator`，应同时看到 `full`、`steady`。两个窗口的起点不同，且分母未核实，不能据此下性能结论。丙不应搜到这些版本；知道同一个版本 ID 也打不开。

给甲发私信时用 **Task & citations** 选择 `t-42`，附上实际核对过的版本。服务保存 `source_id + asset_id + version`，不把原文粘进信里；引用不会授予新权限。若收件人不可读，整封拒绝。单独一封不引用资料的问题和引用资料的答复可有不同的后续可见性。

乙在 **Sources** 对 `svc-results` 执行 **Withdraw source** 并确认。甲乙重新搜索和展开旧版本都应失败，依赖这份证据的受保护回复、卡片与提示也要重新判权；无依赖的原问题仍可补收，Git 方法不受影响。退出沙箱会销毁整个环境，**不是**撤回某个组的测试。

## 4. 失败恢复与实现约束

- `idle`：没有可领任务。核对端口、绑定、来源、审批、是否已被别的进程领取和当前租期。`202` 后不可按“没查到”直接上传第二份。按原 `run_id` 重开详情，核查 `received / missing / last_failure`。中断后等租约过期再运行同一 `upload`，服务只认可当前代次，批号与摘要不符即拒绝。
- 修改内容或受众、预览超过一小时、策略过期时，不得沿用旧审批。**Request sync** 结束未完成的旧任务并生成新预览；未发布前保留仍获授权的旧版。`Cancel import` 取消未发布批次；`Withdraw source` 让整个绑定失效。自动跟随须明确选择，删除和审批规则见[变更流程](./collector.md)。
- [登记和查询](../../adapters/postgres/src/knowledge.rs)走协作进程，[站点收单](../../adapters/postgres/src/ingest.rs)走 `ANTCOLONY_INGEST_ONLY=1` 的独立进程。原文副本在 `source_objects`，`job_batches` 记批次，`published_versions` 固定版本与运行的对应，`source_bindings.published` 指向当前整批。[发布循环](../../adapters/postgres/src/ingest/index.rs)先验内容和摘要，再锁来源、重验读者、租约及代次，在同一事务切换；后台清理旧副本，不删除源文件。
- 本地按已授权原文字面查找，查询返回前再次核对精确摘要、任务和绑定。继承上游权限的 Git 离线时拒读，`degraded` 不是“无知识”。上游明确收回某位读者的权限会永久阻止其重读这一批；重新授予不会复活旧绑定的该读者。独立批准的摘要按自身期限和撤回处理。没有企业权限同步、外部对象库或语义排序的验收结论。

# D09 / D19 / E04 · 只读来源、单次采集与 Git 跟随

仅用于[合成来源登记](../ready/sources.yaml)和[独立回环导入端](../../contracts/ingest.openapi.yaml)。不接企业 Git、真实站点、个人 IDE 私有目录或模型。操作者必须为每条命令指定 `--source` 和授权的本地 `--root`；服务器不能指定路径、Git 参数或命令。根目录及 Git 元数据须由可信操作者维护，不能由不可信进程并发替换。

## 本机查看，不申请租约

工作区构建完成后将 `target/debug`（或 `$CARGO_TARGET_DIR/debug`）加入 `PATH`。在仓库根运行：

```sh
ant-collector scan --source svc-results --root tests/fixtures/svc-results
ant-collector query --source svc-results --root tests/fixtures/svc-results --select steady --text 'warm-up'
```

`scan` 只输出版本、目标组、受众上限、任务、模型禁用标记和清单，不输出正文。两份摘要的版本为 `ev-12:r5`（登记名 `ev-12@r5` 的 `@` 不是合法 ingest ID），`full` 为 239 字节，`steady` 为 250 字节；两项清单摘要为 `6545a233286ab8f74f583448b750aaf479301aa1974e7cd544c69fb7d68abdc2`。`query` 仅在本机逐条重读获选对象，返回匹配处起最多 160 个字符；源失联、摘要变更、无权或超时均无缓存回退。查询词不要含秘密，终端输出不要送入共享日志。

Git 样本在上下文退出时删除；以下示例可直接运行。生成器返回时 `main` 已在删除版，所以与改名版比较会得到 `method` 删除。

```sh
python3 - <<'PY'
import subprocess
from tests.isolation.git_methods import git_methods

with git_methods() as (repo, history):
    def local(action, *args):
        subprocess.run(["ant-collector", action, "--source", "git-methods",
                        "--root", repo, *args], check=True)
    local("scan")
    local("query", "--select", "negative", "--text", "steady state")
    local("changes", "--since", history["revised"]["commit"],
          "--event", history["deleted"]["commit"])
PY
```

`changes --since <已发布提交>` 只做本地对账，可信本机通知转交者可加 `--event <目标提交>`。事件仅触发比对，不能授权或选版本：必须等于本地 `refs/heads/main` 重新解析的提交；游标必须在该分支历史或本机主分支 reflog 的最近 4096 项中。乱序通知拒绝，同版本返回空差异。差异是本地选择建议，不能直接替换完整发布清单。旧历史不可核实时重新扫描、确认。

## 明确选择，分两次传输

先由隔离实验环境创建独立的导入监听器与短期站点身份，并通过环境注入 `ANTCOLONY_INGEST_URL=http://127.0.0.1:<端口>` 及 `ANTCOLONY_SITE_TOKEN`。令牌按来源分配，不传入 argv，不读取 `ANTCOLONY_TOKEN`。只接受带端口的 HTTP 回环 IP 字面量，路径为空或 `/ingest/v1`；禁用代理、重定向与隐式重试。此处没有生产 mTLS。

```sh
# Owner 经 Proxy 登记并发起该来源预览后；REPO 为仍存活的合成 Git 根
ant-collector preview --source git-methods --root "$REPO"
# Owner 独立核对清单、版本、受众及用途并审批后
ant-collector upload --source git-methods --root "$REPO"

# 换成 svc-results 的站点身份和预览，审批步骤相同
ant-collector preview --source svc-results --root tests/fixtures/svc-results
ant-collector upload --source svc-results --root tests/fixtures/svc-results
```

- `preview --source … --root …` 明确选择该合成来源的登记集合：Git 只含仍存在的 `method`、`negative`、`skill`；站点为 `full`、`steady`。可在两条命令末尾都加 `--select negative --select skill` 等重复参数限制到精确资产，并用 `--revision <扫描得到的版本>` 防止检查后换版。新出现的合规 Git 文件只在本地列出，须两阶段都显式指定 `--select method.<文件主名>`。不要将部分选择当作对已发布版本的追加补丁。
- 先 `GET /ingest/v1/capabilities`，再无正文 `POST /ingest/v1/previews/claim` 或 `/ingest/v1/runs/claim`。一次只取一项；204 返回 `state=idle`，不打开来源。每个 POST 独立生成 UUID 幂等键。核对来源、组、站点、绑定及模式后，预览向 `/previews/{preview}/manifest` 只发 `lease_epoch`、`source_revision`、`selected`、`manifest_digest`；204 后 `state=ready` 仅表示待审批。每项含 `asset_id,digest,size_bytes,kind,locator`，按 ID 字节排序；摘要是对只含 `source_revision` 和 `selected`、键递归排序的紧凑 UTF-8 JSON 求 SHA-256。
- 上传重算本地版本、每项字节与整份清单，按批准顺序从 0 编号，每份一批。已收批次与 `/runs/{run}` 账本核对后只补缺口；`/batches` 使用标准 Base64，逐项核对回执，长任务按需 `/renew`。`/complete` 的 202 无正文，`state=staged` 不是已发布。源端失败只向 `/fail` 发送代次和类别；网络结果不明时查服务端状态，待可重领后再运行 `upload`。错误退出 1，参数错误 2。源侧不持久化正文、站点密钥、临时索引或续传游标。

## 可选：Git 通知与周期同步

来源 Owner **登记绑定时**选 `follow_changes:true`，并完成首版发布。默认关闭；`svc-results` 不接受该选项。站点用同一个受限入口任选一种运行方式：

```sh
# 站点已由可信机制更新了本地 main，转交的是提交 ID，不是原始 webhook。
ant-collector reconcile --source git-methods --root "$REPO" --event "$COMMIT"
# 或每五分钟重新读取一次当前授权与主分支。省略间隔只核对一次。
ant-collector reconcile --source git-methods --root "$REPO" --interval-seconds 300
```

独立入口 `GET /ingest/v1/tracked` 返回绑定、上一次**发布**的提交和选择上限。自动候选只接受这个提交的后代；拒绝回滚、历史超过检查窗口、部分选择冒充删除、异组、无效站点和已失效读者。需非默认资产时用完整 `--select` 清单。站点专用 `POST /ingest/v1/changes` 是元数据 webhook；不在用户机器开端口，不直接接 GitHub 载荷。回环沙箱不验证企业 Git 事件签名，也不会拉取远端。

无变化返回 `unchanged`。同一提交与清单复用同一预览；发生冲突、未完成的其他预览或撤销时失败退出，周期模式也停止，须核对后重启。确认删除会在该次事务中写入旧版墓碑并清除对应正文，依赖它的旧引用立即失效。新增资产必须另走手动预览。其他更新只生成待审清单，Owner 从 **Sources → Reload sources → Review changes** 或 `source list` 的 `pending_preview` 进入。只有经本人核对并批准、站点另行 `upload`、服务验完发布后，水位才推进；不会自动批准新版本。见[完整操作步骤](./knowledge.md)。

## 来源边界和复核

`git-methods` 只用本机 `/usr/bin/git` 解析主分支及允许的对象，不检出、不拉取、不读取工作树内容。只取 `armory/pd/*.md` 的直接子文件（排除 `core-12.md`）及 `skills/window/SKILL.md`，拒绝链接、可执行文件和非空工具清单。合成正例 `window.md` 与 `alignment.md` 是同一登记 ID 的两个路径，冲突拒绝。其他路径只有在同类、同字节的删除和新增能一一对应时才提示改名，否则分别报告；不继承授权、不重写旧引用。Git 原字节不改写；可疑凭据、非法 UTF-8、超限等拒绝整次选择，简单敏感词检查不能代替 Owner 复核。

`triage-internal` 单独绑定 `triage-core`，只读主分支的 `armory/pd/core-12.md`，只给 `case-owner`。普通方法库即便用 `--select` 也不能读该路径，导入端也会拒绝错组或错来源的清单。该别名不支持自动 `reconcile`；[支持组演示](./experts.md)只使用临时仓库并在内部案例之外另发一版合成脱敏资料，不把原文授权给 FDE。

`svc-results` 只打开 `full/summary.json`、`steady/summary.json`，提取 `run_id, revision, metric, window.{start_s,end_s}, result, limitations`。重建批准格式、核对[固定摘要值](../../tests/fixtures/scenario.yaml)后才可返回；额外字段被丢弃，已批准字段有变化须重新授权。每版最多 64 项、每项 256 KiB、上传合计 8 MiB，站点输入文件各不超过 64 KiB，并服从服务端更小限额。

复核入口：`cargo test --locked -p ant-knowledge --test selected`、`cargo test --locked -p ant-collector`；构建后 `python3 -B -m unittest discover -s tests/lab -p test_collector.py -v`。覆盖通用端口契约、原地读取、主分支推进与回退、字段投影、回环请求与断点账本、隔离站点空队列和跨身份拒绝。审批、发布、撤回后副本清理及实时 ACL 属于服务端，不由本地查询或变更事件替代。

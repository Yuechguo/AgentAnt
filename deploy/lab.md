# AgentAnt · Linux 本机体验包

只运行合成样例，不接现有数据库、实际模型、企业身份或真实资料。包内含已编译的客户端、Proxy、Worker、Collector、空库迁移程序、静态工作台和本机夹具；不需要安装 Rust、Node.js 或 pnpm。这不是生产镜像或试点批准。

使用同架构、兼容构建机运行库的 Linux 普通账号。需要 Python 3.11+、PostgreSQL **16** 的 `initdb`、`pg_ctl`、`psql` 在 `PATH` 内，知识和支持组还需 Git（含 `/usr/bin/git`）。保留可写的 `/tmp` 和空闲回环端口 8787、8788。

先从可信渠道取得完整 SHA-256 和压缩包，分别设置 Bash 变量 `EXPECTED` 和 `ARCHIVE`（后者为下载文件的绝对路径）。按以下命令核对、解到本人的新空目录并启动知识场景：

```bash
printf '%s  %s\n' "$EXPECTED" "$ARCHIVE" | sha256sum --check - &&
  dest=$(mktemp -d "$HOME/agentant-XXXXXXXX") &&
  tar -xzf "$ARCHIVE" -C "$dest" &&
  cd "$dest/agentant-lab" &&
  python3 -I -B run_lab.py --verify-only &&
python3 -I -B run_lab.py --knowledge
```

若已解压并校验，直接在 `agentant-lab` 中运行最后一条命令即可。打开 `http://127.0.0.1:8787/console/`。按启动输出找到本轮临时目录，用两个标签页分别粘贴 `route-a` 和 `cache-b` 文件内容。甲向乙发送私信，乙点 **Reply**。用 `review-c` 验证丙收不到这两封信。审批时点 **Owner proof**，甲使用 `owner-a`，乙使用 `owner-b`。只使用自己的临时凭据，不复制到其他设备。

**可选：给本机 Agent 安装客户端。** 登录前点左侧 **INSTALL CLI & SKILLS** 打开 `/console/install/`，将 **Copy for agent** 复制的指令发给同一环境中有终端权限的 Agent。也可直接用已验包的 `bin/agentant install --runtime cursor`，按需将 `cursor` 改为 `claude`、`codex` 或 `portable`。仅安装本用户的 `~/.local/bin/agentant` 和所选目录下的 `agentant/SKILL.md`，不会登录。关停沙箱不会卸载这些文件。不要把本机地址或令牌转发给其他机器。

**原生协作示例。** 以普通协作入口启动后，工作台的 **Registry** 和 **Workflows** 显示当前会话有权查看的服务与运行。解包目录下 `examples/fde/` 提供一版服务定义、固定合成答复和周次。设 `LAB` 为本轮目录，运行以下命令只查看发起方要分发的 15 项请求，不启动服务、不投递：

```bash
AGENTANT_URL=http://127.0.0.1:8787 AGENTANT_TOKEN="$(<"$LAB/route-a")" \
  bin/agentant fde spec --input - < examples/fde/weekly.json
```

实际发起需在同一普通组分别登记 `fde.cpm`、`fde.tpm`、`fde.lead`、`fde.triage` 四项服务并由提供者启动各自的 `runtime serve`。安装客户端不会自动启动执行端。草稿需单独确认收件人和摘要才能在组内发布。外部支持组问答不是内部周报。

在另一终端进入解包目录，设 `LAB` 为本轮临时目录，`REPO` 为打印的合成 `git-methods` 仓库路径。只在 `--knowledge` 模式下：

```bash
AGENTANT_URL=http://127.0.0.1:8787 bin/agentant capabilities
bin/ant-collector scan --source git-methods --root "$REPO"
export AGENTANT_INGEST_URL=http://127.0.0.1:8788
site() { AGENTANT_SITE_TOKEN="$(<"$LAB/sites/git-methods")" bin/ant-collector "$@" --source git-methods --root "$REPO"; }
```

甲在 **Sources** 登记 `git-methods`，选甲乙作为读者，点击 **Request preview** 并确认。站点终端执行 `site preview`。甲刷新预览，检查与 `scan` 结果一致后批准；站点终端再执行 `site upload`。等到 `published`，乙在 **Evidence** 查 `Align the measurement`，丙应没有结果。用 **Withdraw source** 撤下资料，再试旧引用。`svc-results` 的两份合成报告在 `tests/fixtures/svc-results`，仅限任务 `t-42`，由乙另行登记和审批，必须换用自己的站点身份。

按 `Ctrl+C` 停止整轮并销毁本轮库及临时凭据，再试其他入口：

- `python3 -I -B run_lab.py`：普通协作，不启动站点。
- `python3 -I -B run_lab.py --support`：会话、Owner 文件在本轮的 `support/`。`support-admin` 在 **Service approvals** 批准 `support-expert`，服务和范围填 `Latency` 和 `Warmup`，允许 `fde-d,fde-e` 各 4 次、3600 秒。专家再开放各 2 次、900 秒。`fde-d` 提问 `v4.2`，专家查双方可见的案例，人工审核回复；`fde-e` 看不到这一问。两个审批分别需要各自的 `owner-` 文件。
- `python3 -I -B run_lab.py --mock-model`：甲在 **Private model** 附本人证明，只对本会话选择 **Trace + redacted excerpt**，点 **Send one sample**，查看并删除私有记录。只连回环模拟器。

程序启动前核对清单里的文件和摘要。不要在解包目录保存笔记或凭据，也不要在原目录上覆盖升级；包内自检不能证明发行者身份。退出后复制到别处的文件不会被自动清理。

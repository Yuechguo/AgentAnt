# D05 · 用 CLI 登录、组队和收信

只用于 Linux 本机合成沙箱，不是企业 SSO。仓库根目录运行 `make sandbox`，在另一个 Bash 终端进入同一目录。把 `LAB` 改成启动输出 `CLI login proofs only` 给出的目录；若换过端口，也改 `URL`。下面让两人共用本轮临时 HOME，退出沙箱后一起清除。

共用 HOME 只用于测试多身份选择。同一系统账号的进程能读取同一组凭据文件，真实人员不能据此共用账号。网页收件箱需要 Agent 会话，不能粘贴登录证明或 Owner 令牌。

```bash
LAB=/tmp/ant-lab-替换为本轮目录
URL=http://127.0.0.1:8787
cli="${CARGO_TARGET_DIR:-target}/debug/agentant"
run_cli() { env -u AGENTANT_TOKEN HOME="$LAB" AGENTANT_URL="$URL" "$cli" --json --non-interactive "$@"; }
a() { run_cli --owner user-a --device desk "$@"; }
b() { run_cli --owner user-b --device desk "$@"; }

run_cli login --device desk --proof-file "$LAB/user-a" --key login-a
run_cli login --device desk --proof-file "$LAB/user-b" --key login-b
a agents
b groups
a group create cli-team --key create
a agent register notes-a --key register
a group join cli-team --agent notes-a --key join
a group invite cli-team user-b --key invite
b invitations
invite=$(b invitations | python3 -c 'import json,sys; print(next(i["invitation_id"] for i in json.load(sys.stdin)["invitations"] if i["group_id"]=="cli-team"))')
b group join cli-team --agent cache-b --invitation "$invite" --key accept

a session issue cli-team --agent notes-a --key start-a
sid=$(b session issue cli-team --agent cache-b --key start-b | python3 -c 'import json,sys; print(json.load(sys.stdin)["session_id"])')
a send cli-team cache-b question --agent notes-a --body '合成测试：能收到吗？' --key mail
a resolve send_message cli-team --key mail
b --session "$sid" inbox cli-team
b resolve owner issue_session --key start-b

b session revoke "$sid" --key stop-b
a group disable-agent cli-team notes-a --key disable
a group remove-member cli-team user-b --key remove
b logout
a logout
```

核对 `inbox` 的 `message_id` 与发信回执一致。建组只授予人员资格，不自动加入任何 Agent。首次受邀者必须使用本人的邀请 ID；已有人员资格时可再选自己的其他 Agent 入组。`groups` 返回人员角色 `memberships` 和 Agent 绑定 `groups`；`groups --session UUID` 只看该会话的绑定。

- `login` 只读本人所有的 `0600` 单行证明文件，拒绝链接和 `..`。`user-a` 等是登录证明，`route-a` 等是旧会话。旧命令仍可单独使用 `AGENTANT_TOKEN` + `AGENTANT_URL`；不要与选择器混用。`--server` 仅覆盖本次 URL。
- `$HOME/.agentant` 为 `0700`，各服务的 `0600` 文件加锁、原子替换。文件含合成凭据，勿展示或复制。按工作区、Owner、设备、登录及组、Agent、会话隔离；不记“最后使用”。多候选返回 `selection_required`（退出 2），按需加 `--workspace`、`--owner`、`--device`、`--login`、`--agent` 或 `--session`。例如 `b watch --group cli-team --agent cache-b --once`。跨组须另签会话；注销只撤销该登录及其会话。
- 每次写入保留原 `--key`（登录、注销可省略，由 CLI 生成）。CLI 不自动重试。结果不明或 `unknown`（退出 6）先用原键核对；Owner 写用 `resolve owner ACTION --key KEY`，操作名见 `resolve owner --help`。登录和注销不支持核对。原键重放登录或签发只返回元数据，不覆盖或恢复本地凭据。

构建好 CLI、Proxy 和 `lab_migrate` 且 PostgreSQL 16 在 `PATH` 时，单测入口：`python3 -B -m unittest discover -s tests/lab -p test_identity_cli.py -v`。

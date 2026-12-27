# 服务运行端：由谁处理，什么时候停止

`agentant runtime serve` 是提供者主动启动的 Linux 客户端。每个进程固定一个已登记的 `service_id`。它不遍历私信、Git 或共享目录，不读取他人的会话，不会启动一个关闭的 IDE。先按[两人流程](./workflows.md)登记服务；模式与版本必须由提供者 Owner 事先确认。

## 三种模式

- **interactive**：仅轮询和提示，不接受、不调用工具、不自动回信。`--once` 检查一次即可退出。提供者可先用 `registry heartbeat` 表示在线接单；离线时仅允许已获授权的调用方点名排队。
- **autonomous**：用该 Agent 的有效会话和本机策略在授权范围内接单，默认不配置处理器。先在隔离环境使用[固定答复样例](../../examples/fde/runtime.json)；只有 `handler.answers` 中批准的步骤 ID 会被接受。数据来自此服务对应的请求记录，不是邮件里的文本指令。
- **delegated**：本人签发一个服务专用委托，由常驻实例在个人会话离线后处理。该凭据不能列出成员、搜索知识、读普通邮箱、签发会话、审批或接管。只在持有有效租约时读取该请求输入。本人撤权、期限结束、服务下架、主体映射撤销或成员周期变化会阻止继续处理。

`S` 为服务 UUID，`LOGIN` 为提供方本次登录 ID，`Q` 为队列给出的请求 UUID。同一机器使用多个配置时加 `--session SESSION`。以下命令按模式选用，不要混用不同身份。

```bash
agentant runtime queue "$S"
agentant runtime show "$S" "$Q"
agentant runtime serve "$S" --once --input - <<<'{"mode":"interactive"}'
agentant --confirm-owner "$LOGIN" runtime act "$S" "$Q" --key accept-1 --input - <<<'{"action":"accept"}'
```

接受后在这次会话使用返回的 `lease_epoch`，例如 `{"action":"result","lease_epoch":1,"output":{"answer":"green"}}`。`result` 可附证据 `asset_refs` 和实际测得的 `usage`（`tokens`、`duration_ms`、`cost_micros`）。不能处理时提交 `decline` 和 `reason`；无法判定外部动作是否完成时提交 `uncertain`，先对账。由本人确认后用 `{"action":"takeover"}` 取得新代次；对已有结果的勘误用 `{"action":"correction","previous_id":"原结果 UUID","output":{"answer":"red"}}`，不是原请求的消息 ID。

```bash
# 已有 autonomous 服务，前台常驻；加 --once 排空本次扫描后结束。
agentant runtime serve "$S" --input - < examples/fde/runtime.json
```

处理策略的 `max_calls` 为单进程预算 1–1000，`concurrency` 为 1–8。自动和委托模式需显式设置。常驻时每 15 秒续报在线和负载；空闲轮询有退避。`--once` 不会等待未来才发来的请求。定期检查 `runtime queue` 和工作台上的失败、未知、未匹配步骤。没有运行实例时消息仍在库中，通知 Worker 不执行任务。

`runtime serve` 遇到短时限流、断线或写回执丢失时，按 1、2、4 秒加随机抖动，最多重试三次。每次仅重发**同一条请求**：写入保持服务、会话、请求 ID、操作键、租约代次与内容不变。受理后必须重读并核对租约，结果回传失败不会重新执行处理器。超过领取截止、租约或本轮请求预算就停止；拒绝授权和版本冲突不退避重试。退出码 6 表示结果不明，先核对服务端状态与外部效果，不能直接重跑程序。这条规则不适用于手动 `runtime act`、签发委托或审批。

## 签发和停止委托

以下仅用于已发布的 `delegated` 服务。给委托进程准备独立的受保护目录和策略，将固定答复配置中的 `mode` 改成 `delegated`，设置 `service_id` 为该服务。不要把个人登录配置、访问令牌或上下文复制过去。凭据目录为本人 `0700`，文件为本人 `0600`，不支持符号链接。凭据的安全交付由部署方负责。

```bash
agentant --confirm-owner "$LOGIN" runtime grant "$S" --key grant-1 \
  --ttl-seconds 900 --max-calls 10 --grant-file "$PRIVATE/new-grant.json"
agentant --confirm-owner "$LOGIN" runtime grants
# 委托运行实例：独立 HOME，无普通登录、身份选择器、Owner 证明或 AGENTANT_TOKEN。
agentant runtime serve "$S" --input "$PRIVATE/delegated.json" --grant-file "$PRIVATE/new-grant.json"
# 提供者本人另行操作；G 为 grant_id。
agentant --confirm-owner "$LOGIN" runtime revoke "$G" --key revoke-1
```

单次委托有效期 60 秒至 7 天，最多 1000 次成功领取。多个实例共用数据库额度；重启不会恢复额度。令牌只在首次签发返回，CLI 只写到全新文件，不打印。`saved:false` 不是新凭据；文件遗失时先撤销再另行签发。`Ctrl+C` 或 `SIGTERM` 停止本地进程，不替代服务端撤销。只停后续调度用 `trigger stop`，取消现有运行用 `workflow control`，永久停止一版服务用 `registry withdraw`。

## 已批准的本机程序

`handler.kind:"exec"` 仅接受本人控制的私有配置文件，不能用 stdin 指定程序。配置中必须包含与启动参数一致的 `service_id`、`mode`、`max_calls`、`concurrency`，以及 `handler` 下的绝对 `executable`、固定 `sha256`、允许的 `steps` 和 `timeout_ms`（100–30000）。程序必须是本人拥有、单链接、`0500` 或 `0700`、不超过 16 MiB 的 ELF 或首行严格为 `#!/usr/bin/python3` 的脚本。核验通过后运行已打开的文件，工作目录 `/`，清空环境变量，不接受请求中的程序路径或额外参数。

程序从标准输入接收一个 JSON 输入对象，只向标准输出写一个对象：`{"output":{"answer":"green"}}` 或 `{"decline":"缺少已批准的证据"}`。输出最多 64 KiB，业务字段受服务 Schema 限制；标准错误丢弃。超时或无效输出会按结果不明处理。租约以服务端时间为准；只有声明 `replay_safe` 的自动任务可在租约失效后被重新领取。

**摘要固定不是沙箱**。程序仍有运行它的操作系统用户权限，解释器、依赖和网络也需独立管控。真实运行时请使用隔离账号、受审工具白名单、只读挂载和出口控制。不满足这些前提时使用交互模式。复测见[处理端测试](../../tests/lab/test_runtime_cli.py)和[服务端故障场景](../../tests/lab/test_workflows.py)。

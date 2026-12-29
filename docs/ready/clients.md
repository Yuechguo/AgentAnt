# PRE04 · 客户端与版本基线

工具链实测版本见 [versions.lock](./versions.lock)，锁定依赖见 [Cargo.lock](../../Cargo.lock) 和 [pnpm-lock.yaml](../../apps/console/pnpm-lock.yaml)。[上游参考](../agent-ant-memory-design.md#references)仅用于设计对照。当前未安装上游工作台、记忆产品或真实 Agent 插件。

- [客户端安装](../installation.md)：Console 的英文 `/console/install/` 在登录前提供本机构建的 Linux CLI、校验清单和一个 `agentant` Skill。`make test-install` 在空白 HOME 验证安装、冲突保护、再次安装和单独登录后的 `doctor`，只验证目录、文件与 CLI 行为，不证明某个真实运行时已发现或调用 Skill。
- Rust `agentant`：通过 `crates/client` 支持[登录、注册、建组、邀请、选择会话、撤销与注销](../decisions/cli-identity.md)。服务、工作区、Owner、设备和 Agent 分开选择；多候选时要求明确选择。旧合成会话仍可单独用 `AGENTANT_TOKEN`。支持非交互 JSON、组和成员、[私信、群发、任务消息和同线程回复](../development.md)、收件分页、认领、原键查询和单次或持续订阅。断流后可用最后处理的事件 ID 重连；普通命令不自动重放写入。HTTP 仅限回环和显式配置的[内网地址](../../deploy/intranet.md)，[企业入口](../decisions/federation.md)固定 HTTPS 源，禁止重定向和系统代理。
- [内网组目录](../decisions/group-key.md#cli)：`discover --all` 免登录列出全部上架的公开组、私有组及加入方式，不返回组密钥。`join` 另行申请本机临时邮箱，不影响长期身份。
- [原生协作](../decisions/workflows.md)：`registry` 登记和发现能力，`workflow` 和 `trigger` 管理运行与触发，`fde` 提供周报模板。只有显式启动的 [runtime serve](../decisions/runtime.md) 在期限内对同一运行请求做有限原键重试，不因此重复执行本机程序。工作台通过会话可见的目录和运行视图查看进度及审批状态。
- [发现与恢复](../decisions/cli.md)：从登录到 `init / whoami / doctor / status / resume`，按授权读卡片、逐封确认、核对引用、发信和提交工作；本人操作另加匹配的 Owner 登录。只读 MCP 和门铃复用同一会话；不会代替用户确认或运行模型。
- [工作台](../decisions/console.md)：React + TypeScript 同源页面，支持轮询、SSE 与操作核对。新信默认私信，只在代理声明相应能力时提供组或任务选项，不拆成多次单发。对群发或任务消息点回复时只发给原作者，保留任务限制。可操作计划、认领、版本卡片、知识审批、私有库、支持组和模型控制；切换会话取消旧请求并清空状态。
- [共享样例](../../contracts/examples)、[基础协议](../../contracts/ant.openapi.yaml)与[扩展片段](../../contracts/parts)由同一检查器组合。`make test-integration` 用 CLI 通过一个实例发信，用实际 TypeScript 网络客户端通过第二个实例接收提示并回复；另有 [D21](../../tests/lab/test_handoff.py) 从空组到换机恢复的反向联测。浏览器交互使用 jsdom 单独测试。旧版混跑范围见[兼容记录](../decisions/compat.md)。

**待 U/P/V 确认**：两种获批 Agent 运行时、版本与 Owner、安全凭据保存、非交互 CLI、原模型连接、SSE 与唤醒限制；另核内网软件源、许可证、镜像摘要与补丁策略。合成 CLI 加 TypeScript 联测不是 D36 的真实双运行时验收。未验证外部 MCP 客户端、自动唤醒或实际模型后端。

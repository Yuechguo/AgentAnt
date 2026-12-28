# PRE06 · 连通性与失败边界

- 本机终端 → Proxy：`127.0.0.1` 上的 HTTP、SSE。公开健康、就绪和版本发现；业务请求须带临时身份。网页同源，CLI 默认只允许回环 HTTP。普通请求客户端限时 15 秒，服务端响应头限时 8 秒；控制台另限 SSE 握手，CLI 对每次读取设 30 秒超时。连接丢失可重新拉取持久邮箱。
- 内网自助 CLI / 浏览器 → [内网网关](../../deploy/intranet.md) → 同机协作 Proxy：启动时选择 HTTPS 域名或显式启用的私网 IPv4 HTTP。仅开放 Console、安装页和协作 API。HTTP 校验 TCP 来源、带端口的 Host 及浏览器 Origin，CLI 须固定 `AGENTANT_INTRANET_HTTP_ORIGIN`，不自动降级。切换入口后重新授权。
- 企业 CLI → [HTTPS 入口](../decisions/federation.md) → 同机协作 Proxy：显式固定可信源和可选私有 CA，禁止跨源重定向。网关示例只转发协作路径，不转发 Console、模型、导入、健康或运维接口。仅企业登录会访问固定的 IdP 令牌检查端，连接上限 2 秒、请求上限 3 秒，每实例最多两次并发检查。回环 TLS 测试不能证明真实网关、证书或企业租户可用。
- Proxy / 通知 Worker → 一次性 PostgreSQL：同机私有目录内的 Unix socket，关闭数据库 TCP。每个进程连接池上限 8，获取超时 3 秒、单语句 4 秒、锁等待 2 秒。SQL 错误不回传底层详情；`503` 不能证明业务没提交。
- Worker → 各 Proxy：每个实例维护一个 PostgreSQL `LISTEN` 连接，按 `NOTIFY` 中的不透明标签[定向唤醒](../decisions/targeted-notifications.md)本机对应的订阅，仍兼容旧版空提示。各订阅按自身授权和处理位置补读；空页最长 2 秒再查，事件不带正文。默认每实例 128 条 SSE 连接、每封最多 100 位收件人，两项上限均可分别调至 1,024。单连接排队上限 128 条提示或 256 KiB。慢读断流、滚动退出和重连见[通知决策](../decisions/notifications.md)。终端不需要接收入站回调。
- 合成调度测试通过同机 socket 的独立角色 `ant_jobs`，不能领取导入任务。业务短请求按[组和 Agent 额度](../decisions/limits.md)准入。服务池与并发预算见[容量样例](../../deploy/limits.yaml)。
- Collector → 独立导入端：`make sandbox-knowledge` 在回环 `8788` 启动第二个 Proxy 进程，仅提供 `/ingest/v1`；站点按来源领取预览和已审批批次，不开放入站端口。导入进程使用 `ant_ingest` 连接同一轮数据库，校验和发布整版并清理撤回副本。协作端不收站点密钥或上传，通知 Worker 不读正文。[采集约束](../decisions/collector.md)
- 模型：通常不注册 `/model/v1`；`make test-model-off` 检查关闭路径。仅[回环实验](../decisions/models.md)可连接固定的本机模拟进程，不接受调用方指定的上游地址。未接供应商或外部遥测，不能据此证明生产防火墙策略。获取构建依赖另需获准的软件源。

**待 V/P 实测**：终端至试点域名的 HTTPS、反向代理缓冲和断线行为、策略限制下的轮询；站点到只读源及独立 MEMDB 导入端的单向连接；受限服务角色至存储、索引和撤销系统；终端至数据库、管理口和导入端的拒绝证据。未批准的模型出站应由网络策略阻断并独立核验。

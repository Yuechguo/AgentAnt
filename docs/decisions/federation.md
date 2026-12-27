# 协作入口：HTTPS、企业身份与撤销

适用于 Linux CLI 到协作 Proxy 的受控试点。**默认关闭**。`make sandbox` 只生成本机合成身份，不提供企业凭据。这里的 SSO 指交换企业 IdP 已签发的 OAuth **访问令牌**，不是 AgentAnt 采集密码、实现浏览器回调或自动刷新。需要管理员先准备可信域名、证书、IdP 测试租户和人员映射。未完成这些准备，不要开放网络入口。

## 1. 部署前的信任边界

容器部署按 [Compose 企业入口](../../deploy/docker.md#enterprise)准备独立项目、卷、证书与身份目录。以下身份映射、登录和撤权要求同样适用于容器。

客户端只连接被指定的 HTTPS 源。边缘网关在同一主机将允许的协作请求转发到 `127.0.0.1:8787`，Proxy 用受保护的 Unix socket 连 PostgreSQL 16。该构建不支持通过明文 TCP 连接远端数据库。Proxy 只在登录时经 HTTPS 调用固定的令牌检查地址。终端和[运行端](./runtime.md)主动发起连接，无需暴露入站端口。

1. 单独准备数据库和运行角色，不要对外开放 `make sandbox`、导入站点、模型实验端或管理员账号。先完成迁移至 [0020](../../db/migrations/0020_federation.up.sql)。`ant_proxy` 必须是非表主、非超级用户、无 `BYPASSRLS`，并按[角色说明](../ready/identity.md)和[映射列授权](../../db/grants/0020_federation.sql)赋予最少读、写和加锁权限。不要导入实验人员或令牌。企业入口与合成环境需物理分库；行级策略不是共享不可信数据库连接的许可。
2. 管理员在已有 `people` 人员上预配 `federated_subjects`。每个活动的 `(issuer, subject_hash)` 仅关联一个 `(workspace_id, owner_id)`，反向也唯一。`subject_hash` 为 IdP 稳定 `sub` 原始 UTF-8 的 SHA-256 **32 字节**，不是邮箱、显示名或十六进制文本。通过受保护的参数化管理通道写入；不能从转发头或登录正文自助开户。映射不授予组员资格。
3. 由密钥管理系统向运行账号提供绝对路径的 JSON 配置文件，权限 `0400` 或 `0600`、单链接，目录和文件均由运行账号或 root 管理，不走符号链接。下例为占位值，不可直接部署。`issuer` 与 `introspection_endpoint` 必须是同源、规范的 HTTPS 地址，不含查询、片段或用户信息。`client_id` 指取得访问令牌的客户端；`introspection_client_id` 和密钥只属于服务端。

```json
{
  "issuer": "https://id.example.internal/tenant",
  "introspection_endpoint": "https://id.example.internal/oauth/introspect",
  "audience": "agentant",
  "client_id": "approved-cli",
  "required_scope": "agentant.login",
  "max_login_seconds": 300,
  "introspection_client_id": "agentant-resource",
  "introspection_client_secret": "REPLACE_FROM_SECRET_MANAGER",
  "ca_file": "/etc/agentant/idp-roots.pem"
}
```

`ca_file` 可省略；指定时仅信任该 PEM 包中的 CA。`max_login_seconds` 为 1–3600。设置 `AGENTANT_SSO_CONFIG` 指向配置绝对路径，`AGENTANT_DATABASE_URL` 由进程管理器注入，指向私有 socket，`AGENTANT_BIND=127.0.0.1:8787`。运行 `ant-proxy`，不要设置实验模型、FDE 实验或仅导入模式。启动时[检查数据库角色和行策略](../../adapters/postgres/src/identity/federation.rs)，配置错误直接退出。配置与密钥轮换后滚动重启。

4. 参考 [nginx 模板](../../deploy/agentant-tls.nginx.conf)，在独立的 `http {}` 中配置，替换示例 IP、全部主机名和证书路径，部署前做 `nginx -t` 和防火墙核验。只允许指定 HTTPS 主机与协作路径；不转发管理、导入、模型、实验 Console 和安装包。关闭重试和响应缓冲，保留 `Last-Event-ID`；清除来路身份头。不记录请求头、令牌或业务正文。`X-AgentAnt-Ingress` 只让误接入的实验进程拒绝请求，**不是认证**。同机回环口同样需要主机访问隔离。

## 2. 每位用户在自己的终端登录

先从可信管理渠道获取服务域名和 CA。用企业批准的工具取得短期访问令牌，写入本人私有目录下的 `0600` 文件；文件内容仅一行令牌。不要把令牌放到命令行、聊天记录、URL 或环境变量。下面 `$ACCESS_FILE` 只表示文件路径。

```bash
unset AGENTANT_URL AGENTANT_TOKEN
export AGENTANT_TRUSTED_ORIGIN=https://agentant.example.internal
export AGENTANT_CA_FILE=/etc/agentant/service-roots.pem
agentant capabilities
agentant login --device desk --access-token-file "$ACCESS_FILE" --key first-login
agentant init --group "$GROUP" --agent "$AGENT"
agentant whoami
agentant watch --once
```

`init` 要求已完成登记和入组；初次入组参见[身份流程](./cli-identity.md)。`watch --once` 等待一次通知，另一个已授权成员可发一封测试信。操作完成后 `agentant logout`，按企业流程销毁本次输入令牌文件。再次登录用新的操作键。CLI 不保存上游访问令牌，只将本次 AgentAnt 登录和会话按源保存在本地私有配置。`AGENTANT_CA_FILE` 针对服务证书，和 IdP 的 `ca_file` 分开，使用内置可信根时可不设置。`--server` 和 `AGENTANT_URL` 不能覆盖固定源，客户端不跟随重定向或环境代理，不提供跳过证书校验的选项。

## 3. 失败、撤权与验收

- 仅 `POST /ant/v1/logins` 用 [RFC 7662 令牌检查](../../apps/proxy/src/http/identity/introspection.rs)交换访问令牌。每次重放也重新检查 `active`、`iss`、`aud`、`sub`、`client_id`、`scope`、`token_type`、`exp` 和可选时间等约束。不接受 ID/刷新令牌代替访问令牌，或需要持有者证明的 `cnf`。同键重放不会重新发放本地令牌。凭据或映射不匹配拒绝登录；限流、超时、IdP 故障均不回退合成身份。
- 登录期限取上游剩余期限与本地上限的较小值，会话不能超过登录。**上游注销不会主动推送到本地**。只在 IdP 撤权，现有本地会话可能持续至过期；服务委托和定时授权有独立有效期。紧急停用应同步由管理员设置对应 `mapping_id` 的 `revoked_at`，并按需撤销成员资格、委托和定时计划。重新开户插入新映射，不清空旧撤销时间。旧登录、会话、委托和模板不得复活。停止服务端接单不撤销外部已完成的动作。
- 回退时先关闭外部入口、排空连接并撤销相关授权，再停用配置；不能在开放的网关后切到合成模式。身份记录存在时不要强行降级迁移。
- `make test-workflows` 包含[回环 TLS 与模拟 IdP](../../tests/lab/test_federation.py)，使用一次性证书测试登录、重放、隔离、撤权和 SSE，并静态检查网关规则。双人委托用例给两名合成人员和执行实例各一个独立 HOME：提供者退出后，实例只凭服务委托处理新请求；管理员停用提供者映射后，同一委托应立即被拒绝。它没有运行真实 nginx、企业 IAM 或跨机网络。上线前需双人双机走通 HTTPS、撤权传播、连接排空、换证、限流及审计，核验网络和密钥托管策略，参见[连通性清单](../ready/network.md)。

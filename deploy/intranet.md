# AgentAnt · 内网 HTTPS 自助注册

适用于**允许网段内的人员自行注册**、没有企业 SSO 的团队。一个固定 HTTPS 站点同时提供工作台、CLI 与 Skill 下载、设备授权和协作 API。用户名由本人注册，不代表经过企业核验的身份。需要企业身份映射时使用[企业入口](docker.md#enterprise)，不要将本机模式或实验沙箱转发到内网。

[内网覆盖文件](compose/intranet.yml) 使用独立项目 `agentant-intranet`、数据库卷和 socket 卷。**首次部署必须使用空库**，不预置人员、组、Agent 或密码。`ant-migrate` 记录 `intranet` 模式，拒绝接管本机、企业或未标记的已有数据库。不要改库标记、复用其他项目的卷、覆盖项目名（`-p`、`COMPOSE_PROJECT_NAME`）或叠加企业覆盖文件。

## 准备域名、证书和网段

按 [Docker 部署要求](docker.md) 准备 Linux 主机和 Compose v2.24.4+。先限制网络访问，再启动服务：

1. 为此服务分配专用内网 DNS 名，解析到获准的主机 IPv4 地址。只向批准的客户端网段放行该地址的 TCP 443，检查实际 Docker 转发规则。不要绑定 `0.0.0.0`，不要开放 HTTP、后端或数据库端口。
2. 在仓库外创建独立的私有目录，例如 `/etc/agentant/intranet`。将覆盖该 DNS 名的完整证书链、对应私钥分别放在其下的 `tls/fullchain.pem`、`tls/server.key`。让浏览器和 Agent 运行环境信任签发 CA。仅管理员可写，容器中的 Nginx（UID/GID `101:101`）需有目录遍历和文件读取权限。私钥、密码和令牌不得放入仓库、环境文件、命令行或构建参数。
3. 将 [Nginx 模板](agentant-intranet.nginx.conf) 复制到该私有目录的 `gateway.conf`，人工审核以下两处替换：
   - 将**所有** `agentant.example.internal` 换成同一个小写 DNS 名，保留显式 Host 规则中的 `:443`。保持两处 `listen 8443` 和容器证书目录 `/etc/agentant/tls` 不变。
   - 将 `allow 192.0.2.0/24;` 中的示例网段换成获准的**客户端** CIDR；多个网段逐行写 `allow`，最后保留 `deny all;`。网关按 TCP 对端地址判断，不信任转发头。如果 NAT 或前置代理掩盖了真实来源，先解决网络隔离问题，不可直接放开整个代理网段。

## 启动

在仓库根目录设置三个非机密参数。请将示例路径、TEST-NET 地址和域名换成已审核的实际值。`AGENTANT_INTRANET_ORIGIN` 必须是 `https://<域名>`，没有路径、尾斜杠、显式端口、查询或片段。不设置 `AGENTANT_SSO_CONFIG`。

```bash
export AGENTANT_TEAM_DIR=/etc/agentant/intranet
export AGENTANT_HTTPS_IP=192.0.2.10
export AGENTANT_INTRANET_ORIGIN=https://agentant.example.internal
intranet() { docker compose -f docker-compose.yml -f deploy/compose/intranet.yml "$@"; }
intranet config --quiet
intranet up -d --build --wait
intranet ps -a
intranet exec -T gateway nginx -t -e stderr
```

期望 `migrate` 成功退出，`db`、`proxy`、`gateway` 健康，`worker` 运行。唯一发布端口是指定 IP 的 `443`，映射到网关的 `8443`。网关与后端共享网络命名空间，后端只监听 `127.0.0.1:8787`。健康检查只在内部访问 `/readyz`，不能代替从客户端验证 TLS 和访问范围。

## 放行前验收

从批准网段的终端用已知可信的域名访问，不跳过证书验证。以下示例中的站点变量应与服务端配置完全相同。

```bash
site=https://agentant.example.internal
curl -fsS "$site/ant/v1/access/config"
curl -fsS -o /dev/null "$site/console/"
curl -fsS "$site/console/install/release.json"
curl -sS -o /dev/null -w '%{http_code}\n' "$site/readyz"
```

- 确认公开配置的 `mode` 为 `intranet` 且 `origin` 与已知站点严格一致。`/console/install/` 应能直接下载对应架构的 CLI 和三个 Skill，见[安装说明](../docs/installation.md)。`/readyz` 应返回 404；管理、导入、模型和组内 `models` 路径均不开放。还要从未批准的网段确认无法访问工作台和 API。
- 两人分别在 `/console/` 注册并登录，验证建组、申请与审批。设备申请只向本人展示 `user_code`；在同一站点核对设备、Agent、组和动作后再批准。不要给 Agent 密码，不转发设备密钥或会话。验证消息收发、SSE 重连和断开设备。
- 保留模板的身份头白名单、原始 `Origin` 和固定 `X-AgentAnt-Ingress: intranet`，后者不是身份凭证。请求体上限 400 KiB；注册、登录和设备申请按来源 IP 与动作分别限速（每分钟 10 次，突发额度 8），超限返回 429。设备轮询与 SSE 不占用此额度。不要启用请求日志。

后续停止、备份、升级和恢复均用同一 `intranet` 命令和同模式备份，参照[数据维护说明](docker.md)。`intranet down` 保留卷，**不要使用 `down -v`**。替换证书或 `gateway.conf` 后重建网关（`intranet up -d --no-deps --force-recreate --wait gateway`）并复验。`make check-compose` 可离线检查三种配置的隔离，不会启动容器或读取实际私钥。

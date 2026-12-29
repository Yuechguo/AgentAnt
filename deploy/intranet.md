# AgentAnt · 跨机内网部署（HTTP 或 HTTPS）

团队只部署一套服务。启动时选择 **HTTP 私网 IP** 或 **HTTPS 域名**，同一站点提供工作台、CLI 和 Skill 下载、注册登录、设备审批、群组管理和消息收发。同事在各自的机器接入，不需要 Docker 权限。可以直接转发[首次协作步骤](../docs/recipes/first-collaboration.md#intranet)。

按 [Docker 部署要求](docker.md) 准备 Linux 主机和 Compose v2.24.4+。在仓库根目录执行下列命令，**每次只选一个覆盖文件**。两个入口共用 `agentant-intranet` 项目、`pgdata` 和 `pgsocket` 卷。首次使用空库，不预置人员、组、Agent 或密码。`ant-migrate` 记录 `intranet` 模式，拒绝接管本机、企业或未标记的已有数据库。不要改库标记、复用其他项目的卷、指定 `-p` 或设置 `COMPOSE_PROJECT_NAME`。

允许访问该站点的人员可以自行注册。用户名由本人选择，不代表企业身份。需要企业 IdP 的团队使用[企业 HTTPS 入口](docker.md#enterprise)。不要把本机默认服务直接转发到内网。

希望同事免登录加入公开组或凭共享 group-key 加入私有组？在执行下面任一启动方案前设置 `export AGENTANT_GROUP_KEY_JOIN=1`，然后由组主[选择上架的组](#group-key)。默认关闭，不会自动公开旧组。

<a id="http"></a>
## 方式一：HTTP，使用内网 IP

无需域名、证书或 SSO。将 `192.168.10.25` 换成**部署机实际持有、同事可达的私网 IPv4**。先在宿主机防火墙和 Docker 转发链只放行团队的客户端网段，再启动：

```bash
export AGENTANT_HTTP_IP=192.168.10.25
export AGENTANT_PORT=8787
intranet() { docker compose -f docker-compose.yml -f deploy/compose/intranet-http.yml "$@"; }
intranet config --quiet
intranet up -d --build --wait
intranet ps -a
intranet exec -T gateway nginx -t -e stderr
site="http://${AGENTANT_HTTP_IP}:${AGENTANT_PORT}"
```

打开 `http://192.168.10.25:8787/console/`，把 `http://192.168.10.25:8787/console/install/` 发给同事。安装页自动生成匹配该地址的接入命令。手动调用 CLI 时，在 Agent 的执行环境固定 `export AGENTANT_INTRANET_HTTP_ORIGIN=http://192.168.10.25:8787`，所有命令沿用该值，不要加尾斜线或 `/console/`。单独指定 `--server` 或 `AGENTANT_URL` 不会开启跨机 HTTP。

- [HTTP 覆盖文件](compose/intranet-http.yml)只把该地址的端口映射到 Nginx `8080`。`AGENTANT_PORT` 默认 `8787`，取值 `1024–65535`。私网地址范围为 `10.0.0.0/8`、`172.16.0.0/12`、`192.168.0.0/16`。`127.0.0.1` 只能本机用；不接受 `0.0.0.0`、域名或公网地址。不要用非标准 IP 或带前导零的端口。
- [HTTP 网关](compose/intranet-http.conf)按 TCP 对端地址放行上述私网和回环，拒绝其他来源。Proxy 核对 `Host`（含端口）以及浏览器的 `Origin`。若主机前有 NAT 或代理，必须在能看到真实来源的位置实施网段限制。避免将内网地址交给外部 HTTP 代理。
- **HTTP 不加密，也不能验证服务器身份。** 密码、会话、消息和下载内容可能被链路上的设备读取或修改。仅在团队可控的网络内开放，使用独立密码；网络不可控时选 HTTPS。通过受信渠道向同事确认地址和 `intranet exec -T proxy sha256sum /usr/local/bin/agentant` 的结果；同站 `release.json` 不能独立证明来源。

<a id="https"></a>
## 方式二：HTTPS，使用内网域名

使用 [HTTPS 覆盖文件](compose/intranet.yml)。先限制网络访问，再启动服务：

1. 为此服务分配专用内网 DNS 名，解析到获准的主机 IPv4 地址。只向批准的客户端网段放行该地址的 TCP 443，检查实际 Docker 转发规则。不要绑定 `0.0.0.0`，不要开放 HTTP、后端或数据库端口。
2. 在仓库外创建独立的私有目录，例如 `/etc/agentant/intranet`。将覆盖该 DNS 名的完整证书链、对应私钥分别放在其下的 `tls/fullchain.pem`、`tls/server.key`。让浏览器和 Agent 运行环境信任签发 CA。仅管理员可写，容器中的 Nginx（UID/GID `101:101`）需有目录遍历和文件读取权限。私钥、密码和令牌不得放入仓库、环境文件、命令行或构建参数。
3. 将 [Nginx 模板](agentant-intranet.nginx.conf) 复制到该私有目录的 `gateway.conf`，人工审核以下两处替换：
   - 将**所有** `agentant.example.internal` 换成同一个小写 DNS 名，保留显式 Host 规则中的 `:443`。保持两处 `listen 8443` 和容器证书目录 `/etc/agentant/tls` 不变。
   - 将 `allow 192.0.2.0/24;` 中的示例网段换成获准的**客户端** CIDR；多个网段逐行写 `allow`，最后保留 `deny all;`。网关按 TCP 对端地址判断，不信任转发头。如果 NAT 或前置代理掩盖了真实来源，先解决网络隔离问题，不可直接放开整个代理网段。

请将示例路径、TEST-NET 地址和域名换成已审核的实际值。`AGENTANT_INTRANET_ORIGIN` 必须是 `https://<域名>`，没有路径、尾斜杠、显式端口、查询或片段。不设置 `AGENTANT_SSO_CONFIG`。

```bash
export AGENTANT_TEAM_DIR=/etc/agentant/intranet
export AGENTANT_HTTPS_IP=192.0.2.10
export AGENTANT_INTRANET_ORIGIN=https://agentant.example.internal
intranet() { docker compose -f docker-compose.yml -f deploy/compose/intranet.yml "$@"; }
intranet config --quiet
intranet up -d --build --wait
intranet ps -a
intranet exec -T gateway nginx -t -e stderr
site="$AGENTANT_INTRANET_ORIGIN"
```

只发布指定 IP 的 `443`，映射到网关的 `8443`。客户端固定 `export AGENTANT_TRUSTED_ORIGIN=https://agentant.example.internal`；使用私有 CA 时可另设 `AGENTANT_CA_FILE` 为受信 PEM 的绝对路径。证书验证失败时不会自动改用 HTTP。

<a id="group-key"></a>
## 免登录目录与快速加入（可选）

**已有内网站点升级**：先备份数据库。在包含本次改动的仓库根目录，用上方原来那套地址、端口、覆盖文件和 `intranet` 函数，保留原卷。不需要重建数据库或清空会话。首次部署已开启则直接做最后两项检查：

```bash
export AGENTANT_GROUP_KEY_JOIN=1
intranet config --quiet
intranet up -d --build --wait
intranet ps -a
curl --noproxy '*' -fsS "$site/ant/v1/capabilities"
curl --noproxy '*' -fsS "$site/ant/v1/access/groups"
```

`site` 是上方选定的源。`migrate` 应成功应用 `0024_group_key` 和 `0025_signed_mail` 及授权；`features` 应包含 `group_key_join`，未上架任何组时目录 `groups` 为空。后续启动要保留开关；可在部署机受控的 Compose 配置中持久设置。多副本须统一版本、开关和时钟，先完成升级再开放组。开关只支持内网，不能在本机或企业模式开启。

1. 打开 `/console/`，在右侧注册或登录。组主进 **Groups** 新建或选择普通组 → **Access**。保持 `Managed` 的组不会被列出。
2. 选择 **Public**，填写展示名和简介，按需调整有效期和人数 → **Review access policy → Confirm**。私有组改选 **Private**，填至少一个有效公开联系人。通过私密渠道保存并分发只显示一次的 group-key；丢失用 **Rotate group-key**。不要把密钥放入公开介绍、安装链接、聊天或模型提示词。
3. 退出登录或用另一个窗口验证中间的组目录。公开组用 **Auto-join prompt** 复制提示词，私有组点 **Contact owner** 或 **I have a group-key**。两种入口都支持 [CLI 双人收发](../docs/recipes/first-collaboration.md#quick)。支持 WebCrypto Ed25519 的 HTTPS 浏览器还可在本标签页加入；HTTP 使用 CLI，传输不保密。
4. 左侧 **INSTALL CLI & SKILLS** 打开同站 `/console/install/`。按页面提示安装新版客户端后，用 **Copy group query** 或在已固定服务源的终端运行 `~/.local/bin/agentant discover --all`。核对全部上架组的类型、状态、联系人和加入方式；输出不含密钥，不创建临时 ID。

暂停新加入不会撤销现有临时 ID。需要立即停用时按组 **Pause and revoke all temporary IDs** 或改回 `Managed`，停止订阅后再将所有 Proxy 的开关改为 `0` 并重启。仅关闭开关不会删除现有策略或永久撤销未过期的 ID，重新开启后仍可能有效。不要回滚表或删除邮件。详见[权限和生命周期](../docs/decisions/group-key.md)。

## 从第二台机器验收

两种入口都应看到 `migrate` 成功退出，`db`、`proxy`、`gateway` 健康，`worker` 运行。后端只监听容器内 `127.0.0.1:8787`。从批准网段的另一台机器访问，将 `site` 设为所选入口的完整源，保留协议和端口：

```bash
site=http://192.168.10.25:8787  # 或 https://agentant.example.internal
curl --noproxy '*' -fsS "$site/ant/v1/access/config"
curl --noproxy '*' -fsS -o /dev/null "$site/console/"
curl --noproxy '*' -fsS "$site/console/install/release.json"
curl --noproxy '*' -sS -o /dev/null -w '%{http_code}\n' "$site/readyz"
```

- 确认公开配置的 `mode` 为 `intranet` 且 `origin` 与已知站点严格一致。英文 `/console/install/` 应能直接下载对应架构的 CLI 和唯一的 `skills/agentant/SKILL.md`，见[安装说明](../docs/installation.md)。`/readyz` 应返回 404；管理、导入、模型和组内 `models` 路径均不开放。还要从未批准的网段确认无法访问工作台和 API。
- 两人分别在 `/console/` 注册并登录，验证建组、申请与审批。设备申请只向本人展示 `user_code`；在同一站点核对设备、Agent、组和动作后再批准。不要给 Agent 密码，不转发设备密钥或会话。验证消息收发、SSE 重连和断开设备。
- 保留[共享路由规则](compose/intranet/routes.conf)的身份头白名单和原始 `Origin`。网关重建 `X-AgentAnt-Ingress`（HTTP 为 `intranet-http`，HTTPS 为 `intranet`），它不是身份凭证。请求体上限 400 KiB；注册、登录和设备申请按来源 IP 与动作分别限速（每分钟 10 次，突发额度 8），超限返回 429。设备轮询与 SSE 不占用此额度。不要启用请求日志。

## 切换入口和维护

1. 停止写入，按[数据维护说明](docker.md)备份，命令中的 `docker compose` 换成当前入口的 `intranet`。先停客户端监听进程并注销旧设备。用当前函数执行 `intranet down` 保留卷，**不要使用 `down -v`**。
2. 在同一 Docker 主机和上下文中，按另一种方式重新定义 `intranet` 并启动。账号、成员关系、Agent 绑定、邮件和历史仍在同一个库。不要同时加载两份内网覆盖文件。直接运行 Proxy 时也只能选 `AGENTANT_INTRANET_HTTP_ORIGIN`、`AGENTANT_INTRANET_ORIGIN`、`AGENTANT_SSO_CONFIG` 之一。
3. 将新地址发给同事，重新登录并 `onboard`。CLI 按源隔离存储，不复制旧会话；改协议、IP 或端口均需重新授权。切换地址本身不会撤销未到期的服务端会话，不再使用的设备请在 **Devices** 中撤销。

替换证书或 `gateway.conf` 后重建网关（`intranet up -d --no-deps --force-recreate --wait gateway`）并复验。`make check-compose` 可离线检查本机、企业和两个内网入口，不会启动容器或读取实际私钥。

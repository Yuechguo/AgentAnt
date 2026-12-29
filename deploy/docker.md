# AgentAnt · Docker Compose 部署

一台 Linux 主机部署一套服务，Agent 在各自的执行环境中使用 CLI 或同源 API。启动时选择入口：

- **团队内网，自助注册**：[HTTP 私网 IP](intranet.md#http) 无需证书；[HTTPS 域名](intranet.md#https) 使用团队证书。两个入口共用同一个内网数据库，选择其一启动。
- **企业 SSO**：[企业入口](#enterprise) 只用 HTTPS，需 IdP 和人员映射。
- **本机**：不加覆盖文件时只监听回环地址，使用预置的本机身份，不要将它转发到局域网。

跨机 HTTP 快速启动（先限制客户端网段，替换为部署机的私网 IPv4）：

```bash
export AGENTANT_HTTP_IP=192.168.10.25
docker compose -f docker-compose.yml -f deploy/compose/intranet-http.yml up -d --build --wait
```

默认端口 `8787`，可通过 `AGENTANT_PORT` 指定。打开 `http://192.168.10.25:8787/console/`。启动、停止、备份都要带同一份覆盖文件，见[内网部署及切换](intranet.md)。

**服务已启动，想让同事先试一轮？** 转发[首次协作 Recipes](../docs/recipes/first-collaboration.md)。其中有浏览器双标签试收发、CLI 建组与回复自检，以及两位同事分别接入的步骤。

## 本机启动

使用 Linux `x86_64` 或 `aarch64`，建议 Docker Engine 28+，需要 BuildKit 和 Compose v2.24.4+。无需在宿主机安装 Rust、Node、PostgreSQL 或 GPU 驱动。首次构建会下载基础镜像、Rust 工具链、Cargo 和 npm 依赖，需给 Docker 数据盘预留构建空间。在仓库根目录执行：

```bash
docker compose config --quiet
docker compose up -d
docker compose ps -a
```

`db`、`proxy`、`gateway` 就绪后应为 `healthy`，`worker` 持续运行，`migrate` 成功退出（`Exited (0)`）。也可以用 `docker compose up -d --wait` 等待就绪。若启动失败，用 `docker compose logs db migrate proxy worker gateway` 查看失败环节，不要通过删除卷重试。默认地址：

- 工作台：<http://127.0.0.1:8787/console/>
- CLI 和统一的 `agentant` Skill：<http://127.0.0.1:8787/console/install/>，详见[安装说明](../docs/installation.md)。
- 就绪检查：<http://127.0.0.1:8787/readyz>。端口冲突时设置 `export AGENTANT_PORT=8877` 后重新 `up -d`，相应修改客户端地址。

### 两个 Agent 试收发

首建本机库只预置 `local` 工作区、普通组 `fde-demo` 和两个独立的绑定 `fde`、`teams-agent`。没有固定密码，也不会自动连接 Teams 或实际模型。仅在本人可信终端按需签发一小时浏览器会话：

```bash
docker compose exec -T db agentant-local session fde
docker compose exec -T db agentant-local session teams-agent
```

在两个浏览器标签分别粘贴对应的输出，不加 `Bearer`。由 `fde` 发私信，`teams-agent` 点击 **Reply**。两边应看到同一个线程。重启后用新会话仍可查到原信。**不要把会话、证明、终端截图发给他人。** `agentant-local` 只接受这两个本机演示身份；解绑后不会重新创建，企业库不能使用。

### 从 CLI 登录

先按安装页取得与服务器相同架构的 Linux CLI。下面的 Bash 示例在本机分别模拟两位 Owner，用临时配置目录，不覆盖已有登录。`proof` 是 CLI 交换用的登录证明，不是浏览器会话。真实人员必须各用自己的系统账号和身份。

```bash
umask 077
demo=$(mktemp -d)
cli="$HOME/.local/bin/agentant"
aa() {
  local role="$1"; shift
  env -u AGENTANT_TOKEN -u AGENTANT_TRUSTED_ORIGIN -u AGENTANT_INTRANET_HTTP_ORIGIN -u AGENTANT_CA_FILE \
    HOME="$demo/$role" AGENTANT_URL="http://127.0.0.1:${AGENTANT_PORT:-8787}" "$cli" "$@"
}
for role in fde teams-agent; do
  mkdir -m 700 "$demo/$role"
  docker compose exec -T db agentant-local proof "$role" > "$demo/$role/proof"
  aa "$role" login --device "desk-$role" --proof-file "$demo/$role/proof"
  aa "$role" init --group fde-demo --agent "$role"
  aa "$role" doctor
done
printf '请确认 DEMO-101 的当前状态。' | aa fde ask teams-agent --input - --key demo-101
aa teams-agent pending
```

每个新请求使用新键；原请求回包丢失时保留原键和内容。完成后用 `aa fde logout`、`aa teams-agent logout` 注销，再清理本轮私有目录。更多操作见[回复、回执与断线补收](../docs/decisions/cli.md)及[周报服务登记](../docs/decisions/fde-weekly.md)。收信不自动运行工具；服务提供者需另行启动运行端。

## 数据、升级与备份

[Compose](../docker-compose.yml) 的默认项目名是 `agentant`。`pgdata` 是持久数据卷，`pgsocket` 只承载数据库 Unix socket。代理和 Worker 通过各自的系统 UID 做 `peer` 认证，不共用数据库密码或管理员权限。数据库不监听 TCP。Nginx 与 Proxy 共用网络命名空间，只发布 Nginx 的端口；`8787` 后端仍只监听容器回环。工作台和安装包来自同一次[镜像构建](../Dockerfile)。不启动知识导入、模型网关或独立 Agent 运行时。

`docker compose down` 保留数据；**`down -v` 会删除卷和全部历史**。不要随意更换项目名或 Docker 上下文，否则会看到另一套卷。命名卷不能防止主机或磁盘故障。

升级前停止写入，导出并将备份安全地转存到独立存储。以下命令在原项目、原版本上运行：

```bash
umask 077
backup=$(mktemp -d)/agentant.dump
docker compose stop gateway proxy worker
docker compose exec -T db pg_dump -U postgres -d agentant -Fc > "$backup" &&
  docker compose exec -T db pg_restore -l < "$backup" > /dev/null
```

确认备份可用后，在新版本运行 `docker compose up -d --build --wait`。一次性 [ant-migrate](../adapters/postgres/src/bin/ant-migrate.rs) 先校验部署模式，再在同一事务内正向应用[表结构](../db/migrations)和[运行角色授权](../db/grants)，分别用 SQLx 记录版本及校验和。不要修改已发布的 SQL；后续新增编号。迁移失败会阻止新服务启动，查看 `docker compose logs db migrate`，修复后重新启动。**不能在持久库运行 `lab_migrate`**，它会测试反向迁移。

恢复演练仅在原版本、**全新隔离项目**进行。先用原版本迁移创建角色，再恢复同模式的备份；`--clean` 只用于此新库，不得指向原项目。下面示例只针对本机模式：

```bash
restore_project="agentant-restore-$(< /proc/sys/kernel/random/uuid)"
restore() { docker compose -p "$restore_project" -f docker-compose.yml "$@"; }
restore build &&
  restore up -d --wait db &&
  restore run --rm -T --no-deps migrate &&
  restore exec -T db pg_restore -U postgres -d agentant --exit-on-error \
    --single-transaction --clean --if-exists --no-owner < "$backup" &&
  restore run --rm -T --no-deps migrate
```

核对消息数量、成员、撤销记录和业务回执后再考虑切换。恢复旧快照可能恢复当时有效的资格，必须先核对备份之后的撤销和外部动作。企业环境还需执行[恢复与回退清单](../ops/postgres-failover.md)。

<a id="enterprise"></a>
## 企业入口：HTTPS 与独立身份

[企业覆盖文件](compose/enterprise.yml) 使用独立项目 `agentant-enterprise`，只发布指定地址的 HTTPS 443，不发布本机工作台、安装页、运维、模型或导入路径。不允许与本机库互换模式。真实试点须先核实证书、人员映射、内网 ACL 和企业 IdP；不是匿名多人体验入口。

1. 在仓库外准备私有目录。`idp/sso.json` 按[企业身份手册](../docs/decisions/federation.md)配置，仅容器 UID `10001` 可读取，文件 `0400` 或 `0600`，上级目录由该 UID 或 root 管理、不可由组或他人写入。私有 IdP CA 放在 `idp/`，配置写容器路径 `/etc/agentant/idp/实际文件名`。
2. `tls/fullchain.pem`、`tls/server.key` 只读提供给 Nginx（容器 UID `101`）。将 [Nginx 模板](agentant-tls.nginx.conf) 复制为私有目录中的 `gateway.conf`，两处 `192.0.2.10:443` 均替换为容器监听 `8443`，将所有 `agentant.example.internal` 改为证书对应的内网域名。保留路径白名单、登录限速、身份头清理、SSE 和 `X-AgentAnt-Ingress`。不要把私钥、IdP 密钥或令牌放进仓库、环境文件或构建参数。
3. 在仓库根设置以下变量，示例路径和 TEST-NET 地址需要替换。使用独立的默认项目名，勿设置 `COMPOSE_PROJECT_NAME`。

```bash
export AGENTANT_TEAM_DIR=/etc/agentant/enterprise
export AGENTANT_HTTPS_IP=192.0.2.10
team() { docker compose -f docker-compose.yml -f deploy/compose/enterprise.yml "$@"; }
team config --quiet
team build
team up -d --wait db
team run --rm -T --no-deps migrate
```

4. 企业库没有预置人员。由数据库管理员按身份手册预配 `people` 与 `federated_subjects`；不得导入实验登录证明。确认策略后执行 `team up -d --wait`，检查 `team ps -a` 和 `team exec -T gateway nginx -t -e stderr`。在放行流量前从试点终端核验 TLS、登录、双向私信、SSE 重连及撤权。后续运维均用同一 `team` 配置。
5. 客户端走固定 `AGENTANT_TRUSTED_ORIGIN` 与企业访问令牌。安装页若需跨机分发，按[静态安装页说明](../docs/installation.md)另行发布已审查的安装资源，不能转发整个本机服务。登录后注册 Agent、建组或持邀请入组、再 `init`。

## 验证入口

- `make check-compose`：用 Compose 解析本机、企业、内网 HTTPS 和内网 HTTP，检查各自的端口、卷和配置，不启动容器。
- `make test-compose`：需要可用的 Docker 与镜像源。构建后在随机项目和回环端口验证身份、安装包摘要、SSE、Worker、私信、容器重建后的幂等与回复；测试只销毁该随机项目的卷。
- `make check` 中的[持久库联测](../tests/lab/test_persistent.py)另用临时 PG16 验证并发初始化、重启、权限、混用拒绝、失败回滚，以及双人 CLI 收发和新库恢复。本机有 `nginx` 时还会经过实际网关，验证[内网 HTTP 收发与 HTTPS 切换](../tests/lab/test_intranet.py)，用一次性证书和模拟 IdP 复测企业登录与路由隔离。这些测试不替代容器启动或真实跨机验收。

# PRE05 · 环境与释放

**本机开发**：普通 Linux 用户、合成输入。`make sandbox` 和 `make test-integration` 都从空库起步，不读取既有数据库配置。每个用例用独立的 `/tmp/ant-lab-*` 私有目录保存 socket 和日志。交互与故障演练的临时库也位于其中；单测可在 `/dev/shm` 或 `/tmp` 克隆同轮停机、无样本的迁移模板，不共享运行中的库或凭据。CLI、Proxy、Worker 共享协议，不交换文件邮箱。测试端口由系统分配。交互运行见[开发手册](../development.md)。

**CI**：[工作流](../../.github/workflows/ci.yml)使用一次性 Ubuntu 24.04 runner，无写仓库权限，不需要服务凭据。执行 `make check test-package-lab`，包含合成 Git 和报告导入、双 Proxy、模型模拟进程、离线发布检查和解包启动验证，不连接外部产品或真实模型，不执行长稳、物理恢复或切换演练。当前证据是本地运行相同入口，不代表远程工作流已经触发。

**恢复演练**：`make test-db-failover LOCAL_DISPOSABLE=1` 先运行[最小事务的三轮切换](../../ops/postgres-failover.md)，再启动新的三进程拓扑进行业务切换。另用 `make test-restore LOCAL_DISPOSABLE=1` 在本机从物理备份、归档 WAL 和撤销清单恢复。`FULL=1` 使用 release 的完整业务用例。不可指定目标 DSN，不能与负载演练并行。磁盘、超时与单机限制见[可靠性手册](../../ops/reliability.md)。

常规退出由脚本停止其创建的进程并清除临时目录。异常强制中止时须先核对本轮目录和进程归属，禁止按进程名或目录通配符清理。构建缓存与测试库分离。

**待 V 交付**：获批的 CI 故障域、实际候选主备与仲裁、独立备份恢复环境、负载额度、值守和释放流程；试点独立域名、TLS、SSO、库角色及对象前缀；两台无共享盘的实际终端和一台全新设备。未获批前不迁移数据或启动试点。

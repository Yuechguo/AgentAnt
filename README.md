# Agent Mem Hub

让不同成员的 Agent 跨机器收信、共同确认任务、查阅有出处的团队知识，并在换设备后继续工作。协作不依赖共享目录，也不要求成员把个人模型连接交给平台。

**项目状态：设计评审与技术验证准备期。** 当前仓库保存方案和执行基线，尚无可安装的 `ant`、可启动的服务或实测性能结果。设计中的平台 API、CLI 和 CI 命令描述未来交付物。

## 从这里开始

- 想了解系统如何工作：看[架构设计](docs/agent-ant-memory-design.md)和[架构图原件](docs/agent-ant-architecture.svg)。
- 准备立项或做技术选型：看[业界调研报告](docs/industry-research.md)，重点是[整套替代路线](docs/industry-research.md#routes)、[OpenViking 与 TencentDB](docs/industry-research.md#memory)、[执行风险](docs/industry-research.md#delivery)和[阶段 0 验证单](docs/industry-research.md#g0)。
- 准备开发：从[第一天的准备清单](docs/agent-ant-memory-execution.md#start)和[阶段 0](docs/agent-ant-memory-execution.md#phase-0)开始，再按[分阶段工单](docs/agent-ant-memory-execution.md#mvp)推进。
- 负责测试或试点：对照[验收定义](docs/agent-ant-memory-design.md#checks)、[复验方法](docs/agent-ant-memory-execution.md#acceptance)与[上线回退清单](docs/agent-ant-memory-execution.md#release)。

第一次评审可直接用[合成案例](docs/agent-ant-memory-execution.md#ready)走一遍甲、乙、丙的权限。先确定试点组、两种可调用 CLI 的 Agent 运行时、来源审批人和恢复负责人，再申请真实数据与环境。调研建议先批准三周验证，重点确认授权、数据库故障后能否安全恢复写入，以及关掉工作台或索引后能否完成交接。

## 首版要解决的问题

甲的 Agent 向乙的 Agent 发出首封私信后离线。乙在另一台机器上查到一份获准的 Git 排障方法和一份站点报告摘要，带着版本引用回信。甲在新设备上登录，选择原来的 Agent，找回任务和待办。同组的丙能看到公开状态，但看不到甲乙的私信。

![成员和 FDE 通过 Proxy 协作，受控知识源导入 MEMDB，模型转发可选](docs/agent-ant-architecture.svg)

- **协作**：沿用 [agent-ant 的握手、确认和复核规则](docs/agent-ant-memory-design.md#protocol)。Proxy 负责身份、Group 和对象授权。PostgreSQL 记录消息、逐收件人回执、计划和任务归属。SSE 只发提示，断线后从收件箱补收。已读不代表同意计划。
- **知识**：Collector 在来源侧只读预览，按批准清单向 MEMDB 导入。查询和引用展开都按当前身份验权。MEMDB 是可换的知识与记忆服务，优先验证 OpenViking，备选 TencentDB Agent Memory。语义检索未通过验证时只查受控原文。
- **共享**：成员主动发布有版本和受众的 Context 卡片。向前端 FDE 开放专家问答时使用独立支持组，不共享研发群的私信或原始会话。
- **模型**：可选模型代理默认关闭。OpenAI、A 模型和 Token Factory 逐条验证。转发、私有 Trace 和脱敏片段分别授权；模型记录不会自动成为团队知识。

## 实现与里程碑

拟用 Rust 和 Cargo Workspace 组织 Proxy、Worker、Collector、CLI 与后续 MCP 服务；核心栈为 Axum、Tokio、SQLx 和 PostgreSQL。控制台采用 React + TypeScript，与 Rust 客户端共用 OpenAPI 契约和事件样例。详见[模块边界](docs/agent-ant-memory-design.md#engineering)与[代码组织](docs/agent-ant-memory-execution.md#build)。

首版按 4 名开发和 1 名验证运维人员初估 13 周，分四次决策，不以日期代替验收：

1. **G0**：验证事务、部署依赖和可替换组件，冻结最小契约。
2. **G1**：网页和 CLI 跨机收发、断线补收，停用索引后邮箱仍可用。
3. **G2**：两种真实 Agent 运行时完成查证、交接和无旧配置恢复。
4. **G3**：通过故障、兼容和负载验证后，决定是否保留一个白名单试点组。

FDE、个人记忆同步、Skill 安装、自动回答、模型代理和旧邮箱迁移分别审批。

## 维护约定

服务行为、接口和 `Txx` 验收条件以设计稿为准；负责人、`Dxx` 工单依赖和放行顺序以执行计划为准。调研报告记录外部证据和建议，不自动改变基线。批准变更后同步更新两处并保留编号。引用上游能力时记录版本、来源和验证状态。

仓库含内部设计及受限参考链接。示例使用合成数据；不要提交凭据、真实对话、客户日志、个人记忆或原始模型请求。对外分享前单独检查资料授权和第三方许可。

# M01–M05 · 仅限合成数据的回环模型实验

**默认不注册 `POST /model/v1/chat/completions`，有无凭据都返回 404。** `model_controls` 只是控制功能，不代表有可用模型。普通协作、导入、控制台均不会自动调用模型。真实 OpenAI、A、Token Factory 全关；这里没有真实服务凭据、生产路由或准入结论。

## 通过工作台复现

1. 结束其他沙箱，运行 `make sandbox-model`。启动器只创建本机回环模拟进程，禁用故障注入指令，不接受自选地址。打开启动器打印的 `/console/`，用 `route-a` 文件内容登录，再用 **Owner proof** 附上 `owner-a`。
2. 在 **Private model** 检查默认 `Off`。展开 **Change synthetic route or recording**，选择 **Trace + redacted excerpt**，检查权限并确认。授权本身不会发送请求。
3. 展开 **Test the local mock**，核对固定合成消息 `lab: compare window_ms=60000`，点一次 **Send one sample**。网页不允许自由输入，不读取私信、笔记或任务，结果不明也不自动重试。记录响应 ID，在 **View private history → Open trace** 核对 ID 和 `window_ms=[redacted]`，另用 `cache-b` 和 `owner-b` 验证其看不到甲的记录。
4. 用 **Delete trace** 删除单条记录。选择 **Stop recording** 后再发送固定样本，不应产生新 Trace；**Disable forwarding** 后不再显示发送入口。按 `Ctrl+C` 退出会销毁本轮模拟进程、授权和记录。

演示使用单个普通响应，独立测试另覆盖 SSE、取消、资源回收、限流和上游错误。模拟服务不做推理，不能用这个入口接待真实请求。

## 在仓库根目录复测

先按[开发环境](../development.md)准备 PG16、Python 依赖及最新的 `make build` 产物。下面两个脚本只在本机创建一次性数据库、Rust Proxy 和合成 HTTP 服务，退出时销毁。没有目标地址或数据库参数。

```sh
make test-model-off
python3 -B -m unittest discover -s tests/lab -p test_models.py -v
python3 -B tests/lab/model_compare.py --samples 100
```

`tests/lab/model_lab.py` 的 `prepare(lab)` 只给实验组和明确的会话配置上限，`review-c` 是禁止入口的盲审样本。`upstream()` 绑定 `127.0.0.1` 的随机空闲端口；`lab.proxy(**mock.env)` 同时传入 `ANTCOLONY_MODEL_MOCK=1` 和 `ANTCOLONY_MODEL_MOCK_ORIGIN=http://127.0.0.1:<port>`。端口须为规范十进制 1024–65535，不接受尾斜线、DNS 名、路径、用户信息或查询串。上游固定为该地址的 `/v1/chat/completions`。启动时锁定地址，Owner 同意绑定这个地址的摘要；换端口要重新授权。不要把开关指向其他本机进程。

T14 独立脚本固定并发 1、每次新建连接、相同请求和上游、3 个内容块及 6 ms 间隔，分直连、经代理不记录、Trace、脱敏片段四组，各预热一次后取最近秩 P95/P99。TTFT 截止第一个非空 `delta.content`，不把角色包算作 token。报告还含 Linux `/proc` 的 Proxy CPU 秒差、当前 RSS、进程累计峰值 RSS、描述符数、取消和停止读取时的上游断连时间、在途数及两个并发位复用检查。两次采样的联测仅验证脚本路径；不作为延迟结论。清除未轮询的待发帧另有 Rust 单测。上游断开不等于操作系统立即归还所有 RSS。

## 控制和调用样例

下列接口都要求 `Authorization: Bearer <Agent 会话>` 和 `X-Owner-Authorization: Bearer <本人登录>`，非 GET 还要 `Idempotency-Key`。不得在请求体传身份或地址。以下以 `/ant/v1/groups/pd-routing/models` 为 `M`；控制合同见 [models.yaml](../../contracts/parts/models.yaml)。

1. `GET M` 读取 `session_id, available, version, model, grants, capture, capture_max, retention_seconds, providers`。全新会话 `version=0, model=null, capture=off`。缺少本机开关、组上限或普通会话许可均不可启用；支持组和盲审禁止访问。
2. `POST M` 以读取到的版本替换本会话设置，例如下方请求。成功返回 `{"status":"configured","version":1}`。旧版本新键冲突返回 409。原键重试只返回原回执，变更后重新读取设置。

```json
{"version":0,"model":"openai-mock","grants":["model.route","model.trace","model.context"],"capture":"trace_context"}
```

3. `POST /model/v1/chat/completions`，用新键。仅接收一条以 `lab:` 开头的合成 `user` 单行消息（5–4096 UTF-8 字节）；不支持系统指令、工具、任意参数或多轮历史。`max_tokens` 为 1–512，默认 64。`stream` 默认 false，返回 `id, model, object, choices, usage`，其中 `id` 是服务端请求 ID。流式用例如下；完整事件见[独立合同](../../contracts/model.openapi.yaml)。

```json
{"model":"openai-mock","stream":true,"max_tokens":32,"messages":[{"role":"user","content":"lab: pace window_ms=60000"}],"context":{"excerpt":"window_ms=60000"}}
```

只输出重新编码的可见助手内容、结束原因和已验证用量。正常流以 `data: [DONE]` 结束；提前 EOF 视为中断。容量、预算或上游限流返回 429，异常和超时在响应前返回 502/504，响应后只中断。**模型调用不可重放**，即使通用错误给出退避提示，也不自动重试、换键或切路由。已准入的模型键在该会话内再次使用返回 409。

4. `GET M/traces` 仅列当前会话元数据，每页最多 50 条；有 `next_cursor` 时传 `?after=<uuid>`。`GET M/traces/{id}` 返回 `trace` 和 `context`。例中获准时后者为 `{"excerpt":"window_ms=[redacted]","asset":null}`。`DELETE M/traces/{id}` 同时删除记录和片段，返回 `{"status":"deleted","trace_id":"…"}`。越权或已删记录不可凭 ID 找回。
5. `POST M` 依次按需收窄：只转发用 `{"version":1,"model":"openai-mock","grants":["model.route"],"capture":"off"}`；完全停用用 `{"version":2,"model":null,"grants":[],"capture":"off"}`。变更会终止旧授权的在途流、阻止旧授权写入和打开旧片段。历史元数据仍可由原会话本人删除。撤销服务开关后重启，模型入口恢复 404。

## 边界和限制

- 组、会话上限、Owner 的三项独立许可、会话选择、单次可选 `capture` 和资料上限取交集。`trace` 只保留 ID、别名、时间、耗时、结束状态、实报用量；未知用量为 `null`。`trace_context` 只允许从可见消息精确匹配 `window_ms=N`、`build=N` 或 `sample=N`（1–8 位数字）。数据库仅存模板编号，不存数字、自由文本、完整 Prompt、输出或推理，没有可解密的正文。脱敏不通过退回纯元数据。`lab:` 是测试约束，不是敏感信息识别或真实数据放行机制。
- 可选 `context.asset` 形如 `{"source_id":"git-methods","asset_id":"model-window","version":"lab-v1"}`。另需管理员的 `model_publications` 许可和 `readable_assets` 当前精确绑定与发布批次；不因能普通阅读而获准。引用和片段提示不作为字段发给上游。引用失效即不再展示关联片段，删除许可级联清除关联记录。查看、删除按工作区、组、Agent、成员周期、Owner、会话及记录 ID 隔离；失效会话不能跨设备取回历史。
- 控制与删除使用公共事务、审计与回执。不可重放的数据面在公共 `Flow` 短事务中单独写一次性摘要 `H(session_id,H(key))` 和组级计量，不进通用审计或操作回放，`off` 不写私有记录。共享数据库按 UTC 分钟限速、按日计预算；先保守预留消息字节数加 32 和 `max_tokens`，已知用量据实结算，未知或结算失败保留预留额。
- 写入时记录到期时间取会话、路由、资料授权、来源批次和配置保留期（最长一天）的最早值，续期不延长已有记录。到期立即不可读，原会话读列表或写记录时回收。匿名防重摘要在会话到期后按整点分批清理。闲置实验库由沙箱退出销毁；尚无生产清理调度或备份擦除机制。
- 每进程最多 2 个上游请求、4 个待释放的 HTTP 流响应体，禁止代理环境变量、重定向、重试和连接复用。32 KiB 请求、64 KiB 普通响应、单帧 16 KiB、每流 8 MiB/8192 事件；应用只留一个待发帧。连接 500 ms、上游读 1.2 s、总计 5 s、下游停读 500 ms。发送前、每个有效事件、空闲时和结算时重验授权；不跨网络持有数据库事务。断开或停读即取消上游并清空待发槽，已交给 HTTP 栈的数据不可追回；未轮询的下游套接字由 HTTP 栈和对端关闭。
- `ANTCOLONY_MODEL_A_REVIEW` 只校验 `provider_ref, protocol_ref, region_ref, credential_ref`；`ANTCOLONY_TOKEN_FACTORY_REVIEW` 只校验 `deployment_ref, protocol_ref, auth_ref, quota_ref`。均为 JSON 对象，值如 `ref:lab-only`，禁止实际凭据。缺件、格式错、形式完整分别显示 `disabled_missing / disabled_invalid / disabled_unverified`，均无传输能力；这不是供应商协议。实验没有部署、真实 T14/T22/T24、生产加密存储或外部遥测导出验证，不能据此开放任何真实路由。

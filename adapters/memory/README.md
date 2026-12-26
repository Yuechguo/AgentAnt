# D14 · Worker 发布前的本地校验

索引 Worker 对账后调用 `ant_memory::verify_snapshot(batch, originals)?`。这是同步操作，适合在阻塞任务中执行。`Ok(())` 仅说明本轮内存副本通过校验，不能作为读授权或持久发布回执。

- `Batch` 固定组、来源、修订，代次和策略版本均须大于零。每个 `Original.entry` 来自权威清单，含精确受众和获批 UTF-8 字节的 SHA-256；不能用上传者自报的受众或现算的正文摘要代替审批记录。
- 最多 128 项，每项 1–262144 字节、1–128 个受众，标识和单个受众最多 128 字节。空清单是删光后的新修订，不等于上传一个空文件。空读授权始终无结果。
- `ControlledDirectory::with_objects` 先 `stage` 全部元数据。`object_writer(&batch)` 按 `ObjectVersion { object_id: asset_id, version: revision }` 写入并复验，目录原文也须独立通过摘要校验。`Ready` 仍不可读；两者由同一次 `publish` 激活。实例内同一组、来源、修订不能重新绑定。
- `object_reader(&batch, scope)` 要求调用身份与借用的 `ReadScope` 匹配，再按组、来源、资产、修订和受众取已发布对象。发布者没有旁路读权限。校验器逐项选一位实际读者，用单个 pin 搜索、展开并与对象逐字节比较，另验空授权、发布前和撤回后拒读。
- 成功路径执行 `withdraw → delete → is_deleted → cleanup`。所有正文仅在本次调用内持有，出错或达到本地 30 秒协作式截止时间时随目录一起释放，不写盘、不跨调用缓存，不承诺物理内存擦除。

示例见[站点摘要联测](tests/contract.rs)：从只读来源按冻结摘要和甲乙授权读取合成的 `ev-12@r5` 两份报告，再调用校验器。[对象契约](tests/contract/snapshot.rs)还覆盖两组同名对象、受限 Skill、篡改、重写、删除版和中断。仓库根可用 `cargo test --locked -p ant-memory --test contract` 复跑。

此接口没有独立的清单计数、历史版本或数据库时钟。清单齐全性、当前成员周期、审批和租约有效性、跨调用版本唯一性、上一发布指针及正式检索均由持久化层校验。本地删除检查不代表外部对象存储或备份清除。

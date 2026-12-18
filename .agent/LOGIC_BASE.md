# 数据流与排查

## 保存与运行

1. [App.tsx](../src/App.tsx) 维护任务列表。[taskConfig.ts](../src/taskConfig.ts) 移除 status 和 progress。手动执行和持久化共用这份映射，保留 retentionDays 和 lastBackup。
2. [桥接层](../src/tauri-bridge.ts) 调用 [Rust 命令](../src-tauri/src/lib.rs)。backup_save_tasks 通过 replace_tasks 保存快照并替换调度表。backup_start 只提交一次执行，请求返回成功仅表示已提交。
3. [调度器](../src-tauri/src/scheduler.rs) 每分钟按本地时间匹配五个字段。周日为 0。星号、整数、逗号列表有效，各字段同时满足才触发。estimate_next_run 对复杂表达式仅给出估算。
4. [备份引擎](../src-tauri/src/backup.rs) 调用资源目录中的 7za.exe。backup:progress 事件驱动界面。只有 completed 更新上次成功时间，warning 表示可能跳过文件。

## 上传与恢复

WebDAV 压缩占前 50%，上传进度按读取量估算，成功以 HTTP 响应为准。上传最多尝试 3 次，间隔 5 秒。认证失败先检查预设和目录权限，中文文件名异常时检查 URL 编码。

配置恢复从本地压缩包或 WebDAV 下载开始。config_restore_local 解压、查找并校验 JSON，更新任务后由前端刷新。若界面与计划不符，对比 backup_list_tasks 和 scheduler_get_jobs 的任务 ID。不要输出完整任务对象。

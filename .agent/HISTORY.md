# 项目沿革

- 2026 年 5 月的初始需求包括多来源备份、本地与 WebDAV 目标、压缩加密、定时任务和托盘操作。早期 Electron 版遇到 archiver-utils 打包缺失。原指令 2 至 4 记录的是同类故障，现有 Tauri 版本不依赖这个包。
- 迁移到 Tauri v2 后，React 保留 window.api 调用方式。压缩、上传、调度和托盘由 Rust 实现。早期打包体积和内存数字缺少统一测量条件。
- f4da61e 引入保留策略、恢复、上传重试和静默启动。d29f568 增加按需统计与任务详情。0a1ee67 为 PUT 补上 Content-Length，版本为 0.1.6。

旧需求、错误堆栈、编年体记忆及机器专用脚本可从 [原始提交](https://github.com/awkervic/newapp-backup/tree/0a1ee67/ai%E5%BD%92%E6%A1%A3) 查阅。当前环境检查统一用 npm run doctor，构建使用 npm run build。

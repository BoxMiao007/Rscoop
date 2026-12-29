# 决策记录

| 日期 | 决策 | 为什么 | 放弃了什么 |
| ---- | ---- | ------ | ---------- |
| 2026-11-07 | fork 发布改为本地构建：`npm run tauri -- build` 产出 NSIS 安装包后手动上传 GitHub Release，并禁用仓库的 `Release Build` 工作流（`gh workflow disable`） | 明确要求不使用远程构建；本地构建产物可直接验证，发布节奏可控 | 放弃推送 tag 后由 GitHub Actions 自动构建并上传资产的流程；此后发布需本地构建并手动上传资产，恢复自动构建需执行 `gh workflow enable 409051913` |
| 2026-11-08 | 「全部更新」由前端传入当前可更新包列表，后端逐个执行 `scoop update <pkg>`，单个失败记录警告后继续 | `scoop update *` 在任一包出错时会 abort 并退出整个进程，导致后面的包都不再更新 | 放弃单条 `scoop update *` 命令；改为逐包启动进程，开销略增且不并行 |
| 2026-11-08 | 「检查状态」的加载/结果状态提升到全局 `scoopStatusStore` | 检查耗时长，需要切换页面后继续运行并在返回时保留状态，避免组件卸载丢状态或重复触发 | 放弃组件级信号的作用域 |
| 2026-12-29 | 本地 Excavator：登记用户维护的本地克隆目录，Rust 用 git2 + Scoop `checkver.ps1` 检查清单上游版本、逐个提交、两步式/自动推送，按 origin 地址自动关联已安装 bucket | 复现 `boxmiao-scoop/scripts/excavator-local.ps1` 的工作流；用户维护的是独立开发克隆而非 Scoop 安装目录内的 bucket；原生实现可直接复用操作队列、代理、取消与系统通知 | 放弃直接调用外部 `.ps1` 脚本（写死 `bucket/`、origin、master，输出与取消难接入）；放弃仅作用于已安装 bucket 以及手工映射关联 |

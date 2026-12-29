### Release Notes 1.12.0-fork.4

本版本基于上游 rScoop v1.12.0，新增本地 Excavator 工作流。

#### 本地 Excavator 工作流

* 在「设置 → 自动化 → Excavator」登记你维护的 bucket 仓库克隆目录，按 origin 地址自动关联已安装的 bucket。
* 运行 Scoop 自带 `checkver` 检查清单的上游新版本，逐个清单提交（`<app>: Update to version <version>`），支持清单名与通配符过滤。
* 手动运行默认只做本地提交，可在 Bucket 详情或设置页确认后推送；也可打开「完成后自动推送」。
* 定时运行：全局间隔 + 每个仓库单独开关，到点自动运行并推送，结束后发送系统通知；推送成功后同步关联的已安装 bucket。
* 入口：Bucket 详情弹窗、软件包卡片操作菜单（未关联时置灰并提示跳转设置）、设置页 Excavator 区块。
* 复用 rScoop 的操作队列、代理设置与取消机制；单个清单失败记录警告后继续，推送被拒自动 rebase 重试一次。

#### 安装说明

* 本次发布提供 NSIS 安装程序与独立可执行文件，不含自动更新签名，请手动下载安装或通过 Scoop 更新。
* Windows MSI 要求预发布后缀为数字，不支持 `-fork.N` 版本串，因此本 fork 版本不提供 MSI 安装包。

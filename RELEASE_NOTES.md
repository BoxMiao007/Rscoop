### Release Notes 1.12.0-fork.6

本版本基于上游 rScoop v1.12.0，修复本地 Excavator 工作流的推送鉴权。

#### 修复

* 修复推送 GitHub 仓库时返回 `401 Unauthorized` 的问题：git2 凭据回调现在会使用 GitHub token（环境变量或 `scoop config gh_token`），失败时回退到 git 的 `credential.helper`（如 `gh auth git-credential`）；token 仅用于 `github.com`。
* 鉴权失败时不再重复同步与重试，直接报错并保留本地提交，便于检查凭据配置。
* 修复「检查上游新版本」入口位置：从单个软件包操作菜单移至「软件包」页顶部、「检查状态」按钮前面，作为全局入口，可选择已登记的维护仓库并填写清单过滤。

#### 安装说明

* 本次发布提供 NSIS 安装程序与独立可执行文件，不含自动更新签名，请手动下载安装或通过 Scoop 更新。
* Windows MSI 要求预发布后缀为数字，不支持 `-fork.N` 版本串，因此本 fork 版本不提供 MSI 安装包。

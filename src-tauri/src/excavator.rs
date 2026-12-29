//! 本地 Excavator：对你维护的 bucket 仓库检查上游软件新版本、改写清单、
//! 逐个提交、推送到远端。
//!
//! 等价于 ScoopInstaller/GithubActions 的 Excavator 工作流在本机的复现：
//! 1. 同步远端（`pull --rebase`），保证从最新提交开始；
//! 2. 调用 Scoop 自带的 `checkver.ps1 -Update -SkipUpdated` 改写清单；
//! 3. 每个变更清单单独提交，信息为 `<app>: Update to version <version>`；
//! 4. 推送前再 rebase 一次，推送失败则 rebase 后重试一次。
//!
//! 与脚本不同之处：进度进入操作面板、可取消、走 rScoop 代理设置，
//! 并且不依赖任何外部脚本文件。

use crate::commands::scoop_script::ps_quote;
use crate::operations;
use crate::state::AppState;
use execra::tauri::ExecraExt;
use execra::Outcome;
use git2::{Config, Cred, CredentialType, FetchOptions, PushOptions, RemoteCallbacks, Repository, Signature};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};
use tauri_plugin_store::StoreExt;

// ── 配置存储 ─────────────────────────────────────────────────────────────────

const STORE_PATH: &str = "store.json";
const REPOS_KEY: &str = "excavator.repos";
const INTERVAL_KEY: &str = "excavator.autoRunInterval";
const LAST_RUN_KEY: &str = "excavator.lastAutoRunTs";
const AUTO_PUSH_KEY: &str = "excavator.autoPush";

/// 一个已登记的维护仓库。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExcavatorRepo {
    /// 本地克隆目录（绝对路径）。
    pub path: String,
    /// 用户的备注名；空则显示目录名。
    #[serde(default)]
    pub label: String,
    /// 是否参与定时自动运行。
    #[serde(default)]
    pub schedule_enabled: bool,
}

/// 后端推断出的仓库状态，供界面展示与入口关联。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExcavatorRepoStatus {
    pub path: String,
    pub label: String,
    pub schedule_enabled: bool,
    /// 关联到的已安装 bucket 名称（origin 相同即关联）。
    pub bucket: Option<String>,
    /// 清单目录（仓库根下有 `bucket/` 用之，否则用根目录）。
    pub manifests_dir: String,
    /// 当前分支名；detached 时为 None。
    pub branch: Option<String>,
    /// origin 的 URL。
    pub remote_url: Option<String>,
    /// 本地领先远端的提交数（未推送）。
    pub ahead: u32,
    /// 工作区是否有未提交改动（含未跟踪文件）。
    pub dirty: bool,
    /// 登记目录是否可用（存在且是 git 仓库）。
    pub valid: bool,
    /// 不可用时的原因。
    pub error: Option<String>,
}

fn with_store<T>(
    app: &AppHandle,
    operation: impl FnOnce(&tauri_plugin_store::Store<tauri::Wry>) -> Result<T, String>,
) -> Result<T, String> {
    let store = app
        .store(PathBuf::from(STORE_PATH))
        .map_err(|e| format!("无法打开设置存储：{e}"))?;
    let result = operation(&store)?;
    store.save().map_err(|e| format!("无法保存设置：{e}"))?;
    Ok(result)
}

fn read_repos(app: &AppHandle) -> Vec<ExcavatorRepo> {
    let store = match app.store(PathBuf::from(STORE_PATH)) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    store
        .get(REPOS_KEY)
        .and_then(|v| serde_json::from_value::<Vec<ExcavatorRepo>>(v.clone()).ok())
        .unwrap_or_default()
}

fn write_repos(app: &AppHandle, repos: &[ExcavatorRepo]) -> Result<(), String> {
    with_store(app, |store| {
        store.set(
            REPOS_KEY,
            serde_json::to_value(repos).map_err(|e| e.to_string())?,
        );
        Ok(())
    })
}

fn normalize_path(path: &str) -> String {
    path.trim().trim_end_matches(['\\', '/']).to_string()
}

/// 登记一个克隆目录。重复登记（路径相同）返回原记录。
#[tauri::command]
pub fn excavator_add_repo(
    app: AppHandle,
    path: String,
    label: Option<String>,
) -> Result<Vec<ExcavatorRepo>, String> {
    let path = normalize_path(&path);
    if path.is_empty() {
        return Err("路径不能为空".into());
    }
    if !Path::new(&path).join(".git").exists() {
        return Err(format!("不是 git 仓库（缺少 .git）：{path}"));
    }
    let mut repos = read_repos(&app);
    if repos.iter().any(|r| normalize_path(&r.path) == path) {
        return Ok(repos);
    }
    repos.push(ExcavatorRepo {
        path,
        label: label.unwrap_or_default().trim().to_string(),
        schedule_enabled: false,
    });
    write_repos(&app, &repos)?;
    Ok(repos)
}

#[tauri::command]
pub fn excavator_remove_repo(
    app: AppHandle,
    path: String,
) -> Result<Vec<ExcavatorRepo>, String> {
    let path = normalize_path(&path);
    let mut repos = read_repos(&app);
    repos.retain(|r| normalize_path(&r.path) != path);
    write_repos(&app, &repos)?;
    Ok(repos)
}

#[tauri::command]
pub fn excavator_set_repo_schedule(
    app: AppHandle,
    path: String,
    enabled: bool,
) -> Result<Vec<ExcavatorRepo>, String> {
    let path = normalize_path(&path);
    let mut repos = read_repos(&app);
    let repo = repos
        .iter_mut()
        .find(|r| normalize_path(&r.path) == path)
        .ok_or_else(|| format!("未登记的仓库：{path}"))?;
    repo.schedule_enabled = enabled;
    write_repos(&app, &repos)?;
    Ok(repos)
}

#[tauri::command]
pub fn excavator_list_repos(app: AppHandle) -> Vec<ExcavatorRepo> {
    read_repos(&app)
}

#[tauri::command]
pub fn excavator_get_auto_push(app: AppHandle) -> bool {
    read_auto_push(&app)
}

fn read_auto_push(app: &AppHandle) -> bool {
    app.store(PathBuf::from(STORE_PATH))
        .ok()
        .and_then(|store| store.get(AUTO_PUSH_KEY))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

#[tauri::command]
pub fn excavator_set_auto_push(app: AppHandle, enabled: bool) -> Result<(), String> {
    with_store(&app, |store| {
        store.set(AUTO_PUSH_KEY, serde_json::json!(enabled));
        Ok(())
    })
}

#[tauri::command]
pub fn excavator_get_interval(app: AppHandle) -> String {
    read_interval(&app)
}

#[tauri::command]
pub fn excavator_set_interval(app: AppHandle, value: String) -> Result<(), String> {
    with_store(&app, |store| {
        store.set(INTERVAL_KEY, serde_json::json!(value));
        Ok(())
    })
}

/// 定时间隔的默认值（与前端一致）：每天一次。
const DEFAULT_INTERVAL: &str = "24h";

fn read_interval(app: &AppHandle) -> String {
    app.store(PathBuf::from(STORE_PATH))
        .ok()
        .and_then(|store| store.get(INTERVAL_KEY))
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| DEFAULT_INTERVAL.to_string())
}

pub(crate) fn read_last_auto_run(app: &AppHandle) -> Option<u64> {
    app.store(PathBuf::from(STORE_PATH))
        .ok()
        .and_then(|store| store.get(LAST_RUN_KEY))
        .and_then(|v| v.as_u64())
}

pub(crate) fn mark_auto_run_finished(app: &AppHandle) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let _ = with_store(app, |store| {
        store.set(LAST_RUN_KEY, serde_json::json!(now));
        Ok(())
    });
}

/// 由登记的仓库路径解析出运行所需的信息。
#[derive(Clone)]
struct ResolvedRepo {
    path: PathBuf,
    bucket: Option<String>,
    manifests_dir: PathBuf,
}

/// 推断仓库状态：打开仓库、读分支/远端/领先数/脏状态，并尝试关联已安装 bucket。
fn inspect_repo(
    repo: &ExcavatorRepo,
    buckets: &[(String, Option<String>)],
) -> ExcavatorRepoStatus {
    let path = normalize_path(&repo.path);
    let label = if repo.label.is_empty() {
        Path::new(&path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&path)
            .to_string()
    } else {
        repo.label.clone()
    };
    let mut status = ExcavatorRepoStatus {
        path: path.clone(),
        label,
        schedule_enabled: repo.schedule_enabled,
        bucket: None,
        manifests_dir: path.clone(),
        branch: None,
        remote_url: None,
        ahead: 0,
        dirty: false,
        valid: false,
        error: None,
    };
    if !Path::new(&path).is_dir() {
        status.error = Some("目录不存在".into());
        return status;
    }
    let git = match Repository::discover(&path) {
        Ok(git) => git,
        Err(e) => {
            status.error = Some(format!("不是 git 仓库：{e}"));
            return status;
        }
    };
    // 登记的应当是仓库根；workdir 不一致说明用户给了子目录。
    if let Some(root) = git.workdir() {
        if root.canonicalize().ok() != Path::new(&path).canonicalize().ok() {
            status.error = Some("请登记仓库根目录，而不是子目录".into());
            return status;
        }
    }
    status.valid = true;
    let root = git.workdir().map(Path::to_path_buf).unwrap_or_else(|| path.clone().into());
    let manifests_dir = root.join("bucket");
    status.manifests_dir = if manifests_dir.is_dir() {
        manifests_dir.to_string_lossy().to_string()
    } else {
        root.to_string_lossy().to_string()
    };
    if let Ok(head) = git.head() {
        if head.is_branch() {
            status.branch = head.shorthand().map(str::to_string).ok();
        }
    }
    if let Ok(remote) = git.find_remote("origin") {
        status.remote_url = remote.url().map(str::to_string).ok();
    }
    status.bucket = buckets
        .iter()
        .find(|(_, url)| {
            url.as_deref().zip(status.remote_url.as_deref()).is_some_and(|(a, b)| same_remote(a, b))
        })
        .map(|(name, _)| name.clone());
    if let Some(branch) = &status.branch {
        if let Ok(upstream) = git.find_branch(&format!("origin/{branch}"), git2::BranchType::Remote) {
            let local = git.head().and_then(|h| h.peel_to_commit()).map(|c| c.id());
            let remote = upstream.get().peel_to_commit().map(|c| c.id());
            if let (Ok(local), Ok(remote)) = (local, remote) {
                status.ahead = ahead_count(&git, local, remote).unwrap_or(0);
            }
        }
    }
    if let Ok(statuses) = git.statuses(Some(
        git2::StatusOptions::new()
            .include_untracked(false)
            .recurse_untracked_dirs(false),
    )) {
        status.dirty = !statuses.is_empty();
    }
    if status.remote_url.is_none() {
        status.error = Some("仓库没有 origin 远端".into());
    }
    status
}

/// 列出已登记仓库及其状态；顺带关联已安装 bucket。
#[tauri::command]
pub fn excavator_list_status(app: AppHandle) -> Vec<ExcavatorRepoStatus> {
    let repos = read_repos(&app);
    let buckets = installed_bucket_remotes(&app);
    repos
        .iter()
        .map(|repo| inspect_repo(repo, &buckets))
        .collect()
}

/// 已安装 bucket 的 (名称, origin URL) 列表，用于按远端地址自动关联。
fn installed_bucket_remotes(app: &AppHandle) -> Vec<(String, Option<String>)> {
    let buckets_dir = app.state::<AppState>().scoop_path().join("buckets");
    let mut result = Vec::new();
    let Ok(entries) = std::fs::read_dir(&buckets_dir) else {
        return result;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let url = Repository::discover(&path)
            .ok()
            .and_then(|repo| {
                let url = repo
                    .find_remote("origin")
                    .ok()
                    .and_then(|remote| remote.url().map(str::to_string).ok());
                url
            });
        result.push((name.to_string(), url));
    }
    result
}

/// 判断两个远端地址是否指向同一仓库：忽略协议（https/ssh）、
/// 结尾 `.git` 与大小写差异。
pub(crate) fn same_remote(a: &str, b: &str) -> bool {
    canonical_remote(a) == canonical_remote(b)
}

fn canonical_remote(url: &str) -> Option<String> {
    let trimmed = url.trim().trim_end_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    // git@github.com:user/repo.git → github.com/user/repo
    let path = if let Some(rest) = lower.strip_prefix("git@") {
        let (host, rest) = rest.split_once(':')?;
        format!("{host}/{rest}")
    } else {
        let rest = lower
            .strip_prefix("https://")
            .or_else(|| lower.strip_prefix("http://"))
            .or_else(|| lower.strip_prefix("ssh://"))?;
        rest.trim_start_matches("git@").to_string()
    };
    let path = path.trim_end_matches(".git");
    // 去掉用户名段（https://user@host/...）
    let path = match path.split_once('@') {
        Some((_, rest)) if rest.contains('/') => rest.to_string(),
        _ => path.to_string(),
    };
    Some(path.to_string())
}

fn ahead_count(repo: &Repository, local: git2::Oid, remote: git2::Oid) -> Result<u32, git2::Error> {
    Ok(repo.graph_ahead_behind(local, remote)?.0 as u32)
}

fn resolve_repo(
    app: &AppHandle,
    repo_path: &str,
) -> Result<ResolvedRepo, String> {
    let path = normalize_path(repo_path);
    let repo = read_repos(app)
        .into_iter()
        .find(|r| normalize_path(&r.path) == path)
        .ok_or_else(|| format!("未登记的仓库：{path}"))?;
    let buckets = installed_bucket_remotes(app);
    let status = inspect_repo(&repo, &buckets);
    if let Some(error) = status.error {
        return Err(format!("仓库 {path} 不可用：{error}"));
    }
    Ok(ResolvedRepo {
        path: PathBuf::from(path),
        bucket: status.bucket,
        manifests_dir: PathBuf::from(status.manifests_dir),
    })
}

// ── Git 操作 ──────────────────────────────────────────────────────────────────

/// 仅对 github.com 的 HTTP(S) 地址使用 GitHub token，避免把 token 发给其他主机。
fn is_github_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let Some((scheme, rest)) = lower.split_once("://") else {
        return false;
    };
    if scheme != "https" && scheme != "http" {
        return false;
    }
    let authority = rest.split('/').next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let host = host_port.split(':').next().unwrap_or(host_port);
    host == "github.com" || host == "www.github.com"
}

fn remote_callbacks() -> RemoteCallbacks<'static> {
    let mut callbacks = RemoteCallbacks::new();
    let mut token_tried = false;
    let mut helper_tried = false;
    callbacks.credentials(move |url, username_from_url, allowed| {
        // HTTPS：优先使用 GitHub token，失败或非 GitHub 主机时回退到
        // git 的 credential.helper（如 gh auth git-credential / store / manager）。
        if allowed.contains(CredentialType::USER_PASS_PLAINTEXT) {
            if !token_tried && is_github_url(url) {
                if let Some(token) = github_token() {
                    token_tried = true;
                    return Cred::userpass_plaintext("x-access-token", &token);
                }
            }
            if !helper_tried {
                helper_tried = true;
                if let Ok(config) = Config::open_default() {
                    if let Ok(cred) = Cred::credential_helper(&config, url, username_from_url) {
                        return Ok(cred);
                    }
                }
            }
        }
        if allowed.contains(CredentialType::SSH_KEY) {
            Cred::ssh_key_from_agent(username_from_url.unwrap_or("git"))
        } else if allowed.contains(CredentialType::USERNAME) {
            Cred::username(username_from_url.unwrap_or("git"))
        } else if allowed.contains(CredentialType::DEFAULT) {
            Cred::default()
        } else {
            Err(git2::Error::from_str("没有可用的 Git 凭据"))
        }
    });
    callbacks
}

fn fetch_options(proxy: &crate::proxy::ProxyConfig) -> FetchOptions<'static> {
    let mut options = FetchOptions::new();
    options.remote_callbacks(remote_callbacks());
    crate::proxy::apply_proxy_to_fetch_options(proxy, &mut options);
    options
}

/// 当前分支名；detached 时报错（脚本同样要求当前分支与目标分支一致）。
fn current_branch(repo: &Repository) -> Result<String, String> {
    let head = repo
        .head()
        .map_err(|e| format!("无法读取 HEAD：{e}"))?;
    if !head.is_branch() {
        return Err("仓库处于 detached HEAD 状态，请先检出分支".into());
    }
    head.shorthand()
        .map(str::to_string)
        .map_err(|_| "无法确定当前分支".to_string())
}

/// `pull --rebase`：fetch 后把本地提交重放到远端之上。工作区必须干净。
fn sync_with_remote(
    repo: &Repository,
    branch: &str,
    proxy: &crate::proxy::ProxyConfig,
) -> Result<String, String> {
    let mut remote = repo
        .find_remote("origin")
        .map_err(|_| "仓库没有 origin 远端".to_string())?;
    remote
        .fetch(&[branch], Some(&mut fetch_options(proxy)), None)
        .map_err(|e| format!("fetch 失败：{e}"))?;
    let upstream_ref = format!("refs/remotes/origin/{branch}");
    let upstream = repo
        .find_reference(&upstream_ref)
        .map_err(|_| format!("远端没有分支 origin/{branch}"))?
        .peel_to_commit()
        .map_err(|e| e.to_string())?;
    let local = repo
        .head()
        .and_then(|h| h.peel_to_commit())
        .map_err(|e| e.to_string())?;
    if upstream.id() == local.id() {
        return Ok("已是最新".into());
    }
    if repo
        .graph_descendant_of(local.id(), upstream.id())
        .unwrap_or(false)
    {
        return Ok("本地领先远端，无需同步".into());
    }
    // 远端有新提交：执行 rebase。
    let annotated = repo
        .find_annotated_commit(upstream.id())
        .map_err(|e| format!("无法读取远端提交：{e}"))?;
    // 参数顺序是 (branch, upstream, onto)；upstream 填要重放到其上的提交。
    let mut rebase = repo
        .rebase(None, Some(&annotated), None, None)
        .map_err(|e| format!("无法开始 rebase：{e}"))?;
    while let Some(op) = rebase.next() {
        if let Err(e) = op {
            rebase
                .abort()
                .map_err(|abort| format!("rebase 失败且无法中止：{e}；{abort}"))?;
            return Err(format!(
                "rebase 冲突，已中止并保留本地提交。请手动处理后重试：{e}"
            ));
        }
        if let Err(e) = rebase.commit(None, &commit_signature(), None) {
            let _ = rebase.abort();
            return Err(format!(
                "rebase 提交失败，已中止并保留本地提交：{e}"
            ));
        }
    }
    rebase
        .finish(None)
        .map_err(|e| format!("rebase 收尾失败：{e}"))?;
    Ok("已同步远端".into())
}

fn commit_signature() -> Signature<'static> {
    Signature::now("rScoop Excavator", "excavator@rscoop.local")
        .unwrap_or_else(|_| Signature::now("rScoop", "rscoop@local").expect("static signature"))
}

/// 把工作区里已变更的清单逐个提交。返回 (提交数, 跳过的应用, 失败项)。
fn commit_manifests(
    repo: &Repository,
    manifests_dir: &Path,
    log: &dyn Fn(&str),
) -> Result<(usize, Vec<String>, Vec<String>), String> {
    let mut committed = 0;
    let mut skipped = Vec::new();
    let mut failed = Vec::new();
    // 只提交清单目录下被修改的 .json；与脚本一致，忽略未跟踪文件，
    // 其他路径的改动（如 .gitignore）不动。
    let statuses = repo
        .statuses(Some(
            git2::StatusOptions::new()
                .include_untracked(false)
                .recurse_untracked_dirs(false),
        ))
        .map_err(|e| format!("读取工作区状态失败：{e}"))?;
    let root = repo
        .workdir()
        .ok_or("仓库没有工作目录")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let manifests_root = manifests_dir.canonicalize().unwrap_or_else(|_| manifests_dir.to_path_buf());
    let mut candidates: Vec<(PathBuf, String)> = Vec::new();
    for entry in statuses.iter() {
        let Ok(relative_str) = entry.path() else { continue };
        let relative = Path::new(relative_str);
        let flags = entry.status();
        let is_change = flags.intersects(
            git2::Status::WT_MODIFIED
                | git2::Status::WT_NEW
                | git2::Status::INDEX_MODIFIED
                | git2::Status::INDEX_NEW,
        );
        if !is_change || relative.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let full = root.join(relative);
        // 仅处理清单目录内的文件；checkver 只会改写这里。
        if !full.starts_with(&manifests_root) {
            continue;
        }
        let Some(name) = relative.file_stem().and_then(|n| n.to_str()) else {
            continue;
        };
        candidates.push((relative.to_path_buf(), name.to_string()));
    }
    candidates.sort();
    for (relative, name) in candidates {
        let full = root.join(&relative);
        let content = match std::fs::read_to_string(&full) {
            Ok(c) => c,
            Err(e) => {
                failed.push(format!("{name}（读取失败：{e}）"));
                continue;
            }
        };
        let version = match serde_json::from_str::<serde_json::Value>(&content) {
            Ok(v) => v
                .get("version")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            Err(e) => {
                failed.push(format!("{name}（JSON 解析失败：{e}）"));
                continue;
            }
        };
        let Some(version) = version.filter(|v| !v.is_empty()) else {
            failed.push(format!("{name}（缺少 version 字段）"));
            continue;
        };
        // 每次都从当前 HEAD 开始：上一次提交后 HEAD 已前进，用旧树会把
        // 已提交的文件从下一次提交里丢掉。
        let parent = repo
            .head()
            .and_then(|h| h.peel_to_commit())
            .map_err(|e| e.to_string())?;
        let head_tree = parent.tree().map_err(|e| e.to_string())?;
        let mut index = repo.index().map_err(|e| e.to_string())?;
        index
            .read_tree(&head_tree)
            .map_err(|e| e.to_string())?;
        index
            .add_path(&relative)
            .map_err(|e| format!("{name}：暂存失败：{e}"))?;
        index.write().map_err(|e| e.to_string())?;
        let tree_id = index.write_tree().map_err(|e| e.to_string())?;
        let tree = repo.find_tree(tree_id).map_err(|e| e.to_string())?;
        // 行尾变化（autocrlf）可能让暂存后没有实际差异，与 Excavator 一致地跳过。
        let has_diff = repo
            .diff_tree_to_tree(Some(&head_tree), Some(&tree), None)
            .map(|diff| diff.deltas().len() > 0)
            .unwrap_or(true);
        if !has_diff {
            // 索引回到 HEAD，不留暂存痕迹；工作区文件保持 checkver 写入的内容。
            let _ = index.read_tree(&head_tree);
            let _ = index.write();
            skipped.push(name.clone());
            log(&format!("跳过 {name}（仅行尾变化）"));
            continue;
        }
        let message = format!("{name}: Update to version {version}");
        repo.commit(
            Some("HEAD"),
            &commit_signature(),
            &commit_signature(),
            &message,
            &tree,
            &[&parent],
        )
        .map_err(|e| format!("{name}（提交失败：{e}）"))?;
        committed += 1;
        log(&format!("已提交：{message}"));
    }
    Ok((committed, skipped, failed))
}

/// 鉴权失败时重试没有意义，直接报错让用户检查 token / 凭据配置。
fn is_auth_error(error: &git2::Error) -> bool {
    error.code() == git2::ErrorCode::Auth
        || (error.class() == git2::ErrorClass::Http && error.message().contains("401"))
}

/// 推送当前分支到 origin。失败时 fetch + rebase 后重试一次。
fn push_to_remote(
    repo: &Repository,
    branch: &str,
    proxy: &crate::proxy::ProxyConfig,
    log: &dyn Fn(&str),
) -> Result<String, String> {
    for attempt in 0..2 {
        let mut remote = repo
            .find_remote("origin")
            .map_err(|_| "仓库没有 origin 远端".to_string())?;
        let mut options = PushOptions::new();
        options.remote_callbacks(remote_callbacks());
        crate::proxy::apply_proxy_to_push_options(proxy, &mut options);
        let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
        match remote.push(&[&refspec], Some(&mut options)) {
            Ok(()) => {
                return Ok(format!("已推送到 origin/{branch}"));
            }
            Err(e) if attempt == 0 && !is_auth_error(&e) => {
                log(&format!("首次推送失败，同步远端后重试：{e}"));
                sync_with_remote(repo, branch, proxy)?;
            }
            Err(e) => {
                return Err(format!(
                    "推送失败，本地提交已保留。请手动处理：{e}"
                ));
            }
        }
    }
    unreachable!("push loop always returns")
}

/// 单独推送已登记仓库（两步式的第二步）；成功后同样同步关联的已安装 bucket。
#[tauri::command]
pub async fn excavator_push_repo(
    app: AppHandle,
    repo_path: String,
) -> Result<String, String> {
    let resolved = resolve_repo(&app, &repo_path)?;
    let proxy = crate::proxy::read_proxy_config(&app);
    let bucket = resolved.bucket.clone();
    let path = resolved.path.clone();
    let message = tauri::async_runtime::spawn_blocking(move || {
        let repo = Repository::discover(&path).map_err(|e| e.to_string())?;
        let branch = current_branch(&repo)?;
        push_to_remote(&repo, &branch, &proxy, &|_| {})
    })
    .await
    .map_err(|e| e.to_string())??;
    if let Some(synced) = sync_installed_bucket(&app, bucket).await {
        if synced {
            let scoop_path = app.state::<AppState>().scoop_path();
            crate::commands::search::invalidate_manifest_cache(&scoop_path).await;
            return Ok(format!("{message}；已同步已安装的 bucket"));
        }
        return Ok(format!(
            "{message}；但同步已安装的 bucket 失败，可稍后在 Bucket 页手动更新"
        ));
    }
    Ok(message)
}

// ── 运行入口 ──────────────────────────────────────────────────────────────────

/// 运行一次 Excavator（由操作队列 `EnqueueAction::Excavate` 调用）。
/// 输出直接流进当前操作；致命错误以 `Err` 返回，清单级失败以警告呈现。
pub(crate) async fn execute(
    app: AppHandle,
    repo_path: String,
    app_filter: String,
    auto_push: bool,
) -> Result<(), String> {
    let resolved = resolve_repo(&app, &repo_path)?;
    let filter = app_filter.trim().to_string();
    let auto_push = auto_push || read_auto_push(&app);
    let log = |line: &str| operations::append_output(&app, line.to_string(), "stdout");
    let summary = excavator_pipeline(&app, &resolved, &filter, auto_push, &log).await?;
    operations::set_summary(&app, summary);
    Ok(())
}

/// 实际流程，与 UI 解耦以便测试。`log` 接收每一行人读进度。
async fn excavator_pipeline(
    app: &AppHandle,
    resolved: &ResolvedRepo,
    filter: &str,
    auto_push: bool,
    log: &(dyn Fn(&str) + Sync),
) -> Result<String, String> {
    let proxy = crate::proxy::read_proxy_config(app);
    let scoop_root = app.state::<AppState>().scoop_path();

    // ---------- 前置条件（与脚本一致）----------
    let checkver_path = scoop_root
        .join("apps")
        .join("scoop")
        .join("current")
        .join("bin")
        .join("checkver.ps1");
    if !checkver_path.is_file() {
        return Err(format!(
            "找不到 Scoop 的 checkver.ps1：{}",
            checkver_path.display()
        ));
    }
    if !github_token_configured() {
        log("警告：未检测到 GitHub token，匿名 API 每小时仅 60 次请求，checkver 可能因 403 中途失败。可运行：scoop config gh_token <token>");
    }
    let (branch, dirty) = {
        let path = resolved.path.clone();
        tokio::task::spawn_blocking(move || repo_preflight(&path))
            .await
            .map_err(|e| e.to_string())??
    };
    if !filter.is_empty() && filter != "*" {
        let pattern = filter.to_ascii_lowercase();
        let matched = walk_manifests(&resolved.manifests_dir).iter().any(|p| {
            p.file_stem()
                .and_then(|n| n.to_str())
                .is_some_and(|n| glob_match(&pattern, &n.to_ascii_lowercase()))
        });
        if !matched {
            return Err(format!("没有清单匹配过滤条件「{filter}」"));
        }
    }
    if dirty {
        return Err("工作区有未提交的改动，请先处理后再运行 Excavator".into());
    }
    log(&format!("仓库：{}", resolved.path.display()));
    log(&format!("分支：{branch}"));

    // ---------- 同步远端 ----------
    operations::set_current_phase(app, Some("syncing".to_string()));
    log("同步远端…");
    let path = resolved.path.clone();
    let proxy_sync = proxy.clone();
    let branch_sync = branch.clone();
    let sync_message = tokio::task::spawn_blocking(move || {
        let repo = Repository::discover(&path).map_err(|e| e.to_string())?;
        sync_with_remote(&repo, &branch_sync, &proxy_sync)
    })
    .await
    .map_err(|e| e.to_string())??;
    log(&sync_message);

    // ---------- checkver ----------
    operations::set_current_phase(app, Some("checking".to_string()));
    log(&format!(
        "运行 checkver -Update（{}）…",
        if filter.is_empty() || filter == "*" {
            "全部清单".to_string()
        } else {
            format!("过滤：{filter}")
        }
    ));
    let outcome = run_checkver(
        app.clone(),
        scoop_root,
        resolved.manifests_dir.clone(),
        filter,
    )
    .await?;
    let cancelled = matches!(outcome, Outcome::Cancelled { .. });
    if !outcome.is_success() && !cancelled {
        operations::set_current_phase(app, None);
        return Err(format!("checkver 执行失败：{}", outcome.message()));
    }

    // ---------- 提交 ----------
    if cancelled {
        log("已取消 checkver，提交已完成的部分…");
    }
    operations::set_current_phase(app, Some("committing".to_string()));
    let path = resolved.path.clone();
    let manifests_dir = resolved.manifests_dir.clone();
    let app_for_log = app.clone();
    let (committed, skipped, commit_failures) = tokio::task::spawn_blocking(move || {
        let repo = Repository::discover(&path).map_err(|e| e.to_string())?;
        commit_manifests(&repo, &manifests_dir, &|line| {
            operations::append_output(&app_for_log, line.to_string(), "stdout");
        })
    })
    .await
    .map_err(|e| e.to_string())??;
    if !skipped.is_empty() {
        log(&format!("跳过（仅行尾变化）：{}", skipped.join(", ")));
    }
    for item in &commit_failures {
        operations::push_operation_warning(
            app,
            operations::OperationWarning {
                code: "excavator.manifest_failed".into(),
                message: format!("清单提交失败：{item}"),
                manifest: None,
            },
        );
        log(&format!("失败：{item}"));
    }
    if cancelled {
        operations::set_current_phase(app, None);
        let mut message = if committed > 0 {
            format!("已取消：保留本地提交 {committed} 个，未推送")
        } else {
            "已取消：未推送".to_string()
        };
        if !commit_failures.is_empty() {
            message.push_str(&format!("；{} 个清单提交失败", commit_failures.len()));
        }
        return Err(message);
    }

    // ---------- 推送 ----------
    let mut pushed = false;
    let ahead = {
        let path = resolved.path.clone();
        let branch = branch.clone();
        tokio::task::spawn_blocking(move || -> Result<u32, String> {
            let repo = Repository::discover(&path).map_err(|e| e.to_string())?;
            Ok(ahead_of_upstream(&repo, &branch))
        })
        .await
        .map_err(|e| e.to_string())??
    };
    if committed == 0 && ahead == 0 {
        operations::set_current_phase(app, None);
        let mut message = "没有清单需要更新".to_string();
        if !commit_failures.is_empty() {
            message = format!("{message}；{} 个清单提交失败", commit_failures.len());
        }
        return Ok(message);
    }
    if auto_push {
        operations::set_current_phase(app, Some("pushing".to_string()));
        log(&format!("推送 origin/{branch}（本地领先 {ahead} 个提交）…"));
        let path = resolved.path.clone();
        let proxy_push = proxy.clone();
        let branch_push = branch.clone();
        let app_for_log = app.clone();
        let push_message = tokio::task::spawn_blocking(move || {
            let repo = Repository::discover(&path).map_err(|e| e.to_string())?;
            push_to_remote(&repo, &branch_push, &proxy_push, &|line| {
                operations::append_output(&app_for_log, line.to_string(), "stdout");
            })
        })
        .await
        .map_err(|e| e.to_string())??;
        pushed = true;
        log(&push_message);
        if let Some(synced) = sync_installed_bucket(app, resolved.bucket.clone()).await {
            if synced {
                log(&format!(
                    "已同步已安装的 bucket「{}」",
                    resolved.bucket.clone().unwrap_or_default()
                ));
            } else {
                operations::push_operation_warning(
                    app,
                    operations::OperationWarning {
                        code: "excavator.bucket_sync_failed".into(),
                        message: format!(
                            "已推送，但同步已安装的 bucket「{}」失败；可稍后在 Bucket 页手动更新",
                            resolved.bucket.clone().unwrap_or_default()
                        ),
                        manifest: None,
                    },
                );
            }
        }
    } else if ahead > 0 {
        log(&format!(
            "本地有 {ahead} 个提交未推送；确认无误后在设置页点击「推送」"
        ));
    }
    operations::set_current_phase(app, None);

    let mut summary = if committed == 0 {
        format!("没有清单需要更新；本地有 {ahead} 个提交未推送")
    } else {
        format!("已提交 {committed} 个清单更新")
    };
    if pushed {
        summary.push_str("，并已推送");
    }
    if !commit_failures.is_empty() {
        summary.push_str(&format!("；{} 个清单提交失败", commit_failures.len()));
    }
    Ok(summary)
}

/// 工作区前置检查：返回 (分支名, 是否有未提交改动)。
fn repo_preflight(path: &Path) -> Result<(String, bool), String> {
    let repo = Repository::discover(path).map_err(|e| format!("无法打开仓库：{e}"))?;
    let branch = current_branch(&repo)?;
    let dirty = !repo
        .statuses(Some(
            git2::StatusOptions::new()
                .include_untracked(false)
                .recurse_untracked_dirs(false),
        ))
        .map_err(|e| format!("读取工作区状态失败：{e}"))?
        .is_empty();
    Ok((branch, dirty))
}

/// 本地分支领先 `origin/<branch>` 的提交数。
fn ahead_of_upstream(repo: &Repository, branch: &str) -> u32 {
    let Ok(local) = repo.head().and_then(|h| h.peel_to_commit()) else {
        return 0;
    };
    let Ok(remote) = repo
        .find_branch(&format!("origin/{branch}"), git2::BranchType::Remote)
        .and_then(|b| b.get().peel_to_commit())
    else {
        return 0;
    };
    repo.graph_ahead_behind(local.id(), remote.id())
        .map(|(ahead, _)| ahead as u32)
        .unwrap_or(0)
}

/// 递归列出清单目录下的所有 `.json`。
fn walk_manifests(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("json") {
                out.push(path);
            }
        }
    }
    out
}

/// 简单通配符匹配：`*` 匹配任意长度，`?` 匹配单个字符；不区分大小写由调用方保证。
fn glob_match(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    fn go(p: &[char], t: &[char]) -> bool {
        match (p.first(), t.first()) {
            (None, None) => true,
            (None, Some(_)) => false,
            (Some('*'), _) => {
                // 跳过连续 *
                let rest = &p[1..];
                if rest.first() == Some(&'*') {
                    return go(rest, t);
                }
                (0..=t.len()).any(|i| go(rest, &t[i..]))
            }
            (Some('?'), Some(_)) => go(&p[1..], &t[1..]),
            (Some(a), Some(b)) if a == b => go(&p[1..], &t[1..]),
            _ => false,
        }
    }
    go(&p, &t)
}

/// 读取 GitHub token：环境变量优先，其次 Scoop 的 `gh_token` 配置。
fn github_token() -> Option<String> {
    for name in ["SCOOP_GH_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"] {
        if let Ok(value) = std::env::var(name) {
            let token = value.trim();
            if !token.is_empty() {
                return Some(token.to_string());
            }
        }
    }
    crate::commands::settings::read_scoop_config()
        .ok()
        .and_then(|config| {
            config
                .get("gh_token")
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|token| !token.is_empty())
                .map(str::to_string)
        })
}

/// GitHub token 是否已配置：环境变量或 `scoop config gh_token`。
fn github_token_configured() -> bool {
    github_token().is_some()
}

/// 定时任务：对每个开启调度的仓库依次运行 Excavator（自动推送）。
pub async fn run_scheduled(app: &AppHandle) {
    let repos: Vec<ExcavatorRepo> = read_repos(app)
        .into_iter()
        .filter(|r| r.schedule_enabled)
        .collect();
    if repos.is_empty() {
        return;
    }
    if operations::has_active_work(app) {
        log::info!("定时 Excavator：其他操作进行中，跳过本次");
        return;
    }
    for repo in repos {
        if let Err(e) = resolve_repo(app, &repo.path) {
            log::warn!("跳过定时 Excavator（{}）：{}", repo.path, e);
            continue;
        }
        // 定时运行始终自动推送（无人值守，等同 GitHub Actions）。
        operations::enqueue(
            app,
            operations::EnqueueAction::Excavate {
                repo_path: repo.path.clone(),
                app_filter: String::new(),
                auto_push: true,
            },
        );
    }
}

/// 推送后顺带同步关联的已安装 bucket（git pull），让 scoop 立即可见。
async fn sync_installed_bucket(app: &AppHandle, bucket: Option<String>) -> Option<bool> {
    let bucket = bucket?;
    match crate::commands::bucket_install::update_bucket(app.clone(), bucket).await {
        Ok(result) => Some(result.success),
        Err(_) => Some(false),
    }
}

/// 调用 Scoop 自带的 checkver.ps1。输出进入操作面板，可取消。
async fn run_checkver(
    app: AppHandle,
    scoop_root: PathBuf,
    manifests_dir: PathBuf,
    filter: &str,
) -> Result<Outcome, String> {
    let checkver = scoop_root
        .join("apps")
        .join("scoop")
        .join("current")
        .join("bin")
        .join("checkver.ps1");
    let app_arg = if filter.is_empty() { "*" } else { filter };
    // checkver.ps1 通过 $PSScriptRoot 定位 Scoop 的 lib 目录，所以直接按路径调用；
    // SCOOP/SCOOP_HOME 让它能读到 Scoop 配置（例如保存的 gh_token）。
    let script = format!(
        "{} Import-Module Microsoft.PowerShell.Utility -EA SilentlyContinue; & {} -App {} -Dir {} -Update -SkipUpdated",
        "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false);",
        ps_quote(&checkver.to_string_lossy()),
        ps_quote(app_arg),
        ps_quote(&manifests_dir.to_string_lossy())
    );
    let scoop_home = scoop_root.join("apps").join("scoop").join("current");
    let mut envs = vec![
        ("SCOOP_HOME".to_string(), scoop_home.to_string_lossy().to_string()),
        ("SCOOP".to_string(), scoop_root.to_string_lossy().to_string()),
    ];
    envs.extend(crate::proxy::proxy_env_vars(&app));
    let cmd = if crate::commands::settings::is_pwsh_enabled(app.clone()) {
        execra::Command::pwsh(script)
    } else {
        execra::Command::powershell(script)
    }
    .cwd(&manifests_dir)
    .tags(["excavator".to_string(), "scoop".to_string()])
    .envs(envs)
    .interpreter(excavator_interpreter());
    let outcome = app
        .execra()
        .task(cmd)
        .label("checkver")
        .on_created(|app, job| operations::set_current_job(app, Some(job)))
        .on_output(|app, stream, line| {
            operations::append_output(app, line.to_string(), stream.as_str());
        })
        .observe(|app, event| match event {
            execra::Event::WarningDetected { code, message, .. } => {
                operations::push_operation_warning(
                    app,
                    operations::OperationWarning {
                        code: code.clone().unwrap_or_else(|| "excavator.checkver".into()),
                        message: message.clone(),
                        manifest: None,
                    },
                );
            }
            execra::Event::KnownErrorDetected { message, .. } => {
                operations::set_known_error(app, message.clone());
            }
            _ => {}
        })
        .on_interpreter_error(|_app, interpreter, error, line| {
            log::warn!("Execra interpreter error in {interpreter}: {error} ({line:?})");
        })
        .on_finalized(|app, outcome| {
            if let Some(summary) = outcome_summary(outcome) {
                operations::set_summary(app, summary);
            }
            operations::set_current_phase(app, None);
            operations::set_progress_fraction(app, None);
            operations::set_current_job(app, None);
        })
        .await;
    Ok(outcome)
}

fn outcome_summary(outcome: &Outcome) -> Option<String> {
    match outcome {
        Outcome::Succeeded { summary, .. } | Outcome::Failed { summary, .. } => summary.clone(),
        Outcome::Cancelled { .. } => None,
    }
}

/// checkver 输出解释器。
///
/// checkver 对失败只打印一行 `<app>: <原因>` 然后继续，退出码通常仍为 0；
/// 因此按文本把失败行识别为警告，让操作面板能汇总「哪些清单没检查成功」。
/// 成功的 `<app>: <ver> (scoop version is <old>)` 不需要分类——原始输出已经可读。
fn excavator_interpreter() -> impl execra::Interpreter {
    use execra::interpret::{FallbackPolicy, RuleInterpreter};
    use execra::rules;

    RuleInterpreter::new(
        rules![
            benign, r"^(?i)\s*the operation completed successfully\.?\s*$";
            warning, "excavator.checkver.failed", "清单检查失败 $1：$2",
                r"^(?P<app>[\w.+#-]+):\s*(.*(?:couldn't|could not|not valid|not found|failed|invalid|is not a|expects|requires).*)$";
        ],
        (),
    )
    .fallback(FallbackPolicy::default().code("excavator.checkver"))
}

// ── 调度接入 ──────────────────────────────────────────────────────────────────

/// 调度器轮询：间隔到点时运行一次定时 Excavator。由 `scheduler.rs` 的后台
/// 任务在每次唤醒时调用；间隔词汇与 bucket 自动更新共用。
pub async fn scheduler_tick(app: &AppHandle) {
    let interval = read_interval(app);
    let Some(secs) = crate::scheduler::parse_interval_secs(&interval) else {
        return;
    };
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let last = read_last_auto_run(app).unwrap_or(0);
    if last != 0 && now_secs.saturating_sub(last) < secs {
        return;
    }
    // 没有开启定时的仓库时不记为「已运行」，否则之后打开开关要白等一个周期。
    if !read_repos(app).iter().any(|r| r.schedule_enabled) {
        return;
    }
    run_scheduled(app).await;
    mark_auto_run_finished(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_remote_ignores_protocol_and_git_suffix() {
        assert!(same_remote(
            "https://github.com/BoxMiao007/boxmiao-scoop.git",
            "https://github.com/BoxMiao007/boxmiao-scoop"
        ));
        assert!(same_remote(
            "git@github.com:BoxMiao007/boxmiao-scoop.git",
            "https://github.com/BoxMiao007/boxmiao-scoop.git"
        ));
        assert!(same_remote(
            "ssh://git@github.com/BoxMiao007/boxmiao-scoop.git",
            "https://GitHub.com/BoxMiao007/boxmiao-scoop"
        ));
        assert!(!same_remote(
            "https://github.com/BoxMiao007/boxmiao-scoop",
            "https://github.com/BoxMiao007/other"
        ));
        assert!(!same_remote("", "https://github.com/a/b"));
    }

    #[test]
    fn canonical_remote_strips_credentials() {
        assert_eq!(
            canonical_remote("https://user@github.com/a/b.git").as_deref(),
            Some("github.com/a/b")
        );
        assert_eq!(canonical_remote("not a url"), None);
    }

    #[test]
    fn normalize_path_trims_trailing_separators() {
        assert_eq!(normalize_path("D:\\dev\\x\\"), "D:\\dev\\x");
        assert_eq!(normalize_path("  D:/dev/x/  "), "D:/dev/x");
        assert_eq!(normalize_path(""), "");
    }

    fn commit_files(repo: &Repository, changes: &[(&str, &str)]) -> git2::Oid {
        let mut index = repo.index().unwrap();
        for (name, contents) in changes {
            let path = repo.workdir().unwrap().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
            index.add_path(Path::new(name)).unwrap();
        }
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let signature = Signature::now("test", "test@example.invalid").unwrap();
        let parent = repo.head().ok().and_then(|h| h.peel_to_commit().ok());
        repo.commit(
            Some("HEAD"),
            &signature,
            &signature,
            "init",
            &tree,
            &parent.iter().collect::<Vec<_>>(),
        )
        .unwrap()
    }

    fn fixture() -> (tempfile::TempDir, Repository, Repository) {
        let temp = tempfile::tempdir().unwrap();
        let mut opts = git2::RepositoryInitOptions::new();
        opts.initial_head("master");
        let upstream = Repository::init_opts(temp.path().join("upstream"), &opts).unwrap();
        commit_files(&upstream, &[(".gitattributes", "* -text\n"), ("bucket/app.json", r#"{"version":"1.0.0"}"#)]);
        let local = Repository::clone(
            upstream.workdir().unwrap().to_str().unwrap(),
            temp.path().join("local"),
        )
        .unwrap();
        (temp, upstream, local)
    }

    #[test]
    fn commit_manifests_commits_each_changed_manifest_separately() {
        let (_temp, _upstream, local) = fixture();
        let dir = local.workdir().unwrap().join("bucket");
        // 新清单需要先被跟踪（checkver 只改写已存在的清单）；未跟踪文件被忽略。
        commit_files(
            &local,
            &[
                ("bucket/new.json", r#"{"version":"0.0.1"}"#),
                ("bucket/untracked.json", r#"{"version":"0.1.0"}"#),
            ],
        );
        // 上面把 untracked.json 也提交了，重新建一个真正未跟踪的文件。
        std::fs::write(dir.join("scratch.json"), r#"{"version":"0.1.0"}"#).unwrap();
        std::fs::write(dir.join("app.json"), r#"{"version":"1.1.0"}"#).unwrap();
        std::fs::write(dir.join("new.json"), r#"{"version":"0.1.0"}"#).unwrap();
        let (committed, skipped, failed) = commit_manifests(&local, &dir, &|_| {}).unwrap();
        assert_eq!(committed, 2);
        assert!(skipped.is_empty());
        assert!(failed.is_empty(), "{failed:?}");
        let mut walk = local.revwalk().unwrap();
        walk.push_head().unwrap();
        let messages: Vec<String> = walk
            .take(3)
            .filter_map(|oid| local.find_commit(oid.ok()?).ok())
            .map(|c| {
                c.summary()
                    .ok()
                    .flatten()
                    .unwrap_or_default()
                    .to_string()
            })
            .collect();
        assert!(messages.iter().any(|m| m == "app: Update to version 1.1.0"), "{messages:?}");
        assert!(messages.iter().any(|m| m == "new: Update to version 0.1.0"), "{messages:?}");
        // 未跟踪的 scratch.json 保持未跟踪、未被提交。
        let statuses = local.statuses(None).unwrap();
        assert_eq!(statuses.len(), 1, "{:?}", statuses.iter().map(|s| s.path().ok().map(str::to_string)).collect::<Vec<_>>());
        assert_eq!(statuses.get(0).unwrap().path().ok(), Some("bucket/scratch.json"));
    }

    #[test]
    fn commit_manifests_reports_invalid_json_and_missing_version() {
        let (_temp, _upstream, local) = fixture();
        let dir = local.workdir().unwrap().join("bucket");
        commit_files(
            &local,
            &[
                ("bucket/broken.json", r#"{"version":"1.0.0"}"#),
                ("bucket/noversion.json", r#"{"version":"1.0.0"}"#),
            ],
        );
        std::fs::write(dir.join("broken.json"), "{not json").unwrap();
        std::fs::write(dir.join("noversion.json"), r#"{"homepage":"x"}"#).unwrap();
        let (committed, _skipped, failed) = commit_manifests(&local, &dir, &|_| {}).unwrap();
        assert_eq!(committed, 0);
        assert_eq!(failed.len(), 2, "{failed:?}");
        assert!(failed[0].starts_with("broken"));
        assert!(failed[1].starts_with("noversion"));
    }

    #[test]
    fn commit_manifests_ignores_files_outside_manifests_dir() {
        let (_temp, _upstream, local) = fixture();
        let root = local.workdir().unwrap().to_path_buf();
        std::fs::write(root.join("README.json"), r#"{"version":"9"}"#).unwrap();
        let (committed, _, failed) =
            commit_manifests(&local, &root.join("bucket"), &|_| {}).unwrap();
        assert_eq!(committed, 0);
        assert!(failed.is_empty());
    }

    #[test]
    fn sync_with_remote_rebases_local_commit_onto_upstream() {
        let (_temp, upstream, local) = fixture();
        commit_files(&local, &[("bucket/local.json", r#"{"version":"1"}"#)]);
        commit_files(&upstream, &[("bucket/upstream.json", r#"{"version":"1"}"#)]);
        let proxy = crate::proxy::ProxyConfig::default();
        let result = sync_with_remote(&local, "master", &proxy).unwrap();
        assert_ne!(result, "已是最新");
        let head = local.head().unwrap().peel_to_commit().unwrap();
        assert!(local
            .graph_descendant_of(head.id(), upstream.head().unwrap().target().unwrap())
            .unwrap());
        assert!(local.workdir().unwrap().join("bucket/upstream.json").is_file());
        assert!(local.workdir().unwrap().join("bucket/local.json").is_file());
    }

    #[test]
    fn sync_with_remote_is_noop_when_already_current() {
        let (_temp, _upstream, local) = fixture();
        let proxy = crate::proxy::ProxyConfig::default();
        assert_eq!(sync_with_remote(&local, "master", &proxy).unwrap(), "已是最新");
    }

    #[test]
    fn sync_with_remote_aborts_on_conflict_and_keeps_local_commits() {
        let (_temp, upstream, local) = fixture();
        std::fs::write(
            local.workdir().unwrap().join("bucket/app.json"),
            r#"{"version":"local"}"#,
        )
        .unwrap();
        commit_files(&local, &[("bucket/app.json", r#"{"version":"local"}"#)]);
        commit_files(&upstream, &[("bucket/app.json", r#"{"version":"remote"}"#)]);
        let before = local.head().unwrap().target();
        let proxy = crate::proxy::ProxyConfig::default();
        let error = sync_with_remote(&local, "master", &proxy).unwrap_err();
        assert!(error.contains("rebase"), "{error}");
        assert_eq!(local.head().unwrap().target(), before);
        assert!(repo_is_not_mid_rebase(&local));
    }

    fn repo_is_not_mid_rebase(repo: &Repository) -> bool {
        !repo.path().join("rebase-merge").exists() && !repo.path().join("rebase-apply").exists()
    }

    #[test]
    fn github_url_detection_matches_only_github_hosts() {
        assert!(is_github_url("https://github.com/BoxMiao007/boxmiao-scoop.git"));
        assert!(is_github_url("https://user@github.com:443/a/b.git"));
        assert!(is_github_url("http://www.github.com/a/b.git"));
        assert!(!is_github_url("https://gitlab.com/a/b.git"));
        assert!(!is_github_url("https://github.com.evil.example/a/b.git"));
        assert!(!is_github_url("git@github.com:a/b.git"));
        assert!(!is_github_url("ssh://git@github.com/a/b.git"));
    }

    #[test]
    fn auth_error_detection_stops_retry() {
        let unauthorized = git2::Error::new(
            git2::ErrorCode::Auth,
            git2::ErrorClass::Http,
            "request failed with status code: 401; class=Http (34)",
        );
        assert!(is_auth_error(&unauthorized));
        let rejected = git2::Error::new(
            git2::ErrorCode::GenericError,
            git2::ErrorClass::Net,
            "cannot push because a reference that you are trying to update",
        );
        assert!(!is_auth_error(&rejected));
    }

    #[test]
    fn push_to_remote_pushes_and_handles_non_fast_forward() {
        let temp = tempfile::tempdir().unwrap();
        let mut opts = git2::RepositoryInitOptions::new();
        opts.initial_head("master");
        let mut bare_opts = git2::RepositoryInitOptions::new();
        bare_opts.bare(true);
        bare_opts.initial_head("master");
        let remote_repo = Repository::init_opts(temp.path().join("remote.git"), &bare_opts).unwrap();
        let seed = Repository::init_opts(temp.path().join("seed"), &opts).unwrap();
        commit_files(&seed, &[("bucket/app.json", r#"{"version":"1.0.0"}"#)]);
        seed.remote("origin", remote_repo.path().to_str().unwrap()).unwrap();
        {
            let mut remote = seed.find_remote("origin").unwrap();
            remote
                .push(&["refs/heads/master:refs/heads/master"], None)
                .unwrap();
        }
        let local = Repository::clone(
            remote_repo.path().to_str().unwrap(),
            temp.path().join("local"),
        )
        .unwrap();
        let proxy = crate::proxy::ProxyConfig::default();
        commit_files(&local, &[("bucket/a.json", r#"{"version":"2"}"#)]);
        push_to_remote(&local, "master", &proxy, &|_| {}).unwrap();
        assert_eq!(
            remote_repo
                .find_reference("refs/heads/master")
                .unwrap()
                .target(),
            local.head().unwrap().target()
        );
        // 模拟远端被别人推进：另一克隆提交并推送。
        let other = Repository::clone(
            remote_repo.path().to_str().unwrap(),
            temp.path().join("other"),
        )
        .unwrap();
        commit_files(&other, &[("bucket/b.json", r#"{"version":"1"}"#)]);
        {
            let mut remote = other.find_remote("origin").unwrap();
            remote
                .push(&["refs/heads/master:refs/heads/master"], None)
                .unwrap();
        }
        commit_files(&local, &[("bucket/c.json", r#"{"version":"1"}"#)]);
        let messages = std::sync::Mutex::new(Vec::new());
        push_to_remote(&local, "master", &proxy, &|line| {
            messages.lock().unwrap().push(line.to_string());
        })
        .unwrap();
        let head = remote_repo
            .find_reference("refs/heads/master")
            .unwrap()
            .peel_to_commit()
            .unwrap();
        assert!(head.tree().unwrap().get_path(Path::new("bucket/c.json")).is_ok());
        assert!(head.tree().unwrap().get_path(Path::new("bucket/b.json")).is_ok());
        assert!(messages.lock().unwrap().iter().any(|m| m.contains("重试")));
    }

    #[test]
    fn commit_signature_is_static() {
        let sig = commit_signature();
        assert_eq!(sig.name().unwrap_or_default(), "rScoop Excavator");
    }

    #[test]
    fn sync_with_remote_fast_forwards_when_only_behind() {
        let (_temp, upstream, local) = fixture();
        commit_files(&upstream, &[("bucket/upstream.json", r#"{"version":"1"}"#)]);
        let proxy = crate::proxy::ProxyConfig::default();
        sync_with_remote(&local, "master", &proxy).unwrap();
        assert_eq!(
            local.head().unwrap().target(),
            upstream.head().unwrap().target()
        );
        assert!(local.workdir().unwrap().join("bucket/upstream.json").is_file());
    }

    #[test]
    fn glob_match_handles_wildcards_and_exact_names() {
        assert!(glob_match("*", "anything"));
        assert!(glob_match("magpie", "magpie"));
        assert!(!glob_match("magpie", "magpie2"));
        assert!(glob_match("mag*", "magpie"));
        assert!(glob_match("*pie", "magpie"));
        assert!(glob_match("m?gpie", "magpie"));
        assert!(!glob_match("m?gpie", "mgpie"));
        assert!(glob_match("a*b*c", "axxbyyc"));
        assert!(!glob_match("a*b", "abx"));
        assert!(glob_match("**", "ab"));
    }

    fn drive_interpreter(lines: &[&str]) -> Vec<execra::InterpreterEvent> {
        use execra::{Context, ExitCode, Interpreter, Line, Stream};
        let mut interp = excavator_interpreter();
        let now = std::time::SystemTime::now();
        let cmd = execra::Command::new("dummy");
        let spec = cmd.spec();
        let ctx = Context {
            job: execra::JobId::new(),
            command: spec,
            current_phase: None,
            phase_stack: &[],
            elapsed: std::time::Duration::ZERO,
        };
        let mut out = Vec::new();
        for line in lines {
            out.extend(interp.on_line(
                &ctx,
                &Line {
                    stream: Stream::Stdout,
                    text: (*line).to_string(),
                    at: now,
                },
            ));
        }
        out.extend(interp.on_exit(&ctx, &ExitCode::from_code(0)));
        out
    }

    #[test]
    fn interpreter_flags_checkver_failure_lines_as_warnings() {
        use execra::InterpreterEvent;
        for line in [
            "magpie: couldn't match 'v([\\d.]+)' in https://example.invalid/releases",
            "foo: URL https://example.invalid is not valid",
            "bar: couldn't find new version in https://example.invalid",
            "baz: invalid version '1.2 3'",
        ] {
            let events = drive_interpreter(&[line]);
            let app = line.split(':').next().unwrap_or_default();
            assert!(
                events.iter().any(|e| matches!(
                    e,
                    InterpreterEvent::Warning { code: Some(c), message }
                        if c == "excavator.checkver.failed" && message.contains(app)
                )),
                "expected warning for {line:?}, got {events:?}"
            );
        }
    }

    #[test]
    fn interpreter_ignores_successful_checkver_lines() {
        use execra::InterpreterEvent;
        let events = drive_interpreter(&[
            "magpie: 0.1.7956 (scoop version is 0.1.7955) autoupdate available",
            "smooth: 0.6.0",
        ]);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, InterpreterEvent::Warning { .. })),
            "unexpected warning in {events:?}"
        );
    }
}

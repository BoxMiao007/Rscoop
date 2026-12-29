import { createRoot, createSignal } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getErrorMessage } from "../utils/errors";

/// Mirrors `ExcavatorRepoStatus` in `src-tauri/src/excavator.rs`.
export interface ExcavatorRepoStatus {
  path: string;
  label: string;
  scheduleEnabled: boolean;
  bucket?: string;
  manifestsDir: string;
  branch?: string;
  remoteUrl?: string;
  ahead: number;
  dirty: boolean;
  valid: boolean;
  error?: string;
}

export const DEFAULT_EXCAVATOR_INTERVAL = "24h";

function createExcavatorStore() {
  const [statuses, setStatuses] = createSignal<ExcavatorRepoStatus[]>([]);
  const [loading, setLoading] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [autoPush, setAutoPushSignal] = createSignal(false);
  const [interval, setIntervalSignal] = createSignal<string>(DEFAULT_EXCAVATOR_INTERVAL);

  let refreshSeq = 0;

  /// 重新读取已登记仓库及其状态（关联 bucket、领先提交数、脏状态）。
  async function refresh() {
    const seq = ++refreshSeq;
    setLoading(true);
    try {
      const list = await invoke<ExcavatorRepoStatus[]>("excavator_list_status");
      if (seq !== refreshSeq) return;
      setStatuses(list);
      setError(null);
    } catch (e) {
      if (seq === refreshSeq) setError(getErrorMessage(e));
    } finally {
      if (seq === refreshSeq) setLoading(false);
    }
  }

  /// 读取全局配置：自动推送开关与定时间隔。
  async function loadConfig() {
    try {
      const [autoPushValue, intervalValue] = await Promise.all([
        invoke<boolean>("excavator_get_auto_push"),
        invoke<string>("excavator_get_interval"),
      ]);
      setAutoPushSignal(!!autoPushValue);
      setIntervalSignal(
        typeof intervalValue === "string" && intervalValue
          ? intervalValue
          : DEFAULT_EXCAVATOR_INTERVAL,
      );
    } catch (e) {
      console.error("Failed to load Excavator config:", getErrorMessage(e));
    }
  }

  async function setAutoPush(enabled: boolean) {
    setAutoPushSignal(enabled);
    try {
      await invoke("excavator_set_auto_push", { enabled });
    } catch (e) {
      setAutoPushSignal(!enabled);
      throw e;
    }
  }

  async function setInterval(value: string) {
    const previous = interval();
    setIntervalSignal(value);
    try {
      await invoke("excavator_set_interval", { value });
    } catch (e) {
      setIntervalSignal(previous);
      throw e;
    }
  }

  /// 找到与某个已安装 bucket 关联（origin 相同）的可用仓库。
  function repoForBucket(bucketName: string | undefined | null): ExcavatorRepoStatus | undefined {
    if (!bucketName) return undefined;
    return statuses().find((s) => s.valid && !s.error && s.bucket === bucketName);
  }

  // 运行结束后刷新状态（领先提交数、关联信息等会变化）。
  void listen("operation-finished", () => {
    void refresh();
  }).catch(() => {});

  return {
    statuses,
    loading,
    error,
    autoPush,
    interval,
    refresh,
    loadConfig,
    setAutoPush,
    setInterval,
    repoForBucket,
  };
}

const excavatorStore = createRoot(createExcavatorStore);
export default excavatorStore;

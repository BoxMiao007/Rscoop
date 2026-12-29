import { createEffect, createSignal, For, Show } from "solid-js";
import { Pickaxe, Settings2 } from "lucide-solid";
import Modal from "./common/Modal";
import { useI18n } from "../i18n";
import operationsStore from "../stores/operations";
import excavatorStore, { type ExcavatorRepoStatus } from "../stores/excavator";
import { navigateToSettingsTab } from "../utils/navigation";

interface ExcavatorRunModalProps {
  isOpen: boolean;
  /** 固定运行某个仓库（来自 Bucket 详情）。 */
  repo?: ExcavatorRepoStatus | null;
  /** 全局入口传入可选择的仓库；多于一个时显示选择器。 */
  repos?: ExcavatorRepoStatus[];
  onClose: () => void;
}

/// 手动触发 Excavator 的确认/过滤弹窗（来自 Bucket 详情与软件包页全局入口）。
export function ExcavatorRunModal(props: ExcavatorRunModalProps) {
  const { t } = useI18n();
  const [filter, setFilter] = createSignal("");
  const [selectedPath, setSelectedPath] = createSignal("");

  const candidates = () => props.repos ?? (props.repo ? [props.repo] : []);
  const activeRepo = () => {
    const list = candidates();
    if (list.length === 0) return null;
    if (props.repo && !props.repos) return props.repo;
    return list.find((r) => r.path === selectedPath()) ?? list[0];
  };

  createEffect((wasOpen: boolean | undefined) => {
    if (props.isOpen && !wasOpen) {
      setFilter("");
      setSelectedPath(candidates()[0]?.path ?? "");
    }
    return props.isOpen;
  });

  const handleRun = () => {
    const repo = activeRepo();
    if (!repo) return;
    void operationsStore.queueExcavator(repo.path, filter().trim());
    props.onClose();
  };

  return (
    <Modal
      isOpen={props.isOpen && candidates().length > 0}
      onClose={props.onClose}
      title={t("excavator.runTitle")}
      size="medium"
      footer={
        <>
          <button type="button" class="btn btn-ghost" onClick={props.onClose}>
            {t("common.cancel")}
          </button>
          <button
            type="button"
            class="btn btn-primary"
            disabled={!activeRepo()?.valid || !!activeRepo()?.error}
            onClick={handleRun}
          >
            <Pickaxe class="w-4 h-4" aria-hidden="true" />
            {t("excavator.run")}
          </button>
        </>
      }
    >
      <div class="space-y-4 text-sm">
        <Show when={props.repos && props.repos.length > 1}>
          <div class="form-control">
            <label for="excavator-repo-select" class="label px-0 pb-1">
              <span class="label-text text-sm">{t("excavator.linkedRepo")}</span>
            </label>
            <select
              id="excavator-repo-select"
              class="select select-bordered select-sm w-full"
              value={selectedPath()}
              onChange={(e) => setSelectedPath(e.currentTarget.value)}
            >
              <For each={props.repos}>
                {(item) => (
                  <option value={item.path}>
                    {item.bucket ? `${item.label} · ${item.bucket}` : item.label}
                  </option>
                )}
              </For>
            </select>
          </div>
        </Show>
        <Show when={activeRepo()}>
          {(repo) => (
            <div class="rounded-lg bg-base-100 p-3 space-y-1">
              <div class="flex items-center gap-2 font-medium">
                <Pickaxe class="w-4 h-4 text-primary shrink-0" aria-hidden="true" />
                <span class="truncate">{repo().label}</span>
                <Show when={repo().bucket}>
                  <span class="badge badge-info badge-sm">
                    {t("excavator.linkedBucket", { bucket: repo().bucket ?? "" })}
                  </span>
                </Show>
              </div>
              <p class="text-xs font-mono text-base-content/50 break-all">{repo().path}</p>
              <Show when={repo().error}>
                <p class="text-xs text-error">{repo().error}</p>
              </Show>
            </div>
          )}
        </Show>

        <div class="form-control">
          <label for="excavator-filter-input" class="label px-0 pb-1">
            <span class="label-text text-sm">{t("excavator.filterLabel")}</span>
          </label>
          <input
            id="excavator-filter-input"
            type="text"
            class="input input-bordered input-sm w-full font-mono"
            placeholder={t("excavator.filterPlaceholder")}
            value={filter()}
            onInput={(e) => setFilter(e.currentTarget.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") handleRun();
            }}
          />
          <p class="text-xs text-base-content/50 mt-1">{t("excavator.filterHint")}</p>
        </div>

        <p class="text-xs text-base-content/60">
          {excavatorStore.autoPush()
            ? t("excavator.autoPushOn")
            : t("excavator.autoPushOff")}
        </p>
      </div>
    </Modal>
  );
}

interface ExcavatorUnlinkedModalProps {
  isOpen: boolean;
  bucketName?: string;
  onClose: () => void;
}

/// 所属 bucket 未登记 Excavator 维护仓库时的提示弹窗，可直接跳转设置页。
export function ExcavatorUnlinkedModal(props: ExcavatorUnlinkedModalProps) {
  const { t } = useI18n();

  const goToSettings = () => {
    navigateToSettingsTab("automation");
    props.onClose();
  };

  return (
    <Modal
      isOpen={props.isOpen}
      onClose={props.onClose}
      title={t("excavator.unlinkedTitle")}
      size="small"
      footer={
        <>
          <button type="button" class="btn btn-ghost" onClick={props.onClose}>
            {t("common.cancel")}
          </button>
          <button type="button" class="btn btn-primary" onClick={goToSettings}>
            <Settings2 class="w-4 h-4" aria-hidden="true" />
            {t("excavator.goToSettings")}
          </button>
        </>
      }
    >
      <p class="text-sm">
        {props.bucketName
          ? t("excavator.unlinkedBody", { bucket: props.bucketName })
          : t("excavator.noRepoBody")}
      </p>
    </Modal>
  );
}

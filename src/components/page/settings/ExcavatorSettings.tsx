import { For, Show, createSignal, onMount } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import {
  Pickaxe,
  FolderPlus,
  Trash2,
  LoaderCircle,
  CircleArrowUp,
  ChevronDown,
} from "lucide-solid";
import Card from "../../common/Card";
import { Dropdown, DropdownItem } from "../../common/Dropdown";
import { useI18n } from "../../../i18n";
import excavatorStore, { type ExcavatorRepoStatus } from "../../../stores/excavator";
import operationsStore from "../../../stores/operations";
import { getErrorMessage } from "../../../utils/errors";

type IntervalUnit = "minutes" | "hours" | "days";

const INTERVAL_PRESETS = ["off", "1h", "6h", "24h", "7d"] as const;

function isPreset(value: string): boolean {
  return (INTERVAL_PRESETS as readonly string[]).includes(value);
}

function parseIntervalSeconds(value: string): number | null {
  if (value.startsWith("custom:")) {
    const secs = parseInt(value.slice(7), 10);
    return Number.isFinite(secs) && secs > 0 ? secs : null;
  }
  const map: Record<string, number> = {
    "1h": 3600,
    "6h": 21600,
    "24h": 86400,
    "1d": 86400,
    "7d": 604800,
    "1w": 604800,
  };
  if (map[value] !== undefined) return map[value];
  return /^\d+$/.test(value) ? parseInt(value, 10) : null;
}

function formatInterval(raw: string, t: (key: string, params?: Record<string, string | number>) => string): string {
  if (!raw || raw === "off") return t("settings.excavator.intervalOff");
  if (raw === "1h") return t("settings.excavator.everyHour");
  if (raw === "6h") return t("settings.excavator.every6h");
  if (raw === "24h" || raw === "1d") return t("settings.excavator.everyDay");
  if (raw === "7d" || raw === "1w") return t("settings.excavator.everyWeek");
  const secs = parseIntervalSeconds(raw);
  if (!secs) return t("settings.excavator.intervalCustom");
  if (secs % 86400 === 0) {
    return t("settings.excavator.everyDays", { count: String(secs / 86400) });
  }
  if (secs % 3600 === 0) {
    return t("settings.excavator.everyHours", { count: String(secs / 3600) });
  }
  return t("settings.excavator.everyMinutes", { count: String(Math.max(1, Math.round(secs / 60))) });
}

export default function ExcavatorSettings() {
  const { t } = useI18n();
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [busyPath, setBusyPath] = createSignal<string | null>(null);
  const [adding, setAdding] = createSignal(false);
  const [savingConfig, setSavingConfig] = createSignal(false);
  const [showCustom, setShowCustom] = createSignal(false);

  const refresh = async () => {
    await Promise.all([excavatorStore.refresh(), excavatorStore.loadConfig()]);
  };

  onMount(() => {
    void refresh();
  });

  const runRepo = (repo: ExcavatorRepoStatus) => {
    void operationsStore.queueExcavator(repo.path, "");
  };

  const pushRepo = async (repo: ExcavatorRepoStatus) => {
    if (busyPath()) return;
    setActionError(null);
    setBusyPath(repo.path);
    try {
      await invoke<string>("excavator_push_repo", { repoPath: repo.path });
      await excavatorStore.refresh();
    } catch (e) {
      setActionError(getErrorMessage(e, t("common.unknownError")));
    } finally {
      setBusyPath(null);
    }
  };

  const toggleSchedule = async (repo: ExcavatorRepoStatus, enabled: boolean) => {
    setActionError(null);
    try {
      await invoke("excavator_set_repo_schedule", { path: repo.path, enabled });
      await excavatorStore.refresh();
    } catch (e) {
      setActionError(getErrorMessage(e, t("common.unknownError")));
    }
  };

  const removeRepo = async (repo: ExcavatorRepoStatus) => {
    setActionError(null);
    try {
      await invoke("excavator_remove_repo", { path: repo.path });
      await excavatorStore.refresh();
    } catch (e) {
      setActionError(getErrorMessage(e, t("common.unknownError")));
    }
  };

  const addRepo = async () => {
    if (adding()) return;
    setActionError(null);
    try {
      const selected = await open({
        directory: true,
        multiple: false,
        title: t("settings.excavator.pickDirectory"),
      });
      if (typeof selected !== "string" || !selected) return;
      setAdding(true);
      await invoke("excavator_add_repo", { path: selected, label: null });
      await excavatorStore.refresh();
    } catch (e) {
      setActionError(getErrorMessage(e, t("common.unknownError")));
    } finally {
      setAdding(false);
    }
  };

  const handleAutoPushChange = async (enabled: boolean) => {
    setActionError(null);
    setSavingConfig(true);
    try {
      await excavatorStore.setAutoPush(enabled);
    } catch (e) {
      setActionError(getErrorMessage(e, t("common.unknownError")));
    } finally {
      setSavingConfig(false);
    }
  };

  const persistInterval = async (value: string) => {
    setActionError(null);
    setSavingConfig(true);
    try {
      await excavatorStore.setInterval(value);
    } catch (e) {
      setActionError(getErrorMessage(e, t("common.unknownError")));
    } finally {
      setSavingConfig(false);
    }
  };

  const presetLabel = (value: string) => {
    if (value === "off") return t("settings.excavator.intervalOff");
    if (value === "1h") return t("settings.excavator.preset1h");
    if (value === "6h") return t("settings.excavator.preset6h");
    if (value === "24h") return t("settings.excavator.preset24h");
    return t("settings.excavator.preset7d");
  };

  const currentCustom = () => !isPreset(excavatorStore.interval());

  return (
    <Card
      title={t("settings.excavator.title")}
      icon={Pickaxe}
      description={t("settings.excavator.description")}
      headerAction={
        <div class="flex items-center gap-2" aria-live="polite">
          <span class="text-xs font-medium px-2 py-1 rounded bg-base-100 text-base-content/70">
            {formatInterval(excavatorStore.interval(), t)}
          </span>
          <Show when={excavatorStore.loading() || savingConfig()}>
            <LoaderCircle class="w-4 h-4 animate-spin text-base-content/50" aria-hidden="true" />
          </Show>
        </div>
      }
    >
      {/* 已登记仓库列表 */}
      <Show
        when={excavatorStore.statuses().length > 0}
        fallback={
          <p class="text-sm text-base-content/60">{t("settings.excavator.empty")}</p>
        }
      >
        <ul class="space-y-2">
          <For each={excavatorStore.statuses()}>
            {(repo) => (
              <li class="rounded-lg bg-base-100 p-3">
                <div class="flex flex-col gap-2 sm:flex-row sm:items-start sm:justify-between">
                  <div class="min-w-0">
                    <div class="flex items-center gap-2 flex-wrap">
                      <span class="font-medium truncate">{repo.label}</span>
                      <Show when={repo.bucket}>
                        <span class="badge badge-info badge-sm">
                          {t("excavator.linkedBucket", { bucket: repo.bucket ?? "" })}
                        </span>
                      </Show>
                      <Show when={repo.branch}>
                        <span class="text-xs font-mono text-base-content/50">{repo.branch}</span>
                      </Show>
                      <Show when={repo.ahead > 0}>
                        <span class="badge badge-warning badge-sm">
                          {t("excavator.aheadCommits", { count: String(repo.ahead) })}
                        </span>
                      </Show>
                      <Show when={repo.valid && repo.dirty}>
                        <span class="badge badge-warning badge-sm">
                          {t("settings.excavator.dirty")}
                        </span>
                      </Show>
                    </div>
                    <p class="text-xs font-mono text-base-content/50 break-all mt-0.5">{repo.path}</p>
                    <Show when={repo.error}>
                      <p class="text-xs text-error mt-0.5">{repo.error}</p>
                    </Show>
                  </div>
                  <div class="flex items-center gap-1.5 shrink-0 flex-wrap">
                    <button
                      type="button"
                      class="btn btn-sm btn-primary"
                      disabled={!repo.valid || !!repo.error}
                      onClick={() => runRepo(repo)}
                    >
                      <Pickaxe class="w-3.5 h-3.5" aria-hidden="true" />
                      {t("excavator.run")}
                    </button>
                    <Show when={repo.ahead > 0 && repo.valid && !repo.error}>
                      <button
                        type="button"
                        class="btn btn-sm"
                        disabled={busyPath() === repo.path}
                        onClick={() => void pushRepo(repo)}
                      >
                        <Show
                          when={busyPath() === repo.path}
                          fallback={<CircleArrowUp class="w-3.5 h-3.5" aria-hidden="true" />}
                        >
                          <LoaderCircle class="w-3.5 h-3.5 animate-spin" aria-hidden="true" />
                        </Show>
                        {t("excavator.push")}
                      </button>
                    </Show>
                    <label class="flex items-center gap-1.5 cursor-pointer px-1" title={t("settings.excavator.scheduleHint")}>
                      <span class="text-xs text-base-content/70">{t("settings.excavator.schedule")}</span>
                      <input
                        type="checkbox"
                        class="toggle toggle-sm toggle-primary"
                        checked={repo.scheduleEnabled}
                        disabled={!repo.valid || !!repo.error}
                        onChange={(e) => void toggleSchedule(repo, e.currentTarget.checked)}
                      />
                    </label>
                    <button
                      type="button"
                      class="btn btn-sm btn-ghost text-error"
                      aria-label={t("settings.excavator.removeRepo")}
                      title={t("settings.excavator.removeRepo")}
                      onClick={() => void removeRepo(repo)}
                    >
                      <Trash2 class="w-4 h-4" aria-hidden="true" />
                    </button>
                  </div>
                </div>
              </li>
            )}
          </For>
        </ul>
      </Show>

      <div class="mt-3">
        <button type="button" class="btn btn-sm" disabled={adding()} onClick={() => void addRepo()}>
          <Show
            when={adding()}
            fallback={<FolderPlus class="w-4 h-4" aria-hidden="true" />}
          >
            <LoaderCircle class="w-4 h-4 animate-spin" aria-hidden="true" />
          </Show>
          {t("settings.excavator.addRepo")}
        </button>
      </div>

      {/* 自动推送开关 */}
      <div class="border-t border-base-content/10 mt-4 pt-3">
        <div class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
          <div class="min-w-0 pe-4">
            <label for="settings-excavator-auto-push" class="text-sm font-medium">
              {t("settings.excavator.autoPush")}
            </label>
            <p class="text-xs text-base-content/50">{t("settings.excavator.autoPushDescription")}</p>
          </div>
          <input
            id="settings-excavator-auto-push"
            type="checkbox"
            class="toggle toggle-primary"
            checked={excavatorStore.autoPush()}
            disabled={savingConfig()}
            onChange={(e) => void handleAutoPushChange(e.currentTarget.checked)}
          />
        </div>
      </div>

      {/* 定时运行间隔 */}
      <div class="border-t border-base-content/10 mt-4 pt-3 space-y-2">
        <div class="min-w-0">
          <span class="text-sm font-medium">{t("settings.excavator.interval")}</span>
          <p class="text-xs text-base-content/50">{t("settings.excavator.intervalDescription")}</p>
        </div>
        <div class="flex flex-wrap bg-base-100 rounded-lg p-1 gap-1 w-fit" role="group" aria-label={t("settings.excavator.interval")}>
          <For each={[...INTERVAL_PRESETS]}>
            {(value) => (
              <button
                type="button"
                class="btn btn-sm rounded-md"
                classList={{
                  "btn-primary": excavatorStore.interval() === value,
                  "btn-ghost": excavatorStore.interval() !== value,
                }}
                aria-pressed={excavatorStore.interval() === value}
                disabled={savingConfig()}
                onClick={() => {
                  setShowCustom(false);
                  void persistInterval(value);
                }}
              >
                {presetLabel(value)}
              </button>
            )}
          </For>
          <button
            type="button"
            class="btn btn-sm rounded-md"
            classList={{
              "btn-primary": currentCustom() || showCustom(),
              "btn-ghost": !currentCustom() && !showCustom(),
            }}
            disabled={savingConfig()}
            onClick={() => setShowCustom(true)}
          >
            {t("settings.excavator.custom")}
          </button>
        </div>
        <Show when={showCustom() || currentCustom()}>
          <CustomIntervalEditor
            currentValue={excavatorStore.interval()}
            disabled={savingConfig()}
            onSave={(value) => persistInterval(value)}
          />
        </Show>
      </div>

      <Show when={actionError()}>
        <p class="text-error text-xs mt-3" role="status" aria-live="polite">
          {actionError()}
        </p>
      </Show>
    </Card>
  );
}

interface CustomIntervalEditorProps {
  currentValue: string;
  disabled?: boolean;
  onSave: (value: string) => Promise<void> | void;
}

function CustomIntervalEditor(props: CustomIntervalEditorProps) {
  const { t } = useI18n();
  const initialSeconds = parseIntervalSeconds(props.currentValue) ?? 3600;
  const [quantity, setQuantity] = createSignal(
    initialSeconds % 86400 === 0 ? initialSeconds / 86400 : initialSeconds % 3600 === 0 ? initialSeconds / 3600 : Math.max(1, initialSeconds / 60),
  );
  const [unit, setUnit] = createSignal<IntervalUnit>(
    initialSeconds % 86400 === 0 ? "days" : initialSeconds % 3600 === 0 ? "hours" : "minutes",
  );
  const [error, setError] = createSignal<string | null>(null);

  const unitSeconds = (u: IntervalUnit) => ({ minutes: 60, hours: 3600, days: 86400 }[u]);
  const totalSeconds = () => quantity() * unitSeconds(unit());

  const handleSave = async () => {
    const secs = totalSeconds();
    const minSecs = 300;
    if (secs < minSecs) {
      setError(t("settings.excavator.minimumInterval"));
      return;
    }
    setError(null);
    await props.onSave(`custom:${secs}`);
  };

  return (
    <div class="flex flex-col gap-2 sm:flex-row sm:items-center">
      <input
        type="number"
        min={1}
        aria-label={t("settings.excavator.custom")}
        class="input input-sm input-bordered w-full bg-base-100 font-mono text-sm sm:w-20"
        value={quantity()}
        disabled={props.disabled}
        onInput={(e) => {
          const next = parseInt(e.currentTarget.value || "1", 10);
          setQuantity(Number.isFinite(next) && next > 0 ? next : 1);
          setError(null);
        }}
      />
      <Dropdown
        ariaLabel={t("settings.excavator.custom")}
        disabled={props.disabled}
        triggerClass="border border-base-content/20 w-full justify-between sm:w-auto"
        menuWidth="w-32"
        trigger={
          <>
            <span>
              {t(unit() === "minutes" ? "settings.excavator.unitMin" : unit() === "hours" ? "settings.excavator.unitHr" : "settings.excavator.unitDays")}
            </span>
            <ChevronDown class="w-4 h-4 opacity-60" aria-hidden="true" />
          </>
        }
      >
        <DropdownItem active={unit() === "minutes"} onClick={() => setUnit("minutes")}>
          {t("settings.excavator.unitMin")}
        </DropdownItem>
        <DropdownItem active={unit() === "hours"} onClick={() => setUnit("hours")}>
          {t("settings.excavator.unitHr")}
        </DropdownItem>
        <DropdownItem active={unit() === "days"} onClick={() => setUnit("days")}>
          {t("settings.excavator.unitDays")}
        </DropdownItem>
      </Dropdown>
      <button type="button" class="btn btn-sm btn-primary" disabled={props.disabled || !!error()} onClick={() => void handleSave()}>
        {t("settings.excavator.set")}
      </button>
      <Show when={error()}>
        <span class="text-xs text-error" role="alert">{error()}</span>
      </Show>
    </div>
  );
}

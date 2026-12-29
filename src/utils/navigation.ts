/// 应用内导航事件：跨页面跳转到设置页的指定标签。
export const NAVIGATE_SETTINGS_EVENT = "rscoop:navigate-settings-tab";

export function navigateToSettingsTab(tab: string) {
  window.dispatchEvent(new CustomEvent<string>(NAVIGATE_SETTINGS_EVENT, { detail: tab }));
}

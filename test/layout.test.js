import fs from "node:fs/promises";
import path from "node:path";
import test from "node:test";
import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const rootDir = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  ".."
);

test("项目列表随侧栏统一滚动，收起按钮保留在列表之后", async () => {
  const app = await readProjectFile("public/app.js");
  const css = await readProjectFile("public/styles/workspace.css");
  assert.match(css, /\.project-list\s*\{[^}]*align-content: start;/);
  const projectStyle = css.match(/\.project-list\s*\{([^}]*)\}/)[1];
  assert.doesNotMatch(projectStyle, /max-height|overflow:\s*auto/);
  assert.match(app, /projectNav\?\.append\(moreButton\)/);
  assert.doesNotMatch(app, /projectList.append\(moreButton\)/);
  assert.match(app, /moreButton.setAttribute\("aria-expanded"/);
  assert.doesNotMatch(app, /button.title = project.path/);
});

test("侧栏滚动条出现时不再挤占内容宽度", async () => {
  const css = await readProjectFile("public/styles/workspace.css");
  const railScroll = css.match(/\n\.rail-scroll\s*\{([^}]*)\}/)[1];
  // 展开来源或项目后滚动条会随内容出现；预留 gutter 才能让右侧计数不位移。
  assert.match(railScroll, /scrollbar-gutter:\s*stable;/);
});

test("侧栏可收起为图标条并保留展开入口", async () => {
  const html = await readProjectFile("public/index.html");
  const css = await readProjectFile("public/styles/workspace.css");
  const foundation = await readProjectFile("public/styles/foundation.css");

  assert.match(
    html,
    /id="rail-toggle"[\s\S]*?aria-controls="source-rail"[\s\S]*?aria-expanded="true"/
  );
  assert.match(foundation, /--rail-collapsed-w:\s*56px;/);
  assert.match(
    css,
    /\.page-shell\.rail-collapsed > \.sidebar-left\s*\{[^}]*width: var\(--rail-collapsed-w\)/
  );
  // 收起后侧栏不可拖动，分隔条同步隐藏。
  assert.match(
    css,
    /\.page-shell\.rail-collapsed \.pane-resizer\[data-pane-resizer="rail"\]\s*\{\s*display: none/
  );
  // 隐藏标签以按钮为定位基准，避免长来源列表撑高整个页面。
  assert.match(
    css,
    /\.rail-collapsed \.source-tree__item\s*\{[^}]*position:\s*relative;/
  );
  // 标签视觉隐藏后仍提供按钮的可访问名称。
  assert.match(
    css,
    /\.rail-collapsed \.source-tree__item > span:nth-child\(2\)\s*\{[^}]*clip-path: inset\(50%\)/
  );
});

test("局部扫描异常单独展示且保留来源详情入口", async () => {
  const app = await readProjectFile("public/app.js");
  const html = await readProjectFile("public/index.html");
  assert.match(html, /id="status-health-issues"[^>]*hidden/);
  assert.match(app, /dataset.state =\s*errorCount\s*\? "partial"\s*: "ready"/);
  assert.match(app, /if \(issues\) issues.hidden = true/);
  assert.match(
    app,
    /statusHealthButton\?\.addEventListener\("click", \(\) => \{\s*void settingsController.open\("sources"\)/
  );
});

test("暂不支持的记录与读取异常分级展示并提供重新扫描", async () => {
  const app = await readProjectFile("public/app.js");
  const html = await readProjectFile("public/index.html");
  const css = await readProjectFile("public/styles/workspace.css");
  const settingsCss = await readProjectFile("public/styles/settings.css");
  const settingsView = await readProjectFile("public/settings-view.js");
  const i18n = await readProjectFile("public/i18n.js");

  // 状态栏：个别读取异常只有指示点转黄；「暂不支持」用中性徽章，不计入异常。
  assert.match(css, /\[data-state="partial"\] \.status-bar__indicator/);
  assert.match(css, /\.status-bar__issues\[data-kind="unsupported"\]/);
  assert.doesNotMatch(app, /dataset\.kind = "unsupported"/);
  assert.doesNotMatch(app, /unsupported_count/);

  // 设置：暂不支持的健康状态、逐条原因列表和重新扫描重试。
  assert.match(
    settingsView,
    /unsupported_count \|\| 0\) > 0\) return "unsupported"/
  );
  assert.match(settingsView, /error_entries/);
  assert.match(settingsView, /unsupported_entries/);
  assert.match(settingsView, /"\/api\/refresh"/);
  assert.match(settingsCss, /\.settings-source-entries/);
  assert.match(html, /id="settings-rescan"/);

  // 中英文文案齐全（每个键应出现两次）。
  for (const key of [
    "scanHealthUnsupported",
    "scanHealthUnsupportedTitle",
    "settingsSourceHealth_unsupported",
    "settingsErrorEntriesTitle",
    "settingsUnsupportedEntriesTitle",
    "settingsUnsupportedHint",
    "settingsRescan",
  ]) {
    assert.equal((i18n.match(new RegExp(`${key}:`, "g")) || []).length, 2, key);
  }
});

async function readProjectFile(relativePath) {
  const source = await fs.readFile(path.join(rootDir, relativePath), "utf8");
  if (relativePath === "public/app.js") {
    // app.js 拆分为 public/app/ 下的模块后,断言仍描述整个前端装配:
    // 读取入口并拼接其同目录模块,与 styles.css 的 @import 拼接同构。
    const appDir = await fs.readdir(path.join(rootDir, "public/app"));
    const modules = await Promise.all(
      appDir
        .filter((file) => file.endsWith(".js"))
        .sort()
        .map((file) =>
          fs.readFile(path.join(rootDir, "public/app", file), "utf8")
        )
    );
    return [source, ...modules].join("\n");
  }
  if (relativePath !== "public/styles.css") return source;

  const imports = Array.from(
    source.matchAll(/@import url\("(.+?)"\);/g),
    (match) => match[1]
  );
  const imported = await Promise.all(
    imports.map((file) => {
      const resolved = path.join(path.dirname(relativePath), file);
      return fs.readFile(path.join(rootDir, resolved), "utf8");
    })
  );
  return [source, ...imported].join("\n");
}

test("首页具备工作台式布局骨架", async () => {
  const html = await readProjectFile("public/index.html");

  assert.match(html, /class="rail sidebar-left app-sidebar"/);
  assert.match(html, /class="sidebar-topbar"/);
  assert.match(html, /class="workspace-column"/);
  assert.match(html, /class="session-pane sidebar-body"/);
  assert.match(html, /class="bar-menu-body list-filter-panel"/);
  assert.match(html, /class="detail-shell detail-pane"/);
  assert.match(html, /class="props-panel inspector-pane"/);
  assert.match(html, /class="status-bar"/);
  assert.doesNotMatch(html, /class="job-header toolbar"/);
});

test("浏览器预览使用独立且固定端口的开发脚本", async () => {
  const packageJson = JSON.parse(await readProjectFile("package.json"));

  assert.equal(
    packageJson.scripts["web:dev"],
    "vite --host 127.0.0.1 --port 3210 --strictPort"
  );
  assert.equal(packageJson.scripts.dev, "tauri dev");
});

test("页面在首屏渲染前恢复主题，并提供设置与顶栏切换入口", async () => {
  const html = await readProjectFile("public/index.html");
  const styles = await readProjectFile("public/styles.css");
  const app = await readProjectFile("public/app.js");
  const settings = await readProjectFile("public/settings-view.js");
  const i18n = await readProjectFile("public/i18n.js");

  assert.match(
    html,
    /<html lang="zh-CN" data-theme="standard" data-scheme="light">/
  );
  assert.match(
    html,
    /<head>[\s\S]*allsessions_theme[\s\S]*allsessions_scheme[\s\S]*matchMedia/
  );
  assert.match(html, /id="settings-toggle"/);
  assert.doesNotMatch(html, /id="scheme-toggle"/);
  assert.match(html, /id="settings-theme-greenbar"/);
  assert.match(html, /id="settings-theme-tui"/);
  assert.match(html, /id="settings-theme-standard"/);
  assert.match(html, /id="settings-theme-hdweb"/);
  assert.match(html, /id="settings-theme-blind"/);
  assert.match(html, /id="settings-theme-pixel"/);
  assert.match(
    html,
    /themeGreenbar">经典报表<[\s\S]*themeTui">开发者终端<[\s\S]*themeStandard">现代青白<[\s\S]*themeHdweb">高对比红白<[\s\S]*themeBlind">工业警示<[\s\S]*themePixel">像素工作站</
  );
  assert.match(
    i18n,
    /themeGreenbar: "经典报表"[\s\S]*themeTui: "开发者终端"[\s\S]*themeStandard: "现代青白"[\s\S]*themeHdweb: "高对比红白"[\s\S]*themeBlind: "工业警示"[\s\S]*themePixel: "像素工作站"/
  );
  assert.match(html, /name="settings-scheme"[\s\S]*value="system"/);

  for (const theme of [
    "greenbar",
    "tui",
    "standard",
    "hdweb",
    "blind",
    "pixel",
  ]) {
    assert.match(styles, new RegExp(`themes/${theme}\\.css`));
    assert.match(styles, new RegExp(`data-theme="${theme}"`));
  }
  for (const token of [
    "--surface-raised",
    "--surface-sunken",
    "--stripe-a",
    "--line-accent",
    "--text-inverse",
    "--signal",
    "--src-opencode",
    "--font-display",
    "--focus-ring",
    "--density",
  ]) {
    assert.match(styles, new RegExp(token));
  }

  assert.match(app, /import \{[\s\S]*initTheme[\s\S]*setScheme/);
  assert.match(app, /initTheme\(\);/);
  assert.match(settings, /setTheme\(event\.target\.value\)/);
  assert.match(settings, /setScheme\(event\.target\.value\)/);
  for (const key of [
    "appearance",
    "themeGreenbar",
    "themeTui",
    "themeStandard",
    "themeHdweb",
    "themeBlind",
    "themePixel",
    "schemeLight",
    "schemeDark",
    "schemeSystem",
  ]) {
    assert.match(i18n, new RegExp(`${key}:`));
  }
});

test("像素主题的选中行和滚动条保持高对比硬边样式", async () => {
  const pixel = await readProjectFile("public/styles/themes/pixel.css");

  assert.match(
    pixel,
    /\.session-list[\s\S]*> \.session-row[\s\S]*\.session-item\.active[\s\S]*background: var\(--accent-strong\)/
  );
  assert.match(pixel, /\*::-webkit-scrollbar \{[\s\S]*width: 18px/);
  assert.match(
    pixel,
    /\*::-webkit-scrollbar-thumb \{[\s\S]*border-radius: 0[\s\S]*background: var\(--line\)/
  );
  assert.match(
    pixel,
    /\*::-webkit-scrollbar-thumb:hover \{[\s\S]*background: var\(--accent\)/
  );
  assert.match(pixel, /\*::-webkit-scrollbar-button \{[\s\S]*display: none/);
});

test("工作区导航收进侧栏顶部，次要筛选折叠进弹层", async () => {
  const html = await readProjectFile("public/index.html");

  assert.match(html, /class="sidebar-tabs sidebar-view-tabs"/);
  assert.match(html, /id="list-filter-menu"/);
  assert.match(html, /id="provider-filter"/);
  assert.match(html, /id="workspace-tag-filter"/);
  assert.match(html, /class="visibility-options"/);
  assert.match(html, /class="rail__group project-nav"/);
  assert.doesNotMatch(html, /id="sidebar-filters"/);
  assert.doesNotMatch(html, /id="saved-filter-menu"/);
});

test("工作区切换使用普通导航语义并接入键盘导航模块", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");

  assert.match(html, /class="sidebar-tab active"[\s\S]*aria-current="page"/);
  assert.doesNotMatch(
    html,
    /class="sidebar-tab active"[\s\S]{0,160}role="tab"/
  );
  assert.match(source, /tab\.setAttribute\("aria-current", "page"\)/);
  // 按键到动作的映射由 keyboard-nav.js 提供并在 keyboard-nav.test.js 中按行为验证
  assert.match(source, /from "\.\/keyboard-nav\.js"/);
  assert.match(source, /resolveGlobalShortcut\(event, \{/);
  assert.match(source, /resolveTabIndex\(/);
  assert.match(source, /wrapSelectionIndex\(/);
});

test("主视图标签、快捷键图例与界面密度偏好均接入界面", async () => {
  const html = await readProjectFile("public/index.html");
  const styles = await readProjectFile("public/styles.css");
  const theme = await readProjectFile("public/theme-manager.js");
  const settings = await readProjectFile("public/settings-view.js");

  // 四个主入口在图标之外给出可读标签，收起态靠 CSS 退回纯图标。
  assert.equal((html.match(/class="sidebar-tab-label"/g) || []).length, 4);
  assert.match(html, /data-sidebar-tab="mcp"[\s\S]*data-view-panel="mcp"/);
  assert.match(styles, /\.rail-collapsed \.sidebar-tab-label/);
  // 快捷键图例弹窗与状态栏入口。
  assert.match(html, /id="shortcuts-dialog"/);
  assert.match(html, /id="shortcuts-help-btn"/);
  // 界面密度：设置项 → setDensity → --density-scale 根字号缩放。
  assert.match(html, /name="settings-density"[\s\S]*value="comfortable"/);
  assert.match(settings, /setDensity\(event\.target\.value\)/);
  assert.match(theme, /root\.style\.setProperty\("--density-scale"/);
  assert.match(styles, /font-size: calc\(16px \* var\(--density-scale\)\)/);
});

test("侧栏为纯导航结构，不再有可折叠筛选手风琴", async () => {
  const source = await readProjectFile("public/app.js");
  const html = await readProjectFile("public/index.html");

  assert.match(
    source,
    /panel === "stats" \? "#stats-filter-slot" : "#session-filter-slot"/
  );
  assert.doesNotMatch(source, /sidebarFilters/);
  assert.doesNotMatch(html, /class="sidebar-filters"/);
});

test("首次数据读取失败会显示可重试状态，静态交互在读取前完成绑定", async () => {
  const source = await readProjectFile("public/app.js");
  const html = await readProjectFile("public/index.html");

  assert.match(source, /function renderWorkspaceLoadFailure\(error\)/);
  assert.match(source, /state\.workspaceLoadError = error/);
  assert.match(
    source,
    /if \(state\.workspaceLoadError\) \{[\s\S]*renderWorkspaceLoadFailure\(state\.workspaceLoadError\)/
  );
  assert.match(source, /retryButton\.textContent = t\("retry"\)/);
  assert.match(source, /await loadInitialWorkspace\(\)/);
  assert.match(source, /settingsController\.open\("sources"\)/);
  assert.match(source, /state\.capabilities\?\.recovery_required !== true/);
  assert.match(source, /state\.recoverySettingsOpened = true/);
  assert.match(
    source,
    /const workspaceTabs = Array\.from\(document\.querySelectorAll\("\.sidebar-tab"\)\)/
  );
  assert.match(html, /id="session-list"/);
});

test("工作区状态播报保留在无障碍树中", async () => {
  const html = await readProjectFile("public/index.html");
  const css = await readProjectFile("public/styles.css");

  assert.match(html, /id="aria-live"[\s\S]*class="visually-hidden"/);
  assert.doesNotMatch(html, /id="aria-live"[\s\S]*class="hidden"/);
  assert.match(
    css,
    /\.visually-hidden\s*\{[\s\S]*position: absolute;[\s\S]*clip: rect\(0 0 0 0\)/
  );
  assert.doesNotMatch(css, /\.visually-hidden\s*\{[^}]*display:\s*none/);
});

test("桌面运行时缺失通过稳定错误码显示引导", async () => {
  const source = await readProjectFile("public/app.js");
  const client = await readProjectFile("public/api-client.js");

  assert.match(
    client,
    /export const DESKTOP_RUNTIME_REQUIRED = "desktop_runtime_required"/
  );
  assert.match(client, /error\.code = DESKTOP_RUNTIME_REQUIRED/);
  assert.match(source, /error\.code === DESKTOP_RUNTIME_REQUIRED/);
  assert.doesNotMatch(source, /message\.includes\("AllSessions 桌面应用"\)/);
});

test("工作区新增说明文字使用可缩放字号且不依赖 !important", async () => {
  const css = await readProjectFile("public/styles.css");

  assert.match(
    css,
    /\.workspace-load-state \.workspace-load-detail\s*\{[^}]*font-size: 0\.75rem/
  );
  assert.doesNotMatch(css, /\.workspace-load-detail\s*\{[^}]*!important/);
});

test("属性型 i18n 不会覆盖带子节点的控件内容", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/i18n.js");

  assert.match(
    html,
    /class="sidebar-tabs sidebar-view-tabs"[\s\S]*data-i18n-attr="aria-label"[\s\S]*data-sidebar-tab="list"/
  );
  assert.match(source, /if \(el\.dataset\.i18nAttr\) return;/);
  assert.match(source, /el\.setAttribute\(attr, t\(key\)\)/);
});

test("统计保留筛选栏、工具隐藏会话栏且手机端提供返回入口", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");
  const css = await readProjectFile("public/styles.css");

  assert.match(html, /id="mobile-back-btn"/);
  assert.match(
    css,
    /\.app-layout\[data-view="stats"\]\s*\{\s*grid-template-columns: minmax\(0, 1fr\)/
  );
  assert.match(
    css,
    /\.app-layout\[data-view="tools"\]\s*\{\s*grid-template-columns: minmax\(0, 1fr\)/
  );
  assert.match(
    css,
    /@media \(max-width: 760px\)[\s\S]*\.mobile-back-button\s*\{[\s\S]*display: inline-flex/
  );
  assert.match(
    css,
    /\.sidebar-left,\s*\.session-pane,\s*\.detail-shell\s*\{\s*scroll-margin-top: 124px/
  );
  assert.match(source, /const MOBILE_LAYOUT_QUERY = "\(max-width: 760px\)"/);
  assert.match(
    source,
    /scrollToWorkspaceSection\(document\.querySelector\("#detail-panel"\)\)/
  );
});

test("超宽桌面使用完整窗口宽度并保留正文阅读宽度", async () => {
  const foundation = await readProjectFile("public/styles/foundation.css");
  const responsive = await readProjectFile("public/styles/responsive.css");

  assert.match(
    foundation,
    /\.page-shell\s*\{[\s\S]*width: 100%;[\s\S]*margin: 0;/
  );
  assert.doesNotMatch(foundation, /width: min\(2240px, 100%\)/);
  assert.match(
    responsive,
    /@media \(min-width: 1600px\)\s*\{\s*\.detail-body\s*\{\s*max-width: none;/
  );
  assert.match(
    responsive,
    /\.conversation-body \.conversation-list\s*\{\s*max-width: none;\s*margin-inline: 0;/
  );
  assert.match(
    responsive,
    /\.conversation-list > \.message-card\s*\{\s*max-width: min\(100%, var\(--conversation-wide-measure\)\);/
  );
});

test("统计页使用紧凑概览层级展示真实事件、趋势和 Agent 分布", async () => {
  const source = await readProjectFile("public/stats-view.js");
  const html = await readProjectFile("public/index.html");
  const i18n = await readProjectFile("public/i18n.js");

  assert.match(source, /formatCount\(stats\.total_events\)/);
  assert.match(source, /value: formatCount\(stats\.total_messages\)/);
  assert.match(
    source,
    /formatCount\(stats\.total_tool_calls \?\? stats\.total_tools\)/
  );
  assert.match(source, /const dates = stats\.by_date \|\| \[\]/);
  assert.match(source, /stats\.by_agent/);
  assert.match(source, /stats\.by_agent_tokens/);
  assert.match(source, /function renderAgents\(stats, container\)/);
  // 双环同屏:会话数与 Token 各一环,图例合并两列数值,不再提供切换。
  assert.doesNotMatch(source, /agent-metric-toggle/);
  assert.doesNotMatch(source, /agentMetric/);
  assert.match(source, /donut-tokens/);
  assert.match(source, /tokenStops/);
  assert.match(source, /agentPresentation\(item.label\)/);
  assert.doesNotMatch(source, /stats\.by_source_kind/);
  assert.match(html, /id="agent-chart-body"/);
  assert.match(html, /class="stats-header"/);
  assert.match(
    await readProjectFile("public/styles/analytics.css"),
    /\.stats-export-menu\s*\{[^}]*margin-left: auto/
  );
  assert.match(html, /class="stats-surface"/);
  assert.match(html, /data-i18n="statsDashboardSummary"/);
  assert.match(html, /data-i18n="statsAgentDist"/);
  assert.match(i18n, /statsAgentDist: "按来源分布"/);
  assert.match(i18n, /statsMessages: "消息总数"/);
  assert.match(i18n, /statsTools: "工具调用数"/);
  assert.match(i18n, /statsDashboardTitle: "统计概览"/);
  assert.doesNotMatch(source, /document\.querySelector/);
  assert.match(source, /donutCenter\.className = "donut-center"/);
  assert.match(source, /stats-section--\$\{kind\}/);
  const css = await readProjectFile("public/styles/analytics.css");
  assert.match(css, /\.stats-empty\s*\{/);
  assert.match(
    css,
    /\.stats-metrics\s*\{[\s\S]*grid-template-columns: repeat\(8, minmax\(0, 1fr\)\)/
  );
  // 近期每日排行与趋势图同源重复,已移除;排行区保留 Provider/工作目录两列。
  assert.doesNotMatch(source, /statsRecentDaily/);
  assert.doesNotMatch(css, /stats-section--daily/);
  assert.match(
    css,
    /\.stats-grid\s*\{[\s\S]*grid-template-columns: repeat\(2, minmax\(0, 1fr\)\)/
  );
  // Provider 排行附带 token 用量列,与来源分布的双数值口径一致。
  assert.match(source, /by_provider_tokens/);
  assert.match(css, /\.stats-section--provider \.stats-bar-row/);
  assert.match(css, /\.stats-bar-tokens/);
});

test("统计页提供 Token 热力图与每日用量视图", async () => {
  const source = await readProjectFile("public/stats-view.js");
  const html = await readProjectFile("public/index.html");
  const i18n = await readProjectFile("public/i18n.js");
  const css = await readProjectFile("public/styles/analytics.css");
  const app = await readProjectFile("public/app.js");

  // 后端契约：每日条目带 tokens，汇总拆分输入/输出/缓存。
  assert.match(source, /stats\.total_tokens/);
  assert.match(source, /stats\.total_input_tokens/);
  assert.match(source, /stats\.total_output_tokens/);
  assert.match(source, /stats\.total_cached_input_tokens/);
  assert.match(
    source,
    /function renderHeatmap\(stats, container, onSelectDay\)/
  );
  // 紧凑 token 格式化为共享函数,统计页与详情面板/模型排行共用。
  const sessionFormat = await readProjectFile("public/session-format.js");
  assert.match(sessionFormat, /function formatTokensCompact\(/);
  assert.match(source, /formatTokensCompact\(/);
  assert.match(
    source,
    /elements\.tokenHeatmapBody[\s\S]*renderHeatmap\(stats, elements\.tokenHeatmapBody, onSelectDay\)/
  );
  // 热力图颜色档位基于当日 token 相对峰值，0 档为空格。
  assert.match(source, /function heatmapLevel\(tokens, max\)/);
  assert.match(source, /dataset\.level/);
  // 悬停浮层：立即显示当日 token 与会话数，替代原生 title 延迟提示。
  assert.match(source, /function attachHeatmapTooltip\(grid\)/);
  assert.match(source, /dataset\.date/);
  assert.match(source, /token-heatmap-tooltip/);
  assert.doesNotMatch(source, /cell\.title = /);
  assert.match(html, /id="token-heatmap-body"/);
  assert.match(html, /data-i18n="statsActivityHeatmap"/);
  assert.match(i18n, /statsTokenTotal: "Token 总量"/);
  assert.match(i18n, /statsTokenHeatmap: "Token 热力图"/);
  assert.match(i18n, /statsSessionsShort: "会话"/);
  assert.match(i18n, /statsHeatmapLess: "少"/);
  assert.match(i18n, /statsHeatmapMore: "多"/);
  assert.match(css, /\.token-heatmap-grid\s*\{/);
  assert.match(css, /\.token-heatmap-cell\[data-level="4"\]/);
  assert.match(css, /\.token-heatmap-tooltip\s*\{/);
  assert.match(app, /tokenHeatmapBody: document\.querySelector/);
});

test("导航、阅读和各工作区的布局不依赖当前主题", async () => {
  for (const file of [
    "reading-layout",
    "analytics",
    "maintenance",
    "mcp",
    "settings",
  ]) {
    const css = await readProjectFile(`public/styles/${file}.css`);
    assert.doesNotMatch(css, /\[data-theme=/);
  }
  const layout = await readProjectFile("public/styles/reading-layout.css");
  assert.match(layout, /@container rail [^{]+\{[^}]*flex-direction: column/);
  const stats = await readProjectFile("public/styles/analytics.css");
  assert.match(stats, /@container analytics [^{]+\{\s*\.stats-metrics/);
});

test("工具视图共用顶部导航并根据可用宽度调整各工具入口", async () => {
  const html = await readProjectFile("public/index.html");
  const styles = await readProjectFile("public/styles.css");
  const source = await readProjectFile("public/maintenance-view.js");
  const i18n = await readProjectFile("public/i18n.js");

  assert.match(html, /class="tools-sidebar"/);
  assert.match(html, /class="tools-nav"/);
  assert.match(html, /class="tools-content"/);
  assert.match(html, /class="tools-panel active"/);
  assert.match(html, /data-tools-panel="codex-archive-tool-card"/);
  assert.match(html, /data-tools-panel="codex-rollback-tool-card"/);
  assert.match(html, /data-tools-panel="codex-migration-card"/);
  assert.match(html, /data-tools-target="#codex-migration-card"/);
  assert.match(i18n, /toolsNav: "工具导航"/);
  assert.match(i18n, /toolsNavTitle: "工具列表"/);
  assert.match(i18n, /toolsNavHint: "本地只读与维护工具"/);
  assert.match(
    styles,
    /#tools-dashboard \{[^}]*grid-template-columns: minmax\(0, 1fr\)/
  );
  assert.match(styles, /\.tools-nav \{[^}]*grid-template-columns: repeat\(3,/);
  assert.match(
    styles,
    /@container tools [^{]+\{\s*\.tools-nav \{[^}]*grid-template-columns: minmax\(0, 1fr\)/
  );
  assert.match(styles, /\.tools-nav-item\.active/);
  assert.match(styles, /\.tools-panel\.active/);
  assert.match(source, /toolsNavItems/);
  assert.match(source, /toolsPanels/);
  assert.match(source, /showToolsPanel/);
});

test("页面 favicon 复用应用图标", async () => {
  const html = await readProjectFile("public/index.html");

  assert.match(
    html,
    /<link rel="icon" type="image\/png" href="\/assets\/allsessions-icon-v3\.png"/
  );
  assert.doesNotMatch(html, /id="home-link"/);
});

test("会话列表项使用卡片式堆叠信息层级", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");
  const css = await readProjectFile("public/styles.css");

  assert.doesNotMatch(html, /session-list-columns/);
  assert.match(html, /class="session-message-count-value"/);
  assert.match(html, /class="session-time"/);
  assert.match(html, /class="session-source-kind"/);
  assert.match(html, /class="session-title-cell"/);
  assert.match(html, /class="session-message-count"/);
  assert.match(html, /class="session-directory-cell"/);
  assert.match(html, /class="session-tertiary"/);
  assert.match(html, /class="session-title"/);
  assert.match(html, /class="session-preview"/);
  assert.match(html, /class="session-cwd session-cwd-main"/);
  assert.match(html, /class="session-cwd-path"/);
  assert.match(html, /class="session-row"[\s\S]*class="session-item"/);
  assert.doesNotMatch(
    source,
    /createElement\("button"\)[\s\S]{0,160}session-archive-btn/
  );
  assert.match(
    source,
    /querySelector\("\.session-message-count-value"\)\.textContent =\s*String\(messageCount\)/
  );
  assert.match(css, /\.session-list-scroll\s*\{[^}]*overflow-x: hidden/);
  assert.match(
    css,
    /\.session-item\s*\{[^}]*grid-template-columns: minmax\(0, 1fr\) auto/
  );
  assert.match(css, /\.session-tertiary\s*\{[^}]*grid-column: 1 \/ -1/);
  assert.match(
    css,
    /\.session-message-count\s*\{[^}]*grid-column: 2;[^}]*grid-row: 1;[^}]*border-radius: 999px/
  );
  assert.match(
    css,
    /\.session-item\s*\{[^}]*padding: 0\.4375rem 0\.625rem 0\.4375rem 1\.875rem;/
  );
  assert.match(
    css,
    /\.session-list > :nth-child\(even of \.session-row\) \.session-item\s*\{[^}]*background: var\(--session-row-alternate\)/
  );
  assert.doesNotMatch(css, /\.session-row:hover \.session-select-control/);
  assert.match(css, /\.session-list\.is-selecting \.session-select-control/);
  assert.match(css, /\.bulk-toolbar\s*\{[^}]*flex-wrap: wrap/);
  assert.match(css, /\.bulk-actions\s*\{[^}]*flex-wrap: wrap/);
  assert.match(source, /classList\.toggle\("is-selecting", selecting\)/);
});

test("会话列表只保留一个 Tab 停靠点，非 option 内容移出 listbox", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");
  const css = await readProjectFile("public/styles.css");

  // 分页与空态都在 listbox 之外，只有分页随会话滚动。
  assert.match(
    html,
    /class="session-list-scroll">\s*<div\s+id="session-list"[\s\S]*?role="listbox"[\s\S]*?<\/div>\s*<div\s+id="session-list-pagination"[^>]*><\/div>\s*<\/div>\s*<div id="session-list-footer"/
  );
  assert.match(
    source,
    /elements\.sessionListPagination\?\.querySelector\("\.load-more-btn"\)/
  );
  // 行容器与辅助控件不抢 Tab 序：roving tabindex 只作用于 .session-item。
  assert.match(html, /class="session-row" role="presentation"/);
  assert.match(html, /class="session-select-checkbox"[^>]*tabindex="-1"/);
  assert.match(
    source,
    /link\.tabIndex = session\._key === state\.selectedSessionKey \? 0 : -1/
  );
  assert.match(source, /syncSessionRovingTabindex/);
  assert.match(css, /\.session-list-footer:empty\s*\{\s*display: none/);
});

test("j/k 连续移动时延迟拉取详情，R 键恢复先经轻量确认", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");

  assert.match(source, /deferDetail[\s\S]*?setTimeout\([\s\S]*?140/);
  assert.match(source, /selectSession\(sessionKey, \{ deferDetail: true \}\)/);
  // 裸键 R 触发外部副作用（打开终端），先确认；「不再提示」持久化跳过。
  assert.match(html, /id="resume-confirm-dialog"/);
  assert.match(html, /id="resume-confirm-skip"/);
  assert.match(
    await readProjectFile("public/interaction-preferences.js"),
    /allsessions_resume_skip_confirm/
  );
  assert.match(source, /requestResumeWithConfirm\(\)/);
  for (const key of [
    "resumeConfirmTitle",
    "resumeConfirmDesc",
    "resumeConfirmSkip",
    "resumeConfirmAction",
  ]) {
    const i18n = await readProjectFile("public/i18n.js");
    assert.equal((i18n.match(new RegExp(`${key}:`, "g")) || []).length, 2, key);
  }
});

test("统计图表色跟随主题 token，toast 短堆叠不覆盖带动作提示", async () => {
  const stats = await readProjectFile("public/stats-view.js");
  const source = await readProjectFile("public/app.js");
  const responsive = await readProjectFile("public/styles/responsive.css");

  assert.match(stats, /themeColor\(base.colorToken\)/);
  assert.match(stats, /getComputedStyle\(document\.documentElement\)/);
  const toast = await readProjectFile("public/toast-controller.js");
  assert.match(toast, /visible.length < 2/);
  assert.match(toast, /entry.sticky/);
  assert.match(source, /sticky: true/);
  assert.match(responsive, /\.toast-stack\s*\{[\s\S]*position: fixed/);
});

test("工作台支持拖拽调整三栏宽度且窄栏摘要不换行", async () => {
  const html = await readProjectFile("public/index.html");
  const app = await readProjectFile("public/app.js");
  const pane = await readProjectFile("public/pane-layout.js");
  const css = await readProjectFile("public/styles.css");
  const responsive = await readProjectFile("public/styles/responsive.css");
  const i18n = await readProjectFile("public/i18n.js");

  assert.match(
    html,
    /data-pane-resizer="rail"[\s\S]*?role="separator"[\s\S]*?tabindex="0"/
  );
  assert.match(
    html,
    /<main class="app-layout"[^>]*>\s*<div[^>]*data-pane-resizer="rail"[^>]*>/
  );
  assert.match(
    html,
    /data-pane-resizer="list"[\s\S]*?role="separator"[\s\S]*?tabindex="0"/
  );
  assert.match(
    app,
    /import \{[^}]*initPaneLayout[^}]*\} from "\.\/pane-layout\.js"/
  );
  assert.match(app, /^initPaneLayout\(\);$/m);
  assert.match(pane, /allsessions_pane_widths/);
  assert.match(pane, /"--rail-w"/);
  assert.match(pane, /"--list-w"/);
  assert.match(pane, /max-width: 1040px/);
  assert.match(css, /\.pane-resizer\s*\{[^}]*cursor: col-resize/);
  assert.match(css, /\.content-main\s*\{[^}]*position: relative/);
  assert.match(
    css,
    /\.session-visibility-menu \.list-filter-panel\s*\{[^}]*width: 270px/
  );
  assert.match(css, /\.bar-menu > summary\s*\{/);
  assert.match(
    responsive,
    /@media \(max-width: 1040px\)[\s\S]*?\.pane-resizer\[data-pane-resizer="list"\]\s*\{\s*display: none/
  );
  assert.match(i18n, /resizeRailPane:/);
  assert.match(i18n, /resizeListPane:/);
});

test("页面提供项目导航入口并复用 cwd 筛选", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");
  const css = await readProjectFile("public/styles.css");

  assert.match(html, /id="project-list"/);
  assert.match(html, /class="rail__group project-nav"/);
  assert.match(source, /function renderProjectNav\(\)/);
  assert.match(source, /PROJECT_PREVIEW_LIMIT = 6/);
  assert.match(
    css,
    /\.project-nav\s*\{[^}]*flex: 0 0 auto;[^}]*display: block;[^}]*padding: 10px 0 8px/
  );
  assert.match(css, /\.project-more\s*\{[^}]*margin: 8px 10px 0/);
  assert.doesNotMatch(css, /max-height: 184px/);
  assert.match(source, /async function setCwdFilter\(cwd\)/);
  assert.match(source, /setSidebarFilter\("cwd", cwd,/);
  assert.match(source, /showAllProjects/);
  assert.match(source, /showMoreProjects/);
  assert.match(css, /\.project-nav\b/);
  assert.match(css, /\.project-item\b/);
});

test("来源筛选决定项目计数，项目筛选不再改变来源栏", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");
  const status = await readProjectFile("public/app/status.js");
  const i18n = await readProjectFile("public/i18n.js");

  assert.match(html, /id="project-nav-hint"/);
  assert.match(source, /projectNavEntries\(/);
  assert.match(source, /projectNavSourceHint/);
  assert.equal((i18n.match(/projectNavSourceHint:/g) || []).length, 2);
  assert.doesNotMatch(source, /sourceRailProjectHint/);
  assert.doesNotMatch(source, /source-count-global/);
  // 来源栏不再读取项目状态；显示开关参与 facets 聚合。
  assert.doesNotMatch(status, /filters\.cwd|projectCounts/);
  assert.match(source, /buildFacetsQuery\(\)/);
  assert.match(source, /show_hidden/);
  assert.equal((i18n.match(/projectSourceEmpty:/g) || []).length, 2);
  assert.equal((i18n.match(/noResultsCrossFilter:/g) || []).length, 2);
});

test("详情页提供会话内搜索、工具消息开关和消息导航", async () => {
  const html = await readProjectFile("public/index.html");
  const app = await readProjectFile("public/app.js");
  const filter = await readProjectFile("public/conversation-filter.js");
  const view = await readProjectFile("public/conversation-view.js");
  const i18n = await readProjectFile("public/i18n.js");
  const css = await readProjectFile("public/styles.css");

  assert.match(html, /id="detail-search-input"/);
  assert.match(html, /id="show-tools-toggle"/);
  assert.match(html, /id="show-context-toggle"/);
  assert.match(html, /id="conversation-desc-toggle"/);
  assert.match(html, /data-i18n="conversationNewestFirst"/);
  assert.match(html, /id="message-nav-inline-list"/);
  assert.match(html, /id="message-nav-inline"[^>]*data-popover/);
  assert.match(
    css,
    /\.conversation-toolbar \.message-nav-inline,\s*\.conversation-toolbar \.reading-options\s*\{\s*position: static/
  );
  assert.match(app, /createConversationView/);
  assert.match(
    app,
    /state\.conversationDesc = elements\.conversationDescToggle\.checked/
  );
  assert.match(
    view,
    /state\.conversationDesc \? \[\.\.\.groups\]\.reverse\(\) : groups/
  );
  assert.match(view, /groupToolMessages/);
  assert.doesNotMatch(view, /createMessageNavSection/);
  assert.doesNotMatch(view, /message-nav-section/);
  assert.match(filter, /showTools\s*\|\|\s*message\.role !== "tool"/);
  assert.match(filter, /showContext \|\| message\.synthetic_context !== true/);
  assert.match(css, /\.conversation-toolbar\b/);
  assert.match(css, /\.message-nav-list\b/);
  // 角色标签统一走文案表；developer 在中文界面显示为「指令」。
  assert.match(view, /ROLE_LABEL_KEYS/);
  assert.match(view, /roleDeveloper/);
  assert.match(view, /noMessagesForFilter/);
  assert.match(i18n, /roleDeveloper: "指令"/);
  assert.match(i18n, /roleDeveloper: "Instructions"/);
  assert.equal((i18n.match(/noMessagesForFilter:/g) || []).length, 2);
  // 当前会话没有的角色按钮直接隐藏。
  assert.match(app, /roleCounts\(state\.currentDetail/);
  assert.match(app, /classList\.toggle\("hidden", !available\)/);
});

test("角色筛选直接显示，阅读开关和导出管理分别收纳", async () => {
  const html = await readProjectFile("public/index.html");

  assert.match(html, /<div class="conversation-display-options">/);
  assert.doesNotMatch(html, /<details class="conversation-display-options">/);
  const options = html.match(
    /<details\s+class="bar-menu reading-options"\s+data-popover\s*>[\s\S]*?<\/details>/
  )?.[0];
  assert.ok(options?.includes('data-i18n="displayOptions"'));
  assert.ok(!options.includes('id="role-filter"'));
  for (const id of [
    "show-tools-toggle",
    "show-context-toggle",
    "conversation-desc-toggle",
  ]) {
    assert.ok(options.includes(`id="${id}"`));
  }
  assert.match(html, /<details class="export-menu" data-popover>/);
  assert.match(html, /<summary\b[^>]*\bdata-i18n="moreActions"/);
  const moreMenu = html.match(
    /<details class="export-menu"[\s\S]*?<\/details>/
  )?.[0];
  for (const id of [
    "export-md-btn",
    "export-json-btn",
    "session-archive-btn",
    "session-delete-btn",
  ]) {
    assert.ok(moreMenu?.includes(`id="${id}"`));
  }
});

test("详情标题、工具区与正文共用详情滚动容器", async () => {
  const css = await readProjectFile("public/styles.css");

  assert.match(
    css,
    /\.conversation-toolbar\s*\{[^}]*margin: 0 0 12px;[^}]*border-bottom: 1px solid var\(--line\)/
  );
  assert.match(
    css,
    /\.detail-shell\s*\{[^}]*overflow-x: hidden;[^}]*overflow-y: auto/
  );
});

test("中等宽度固定会话列表宽度，堆叠布局隐藏来源栏分隔条", async () => {
  const css = await readProjectFile("public/styles.css");

  assert.match(
    css,
    /@media \(max-width: 1040px\)\s*\{\s*:root\s*\{[\s\S]*--list-w: 330px/
  );
  assert.match(
    css,
    /@media \(max-width: 760px\)[\s\S]*?\.pane-resizer\s*\{\s*display: none/
  );
});

test("折叠内容和属性复制按钮提供可访问状态与可点击区域", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/conversation-view.js");
  const css = await readProjectFile("public/styles.css");

  assert.match(
    html,
    /class="message-toggle" type="button" aria-expanded="false"/
  );
  assert.match(
    source,
    /function setMessageCardCollapsed\(card, toggleButton, collapsed\)/
  );
  assert.match(
    source,
    /toggleButton\.setAttribute\("aria-expanded", collapsed \? "false" : "true"\)/
  );
  assert.match(
    css,
    /\.message-toggle,[\s\S]*\.raw-event-toggle\s*\{[\s\S]*width: 24px;[\s\S]*height: 24px/
  );
  assert.match(css, /\.prop-copy\s*\{[\s\S]*min-height: 24px/);
});

test("会话正文安全渲染 Markdown，导航使用纯文本摘要", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/conversation-view.js");
  const markdown = await readProjectFile("public/markdown.js");
  const css = await readProjectFile("public/styles.css");

  assert.match(html, /class="message-text markdown-body"/);
  assert.match(source, /renderMarkdown\(messageContent, messageText\)/);
  assert.match(source, /markdownToPlainText\(displayMessageText\(message\)\)/);
  assert.doesNotMatch(markdown, /innerHTML/);
  assert.match(css, /\.markdown-body pre\b/);
  assert.match(css, /\.markdown-body table\b/);
});

test("长工具命令不会撑宽会话详情", async () => {
  const css = await readProjectFile("public/styles.css");

  assert.match(
    css,
    /\.detail-view\s*\{[\s\S]*grid-template-columns: minmax\(0, 1fr\)/
  );
  assert.match(
    css,
    /\.conversation-list,[\s\S]*\.raw-events\s*\{[\s\S]*grid-template-columns: minmax\(0, 1fr\)/
  );
  assert.match(
    css,
    /\.message-card,[\s\S]*\.raw-event-card\s*\{[\s\S]*min-width: 0;[\s\S]*max-width: 100%/
  );
  assert.match(css, /\.markdown-body pre\s*\{[\s\S]*max-width: 100%/);
});

test("列表和详情为不同 Agent 来源设置明确标识", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");
  const css = await readProjectFile("public/styles.css");

  assert.match(
    html,
    /class="session-title-cell"[\s\S]*class="session-title"[\s\S]*class="session-tertiary"[\s\S]*class="session-source-kind"/
  );
  assert.match(source, /sourceKindEl\.dataset\.sourceKind = sourceKind/);
  assert.match(source, /span\.dataset\.sourceKind = sourceKind/);
  assert.match(source, /sourceKindLabel\(state\.filters\.source_kind\)/);
  assert.match(css, /data-source-kind="claude_code"/);
  assert.match(css, /data-source-kind="gemini"/);
  assert.match(css, /data-source-kind="codex_archived"/);
});

test("详情页宽屏使用四栏工作台并在中等宽度回退为信息抽屉", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");
  const css = await readProjectFile("public/styles.css");

  assert.match(
    html,
    /id="session-inspector-toggle"[\s\S]*aria-expanded="false"/
  );
  // aria-hidden 由 syncInspectorLayout 按布局与展开态动态写入，
  // 标记层不再携带与初始 display 状态矛盾的静态值。
  assert.doesNotMatch(html, /id="props-panel"[\s\S]{0,120}aria-hidden=/);
  assert.match(
    source,
    /setAttribute\(\s*"aria-hidden",\s*isOpen \? "false" : "true"/
  );
  // 阅读区可聚焦，键盘用户才能滚动会话内容。
  assert.match(html, /class="detail-shell detail-pane"[\s\S]*tabindex="0"/);
  assert.match(source, /function setInspectorOpen\(open\)/);
  assert.match(
    source,
    /const INSPECTOR_DRAWER_QUERY = "\(max-width: 1640px\)"/
  );
  assert.match(source, /function setPropsPlaceholder\(message\)/);
  assert.match(
    css,
    /\.app-layout\s*\{[\s\S]*var\(--list-w\) minmax\(0, 1fr\)[\s\S]*var\(--inspector-w\)/
  );
  assert.match(
    css,
    /\.props-panel\s*\{[\s\S]*position: sticky;[\s\S]*display: block;[\s\S]*box-shadow: none/
  );
  assert.match(
    css,
    /@media \(max-width: 1640px\)[\s\S]*\.props-panel\s*\{[\s\S]*position: fixed;[\s\S]*display: none;[\s\S]*width: min\(360px, calc\(100vw - 24px\)\)/
  );
  assert.match(css, /\.props-panel\.is-open\s*\{\s*display: block/);
});

test("来源栏常驻为应用侧栏，窄会话表自动降噪", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");
  const css = await readProjectFile("public/styles.css");

  assert.match(html, /id="search-input"/);
  assert.match(
    html,
    /id="source-rail"[\s\S]*class="rail sidebar-left app-sidebar"/
  );
  assert.match(html, /id="rail-toggle"/);
  // 窄窗口不自动收起：收起只由用户显式触发并持久化。
  assert.doesNotMatch(source, /COMPACT_WORKSPACE_QUERY/);
  assert.match(css, /\.session-search\s*\{[\s\S]*?display: flex/);
  assert.match(css, /\.sidebar-footer\s*\{[^}]*flex: 0 0 auto/);
  assert.match(css, /\.rail-scroll\s*\{[\s\S]*overflow-y: auto/);
  assert.doesNotMatch(
    css,
    /\.session-list-shell\.is-selecting \.session-list-header/
  );
  assert.match(css, /@container session-pane \(max-width: 500px\)/);
  assert.match(
    css,
    /@container session-pane \(max-width: 500px\)[\s\S]*\.session-directory-cell\s*\{\s*display: none/
  );
  assert.match(css, /\.session-title\s*\{[^}]*text-overflow: ellipsis/);
  assert.match(
    css,
    /\.detail-topbar\s*\{[\s\S]*display: grid;[\s\S]*grid-template-columns: minmax\(0, 1fr\)/
  );
});

test("普通对话默认展开，仅收起工具、上下文和超长消息", async () => {
  const source = await readProjectFile("public/conversation-view.js");

  assert.match(source, /const shouldCollapse\s*=\s*message\.role === "tool"/);
  assert.match(source, /markdownToPlainText\(messageText\)\.length > 1800/);
  assert.match(
    source,
    /collapsedMessages\.get\(card\.dataset\.messageKey\) \?\? shouldCollapse/
  );
});

test("Codex 维护流程保留关键安全控件", async () => {
  const html = await readProjectFile("public/index.html");

  for (const id of [
    "codex-maintenance-toggle",
    "codex-migration-preview-btn",
    "codex-migration-confirm",
    "codex-migration-apply-btn",
    "codex-migration-rollback-confirm",
    "codex-migration-rollback-btn",
    "codex-migration-finish-btn",
  ]) {
    assert.match(html, new RegExp(`id="${id}"`));
  }
});

test("会话列表支持筛选状态 chips 和日期分组", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");
  const css = await readProjectFile("public/styles.css");

  assert.match(html, /id="active-filter-bar"/);
  assert.match(source, /function renderActiveFilters\(\)/);
  assert.match(source, /function appendSessionGroupHeader\(label, count\)/);
  assert.match(css, /\.active-filter-bar\b/);
  assert.match(css, /\.filter-chip\b/);
  assert.match(css, /\.session-group-header\b/);
});

test("会话来源只在侧栏出现，来源树与项目共存于导航栏", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");
  const css = await readProjectFile("public/styles.css");

  assert.match(
    html,
    /class="rail sidebar-left app-sidebar"[\s\S]*id="source-rail-list"[\s\S]*id="project-list"/
  );
  assert.doesNotMatch(html, /id="source-kind-filter"/);
  assert.doesNotMatch(html, /id="cwd-filter"/);
  assert.doesNotMatch(html, /id="source-kind-quick-filter"/);
  assert.doesNotMatch(source, /renderSourceKindQuickFilter/);
  assert.match(source, /async function setSourceKindFilter\(sourceKind\)/);
  assert.match(
    source,
    /elements\.sourceRailItems\.forEach\(\(button\) => \{[\s\S]*?setSourceKindFilter\(button\.dataset\.sourceKind \|\| ""\)/
  );
  assert.match(source, /button\.classList\.toggle\("is-empty", item\.empty\)/);
  assert.match(css, /\.source-tree__item\.is-empty\s*\{\s*display: none/);
});

test("本地归档不会被初始自动选中，空页仍可继续加载", async () => {
  const source = await readProjectFile("public/app.js");

  assert.doesNotMatch(
    source,
    /visibleSessions\(\)\[0\]\s*\|\|\s*state\.sessions\[0\]/
  );
  assert.match(
    source,
    /if \(!visible\.length\) \{[\s\S]*renderSessionListFooter\(\);[\s\S]*return;/
  );
  assert.match(
    source,
    /function renderSessionListFooter\(\) \{[\s\S]*renderLoadMoreButton\(\);[\s\S]*updateSessionCount\(\);/
  );
});

test("归档会话需要二次确认，取消归档保持直接恢复并给出撤销", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");
  const dialogs = await readProjectFile("public/app/dialogs.js");
  const i18n = await readProjectFile("public/i18n.js");

  assert.match(
    html,
    /id="archive-confirm-dialog"[\s\S]*id="archive-dialog-cancel"[\s\S]*id="archive-dialog-confirm"/
  );
  assert.match(html, /data-i18n="archiveConfirmDesc"/);
  assert.match(
    html,
    /id="export-md-btn"[\s\S]*id="session-archive-btn"[\s\S]*id="session-delete-btn"/
  );
  assert.match(i18n, /archiveConfirmAction: "确认归档"/);
  assert.match(
    source,
    /sessionArchiveBtn\?\.addEventListener[\s\S]*sessionWorkspace\(key\)\.archived !== true[\s\S]*openArchiveConfirmDialog\(key\)[\s\S]*setSessionArchived\(key, false\)/
  );
  // 归档写入收敛到 setSessionArchived：确认与取消共用通路并携带撤销动作。
  assert.match(
    dialogs,
    /export async function setSessionArchived\([\s\S]*updateSessionWorkspace\(sessionKey, \{ archived \}\)[\s\S]*actionLabel: t\("toastUndo"\)/
  );
  assert.match(
    dialogs,
    /confirmSessionArchive\(\)[\s\S]*await setSessionArchived\(sessionKey, true\)/
  );
});

test("搜索位于列表中，统计页提供筛选控件挂载位置", async () => {
  const html = await readProjectFile("public/index.html");

  assert.match(
    html,
    /class="session-list-shell"[\s\S]*?id="search-input"[\s\S]*?id="session-filter-slot"[\s\S]*?id="provider-filter"[\s\S]*?id="list-filter-menu"[\s\S]*?id="active-filter-bar"/
  );
  assert.match(html, /id="stats-filter-slot"/);
  assert.doesNotMatch(html, /class="workspace-filter-toolbar"/);
});

test("详情加载保留当前画面，只显示进度并暂停旧详情的操作", async () => {
  const html = await readProjectFile("public/index.html");
  assert.match(
    html,
    /<div\s+id="detail-loading"[^>]+hidden>\s*<span\s+class="visually-hidden"\s+role="status"[^>]*>\s*正在读取会话…\s*<\/span>/
  );
  const source = await readProjectFile("public/app/detail-view.js");
  const createNode = () => ({
    textContent: "",
    hidden: false,
    classList: {
      toggle(name, value) {
        this[name] = value;
      },
    },
  });
  const heading = createNode();
  const copy = createNode();
  const detailEmpty = {
    ...createNode(),
    querySelector: (selector) => (selector === "h2" ? heading : copy),
  };
  const detailLoading = createNode();
  const detailView = createNode();
  const propsContent = createNode();
  const state = { currentDetail: null };
  const context = vm.createContext({
    state,
    elements: { detailEmpty, detailLoading, detailView, propsContent },
  });
  for (const name of [
    "setDetailPane",
    "setDetailLoading",
    "setDetailPlaceholder",
  ]) {
    const definition = source
      .match(new RegExp(`export function ${name}\\([^]*?\\n\\}`))[0]
      .replace("export ", "");
    vm.runInContext(definition, context);
  }
  vm.runInContext('setDetailPane("empty"); setDetailLoading(true)', context);
  assert.equal(detailLoading.hidden, false);
  assert.equal(detailEmpty.classList.hidden, false);
  assert.equal(detailView.classList.hidden, true);
  vm.runInContext('setDetailPane("content")', context);
  assert.equal(detailEmpty.classList.hidden, true);
  assert.equal(detailView.classList.hidden, false);
  assert.equal(detailLoading.hidden, false);
  assert.equal(detailView.inert, true);
  assert.equal(propsContent.inert, true);
  state.currentDetail = { summary: { _key: "new" } };
  vm.runInContext("setDetailLoading(false)", context);
  assert.equal(detailLoading.hidden, true);
  assert.equal(detailView.inert, false);
  assert.equal(propsContent.inert, false);
  state.currentDetail = null;
  vm.runInContext("setDetailLoading(true)", context);
  assert.equal(detailView.classList.hidden, false);
  assert.equal(detailView.inert, true);
  vm.runInContext('setDetailPane("empty")', context);
  assert.equal(detailEmpty.classList.hidden, false);
  assert.equal(detailView.classList.hidden, true);
  vm.runInContext('setDetailPlaceholder("选择会话", "说明")', context);
  assert.equal(copy.classList.hidden, false);
  assert.equal(heading.textContent, "选择会话");
  vm.runInContext(
    'setDetailPlaceholder("Select a session", "Description")',
    context
  );
  assert.equal(heading.textContent, "Select a session");
});

test("全局搜索按平台显示快捷键并从其他视图返回会话列表", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");
  const css = await readProjectFile("public/styles.css");

  // 静态占位用跨平台写法，避免启动瞬间在非 Windows 平台闪出 Ctrl K；
  // 运行时由 syncShortcutHints 按平台改写为 ⌘ K 或 Ctrl K。
  assert.match(html, /id="search-shortcut"[\s\S]*>Ctrl K<\/kbd\s*>/);
  // Cmd/Ctrl+K 到 focus-search 的映射在 keyboard-nav.test.js 中按行为验证
  assert.match(source, /case "focus-search":/);
  assert.match(
    source,
    /navigator\.userAgentData\?\.platform \|\| navigator\.platform/
  );
  assert.match(source, /\? "⌘ K"[\s\S]*: "Ctrl K"/);
  assert.match(
    css,
    /\.meta-chip:not\(\.meta-chip-wide\)[\s\S]*white-space: nowrap/
  );
  assert.match(source, /const switchedView = state\.activeView !== "list"/);
  assert.match(source, /if \(switchedView\) \{\s*showWorkspaceView\("list"\)/);
  assert.match(source, /elements\.searchInput\?\.focus\(\)/);
});

test("搜索结果支持使用服务端 cursor 继续加载", async () => {
  const source = await readProjectFile("public/app.js");

  assert.match(source, /function buildSearchUrl\(\{ cursor \} = \{\}\)/);
  assert.match(source, /if \(cursor\) params\.set\("cursor", cursor\)/);
  assert.match(source, /state\.hasMore = data\.has_more/);
  assert.match(
    source,
    /isSearchActive\(\)\s*\? buildSearchUrl\(\{ cursor: state\.nextCursor \}\)/
  );
});

test("样式包含应用侧栏与详情元信息条", async () => {
  const css = await readProjectFile("public/styles.css");

  assert.match(css, /\.sidebar-view-tabs\b/);
  assert.match(css, /\.sidebar-left\b/);
  assert.match(css, /\.detail-tags\b/);
  assert.match(css, /\.props-panel\b/);
  assert.match(css, /\.session-list-shell\b/);
});

test("语言切换会重渲染动态内容而不是只更新静态文案", async () => {
  const source = await readProjectFile("public/app.js");

  assert.match(
    source,
    /function rerenderLocalizedContent\(\)[\s\S]*renderSessionList\(\)/
  );
  assert.match(
    source,
    /function rerenderLocalizedContent\(\)[\s\S]*renderDetailTags\(state\.currentDetail\.summary\)/
  );
  assert.match(
    source,
    /initializeControllers\(\{[\s\S]*onLanguageChanged: rerenderLocalizedContent/
  );
});

test("时间格式会跟随当前语言", async () => {
  const source = await readProjectFile("public/session-format.js");

  assert.match(source, /return getLang\(\) === "zh" \? "zh-CN" : "en";/);
  assert.match(source, /new Intl\.DateTimeFormat\(locale\(\),/);
});

test("session root 使用动态 i18n", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");

  assert.match(
    html,
    /id="session-root"[\s\S]*class="meta-value"[\s\S]*data-i18n="loading"/
  );
  assert.match(
    source,
    /function syncSessionRoot\(\)[\s\S]*session_roots[\s\S]*t\("loading"\)/
  );
});

test("详情 tabs 的 aria-label 使用已定义的 i18n key", async () => {
  const html = await readProjectFile("public/index.html");
  const dict = await readProjectFile("public/i18n.js");

  assert.match(
    html,
    /data-i18n="tabsAriaLabel"[\s\S]*data-i18n-attr="aria-label"/
  );
  assert.match(dict, /zh:[\s\S]*tabsAriaLabel: "详情视图切换"/);
  assert.match(dict, /en:[\s\S]*tabsAriaLabel: "Detail view tabs"/);
});

test("详情标签不会用 innerHTML 拼接会话字段", async () => {
  const source = await readProjectFile("public/app.js");

  assert.match(source, /function createTagIcon\(icon\)/);
  assert.doesNotMatch(source, /span\.innerHTML\s*=/);
});

test("Codex 归档会话开关会进入 URL 并触发重新加载", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");
  const dict = await readProjectFile("public/i18n.js");

  assert.match(html, /id="show-codex-archived-toggle"/);
  assert.match(html, /data-i18n="showCodexArchived"/);
  assert.match(dict, /showCodexArchived: "显示 Codex 归档会话"/);
  assert.match(source, /showCodexArchived: false/);
  assert.match(source, /params\.set\("show_codex_archived", "1"\)/);
  assert.match(
    source,
    /elements\.showCodexArchivedToggle\.addEventListener\("change", async \(\) => \{[^}]*await refreshWorkspace\(\["query", "stats", "facets"\]\)/
  );
});

test("归档查看入口明确跳转会话页并仅显示 Codex 归档来源", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");
  const dict = await readProjectFile("public/i18n.js");

  assert.match(html, /data-i18n="viewCodexArchived"[\s\S]*在会话页查看归档/);
  assert.match(dict, /viewCodexArchived: "在会话页查看归档"/);
  assert.match(
    source,
    /openCodexArchiveBtn[\s\S]*state\.showCodexArchived = true;[\s\S]*state\.filters\.source_kind = "codex_archived";[\s\S]*showWorkspaceView\("list"\)/
  );
});

test("隐藏会话开关会进入 URL 并触发重新加载", async () => {
  const html = await readProjectFile("public/index.html");
  const source = await readProjectFile("public/app.js");
  const dict = await readProjectFile("public/i18n.js");

  assert.match(html, /id="show-hidden-toggle"/);
  assert.match(html, /data-i18n="showHidden"/);
  assert.match(dict, /showHidden: "显示隐藏会话"/);
  assert.match(dict, /hiddenSubagent: "Subagent"/);
  assert.match(source, /showHidden: false/);
  assert.match(source, /params\.set\("show_hidden", "1"\)/);
  assert.match(source, /function hiddenReasonLabel\(session\)/);
  assert.match(source, /function visibilityLabel\(session\)/);
  assert.match(source, /value: visibilityLabel\(summary\)/);
  assert.match(source, /session-hidden-reason/);
  assert.match(
    source,
    /elements\.showHiddenToggle\.addEventListener\("change", async \(\) => \{[^}]*await refreshWorkspace\(\["query", "stats", "facets"\]\)/
  );
});

test("页面提供默认关闭且需显式选择来源的 Codex 可见性修复入口", async () => {
  const html = await readProjectFile("public/index.html");
  const app = await readProjectFile("public/app.js");

  assert.match(html, /data-sidebar-tab="tools"/);
  assert.match(html, /id="codex-migration-preview-btn"/);
  assert.match(html, /id="codex-migration-apply-btn"/);
  assert.match(html, /id="codex-migration-rollback-btn"/);
  assert.match(
    html,
    /id="codex-rollback-dashboard"[\s\S]*id="codex-migration-rollback-btn"/
  );
  assert.match(html, /id="codex-migration-diagnostics"/);
  assert.match(html, /id="codex-migration-card"[\s\S]*data-enabled="false"/);
  assert.match(html, /id="codex-maintenance-toggle"[\s\S]*role="switch"/);
  assert.match(html, /data-i18n="maintenanceBoundary"/);
  assert.match(html, /id="codex-archive-viewer-title"/);
  assert.match(html, /data-i18n="codexArchiveViewerDesc"/);
  assert.match(app, /bindTauriSessionEvents/);
});

test("设置对话框使用四个顶部分类并在来源页或有草稿时显示保存操作", async () => {
  const html = await readProjectFile("public/index.html");
  const css = await readProjectFile("public/styles.css");
  const settingsCss = await readProjectFile("public/styles/settings.css");
  const source = await readProjectFile("public/settings-view.js");

  assert.match(html, /id="settings-toggle"[\s\S]*aria-haspopup="dialog"/);
  assert.match(html, /<dialog\s+id="settings-dialog"/);
  assert.match(html, /id="settings-language-select"/);
  assert.match(html, /<option value="system" data-i18n="schemeSystem">/);
  assert.match(html, /id="settings-sources"/);
  assert.match(
    html,
    /id="settings-source-overview"[\s\S]*class="settings-source-overview hidden"/
  );
  assert.match(html, /id="settings-recovery"/);
  assert.match(html, /id="settings-copy-diagnostics"/);
  assert.match(html, /id="settings-clear-cache"/);
  assert.match(html, /id="settings-deletion-backup-path"/);
  assert.match(html, /id="settings-deletion-backup-count"/);
  assert.match(html, /id="settings-version"/);
  assert.match(html, /id="settings-check-update"/);
  assert.match(html, /class="settings-heading"/);
  assert.match(html, /class="settings-tabs"[\s\S]*role="tablist"/);
  assert.equal((html.match(/data-settings-tab=/g) || []).length, 4);
  assert.equal((html.match(/data-settings-panel=/g) || []).length, 4);
  assert.match(html, /data-settings-tab="about"/);
  assert.match(
    html,
    /data-settings-panel="general"[\s\S]*id="settings-language-select"[\s\S]*id="settings-keep-running"[\s\S]*id="settings-startup-updates"/
  );
  assert.match(
    html,
    /data-settings-panel="about"[\s\S]*id="settings-version"[\s\S]*id="settings-check-update"/
  );
  assert.doesNotMatch(html, /id="lang-toggle"/);
  assert.match(html, /class="settings-section-content"/);
  assert.match(html, /id="settings-save-btn"/);
  assert.match(html, /data-i18n="settingsSaveSources"/);
  assert.match(html, /id="settings-status"[\s\S]*aria-live="polite"/);
  assert.match(css, /\.settings-dialog\s*\{/);
  assert.match(css, /\.settings-dialog::backdrop/);
  assert.match(settingsCss, /\.settings-tab\.active/);
  assert.match(settingsCss, /\.settings-source-health/);
  assert.match(settingsCss, /\.settings-source-overview/);
  assert.match(settingsCss, /\.settings-diagnostics-footer/);
  assert.match(
    settingsCss,
    /\.settings-dialog\s*\{[\s\S]*width: min\(840px, calc\(100vw - 32px\)\);[\s\S]*height: min\(740px, 88dvh\)/
  );
  assert.match(
    settingsCss,
    /\.settings-theme-options\s*\{[^}]*grid-auto-rows: 1fr;/
  );
  assert.match(
    settingsCss,
    /\.settings-dialog\[open\]\s*\{[\s\S]*display: flex/
  );
  assert.match(
    settingsCss,
    /\.settings-body\s*\{[\s\S]*flex: 1;[\s\S]*min-height: 0;/
  );
  assert.match(
    settingsCss,
    /\.settings-dialog:not\(\[data-active-tab="sources"\]\):not\(\[data-dirty="true"\]\)[\s\S]*?\.settings-footer/
  );
  assert.match(source, /function activateTab\(name, focus = false\)/);
  assert.match(source, /\["ArrowLeft", "ArrowRight", "Home", "End"\]/);
  assert.match(source, /fetchJson\("\/api\/settings\/preferences"/);
  assert.match(
    source,
    /document\.documentElement\.classList\.add\("settings-modal-open"\)/
  );
  assert.match(source, /addEventListener\("close", unlockPageScroll\)/);
  assert.match(settingsCss, /html\.settings-modal-open[\s\S]*overflow: hidden/);
  assert.doesNotMatch(
    settingsCss,
    /@media \(max-width: 640px\)[\s\S]*\.settings-section\s*\{\s*display: block;/
  );
  assert.match(source, /async function copyDiagnostics\(\)/);
  assert.match(
    source,
    /settingsToggle\?\.addEventListener\("click", \(\) => open\(\)\)/
  );
  assert.match(source, /declared_roots: value\.declared_roots/);
  assert.doesNotMatch(source, /last_error: value\.last_error/);
  assert.doesNotMatch(source, /resolved: latestPayload\.resolved/);
});

test("设置视图通过专用接口读写配置并支持语言切换", async () => {
  const source = await readProjectFile("public/settings-view.js");
  const app = await readProjectFile("public/app.js");
  const i18n = await readProjectFile("public/i18n.js");
  const backend = await readProjectFile("src-tauri/src/backend.rs");

  assert.match(source, /fetchJson\("\/api\/settings"\)/);
  assert.match(source, /fetchJson\("\/api\/settings", \{\s*method: "POST"/);
  assert.match(source, /fetchJson\("\/api\/settings\/clear-cache"/);
  assert.match(source, /fetchJson\("\/api\/settings\/check-update"/);
  const checkForUpdates = source.match(
    /async function checkForUpdates\(\)[\s\S]*?\n {2}\}/
  )?.[0];
  assert.ok(checkForUpdates);
  assert.doesNotMatch(checkForUpdates, /dialog\(\)\?\.close\(\)/);
  assert.match(source, /fetchJson\("\/api\/settings\/preferences"/);
  assert.match(source, /error\.code === DESKTOP_RUNTIME_REQUIRED/);
  assert.match(source, /settingsDesktopPreview/);
  assert.match(
    backend,
    /\("POST", "\/api\/settings\/check-update"\)[\s\S]*updater::check_for_updates\(app\)/
  );
  assert.match(
    backend,
    /\("POST", "\/api\/settings\/preferences"\) => settings::preferences/
  );
  const settings = await readProjectFile("src-tauri/src/backend/settings.rs");
  assert.match(settings, /fn preferences[\s\S]*config::parse_preferences/);
  assert.match(source, /originKey[\s\S]*resolved\.origin/);
  assert.match(source, /t\(`settingsOrigin_\$\{source\.originKey\}`\)/);
  assert.match(source, /SOURCE_DESCRIPTORS as SOURCE_KINDS/);
  assert.match(source, /summarizeSourceSupport\(payload\)/);
  assert.match(source, /key === "opencode"[\s\S]*settingsOpenCodeReadFailed/);
  assert.match(source, /key === "zcode"[\s\S]*settingsZCodeReadFailed/);
  assert.match(i18n, /settingsSupportedAgents:/);
  assert.match(i18n, /settingsDetectedAgents:/);
  assert.match(i18n, /settingsSourceHealth_missing: "未检测到"/);
  assert.doesNotMatch(i18n, /settingsSourceDatabaseMissing:/);
  assert.match(i18n, /settingsOpenCodeReadFailed:/);
  assert.match(i18n, /settingsZCodeReadFailed:/);
  assert.match(
    app,
    /createSettingsController\(\{[\s\S]*onLanguageChanged[\s\S]*onSaved/
  );
  assert.match(
    app,
    /listen\("open-settings",[\s\S]*settingsController\.open\(\)/
  );
  assert.match(source, /if \(!target\.open\) target\.showModal\(\)/);
  for (const key of [
    "settingsSources",
    "settingsSave",
    "settingsSaved",
    "settingsOrigin_config",
    "settingsOrigin_env",
    "settingsOrigin_default",
    "settingsCacheCleared",
    "settingsCheckUpdate",
    "settingsKeepRunning",
    "settingsStartupUpdates",
    "settingsPreferencesSaved",
    "settingsAboutDescription",
    "settingsLicense",
  ]) {
    assert.match(i18n, new RegExp(`${key}: "`));
  }
});

test("关于页使用紧凑的居中应用信息布局", async () => {
  const html = await readProjectFile("public/index.html");
  const settingsCss = await readProjectFile("public/styles/settings.css");

  assert.match(
    html,
    /class="settings-about-name">AllSessions<[\s\S]*id="settings-version"[\s\S]*data-i18n="settingsAboutDescription"[\s\S]*id="settings-check-update"[\s\S]*class="settings-about-meta"/
  );
  assert.match(
    settingsCss,
    /\.settings-dialog\[data-active-tab="about"\] \.settings-body\s*\{[\s\S]*place-items: center;/
  );
  assert.match(
    settingsCss,
    /\.settings-about-summary\s*\{[\s\S]*flex-direction: column;[\s\S]*text-align: center;/
  );
  assert.doesNotMatch(
    settingsCss,
    /\.settings-about-summary\s*\{[^}]*border: 1px solid var\(--line\)/
  );
  assert.match(
    html,
    /id="settings-repository-link"[\s\S]*class="settings-about-repository"[\s\S]*href="https:\/\/github\.com\/yuluod\/AllSessions"[\s\S]*target="_blank"[\s\S]*rel="noopener noreferrer"/
  );
  assert.match(
    html,
    /id="settings-license-link"[\s\S]*class="settings-about-repository"[\s\S]*href="https:\/\/github\.com\/yuluod\/AllSessions\/blob\/main\/LICENSE"[\s\S]*target="_blank"[\s\S]*rel="noopener noreferrer"/
  );
  assert.match(html, /data-i18n="settingsLicense">Apache License 2\.0</);
  assert.doesNotMatch(html, /data-i18n="settingsDescription"/);
});

test("仓库链接在桌面端通过受限的系统浏览器能力打开", async () => {
  const app = await readProjectFile("public/app.js");
  const source = await readProjectFile("public/settings-view.js");
  const cargo = await readProjectFile("src-tauri/Cargo.toml");
  const runtime = await readProjectFile("src-tauri/src/lib.rs");
  const capability = await readProjectFile(
    "src-tauri/capabilities/default.json"
  );

  assert.match(app, /settingsRepositoryLink: document\.querySelector/);
  assert.match(app, /settingsLicenseLink: document\.querySelector/);
  assert.match(
    source,
    /import \{ openUrl \} from "@tauri-apps\/plugin-opener"/
  );
  assert.match(source, /await openUrl\(event\.currentTarget\.href\)/);
  assert.match(
    source,
    /settingsLicenseLink\?\.addEventListener\("click", openExternalLink\)/
  );
  assert.match(cargo, /tauri-plugin-opener = "2\.5"/);
  assert.match(runtime, /\.plugin\(tauri_plugin_opener::init\(\)\)/);
  assert.match(capability, /https:\/\/github\.com\/yuluod\/AllSessions/);
  assert.match(
    capability,
    /https:\/\/github\.com\/yuluod\/AllSessions\/blob\/main\/LICENSE/
  );
});

test("开发构建不会在启动时连接正式更新通道", async () => {
  const backend = await readProjectFile("src-tauri/src/backend.rs");

  assert.match(
    backend,
    /if !cfg!\(debug_assertions\) && state\.check_updates_on_startup\(\)\? \{[\s\S]*check_for_updates_silently/
  );
});

test("会话来源与存储使用紧凑的分组设置结构", async () => {
  const html = await readProjectFile("public/index.html");
  const settingsCss = await readProjectFile("public/styles/settings.css");

  assert.match(html, /class="settings-storage-card"/);
  assert.match(html, /class="settings-storage-actions"/);
  assert.match(settingsCss, /\.settings-source-card\s*\{/);
  assert.match(settingsCss, /\.settings-source-dialog\s*\{/);
  assert.match(
    settingsCss,
    /\.settings-source-actions\s*\{[\s\S]*justify-content: flex-end;/
  );
  assert.match(
    settingsCss,
    /\.settings-storage-card\s*\{[\s\S]*border: 1px solid var\(--line\);/
  );
});

test("设置将默认路径与新增目录分开，并通过显式操作停用来源", async () => {
  const source = await readProjectFile("public/settings-view.js");
  const i18n = await readProjectFile("public/i18n.js");
  const backend = await readProjectFile("src-tauri/src/backend.rs");

  assert.match(source, /custom === null/);
  assert.match(source, /payload\?\.inherited\?\.\[key\]\?\.roots/);
  assert.match(source, /protectedRoots\.has\(root\)/);
  assert.match(source, /protectedRoots\.size > 0 \|\| customRoots\.length > 1/);
  assert.match(source, /settingsDefaultRootsProtected/);
  assert.match(source, /settingsProtectedRootsRetained/);
  assert.match(source, /settingsProtectedRoot/);
  assert.match(source, /settingsCustomRootsHint/);
  assert.match(source, /settingsDisableSource/);
  assert.match(source, /settingsSourceDisabled/);
  assert.match(source, /draft\[key\] = \[\.\.\.resolved\.roots, ""\];/);
  assert.match(source, /draft\[key\] = \[\];/);
  assert.match(source, /draft\[key\] = \[""\];/);
  assert.doesNotMatch(source, /settingsCustomize/);
  assert.match(
    backend,
    /"inherited": crate::sessions::describe_inherited_sources\(\)/
  );
  assert.match(
    backend,
    /"protected": crate::sessions::describe_protected_sources\(&config\.sources\)/
  );
  for (const key of [
    "settingsDefaultRootsProtected",
    "settingsProtectedRootsRetained",
    "settingsProtectedRoot",
    "settingsCustomRootsHint",
    "settingsDisableSource",
    "settingsSourceDisabled",
    "settingsEnableSource",
    "settingsOrigin_disabled",
  ]) {
    assert.match(i18n, new RegExp(`${key}:`));
  }
});

test("新增来源路径同时支持手动输入和系统选择器", async () => {
  const source = await readProjectFile("public/settings-view.js");
  const i18n = await readProjectFile("public/i18n.js");
  const css = await readProjectFile("public/styles/settings.css");
  const capability = await readProjectFile(
    "src-tauri/capabilities/default.json"
  );

  assert.match(source, /open as openPathDialog/);
  assert.match(
    source,
    /openPathDialog\(\{[\s\S]*directory: !database,[\s\S]*multiple: false/
  );
  assert.match(source, /extensions: \["db", "sqlite", "sqlite3"\]/);
  assert.match(
    source,
    /settings-root-pick[\s\S]*chooseSourcePath\(key, input\.value\)[\s\S]*draft\[key\]\[index\] = selected/
  );
  assert.match(i18n, /settingsChooseRoot: "选择目录"/);
  assert.match(i18n, /settingsChooseDatabase: "选择数据库"/);
  assert.match(
    css,
    /\.settings-root-row\s*\{[\s\S]*grid-template-columns: minmax\(0, 1fr\) auto auto/
  );
  assert.match(capability, /"dialog:allow-open"/);
});

test("自定义目录和命名配置仅使用后端确认的恢复命令", async () => {
  const source = await readProjectFile("public/app/shared.js");
  const definition = source
    .match(/export function resumeCommandForSession\([^]*?\n\}/)[0]
    .replace("export ", "");
  const context = vm.createContext({ sourceKindValue: (s) => s.source_kind });
  const resume = vm.runInContext(`(${definition})`, context);
  for (const [kind, command] of [
    ["omp", "omp --profile work --session-dir '/tmp/demo' --resume s1"],
    ["pi", "pi --session '/tmp/a b/s1.jsonl'"],
    ["claude_code", "claude --resume '/tmp/a b/s1.jsonl'"],
    ["hermes", "HERMES_HOME='/tmp/demo' hermes -p work --resume s1"],
  ]) {
    const summary = { source_kind: kind, id: "s1", resume_supported: true };
    assert.equal(resume(summary), null);
    summary.resume_command = command;
    assert.equal(resume(summary), command);
    summary.resume_supported = false;
    assert.equal(resume(summary), null);
  }
});

test("压缩会话与 Gemini 聊天消息保留本地移除，整会话保留永久删除", async () => {
  const source = await readProjectFile("public/app/dialogs.js");
  const definition = source
    .match(/export function openDeleteDialog\([^]*?\n\}/)[0]
    .replace("export ", "");
  const createButton = () => ({
    classList: {
      add(name) {
        this.toggle(name, true);
      },
      remove(name) {
        this.toggle(name, false);
      },
      toggle(name, hidden) {
        this[name] = hidden;
      },
    },
    focus() {},
  });
  const elements = {
    deleteDialog: {},
    deleteDialogTitle: {},
    deleteDialogDescription: {},
    deleteDialogStatus: {},
    deleteDialogWarning: createButton(),
    deleteConfirmBtn: createButton(),
    deletePermanentBtn: createButton(),
    deleteSoftBtn: createButton(),
  };
  const summary = {
    _key: "codex:compressed",
    title: "压缩会话",
    message_permanent_delete_supported: false,
  };
  const context = vm.createContext({
    elements,
    pendingDeletion: null,
    state: { currentDetail: { summary } },
    sessionWorkspace: () => ({}),
    displaySessionTitle: (session) => session.title,
    isMessageRemoved: () => false,
    showDialogFromPopover: () => {},
    t: (key) => key,
  });
  vm.runInContext(definition, context);
  vm.runInContext('openDeleteDialog({ kind: "message" })', context);
  assert.equal(elements.deletePermanentBtn.classList.hidden, true);
  assert.equal(elements.deleteSoftBtn.classList.hidden, false);
  vm.runInContext('openDeleteDialog({ kind: "session" })', context);
  assert.equal(elements.deletePermanentBtn.classList.hidden, false);
  delete summary.message_permanent_delete_supported;
  vm.runInContext(
    'openDeleteDialog({ kind: "message", message: { _message_key: "chat", message_permanent_delete_supported: false } })',
    context
  );
  assert.equal(elements.deletePermanentBtn.classList.hidden, true);
  assert.equal(elements.deleteSoftBtn.classList.hidden, false);
  vm.runInContext('openDeleteDialog({ kind: "session" })', context);
  assert.equal(elements.deletePermanentBtn.classList.hidden, false);
  vm.runInContext('openDeleteDialog({ kind: "message" })', context);
  assert.equal(elements.deletePermanentBtn.classList.hidden, false);
});

test("会话和消息同时支持可恢复移除与二次确认的永久删除", async () => {
  const html = await readProjectFile("public/index.html");
  const app = await readProjectFile("public/app.js");
  const conversation = await readProjectFile("public/conversation-view.js");
  const i18n = await readProjectFile("public/i18n.js");
  const backend = await readProjectFile("src-tauri/src/backend.rs");
  // delete_session/delete_message 现位于 sessions 的删除子模块
  const sessions = await readProjectFile("src-tauri/src/sessions/mutation.rs");

  assert.match(html, /id="show-removed-toggle"/);
  assert.match(html, /id="session-delete-btn"/);
  assert.match(html, /<dialog\s+id="delete-dialog"/);
  assert.match(html, /id="delete-confirm-btn"/);
  assert.match(
    html,
    /id="delete-dialog-close"[\s\S]*data-i18n="cancel"[\s\S]*data-i18n-attr="aria-label"[\s\S]*<svg/
  );
  assert.match(app, new RegExp("/api/workspace/session"));
  assert.match(app, new RegExp("/api/workspace/message"));
  assert.match(app, new RegExp("/api/workspace/migrate-legacy"));
  assert.match(app, /localStorage\.removeItem\(REMOVED_SESSIONS_KEY\)/);
  assert.match(app, /localStorage\.removeItem\(REMOVED_MESSAGES_KEY\)/);
  assert.match(app, /showPermanentDeleteConfirmation/);
  assert.match(
    app,
    /deletePermanentBtn\.classList\.toggle\([\s\S]*source_read_only === true/
  );
  assert.match(app, /\/api\/sessions\/delete-message/);
  assert.match(app, /const result = await fetchJson\(url/);
  assert.match(app, /result\?\.backup\?\.path/);
  assert.match(app, /confirmed: true/);
  assert.match(conversation, /message\._message_key/);
  assert.match(conversation, /onRestoreMessage/);
  assert.match(backend, /\("POST", "\/api\/sessions\/delete"\)/);
  assert.match(backend, /\("POST", "\/api\/sessions\/delete-message"\)/);
  assert.match(backend, /永久删除需要显式确认/);
  assert.match(sessions, /pub fn delete_session/);
  assert.match(sessions, /pub fn delete_message/);
  assert.match(i18n, /cancel: "取消"/);
  assert.match(i18n, /cancel: "Cancel"/);
  assert.match(i18n, /sessionDeletedWithBackup:/);
  assert.match(i18n, /messageDeletedWithBackup:/);
});

test("个人工作台数据独立持久化并提供整理与可选脱敏导出", async () => {
  const html = await readProjectFile("public/index.html");
  const app = await readProjectFile("public/app.js");
  const backend = await readProjectFile("src-tauri/src/backend.rs");
  const workspace = await readProjectFile("src-tauri/src/workspace.rs");
  const capability = await readProjectFile(
    "src-tauri/capabilities/default.json"
  );

  for (const id of [
    "workspace-tag-filter",
    "favorite-only-toggle",
    "bulk-toolbar",
    "bulk-limit-hint",
    "bulk-redact-toggle",
    "session-favorite-btn",
    "session-tags-input",
    "session-note-input",
    "export-redact-toggle",
    "reveal-source-btn",
    "settings-workspace-path",
  ]) {
    assert.match(html, new RegExp(`id="${id}"`));
  }
  assert.match(
    html,
    /id="session-count"[\s\S]*?id="favorite-only-toggle"[\s\S]*?id="bulk-select-toggle"/
  );
  assert.doesNotMatch(html, /session-list-hint/);
  assert.match(app, /exportSessionCollection/);
  assert.match(
    html,
    /id="active-filter-bar"[\s\S]*id="bulk-toolbar"[\s\S]*id="search-results-toolbar"[\s\S]*class="session-list-header hidden"[\s\S]*<div\s+id="session-list"/
  );
  assert.doesNotMatch(html, /id="list-sort-label"/);
  assert.match(
    app,
    /querySelector\("#search-results-toolbar"\)[\s\S]*?classList\.toggle\(\s*"hidden",\s*!isSearchActive\(\) && !hasSearchOptions\(\)/
  );
  assert.match(
    html,
    /id="bulk-export-btn"[\s\S]*data-i18n="export"[\s\S]*id="clear-selection-btn"[\s\S]*data-i18n="cancel"/
  );
  assert.match(app, /const MAX_BULK_EXPORT_SESSIONS = 20/);
  assert.match(app, /mapWithConcurrency\(\s*keys,\s*BULK_EXPORT_CONCURRENCY/);
  assert.match(app, /redact: elements\.exportRedactToggle/);
  assert.match(app, /revealItemInDir/);
  assert.match(backend, /\("GET", "\/api\/workspace"\)/);
  assert.match(backend, /workspace_storage/);
  assert.match(workspace, /create table if not exists session_workspace/);
  assert.match(workspace, /create table if not exists saved_filters/);
  assert.match(capability, /opener:allow-reveal-item-in-dir/);
});

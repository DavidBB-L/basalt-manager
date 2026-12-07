/* ==========================================================================
   Basalt Manager — 前端逻辑（原生 JS，无框架）
   所有后端交互走 Tauri invoke / event，绝不直接 fetch basalt HTTP 接口。
   ========================================================================== */
"use strict";

/* --------------------------------------------------------------------------
 * 0. Tauri 基础封装
 * ------------------------------------------------------------------------ */

const tauri = window.__TAURI__;

/** 统一的 invoke 封装：失败时抛错并弹 toast */
async function invoke(cmd, args) {
  try {
    return await tauri.core.invoke(cmd, args || {});
  } catch (err) {
    const msg = typeof err === "string" ? err : (err && err.message) || String(err);
    showToast(`操作失败：${cmd} — ${msg}`, false);
    throw err;
  }
}

const $ = (id) => document.getElementById(id);

/* --------------------------------------------------------------------------
 * 1. 全局 Toast 提示
 * ------------------------------------------------------------------------ */

let toastTimer = null;

function showToast(text, ok = true) {
  const el = $("toast");
  el.textContent = text;
  el.classList.toggle("ok", ok);
  el.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { el.hidden = true; }, ok ? 2500 : 5000);
}

/* --------------------------------------------------------------------------
 * 2. 格式化助手
 * ------------------------------------------------------------------------ */

/** 262144 → "262K"；≥1M → "1.8M"（按十进制 K/M 换算） */
function fmtTokens(n) {
  if (n == null || isNaN(n)) return "—";
  if (n >= 1000000) {
    const m = n / 1000000;
    return (m >= 10 ? Math.round(m) : Math.round(m * 10) / 10) + "M";
  }
  return Math.round(n / 1000) + "K";
}

/** 秒 → "N小时N分"（不足 1 小时只显示分） */
function fmtUptime(s) {
  if (s == null || isNaN(s) || s < 0) return "—";
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  if (h > 0) return `${h}小时${m}分`;
  if (m > 0) return `${m}分`;
  return `${Math.floor(s)}秒`;
}

/**
 * HTML 转义。
 *
 * 模型 id 来自服务端（可能含引号、尖括号），直接拼进 innerHTML 会破坏结构
 * 甚至造成注入。所有来自外部字符串的地方都必须过一遍这里。
 */
function escapeHtml(s) {
  if (s == null) return "";
  return String(s)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

/** 数字保留一位小数 */
function fmt1(n) {
  if (n == null || isNaN(n)) return "—";
  return (Math.round(n * 10) / 10).toFixed(1);
}

/** 百分比条级别：<75 普通，75-90 琥珀，>90 红 */
function meterLevel(pct) {
  if (pct > 90) return "crit";
  if (pct >= 75) return "high";
  return "";
}

/* --------------------------------------------------------------------------
 * 3. 状态渲染（status-tick 事件驱动）
 * ------------------------------------------------------------------------ */

let lastSnapshot = null;   // 最近一次 StatusSnapshot
let lastTickAt = 0;        // 最近一次收到事件的时间戳

/** 根据快照更新整个状态面板 */
/**
 * 服务不可达时把所有实时指标清成占位符。
 *
 * 为什么必须清：这些数字是"最后一秒的快照"。服务停了它们就全是假数据 ——
 * 用户看到显存还占着 26 GB，会以为进程没退干净、显存没释放，
 * 而实际上进程早没了、显存也早就还回去了。留着旧值比显示横杠更误导人。
 */
function clearMetrics() {
  lastSnapshot = null;

  $("modelName").textContent = "—";
  $("engineVer").textContent = "引擎 —";
  $("uptimeText").textContent = "运行时长 —";

  $("statePill").dataset.state = "stopped";
  $("statePill").textContent = "已停止";
  $("brandDot").dataset.state = "stopped";
  $("loadProgress").hidden = true;

  $("gpuMemUsed").textContent = "—";
  $("gpuMemTotal").textContent = "—";
  $("gpuMemBar").style.width = "0%";
  if ($("gpuMemBar").dataset) $("gpuMemBar").dataset.level = "low";
  $("gpuName").textContent = "—";
  $("gpuUtil").textContent = "—";
  $("gpuTemp").textContent = "—";
  $("gpuPower").textContent = "—";

  $("ramUsed").textContent = "—";
  $("ramTotal").textContent = "—";
  $("ramBar").style.width = "0%";
  if ($("ramBar").dataset) $("ramBar").dataset.level = "low";
  $("ramPct").textContent = "—";

  $("ctxNative").textContent = "—";
  $("ctxDetail").textContent = "—";

  $("concRunning").textContent = "—";
  $("concServing").textContent = "—";
  $("concQueued").textContent = "排队 —";

  $("reqTotal").textContent = "—";
  $("reqInFlight").textContent = "在途 —";
  $("tokSpeed").textContent = "—";
  $("speedDetail").textContent = "—";
  $("tokSpeed").parentElement.dataset.fresh = "0";
  $("cacheHit").textContent = "—";
  $("cacheDetail").textContent = "—";
  $("ttftMs").textContent = "—";
  $("ttftMs").nextElementSibling.textContent = " ms";
  $("ttftDetail").textContent = "—";
}

/**
 * 渲染生成速度。
 *
 * 数据源：/v1/status 的 last_timings（最后一次请求的实测耗时分解）
 *   predicted_per_second  生成速度 tok/s
 *   prompt_per_second     预处理速度 tok/s
 *   draft_n/draft_n_accepted  投机解码的提出/命中数
 *   at                    完成时间戳
 *
 * 为什么不用 /slots 的 tok_s 做实时值：那需要额外拉 64 个 slot（25 KB），
 * 每 2 秒一次纯属浪费。当前请求在跑时用 in_flight 提示，速度值仍是上次实测，
 * 但标出时间戳不会误导人。
 */
function renderSpeed(snap, act) {
  const el = $("tokSpeed"), detail = $("speedDetail");
  const lt = snap.last_timings || {};
  const tps = lt.predicted_per_second;
  const inFlight = act && act.in_flight > 0;

  if (tps == null || !(tps > 0)) {
    el.textContent = "—";
    detail.textContent = snap.loaded ? (inFlight ? "生成中…" : "尚无请求") : "—";
    el.parentElement.dataset.fresh = "0";
    return;
  }

  el.textContent = tps >= 100 ? Math.round(tps) : (Math.round(tps * 10) / 10);

  const bits = [];
  if (lt.prompt_per_second) bits.push(`预处理 ${fmtTokens(lt.prompt_per_second)}/s`);
  if (lt.draft_n > 0) {
    const hitRate = Math.round((lt.draft_n_accepted / lt.draft_n) * 100);
    bits.push(`投机命中 ${hitRate}%`);
  }

  const ageS = lt.at ? Math.round(Date.now() / 1000 - lt.at) : null;
  if (inFlight) {
    bits.unshift("生成中");
  } else if (ageS != null) {
    if (ageS < 5) bits.push("刚刚");
    else if (ageS < 60) bits.push(`${ageS} 秒前`);
    else if (ageS < 3600) bits.push(`${Math.round(ageS / 60)} 分钟前`);
    else bits.push(`${Math.round(ageS / 3600)} 小时前`);
  }

  detail.textContent = bits.join(" · ");
  el.parentElement.dataset.fresh = inFlight || (ageS != null && ageS < 10) ? "1" : "0";
}

/**
 * 上下文缓存 + 首字延迟。
 *
 * cache_n      本次请求有多少 prompt token 直接命中缓存（不用重算）
 * prompt_ms    预处理耗时（ms），也就是首个 token 出来前的等待时间
 * prompt_per_token_ms  单个 prompt token 的平均处理耗时
 *
 * 这两项比"总请求数"更能说明服务状态：缓存命中率高说明多轮对话复用得好，
 * 首字延迟高说明上下文太长或 GPU 正忙。
 */
function renderCacheAndTtft(snap) {
  const lt = snap.last_timings || {};

  // --- 上下文缓存 ---
  const cacheEl = $("cacheHit"), cacheDetail = $("cacheDetail");
  if (lt.cache_n != null && lt.cache_n > 0) {
    cacheEl.textContent = fmtTokens(lt.cache_n);
    const promptN = lt.prompt_n;
    if (promptN != null && promptN > 0) {
      // 缓存命中占比：复用的 token / (复用 + 新算)
      const total = lt.cache_n + promptN;
      const pct = Math.round((lt.cache_n / total) * 100);
      cacheDetail.textContent = `命中 ${pct}% · 新算 ${fmtTokens(promptN)}`;
    } else {
      cacheDetail.textContent = "全部复用";
    }
  } else {
    cacheEl.textContent = "—";
    cacheDetail.textContent = snap.loaded ? "无缓存命中" : "—";
  }

  // --- 首字延迟 ---
  const ttftEl = $("ttftMs"), ttftDetail = $("ttftDetail");
  if (lt.prompt_ms != null) {
    ttftEl.textContent = lt.prompt_ms >= 1000
      ? (Math.round(lt.prompt_ms / 100) / 10).toFixed(1)
      : Math.round(lt.prompt_ms);
    if (lt.prompt_ms >= 1000) {
      // 超过 1 秒改用秒为单位，避免出现 "2384 ms" 这种难读的数字
      ttftEl.nextElementSibling.textContent = " s";
    } else {
      ttftEl.nextElementSibling.textContent = " ms";
    }
    const perTok = lt.prompt_per_token_ms;
    ttftDetail.textContent = perTok != null ? `每 token ${fmt1(perTok)} ms` : "—";
  } else {
    ttftEl.textContent = "—";
    ttftEl.nextElementSibling.textContent = " ms";
    ttftDetail.textContent = snap.loaded ? "尚无请求" : "—";
  }
}

function renderStatus(snap) {
  if (!snap) { clearMetrics(); return; }
  lastSnapshot = snap;

  // --- 大状态卡 ---
  $("modelName").textContent = snap.model || "（无模型）";
  $("engineVer").textContent = `引擎 ${snap.engine || "?"}`;
  $("uptimeText").textContent = `运行时长 ${fmtUptime(snap.uptime_s)}`;

  // 状态判定：加载中 > 已加载(运行中) > 已停止
  let state = "stopped", label = "已停止";
  if (snap.loading) { state = "loading"; label = "加载中"; }
  else if (snap.loaded) { state = "running"; label = "运行中"; }

  const pill = $("statePill");
  pill.dataset.state = state;
  pill.textContent = label;
  $("brandDot").dataset.state = state;

  // 加载进度条
  const prog = $("loadProgress");
  if (snap.loading) {
    prog.hidden = false;
    const pct = snap.percent != null ? Math.max(0, Math.min(100, snap.percent)) : 0;
    $("loadBarFill").style.width = pct + "%";
    $("loadPct").textContent = snap.percent != null ? Math.round(pct) + "%" : "…";
  } else {
    prog.hidden = true;
  }

  // --- GPU 显存 ---
  const gpu = (snap.machine && snap.machine.gpu) || {};
  const used = gpu.used_mib, total = gpu.total_mib;
  $("gpuMemUsed").textContent = used != null ? Math.round(used) : "—";
  $("gpuMemTotal").textContent = total != null ? Math.round(total) : "—";
  const memPct = used != null && total ? (used / total) * 100 : 0;
  const memBar = $("gpuMemBar");
  memBar.style.width = Math.min(100, memPct) + "%";
  memBar.dataset.level = meterLevel(memPct);
  $("gpuName").textContent = gpu.name || "—";

  // --- GPU 利用率 / 温度 / 功耗 ---
  $("gpuUtil").textContent = gpu.util_pct != null ? gpu.util_pct : "—";
  $("gpuTemp").textContent = gpu.temp_c != null ? gpu.temp_c : "—";
  $("gpuPower").textContent = gpu.power_w != null ? fmt1(gpu.power_w) : "—";

  // --- 系统内存 ---
  const ram = (snap.machine && snap.machine.ram) || {};
  $("ramUsed").textContent = ram.used_gib != null ? fmt1(ram.used_gib) : "—";
  $("ramTotal").textContent = ram.total_gib != null ? fmt1(ram.total_gib) : "—";
  const ramPct = ram.used_gib != null && ram.total_gib ? (ram.used_gib / ram.total_gib) * 100 : 0;
  const ramBar = $("ramBar");
  ramBar.style.width = Math.min(100, ramPct) + "%";
  ramBar.dataset.level = meterLevel(ramPct);
  $("ramPct").textContent = `${Math.round(ramPct)}% 已用`;

  // --- 上下文 ---
  const ctx = snap.context || {};
  $("ctxNative").textContent = fmtTokens(ctx.native);
  $("ctxDetail").textContent = ctx.max_positions != null
    ? `位置上限 ${fmtTokens(ctx.max_positions)}`
    : "—";

  // --- 并发槽位 ---
  const cc = snap.concurrency || {};
  $("concRunning").textContent = cc.running != null ? cc.running : "—";
  $("concServing").textContent = cc.serving != null ? cc.serving : "—";
  $("concQueued").textContent = `排队 ${cc.queued != null ? cc.queued : 0}`;

  // --- 请求活动 ---
  const act = snap.activity || {};
  $("reqTotal").textContent = act.requests != null ? act.requests : "—";
  $("reqInFlight").textContent = `在途 ${act.in_flight != null ? act.in_flight : 0}`;

  // --- 生成速度（实测值，来自最后一次完成的请求）---
  // last_timings 只在请求结束时写入，所以它不是"正在跳动的数字"，
  // 而是"最近一次推理的真实速度"。用 at 时间戳标出新鲜度，避免用户误读成当前值。
  renderSpeed(snap, act);
  renderCacheAndTtft(snap);
}

/* --------------------------------------------------------------------------
 * 4. 连接监测：3 秒没收到 status-tick 显示「连接中…」
 * ------------------------------------------------------------------------ */

setInterval(() => {
  const stale = !lastTickAt || (Date.now() - lastTickAt > 3000);
  $("connBadge").hidden = !stale;
}, 1000);

/* --------------------------------------------------------------------------
 * 5. 日志区（最多保留 200 行）
 * ------------------------------------------------------------------------ */

const LOG_MAX = 200;
const logBox = $("logBox");

function appendLog(line, level) {
  // 空状态占位
  const empty = logBox.querySelector(".empty");
  if (empty) empty.remove();

  const nearBottom = logBox.scrollTop + logBox.clientHeight >= logBox.scrollHeight - 30;

  const div = document.createElement("div");
  div.className = "line";
  // warn / error 单独标记，CSS 里给不同颜色，方便一眼扫到问题
  if (level === "warn") div.dataset.lvl = "warn";
  else if (level === "error" || level === "err") div.dataset.lvl = "error";
  div.textContent = line;
  logBox.appendChild(div);

  // 超出上限裁掉最旧的
  while (logBox.childElementCount > LOG_MAX) logBox.removeChild(logBox.firstElementChild);

  if (nearBottom) logBox.scrollTop = logBox.scrollHeight;
}

function showLogEmpty() {
  logBox.innerHTML = '<div class="empty">暂无日志</div>';
}
showLogEmpty();

$("btnClearLog").addEventListener("click", showLogEmpty);

/* --------------------------------------------------------------------------
 * 6. 事件监听（status-tick / service-state / log-line）
 * ------------------------------------------------------------------------ */

tauri.event.listen("status-tick", (ev) => {
  lastTickAt = Date.now();
  renderStatus(ev.payload);
});

tauri.event.listen("service-state", (ev) => {
  const p = ev.payload || {};
  // 服务状态变化时立即刷新胶囊与品牌点，不等下一个 tick
  const state = p.loading ? "loading" : (p.running ? "running" : "stopped");
  const label = p.loading ? "加载中" : (p.running ? "运行中" : "已停止");
  $("statePill").dataset.state = state;
  $("statePill").textContent = label;
  $("brandDot").dataset.state = state;
  if (p.loading) {
    $("loadProgress").hidden = false;
    const pct = p.percent != null ? Math.max(0, Math.min(100, p.percent)) : 0;
    $("loadBarFill").style.width = pct + "%";
    $("loadPct").textContent = p.percent != null ? Math.round(pct) + "%" : "…";
  }
});

tauri.event.listen("log-line", (ev) => {
  appendLog(String(ev.payload ?? ""));
});

// 服务端日志批量推送（后端轮询 /api/logs 的增量）。
//
// 和 log-line 的区别：log-line 只对本程序拉起的子进程有效（读 stdout），
// 手动 start_basalt.bat 起的服务一条都收不到。log-batch 走 HTTP，谁启动的都能看。
// reset=true 表示这是一次性初始快照，先清空再灌，避免和上次的内容叠在一起。
tauri.event.listen("log-batch", (ev) => {
  const p = ev.payload || {};
  const lines = Array.isArray(p.lines) ? p.lines : [];
  if (p.reset) logBox.innerHTML = "";
  for (const l of lines) {
    const ts = l.t
      ? new Date(l.t * 1000).toLocaleTimeString("zh-CN", { hour12: false })
      : "";
    const src = l.src ? String(l.src).toUpperCase() : "";
    const prefix = [ts, src ? `[${src}]` : ""].filter(Boolean).join(" ");
    appendLog(prefix ? `${prefix} ${l.msg || ""}` : (l.msg || ""), l.lvl);
  }
});

/* --------------------------------------------------------------------------
 * 7. 操作按钮
 * ------------------------------------------------------------------------ */

async function runAction(btn, fn, okText) {
  btn.disabled = true;
  try {
    await fn();
    if (okText) showToast(okText, true);
  } finally {
    btn.disabled = false;
  }
}

$("btnStart").addEventListener("click", (e) =>
  runAction(e.currentTarget, () => invoke("start_service"), "启动指令已发出"));
$("btnStop").addEventListener("click", (e) =>
  runAction(e.currentTarget, () => invoke("stop_service"), "停止指令已发出"));
$("btnRestart").addEventListener("click", (e) =>
  runAction(e.currentTarget, () => invoke("restart_service"), "重启指令已发出"));
$("btnLoad").addEventListener("click", (e) =>
  runAction(e.currentTarget, () => invoke("load_model"), "加载模型指令已发出"));
$("btnUnload").addEventListener("click", (e) =>
  runAction(e.currentTarget, () => invoke("unload_model"), "卸载模型指令已发出"));
$("btnWebUI").addEventListener("click", () => invoke("open_web_ui").catch(() => {}));
$("btnMonitor").addEventListener("click", () => invoke("open_monitor").catch(() => {}));

/* --------------------------------------------------------------------------
 * 8. 视图切换（状态 / 设置）
 * ------------------------------------------------------------------------ */

const tabButtons = document.querySelectorAll(".tab");

function switchView(name) {
  for (const btn of tabButtons) {
    const active = btn.dataset.view === name;
    btn.setAttribute("aria-selected", String(active));
  }
  $("viewStatus").hidden = name !== "status";
  $("viewSettings").hidden = name !== "settings";
  if (name === "settings") {
    loadConfig();
    loadAppSettings();
  }
}

for (const btn of tabButtons) {
  btn.addEventListener("click", () => switchView(btn.dataset.view));
}

/* --------------------------------------------------------------------------
 * 9. 设置面板：加载 / 校验 / 保存
 * ------------------------------------------------------------------------ */

/* 字段定义：元素 id → 校验规则（min/max），null 表示不校验范围 */
const FIELDS = {
  fCtx:    { min: 8192,  max: 1048576, label: "上下文长度" },
  // max-running 留空 = 交给 basalt 自动推导（不写这个字段），所以是可选项
  fSlots:  { min: 1,     max: 64,      label: "并发槽位", optional: true },
  fVram:   { min: 256,   max: 4096,    label: "显存预留" },
  fPort:   { min: 1024,  max: 65535,   label: "端口" },
};

let loadedConfig = null;   // get_config() 返回的原始对象（保留其结构用于回写）

/** 在对象树里递归查找键（basalt_config.json 是嵌套结构，也兼容扁平结构） */
function findKeyPath(obj, key) {
  if (obj == null || typeof obj !== "object") return null;
  if (Object.prototype.hasOwnProperty.call(obj, key)) return [key];
  for (const k of Object.keys(obj)) {
    const sub = findKeyPath(obj[k], key);
    if (sub) return [k, ...sub];
  }
  return null;
}

/** 按路径写值；路径上的中间节点不存在时自动补对象 */
function setAtPath(obj, path, value) {
  let cur = obj;
  for (let i = 0; i < path.length - 1; i++) {
    if (cur[path[i]] == null || typeof cur[path[i]] !== "object") cur[path[i]] = {};
    cur = cur[path[i]];
  }
  cur[path[path.length - 1]] = value;
}

/** 从加载的配置中读某个键的值（找不到返回 undefined） */
function readConfigValue(cfg, key) {
  if (!cfg) return undefined;
  const path = findKeyPath(cfg, key);
  if (!path) return undefined;
  let cur = cfg;
  for (const p of path) cur = cur[p];
  return cur;
}

/** 用 get_config() 的结果填充表单 */
function fillForm(cfg) {
  const get = (key, fallback) => {
    const v = readConfigValue(cfg, key);
    return v !== undefined ? v : fallback;
  };

  $("fCtx").value     = get("max-context", 262144);
  $("fKv").value      = get("kv", "int8");
  // 原文件没写 max-running 时留空，表示"自动"。绝不能兜底成 64 ——
  // 那样一保存就会凭空往用户配置里塞一个 max-running 字段，改变语义。
  const slotsRaw = readConfigValue(cfg, "max-running");
  $("fSlots").value   = (slotsRaw === undefined || slotsRaw === null) ? "" : slotsRaw;
  $("fVram").value    = get("vram-reserve-mib", 1500);
  $("fExperts").checked = Boolean(get("resident-experts", true));
  $("fHost").value    = get("host", "0.0.0.0");
  $("fPort").value    = get("port", 8081);

  clearErrors();
}

/**
 * 加载应用自身的设置（basalt 装在哪）。
 *
 * 和下面的 loadConfig 是两件事：
 *   - 这里读的是 settings.json（本程序自己的配置）
 *   - loadConfig 读的是 basalt_config.json（basalt 服务的参数）
 * 分开管理是因为前者决定"能不能启动"，后者决定"启动成什么样"。
 */
async function loadAppSettings() {
  const hint = $("basaltDetectHint");
  try {
    const info = await tauri.core.invoke("get_settings");
    $("fBasaltHome").value = info.basalt_home || "";
    $("fBasaltExe").value = info.basalt_exe || "";
    if (hint) {
      hint.textContent = info.detected
        ? `已找到：${info.basalt_exe}`
        : "未检测到 basalt，请在上方填写安装目录";
      hint.dataset.state = info.detected ? "ok" : "warn";
    }
  } catch (err) {
    if (hint) {
      hint.textContent = "读取安装位置失败";
      hint.dataset.state = "warn";
    }
  }
}

/** 加载配置（切到设置页时调用） */
async function loadConfig() {
  try {
    loadedConfig = await tauri.core.invoke("get_config");
    fillForm(loadedConfig);
    hideSaveMsg();
  } catch (err) {
    const msg = typeof err === "string" ? err : (err && err.message) || String(err);
    showToast(`读取配置失败：${msg}`, false);
  }
}

/* --- 校验 --- */

function setFieldError(id, text) {
  const input = $(id);
  const errEl = document.querySelector(`[data-err="${id}"]`);
  if (text) {
    input.classList.add("invalid");
    if (errEl) errEl.textContent = text;
  } else {
    input.classList.remove("invalid");
    if (errEl) errEl.textContent = "";
  }
}

function clearErrors() {
  for (const id of Object.keys(FIELDS)) setFieldError(id, "");
  setFieldError("fHost", "");
}

/** 校验整个表单，返回是否全部通过 */
function validateForm() {
  clearErrors();
  let ok = true;

  for (const [id, rule] of Object.entries(FIELDS)) {
    const raw = String($(id).value).trim();
    const num = Number(raw);
    // 可选字段留空 = 用服务端自动值，是合法状态，不能报错
    if (raw === "" && rule.optional) continue;
    if (raw === "" || !Number.isFinite(num) || !Number.isInteger(num)) {
      setFieldError(id, `${rule.label}必须是整数`);
      ok = false;
    } else if (num < rule.min || num > rule.max) {
      setFieldError(id, `${rule.label}须在 ${rule.min} ~ ${rule.max} 之间`);
      ok = false;
    }
  }

  const host = $("fHost").value.trim();
  if (host === "") {
    setFieldError("fHost", "监听地址不能为空");
    ok = false;
  }

  return ok;
}

/* 输入时即时清除该字段的错误 */
for (const id of [...Object.keys(FIELDS), "fHost"]) {
  $(id).addEventListener("input", () => setFieldError(id, ""));
}

/* --- 上下文快捷按钮 --- */
for (const btn of document.querySelectorAll("[data-ctx]")) {
  btn.addEventListener("click", () => {
    $("fCtx").value = btn.dataset.ctx;
    setFieldError("fCtx", "");
  });
}

/* --- 保存提示条 --- */

function hideSaveMsg() {
  $("saveMsg").hidden = true;
  $("saveMsgText").textContent = "";
  $("btnRestartNow").hidden = true;
  $("saveMsg").classList.remove("ok", "err");
}

function showSaveMsg(text, cls, withRestart) {
  $("saveMsg").hidden = false;
  $("saveMsgText").textContent = text;
  $("saveMsg").classList.remove("ok", "err");
  if (cls) $("saveMsg").classList.add(cls);
  $("btnRestartNow").hidden = !withRestart;
}

/* --- 保存流程：校验 → save_config → 提示重启 --- */

$("settingsForm").addEventListener("submit", async (e) => {
  e.preventDefault();
  hideSaveMsg();

  if (!validateForm()) {
    showSaveMsg("请修正表单中的错误", "err", false);
    return;
  }

  // 以加载到的原始配置为底，只改动对应键，保留其余结构
  const cfg = loadedConfig ? JSON.parse(JSON.stringify(loadedConfig)) : {};

  const apply = (key, value, fallbackPath) => {
    const path = findKeyPath(cfg, key) || fallbackPath;
    setAtPath(cfg, path, value);
  };

  apply("max-context", Number($("fCtx").value), ["models", 0, "max-context"]);
  apply("kv", $("fKv").value, ["models", 0, "kv"]);
  // 留空 → 不写这个字段；原本有值的话还要删掉，用户才能真的"取消限制"
  const slotsStr = $("fSlots").value.trim();
  if (slotsStr !== "") {
    apply("max-running", Number(slotsStr), ["models", 0, "max-running"]);
  } else {
    const sp = findKeyPath(cfg, "max-running");
    if (sp && sp.length) {
      const parent = sp.slice(0, -1).reduce((o, k) => (o == null ? o : o[k]), cfg);
      if (parent && typeof parent === "object") delete parent[sp[sp.length - 1]];
    }
  }
  apply("vram-reserve-mib", Number($("fVram").value), ["engine", "vram-reserve-mib"]);
  apply("resident-experts", $("fExperts").checked, ["engine", "resident-experts"]);
  apply("host", $("fHost").value.trim(), ["server", "host"]);
  apply("port", Number($("fPort").value), ["server", "port"]);

  const btn = $("btnSave");
  btn.disabled = true;
  try {
    await tauri.core.invoke("save_config", { cfg });
    showSaveMsg("配置已保存，需重启服务生效", "ok", true);
    showToast("配置已保存", true);
  } catch (err) {
    const msg = typeof err === "string" ? err : (err && err.message) || String(err);
    showSaveMsg(`保存失败：${msg}`, "err", false);
  } finally {
    btn.disabled = false;
  }
});

/* --------------------------------------------------------------------------
 * 模型切换
 *
 * basalt 的 /models/load 不支持"直接替换"：必须先把当前加载的卸掉，
 * 再加载目标。中间这段时间服务不可用（加载 30GB 模型要 20~50 秒），
 * 所以一定要二次确认，不能点一下就直接干掉用户正在跑的推理。
 * ------------------------------------------------------------------------ */

let modelCache = [];

/** 打开弹窗并拉取模型列表 */
async function openModelModal() {
  $("modelModal").hidden = false;
  $("modelList").innerHTML = '<div class="modal-empty">读取中…</div>';

  try {
    const models = await tauri.core.invoke("list_models");
    modelCache = Array.isArray(models) ? models : [];
    renderModelList();
  } catch (err) {
    const msg = typeof err === "string" ? err : (err && err.message) || String(err);
    $("modelList").innerHTML = `<div class="modal-empty">读取失败：${escapeHtml(msg)}</div>`;
  }
}

function closeModelModal() {
  $("modelModal").hidden = true;
}

/** 渲染模型选择列表 */
function renderModelList() {
  const box = $("modelList");

  if (!modelCache.length) {
    box.innerHTML = '<div class="modal-empty">配置里没有模型。<br>请先编辑 basalt_config.json 的 models 数组。</div>';
    return;
  }

  const current = (lastSnapshot && lastSnapshot.model) || "";
  box.innerHTML = modelCache
    .map((m) => {
      const stateVal = (m.status && m.status.value) || "unloaded";
      const loaded = stateVal === "loaded";
      const isCurrent = m.id === current || loaded;
      const ctx = m.meta && m.meta.n_ctx ? `上下文 ${fmtTokens(m.meta.n_ctx)}` : "";
      const sleepTag = m.asleep ? " · 睡眠中" : "";
      return `
        <label class="model-item" data-active="${isCurrent ? "1" : "0"}">
          <input type="radio" name="modelPick" value="${escapeHtml(m.id)}" ${isCurrent ? "checked" : ""} />
          <span class="model-item-main">
            <span class="model-item-name">${escapeHtml(m.id)}</span>
            <span class="model-item-meta">${escapeHtml(ctx)}${sleepTag}</span>
          </span>
          <span class="model-item-state" data-s="${loaded ? "loaded" : "idle"}">${loaded ? "已加载" : "未加载"}</span>
        </label>`;
    })
    .join("");
}

/** 执行切换 */
async function doSwitchModel() {
  const picked = document.querySelector('input[name="modelPick"]:checked');
  if (!picked) {
    showToast("请先选择一个模型", false);
    return;
  }
  const target = picked.value;
  const current = (lastSnapshot && lastSnapshot.model) || "";

  if (target === current) {
    showToast("该模型已经在运行", false);
    return;
  }

  const ready = confirm(
    `切换到「${target}」？\n\n` +
    `会先卸载当前模型，正在进行的推理请求会被中断。\n` +
    `加载 30GB 级模型通常需要 20~50 秒，期间服务不可用。`
  );
  if (!ready) return;

  const btn = $("btnModelConfirm");
  btn.disabled = true;
  btn.textContent = "切换中…";

  try {
    const note = await tauri.core.invoke("switch_model", { target });
    showToast(note || `已切换到 ${target}`, true);
    closeModelModal();
  } catch (err) {
    const msg = typeof err === "string" ? err : (err && err.message) || String(err);
    showToast(`切换失败：${msg}`, false);
  } finally {
    btn.disabled = false;
    btn.textContent = "切换";
  }
}

/* --- 模型弹窗事件绑定 ---
 * 每个绑定单独判空。曾经踩过的坑：弹窗 DOM 排在 <script> 之后就绪顺序不对，
 * $("modelModal") 拿到 null，一行 .addEventListener 抛错把后面所有绑定全废掉 ——
 * 表现是「弹窗能开、但取消和 × 都点不动」。逐个判空后，单个元素缺失只是少一个功能，
 * 不会传染。 */
function bindClick(id, fn) {
  const el = $(id);
  if (el) {
    el.addEventListener("click", fn);
  } else {
    console.warn(`[basalt-manager] 找不到元素 #${id}，该功能不可用`);
  }
}

bindClick("btnSwitchModel", openModelModal);
bindClick("btnModelClose", closeModelModal);
bindClick("btnModelCancel", closeModelModal);
bindClick("btnModelConfirm", doSwitchModel);

const modalEl = $("modelModal");
if (modalEl) {
  // 点遮罩关闭（点弹窗内容区不关）
  modalEl.addEventListener("click", (e) => {
    if (e.target.id === "modelModal") closeModelModal();
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && !modalEl.hidden) closeModelModal();
  });
} else {
  console.warn("[basalt-manager] 找不到 #modelModal，切换模型弹窗不可用");
}

/* --- 保存安装位置（不碰 basalt_config.json）--- */
$("btnSaveSettings").addEventListener("click", async (e) => {
  const btn = e.currentTarget;
  btn.disabled = true;
  const payload = {
    basalt_home: $("fBasaltHome").value.trim(),
    basalt_exe: $("fBasaltExe").value.trim(),
    cuda_runtime_dir: $("fCudaDir").value.trim(),
  };
  try {
    await tauri.core.invoke("save_settings", { s: payload });
    showToast("安装位置已保存", true);
    await loadAppSettings();
  } catch (err) {
    const msg = typeof err === "string" ? err : (err && err.message) || String(err);
    showToast(`保存失败：${msg}`, false);
  } finally {
    btn.disabled = false;
  }
});

/* --- 立即重启 --- */
$("btnRestartNow").addEventListener("click", async (e) => {
  const btn = e.currentTarget;
  btn.disabled = true;
  try {
    await invoke("restart_service");
    showSaveMsg("重启指令已发出", "ok", false);
  } finally {
    btn.disabled = false;
  }
});

/* --------------------------------------------------------------------------
 * 10. 初始化：拉一次状态与服务存活情况
 * ------------------------------------------------------------------------ */

(async function init() {
  try {
    const snap = await tauri.core.invoke("get_status");
    lastTickAt = Date.now();
    renderStatus(snap);
  } catch {
    // 服务可能还没启动，拿不到状态属正常，等 status-tick 事件即可
    renderStatus(null);
  }
  try {
    const alive = await tauri.core.invoke("service_alive");
    if (!alive) {
      $("statePill").dataset.state = "stopped";
      $("statePill").textContent = "已停止";
      $("brandDot").dataset.state = "stopped";
    }
  } catch { /* 忽略 */ }
})();
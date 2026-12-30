// 下载列表（2026-12-02 用户定，v1.1.0）：比赛录像页输入比赛 ID，本地没有的加到这里下载。
// 导航栏右上角一个「下载」按钮，有任务时带数字，点开是下拉列表，每一场一项：排队 / 找录像地址 / 下载中 / 已下载 / 失败。
// - 同时最多下 MAX_PARALLEL 场，其余排队：每场找录像地址时都会定时问 OpenDota（免费接口每分钟约 60 次），网速也是大家分；
// - 下完不跳页：那一项变成「已下载」，有「打开比赛」，比赛录像页上自己刷新出这场的卡片；
// - 不跨重启保留：关掉应用列表就没了，下好的录像本来就在比赛录像里。
// 原来（2026-11-10 起）一次只能下一场，进度和取消按钮挤在输入框旁边，下载期间输入框锁住，下完自动跳进比赛页
import * as api from "./api.js";
import { t, uiText } from "./i18n.js";
import { el } from "./format.js";

/** 同时下载的场数（2026-12-02 用户：2 场有点少） */
export const MAX_PARALLEL = 3;

/** 下载失败（Rust 侧 DownloadError）→ 一句话。比赛页「重新下载录像」也用 */
export function downloadError(e, id) {
  switch (e?.kind) {
    case "no_match": return t("home.err.noMatch", { id });
    case "no_url": return t("home.err.noUrl");
    case "expired": return t("home.err.expired");
    case "busy": return t("home.err.busy");
    case "cancelled": return t("home.dl.cancelled");
    default: return t("home.err.other", { error: uiText(e?.message ?? String(e)) });
  }
}

/** 一项：{ id（字符串）, state: queued / running / done / failed / cancelled, progress（Rust 侧 DownloadProgress）, speed, last, error }。
 * 最近加的在上面 */
const items = [];
const changeHandlers = new Set();
const doneHandlers = new Set();
let listening = null;

/** 列表变了就通知（导航栏按钮、下拉列表重画）；返回取消订阅的函数 */
export function onChange(fn) {
  changeHandlers.add(fn);
  return () => changeHandlers.delete(fn);
}
/** 有一场下好了：比赛录像页拿来刷新列表。返回取消订阅的函数 */
export function onDone(fn) {
  doneHandlers.add(fn);
  return () => doneHandlers.delete(fn);
}
const changed = () => changeHandlers.forEach((fn) => fn());

function listen() {
  listening ??= window.__TAURI__.event.listen("download-progress", (e) => {
    const p = e.payload;
    const it = items.find((x) => x.id === String(p.match_id) && x.state === "running");
    if (!it) return;
    // 速度按最近的平均算，免得跳得太厉害
    if (p.stage === "downloading") {
      const now = Date.now();
      if (it.last && now > it.last.at) it.speed = it.speed * 0.7 + 0.3 * ((p.done - it.last.done) / ((now - it.last.at) / 1000));
      it.last = { at: now, done: p.done };
    }
    it.progress = p;
    changed();
  });
  return listening;
}

/** 正在下和排队的场数（按钮上的数字） */
export const activeCount = () => items.filter((x) => x.state === "queued" || x.state === "running").length;
export const all = () => items;

/** 加一场：已经在列表里排队或在下就不重复加，返回 false；下好了或失败了的，重新下。加进去了返回 true */
export function add(id) {
  id = String(id);
  const old = items.find((x) => x.id === id);
  if (old && (old.state === "queued" || old.state === "running")) return false;
  if (old) items.splice(items.indexOf(old), 1);
  items.unshift({ id, state: "queued", progress: null, speed: 0, last: null, error: null });
  changed();
  pump();
  return true;
}

/** 有空位就把排在最前面（最早加）的开始下 */
function pump() {
  while (items.filter((x) => x.state === "running").length < MAX_PARALLEL) {
    const next = [...items].reverse().find((x) => x.state === "queued");
    if (!next) return;
    start(next);
  }
}

async function start(it) {
  // 先改成「在下」再等别的：`pump` 的循环按状态数空位，改晚了它会一直拿到同一场
  it.state = "running";
  it.progress = { stage: "finding_url", match_id: Number(it.id) };
  changed();
  await listen();
  try {
    await api.downloadReplay(Number(it.id));
    it.state = "done";
    doneHandlers.forEach((fn) => fn(it.id));
  } catch (e) {
    // 取消了留在列表里，标「已取消」，能重试、能移除（2026-12-02 用户：原来直接拿掉，只有一项时就成了「暂无下载」，像什么都没发生）
    it.state = e?.kind === "cancelled" ? "cancelled" : "failed";
    it.error = e;
  }
  changed();
  pump();
}

/** 取消：排队的直接标成已取消；在下的通知后台停下（停下后 `start` 标成已取消） */
export function cancel(id) {
  const it = items.find((x) => x.id === String(id));
  if (!it) return;
  if (it.state === "running") return api.cancelDownload(Number(it.id)).catch(() => {});
  if (it.state === "queued") it.state = "cancelled";
  changed();
}

/** 已经结束的（下好了、失败了、取消了）：能移除、能被「清除已完成」清掉 */
const finished = (it) => it.state === "done" || it.state === "failed" || it.state === "cancelled";

export function remove(id) {
  const i = items.findIndex((x) => x.id === String(id) && x.state !== "running" && x.state !== "queued");
  if (i >= 0) items.splice(i, 1);
  changed();
}

/** 清除已完成：已下载、失败、已取消的都拿掉 */
export function clearFinished() {
  for (let i = items.length - 1; i >= 0; i--) if (finished(items[i])) items.splice(i, 1);
  changed();
}

/** 一项的说明文字（下拉列表第二行） */
function detail(it) {
  if (it.state === "queued") return t("dl.queued", { n: MAX_PARALLEL });
  if (it.state === "done") return t("dl.doneText");
  if (it.state === "failed") return downloadError(it.error, it.id);
  if (it.state === "cancelled") return t("home.dl.cancelled");
  const p = it.progress ?? {};
  if (p.stage === "waiting_for_url") return t("home.dl.waiting", { secs: p.waited_secs, max: p.max_secs });
  if (p.stage === "saving") return t("home.dl.saving");
  if (p.stage === "downloading") {
    const mb = (n) => (n / 1e6).toFixed(1);
    const vars = { done: mb(p.done), total: p.total ? mb(p.total) : "", speed: mb(Math.max(0, it.speed)) };
    return t(p.total ? "home.dl.progress" : "home.dl.progressNoTotal", vars);
  }
  return t("home.dl.finding", { id: it.id });
}

/** 状态标签：排队 / 找录像地址 / 下载中 / 保存中 / 已下载 / 失败 */
function stateTag(it) {
  const stage = it.progress?.stage;
  const key = it.state === "running"
    ? (stage === "downloading" ? "dl.state.downloading" : stage === "saving" ? "dl.state.saving" : "dl.state.finding")
    : `dl.state.${it.state}`;
  const cls = it.state === "done" ? "ok" : it.state === "failed" ? "err" : it.state === "running" ? "run" : "";
  return el("span", { class: `dl-tag ${cls}` }, t(key));
}

/** 进度条：下载中按百分比，找地址时是一截灰条（不知道要等多久） */
function progressBar(it) {
  if (it.state !== "running") return null;
  const p = it.progress ?? {};
  const known = p.stage === "downloading" && p.total;
  const pct = known ? Math.min(100, (p.done / p.total) * 100) : p.stage === "saving" ? 100 : 30;
  return el("div", { class: `dl-bar${known || p.stage === "saving" ? "" : " unknown"}` }, el("i", { style: `width:${pct}%` }));
}

let opener = null;
/** 打开下拉列表（比赛录像页加了一场下载后调，让人看到它开始了）。
 * 等这次点击冒泡完再打开：不然点「打开比赛」的这下传到 document 上，会被「点别处收起」马上关掉 */
export const reveal = () => setTimeout(() => opener?.(), 0);

/** 导航栏上的「下载」按钮和下拉列表。`openMatch` 打开比赛页 */
export function mountDownloads(button, { openMatch }) {
  const count = button.querySelector(".n");
  const panel = el("div", { class: "dl-panel", role: "dialog", "aria-label": t("dl.title"), hidden: true });
  document.body.append(panel);
  // 框里的点击不往外传：点「取消」「重试」「移除」后列表马上重画，被点的按钮已经不在页面上，
  // 传到 document 会被当成点了框外面、把框收起（2026-12-02 实测）
  panel.addEventListener("click", (e) => e.stopPropagation());
  const close = () => { panel.hidden = true; button.classList.remove("on"); };
  const open = () => { panel.hidden = false; button.classList.add("on"); render(); };
  button.addEventListener("click", (e) => { e.stopPropagation(); panel.hidden ? open() : close(); });
  // 点别处或按 Esc 收起。点比赛录像页的输入框和「打开比赛」（带 data-keep-downloads 的那一行）不收起，
  // 一边看着列表一边接着输（2026-12-02 用户要的；原来一聚焦输入框就收起了）
  document.addEventListener("click", (e) => {
    if (panel.hidden || panel.contains(e.target) || button.contains(e.target) || e.target.closest?.("[data-keep-downloads]")) return;
    close();
  });
  document.addEventListener("keydown", (e) => { if (e.key === "Escape") close(); });

  function render() {
    // 按钮一直显示（2026-12-02 用户定；原来列表空了就藏起来，找不到、右上角还会跟着挪）；有正在下或排队的才显示数字
    const n = activeCount();
    count.hidden = n === 0;
    count.textContent = String(n);
    if (panel.hidden) return;
    const anyFinished = items.some(finished);
    // replaceChildren 不像 el() 会跳过 null，空着的位置要先滤掉，不然页面上显示「null」
    panel.replaceChildren(...[
      el("div", { class: "dl-head" },
        el("b", {}, t("dl.title")),
        el("span", { class: "spacer" }),
        el("button", { type: "button", hidden: !anyFinished, onclick: clearFinished }, t("dl.clearFinished"))),
      // 空的时候一句话（用户嫌长的说明啰嗦）
      items.length ? null : el("p", { class: "dl-empty" }, t("dl.empty")),
      ...items.map((it) => el("div", { class: "dl-item" },
        el("div", { class: "r1" },
          el("span", { class: "mid" }, it.id),
          stateTag(it),
          el("span", { class: "spacer" }),
          el("span", { class: "acts" },
            it.state === "done" ? el("button", { type: "button", onclick: () => { close(); openMatch(Number(it.id)); } }, t("dl.open")) : null,
            it.state === "failed" || it.state === "cancelled" ? el("button", { type: "button", onclick: () => add(it.id) }, t("dl.retry")) : null,
            finished(it)
              ? el("button", { type: "button", onclick: () => remove(it.id) }, t("dl.remove"))
              : el("button", { type: "button", onclick: () => cancel(it.id) }, t("home.dl.cancel")))),
        el("div", { class: `r2 ${it.state === "failed" ? "err" : it.state === "done" ? "ok" : ""}` }, detail(it)),
        progressBar(it),
      )),
    ].filter(Boolean));
  }
  onChange(render);
  render();
  opener = open;
}

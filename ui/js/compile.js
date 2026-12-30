// 合集页（2026-12-10 起）：从几场比赛里挑的片段（待录片段，Rust 侧 compilation.rs），一场一组：
// 换场次顺序、移出片段或整场、改名、选镜头、开始录制。片段在比赛页「自定义」里勾了点「加入合集」加进来。
// 做好的合集不在这里，在「高光视频」最上面一组「合集」（2026-12-10 用户定：分开放，这页只管挑片段和录）。
// 入口是右上角的「待录合集」（2026-12-11 起，原来是导航上的「合集」）；正在录这个合集时进不来，直接去进度页（main.js 的 nav.compile），
// 所以这里不用管「正在录」：原来整页锁住、写一句「合集正在录制，录完才能修改」，和进度页是同一份内容
import * as api from "./api.js";
import { t } from "./i18n.js";
import { clock, date, el, heroIcon, heroName, length, modeTag, sceneTags, span } from "./format.js";
import { settings } from "./state.js";
import * as downloads from "./downloads.js";

/** 合集最长多少秒（片段加起来，2026-12-02 用户定 5 分钟；Rust 侧 compilation::MAX_SECS） */
const MAX_SECS = 300;

/** 合集页。`nav`：openMatch、cmpChanged(草稿)（右上角的「待录合集」）、recordCompilation({ camera, onlyRecorded })、dialog */
export async function showCompile(view, nav) {
  const alive = nav?.alive ?? (() => true);
  view.replaceChildren(el("div", { class: "loading" }, "…"));
  let draft;
  try {
    draft = await api.compilationDraft();
  } catch (e) {
    if (alive()) view.replaceChildren(el("div", { class: "card error" }, e.message));
    return;
  }
  if (!alive()) return;
  // 镜头：对整个合集生效，记住上次选的（开始录制时存进设置），和比赛页一样
  const cameras = ["hero_chase", "player_view"];
  let cameraValue = settings.camera === "player_view" ? "player_view" : "hero_chase";
  const root = el("div");
  view.replaceChildren(root);

  // 录像下好了：这场的「录像不在本地」去掉
  const stopWatching = downloads.onDone((id) => {
    if (!root.isConnected) return stopWatching();
    if (draft.groups.some((g) => String(g.match_id) === String(id))) refresh();
  });
  nav.onCleanup?.(stopWatching);

  /** 下载按钮列表（含比赛 ID、按钮引用与当前加载态），同一场多个玩家各自独立更新，不重画整页、不打断名称输入焦点 */
  const dlButtons = [];
  const isDownloading = (id) => downloads.all().some((x) => x.id === id && (x.state === "queued" || x.state === "running"));
  const stopChanges = downloads.onChange(() => {
    if (!root.isConnected) return stopChanges();
    for (const entry of dlButtons) {
      const loading = isDownloading(entry.id);
      if (loading === entry.loading) continue;
      entry.loading = loading;
      entry.btn.disabled = loading;
      entry.btn.textContent = t(loading ? "cmp.downloading" : "cmp.download");
    }
  });
  nav.onCleanup?.(stopChanges);

  let queue = Promise.resolve();
  function enqueue(fn) {
    const next = queue.then(fn, fn);
    queue = next.catch(() => {});
    return next;
  }

  let pendingRename = Promise.resolve();
  let currentNameInput = null;
  let submittedName = draft.name;
  function flushRename() {
    const val = currentNameInput?.value;
    if (val != null && val !== submittedName) {
      submittedName = val;
      pendingRename = enqueue(async () => {
        try {
          draft = await api.compilationRename(val);
          submittedName = draft.name;
          nav.cmpChanged(draft);
        } catch (e) {
          submittedName = draft.name;
          alert(e.message);
        }
      });
    }
    return pendingRename;
  }

  async function refresh() {
    await enqueue(async () => {
      try {
        draft = await api.compilationDraft();
        submittedName = draft.name;
      } catch {
        return;
      }
      if (root.isConnected) render();
    });
  }

  /** 改草稿：串行执行，等 Rust 改完按返回的草稿重画，右上角的「待录合集」跟着变 */
  function change(call) {
    return enqueue(async () => {
      try {
        draft = await call();
        submittedName = draft.name;
      } catch (e) {
        alert(e.message);
        return;
      }
      nav.cmpChanged(draft);
      if (root.isConnected) render();
    });
  }

  function render() {
    dlButtons.length = 0;
    currentNameInput = null;
    const head = el("div", { class: "page-head" }, el("h1", {}, t("cmp.title")), el("span", { class: "muted", style: "font-size:13px" }, t("cmp.sub")));
    if (!draft.groups.length) {
      root.replaceChildren(head, el("div", { class: "card" }, el("p", { class: "muted", style: "margin:0" }, t("cmp.empty"))));
      return;
    }
    let no = 0;
    const group = (g, i) => {
      const id = String(g.match_id);
      const loading = isDownloading(id);
      const needed = g.clips.some((c) => !c.recorded);
      const open = () => nav.openMatch(g.match_id, { from: "compile", player: g.player });
      let dlBtn = null;
      if (!g.replay && needed) {
        dlBtn = el("button", {
          type: "button", disabled: loading || null,
          onclick: () => { downloads.add(g.match_id); },
        }, t(loading ? "cmp.downloading" : "cmp.download"));
        dlButtons.push({ id, btn: dlBtn, loading });
      }
      return el("div", { class: "cmp-group" },
        el("div", { class: "cmp-head" },
          el("span", { class: "ord" }, t("cmp.nth", { n: i + 1 })),
          heroIcon(g.hero),
          // 点英雄去比赛页（在「自定义」里增减片段）；录像不在本地时比赛页会先让下载
          el("span", {
            class: "who", role: "link", tabindex: 0, title: t("cmp.openMatch"),
            onclick: open,
            onkeydown: (e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); open(); } },
          }, el("b", {}, heroName(g.hero), g.player_name ? el("small", {}, g.player_name) : null)),
          el("span", { class: "spacer" }),
          // 录像不在本地（删了）：还有没录的片段就要先下载
          !g.replay && needed ? el("span", { class: "gone" }, t("cmp.replayGone")) : null,
          dlBtn,
          el("span", { class: "meta" },
            modeTag(g.game_mode, g.lobby_type, g.league),
            el("span", {}, String(g.match_id)),
            g.start_time ? el("span", {}, date(g.start_time).split(" ")[0]) : null),
          el("button", { type: "button", class: "icon-btn", title: t("cmp.up"), "aria-label": t("cmp.up"), disabled: i === 0 || null, onclick: () => change(() => api.compilationMove(g.match_id, g.player, -1)) }, "↑"),
          el("button", { type: "button", class: "icon-btn", title: t("cmp.down"), "aria-label": t("cmp.down"), disabled: i === draft.groups.length - 1 || null, onclick: () => change(() => api.compilationMove(g.match_id, g.player, 1)) }, "↓"),
          el("button", { type: "button", class: "icon-btn", title: t("cmp.removeMatch"), "aria-label": t("cmp.removeMatch"), onclick: () => change(() => api.compilationRemove(g.match_id, g.player)) }, "✕")),
        // 片段序号在整个合集里连着数，和录制页一样
        el("div", { class: "cmp-clips" }, g.clips.map((c) => el("div", { class: "cmp-clip" },
          el("span", { class: "no" }, String(++no)),
          el("span", { class: "t" }, span(c.start, c.end), el("small", {}, length(c.duration))),
          el("span", { class: "hero-icons" }, c.victims.length ? c.victims.map((v) => heroIcon(v)) : el("span", { class: "muted" }, t("scene.roshan"))),
          el("span", { class: "end" }, ...sceneTags(c), c.recorded ? el("span", { class: "ok", title: t("cmp.recordedHint") }, t("cmp.recorded")) : null),
          el("button", { type: "button", class: "x", title: t("cmp.removeClip"), "aria-label": t("cmp.removeClip"), onclick: () => change(() => api.compilationRemove(g.match_id, g.player, c.start)) }, "×")))));
    };

    const cameraButtons = cameras.map((v) => el("button", {
      type: "button", role: "radio", class: v === cameraValue ? "on" : "", "aria-checked": String(v === cameraValue),
      title: t(`match.camera.${v}.hint`),
      onclick: () => {
        cameraValue = v;
        cameraButtons.forEach((b, idx) => {
          b.classList.toggle("on", cameras[idx] === v);
          b.setAttribute("aria-checked", String(cameras[idx] === v));
        });
      },
    }, t(`match.camera.${v}`)));
    const nameInput = el("input", { type: "text", maxlength: 40, placeholder: t("cmp.defaultName"), value: submittedName });
    currentNameInput = nameInput;
    nameInput.addEventListener("change", () => { flushRename(); });

    // 底部：几场、几段、成片多长、约多久录完。超过 5 分钟红字、不能录；要录的场次录像不在本地也不能录，先下载
    const over = draft.secs > MAX_SECS + 0.5;
    const missing = draft.groups.filter((g) => !g.replay && g.clips.some((c) => !c.recorded)).length;
    const allRecorded = draft.recorded === draft.clips;
    const summary = over
      ? el("span", { class: "over" }, t("cmp.over", { len: clock(draft.secs) }))
      : missing
        ? el("span", { class: "need" }, t("cmp.needReplays", { n: missing }))
        : el("span", { class: "muted mono" }, allRecorded
          ? t("cmp.summaryDone", { matches: draft.groups.length, n: draft.clips, len: clock(draft.secs) })
          : t("cmp.summary", { matches: draft.groups.length, n: draft.clips, len: clock(draft.secs), minutes: Math.max(1, Math.round(draft.estimated_secs / 60)) }));
    let starting = false;
    const launch = async (opts) => {
      if (starting) return;
      starting = true;
      try {
        await flushRename();
        if (!root.isConnected) return;
        await nav.recordCompilation(opts);
      } finally {
        starting = false;
      }
    };
    const start = el("button", {
      type: "button", class: "primary", disabled: over || missing > 0 || null,
      onclick: () => launch({ camera: cameraValue }),
    }, t(allRecorded ? "cmp.make" : "cmp.record"));
    // 录了一部分（停下、出错、有场次没录成之后）：也可以不录了，只用录好的合成。和录制结果页上那个按钮是同一个
    // （2026-12-11 起这里也有：原来只在结果页和导航的「待处理」里，离开结果页、重启或录了别的就点不到了）。
    // 不用启动游戏，录像不在本地、整个合集超过 5 分钟也不碍事，只看录好的那些有多长
    const recordedGroups = draft.groups.filter((g) => g.clips.some((c) => c.recorded)).length;
    const recordedSecs = draft.groups.flatMap((g) => g.clips).filter((c) => c.recorded).reduce((a, c) => a + c.duration, 0);
    const useRecorded = draft.recorded && !allRecorded ? el("button", {
      type: "button", title: t("cmp.useRecordedHint"), disabled: recordedSecs > MAX_SECS + 0.5 || null,
      onclick: () => launch({ onlyRecorded: true }),
    }, t("rec.cmp.useRecorded", { n: recordedGroups })) : null;

    root.replaceChildren(
      head,
      el("div", { class: "card" },
        el("div", { class: "clips-head" }, el("h2", {}, t("cmp.draft")),
          el("span", { class: "muted", style: "font-size:13px" }, t("cmp.draftHint")),
          el("span", { class: "spacer" }),
          el("button", { type: "button", onclick: clear }, t("cmp.clear"))),
        draft.groups.map(group)),
      el("div", { class: "footer-dock" }, el("div", { class: "footer-bar" },
        summary,
        el("div", { class: "spacer" }),
        el("label", { class: "cmp-name" }, t("cmp.name"), nameInput),
        el("div", { class: "segmented", role: "radiogroup", "aria-label": t("match.camera") }, cameraButtons),
        useRecorded,
        start)),
    );
  }

  /** 清空：先问一句（录好的片段也会删掉） */
  function clear() {
    const dialog = nav.dialog;
    const close = (ok) => {
      dialog.close();
      if (ok) change(api.compilationClear);
    };
    dialog.replaceChildren(
      el("h2", {}, t("cmp.clear.title")),
      el("p", {}, t("cmp.clear.what", { n: draft.clips })),
      el("div", { class: "dialog-actions" },
        el("button", { type: "button", onclick: () => close(false) }, t("settings.cancel")),
        el("button", { type: "button", class: "primary", onclick: () => close(true) }, t("cmp.clear")),
      ),
    );
    if (dialog.open) dialog.close();
    dialog.showModal();
  }

  render();
}

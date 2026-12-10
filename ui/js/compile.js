// 合集页（2026-12-10 起）：从几场比赛里挑的片段（待录片段，Rust 侧 compilation.rs），一场一组：
// 换场次顺序、移出片段或整场、改名、选镜头、开始录制。片段在比赛页「自定义」里勾了点「加入合集」加进来。
// 做好的合集不在这里，在「高光视频」最上面一组「合集」（2026-12-10 用户定：分开放，这页只管挑片段和录）
import * as api from "./api.js";
import { t } from "./i18n.js";
import { clock, date, el, heroIcon, heroName, length, modeTag, sceneTags, span } from "./format.js";
import { settings } from "./state.js";
import * as downloads from "./downloads.js";

/** 合集最长多少秒（片段加起来，2026-12-02 用户定 5 分钟；Rust 侧 compilation::MAX_SECS） */
const MAX_SECS = 300;

/** 合集页。`nav`：openMatch、recordingPage（去录制页）、cmpChanged(草稿)（导航上的数字）、recordCompilation({ camera })、dialog */
export async function showCompile(view, nav) {
  view.replaceChildren(el("div", { class: "loading" }, "…"));
  let draft;
  try {
    draft = await api.compilationDraft();
  } catch (e) {
    view.replaceChildren(el("div", { class: "card error" }, e.message));
    return;
  }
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

  async function refresh() {
    try {
      draft = await api.compilationDraft();
    } catch {
      return;
    }
    if (root.isConnected) render();
  }

  /** 改草稿：等 Rust 改完，按它返回的草稿重画，导航上的数字跟着变 */
  async function change(call) {
    try {
      draft = await call();
    } catch (e) {
      alert(e.message);
      return;
    }
    nav.cmpChanged(draft);
    if (root.isConnected) render();
  }

  function render() {
    const head = el("div", { class: "page-head" }, el("h1", {}, t("cmp.title")), el("span", { class: "muted", style: "font-size:13px" }, t("cmp.sub")));
    if (!draft.groups.length) {
      root.replaceChildren(head, el("div", { class: "card" }, el("p", { class: "muted", style: "margin:0" }, t("cmp.empty"))));
      return;
    }
    // 正在录这个合集：只能看，不能改（录好的片段要写回去）
    const busy = draft.recording;
    const lock = busy ? true : null;
    let no = 0;
    const group = (g, i) => {
      const loading = downloads.all().some((x) => x.id === String(g.match_id) && (x.state === "queued" || x.state === "running"));
      const needed = g.clips.some((c) => !c.recorded);
      const open = () => nav.openMatch(g.match_id, { from: "compile", player: g.player });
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
          !g.replay && needed ? el("button", {
            type: "button", disabled: loading || null,
            onclick: (e) => { e.currentTarget.disabled = true; e.currentTarget.textContent = t("cmp.downloading"); downloads.add(g.match_id); },
          }, t(loading ? "cmp.downloading" : "cmp.download")) : null,
          el("span", { class: "meta" },
            modeTag(g.game_mode, g.lobby_type, g.league),
            el("span", {}, String(g.match_id)),
            g.start_time ? el("span", {}, date(g.start_time).split(" ")[0]) : null),
          el("button", { type: "button", class: "icon-btn", title: t("cmp.up"), "aria-label": t("cmp.up"), disabled: lock ?? (i === 0 || null), onclick: () => change(() => api.compilationMove(g.match_id, g.player, -1)) }, "↑"),
          el("button", { type: "button", class: "icon-btn", title: t("cmp.down"), "aria-label": t("cmp.down"), disabled: lock ?? (i === draft.groups.length - 1 || null), onclick: () => change(() => api.compilationMove(g.match_id, g.player, 1)) }, "↓"),
          el("button", { type: "button", class: "icon-btn", title: t("cmp.removeMatch"), "aria-label": t("cmp.removeMatch"), disabled: lock, onclick: () => change(() => api.compilationRemove(g.match_id, g.player)) }, "✕")),
        // 片段序号在整个合集里连着数，和录制页一样
        el("div", { class: "cmp-clips" }, g.clips.map((c) => el("div", { class: "cmp-clip" },
          el("span", { class: "no" }, String(++no)),
          el("span", { class: "t" }, span(c.start, c.end), el("small", {}, length(c.duration))),
          el("span", { class: "hero-icons" }, c.victims.length ? c.victims.map((v) => heroIcon(v)) : el("span", { class: "muted" }, t("scene.roshan"))),
          el("span", { class: "end" }, ...sceneTags(c), c.recorded ? el("span", { class: "ok", title: t("cmp.recordedHint") }, t("cmp.recorded")) : null),
          el("button", { type: "button", class: "x", title: t("cmp.removeClip"), "aria-label": t("cmp.removeClip"), disabled: lock, onclick: () => change(() => api.compilationRemove(g.match_id, g.player, c.start)) }, "×")))));
    };

    const cameraButtons = cameras.map((v) => el("button", {
      type: "button", role: "radio", class: v === cameraValue ? "on" : "", "aria-checked": String(v === cameraValue),
      title: t(`match.camera.${v}.hint`),
      onclick: () => { cameraValue = v; render(); },
    }, t(`match.camera.${v}`)));
    const nameInput = el("input", { type: "text", maxlength: 40, placeholder: t("cmp.defaultName"), value: draft.name, disabled: lock });
    nameInput.addEventListener("change", () => change(() => api.compilationRename(nameInput.value)));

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
    const start = el("button", {
      type: "button", class: "primary", disabled: busy || over || missing > 0 || null,
      onclick: () => {
        settings.camera = cameraValue;
        nav.recordCompilation({ camera: cameraValue });
      },
    }, t(allRecorded ? "cmp.make" : "cmp.record"));

    root.replaceChildren(
      head,
      busy ? el("p", { class: "warn calm" }, t("cmp.busy"), " ", el("button", { type: "button", class: "link", onclick: nav.recordingPage }, t("cmp.busyView"))) : "",
      el("div", { class: "card" },
        el("div", { class: "clips-head" }, el("h2", {}, t("cmp.draft")),
          el("span", { class: "muted", style: "font-size:13px" }, t("cmp.draftHint")),
          el("span", { class: "spacer" }),
          el("button", { type: "button", disabled: lock, onclick: clear }, t("cmp.clear"))),
        draft.groups.map(group)),
      el("div", { class: "footer-dock" }, el("div", { class: "footer-bar" },
        summary,
        el("div", { class: "spacer" }),
        el("label", { class: "cmp-name" }, t("cmp.name"), nameInput),
        el("div", { class: "segmented", role: "radiogroup", "aria-label": t("match.camera") }, cameraButtons),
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
    dialog.showModal();
  }

  render();
}

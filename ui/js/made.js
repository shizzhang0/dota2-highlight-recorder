// 合集页（2026-12-12 起）：做好的一个合集。从「高光视频」的合集卡片点下面那一块进来。
// 上面是这个合集：封面（点了播放，和卡片上是同一个，不另放播放按钮，用户定）、合集名、哪天做的、几场几段、
// 「在文件夹中显示」「删除」；下面「用到的比赛」一场一块，样子照待录合集页（compile.js）的分组，只是不能改：
// 第一行英雄、玩家名、模式、比赛 ID，整行点了去那场的比赛页（选好这个英雄，返回回到这里）；下面是这场用到的片段。
// 为什么要这一页：集锦卡片点了能去比赛页（重录、再挑片段、加入合集），合集有好几场，卡片上去不了某一场。
// 只能看和跳转，不能「按这个合集再录一次」（待录合集里已有内容怎么办是另一件事，先不做）。
// 片段 2026-12-12 起做合集时才记下（Rust 侧 compilation::MadeMatch），之前做的合集每场只有第一行。
// 待录的合集（还没录的片段）不在这里，在右上角的「待录合集」（compile.js）
import * as api from "./api.js";
import { t } from "./i18n.js";
import { date, el, heroIcon, heroName, length, modeTag, sceneTags, span } from "./format.js";
import { compilationThumb, removeCompilation } from "./videos.js";

/** 合集页。`path`：合集的视频文件（做好的合集按它认）。`nav`：videos、openMatch、dialog */
export async function showMade(view, path, nav) {
  const root = el("div", {}, el("div", { class: "loading" }, "…"));
  view.replaceChildren(root);
  const back = el("div", { class: "back-bar" }, el("button", { type: "button", class: "back", onclick: nav.videos }, t("nav.backVideos")));
  let c;
  try {
    c = (await api.compilations()).find((x) => x.path === path);
  } catch (e) {
    if (root.isConnected) root.replaceChildren(back, el("div", { class: "card error" }, e.message));
    return;
  }
  // 等的时候切到别的页了
  if (!root.isConnected) return;
  // 记录里没有了（删了）：回高光视频
  if (!c) return nav.videos();

  // 片段序号在整个合集里连着数，和待录合集页、录制页一样
  let no = 0;
  const group = (m) => {
    const open = () => nav.openMatch(m.match_id, { from: "made", made: c.path, player: m.player });
    return el("div", { class: "cmp-group" },
      el("div", {
        class: "cmp-head made-head", role: "link", tabindex: 0, title: t("made.openMatch"),
        onclick: open,
        onkeydown: (e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); open(); } },
      },
        heroIcon(m.hero),
        el("span", { class: "who" }, el("b", {}, heroName(m.hero), m.player_name ? el("small", {}, m.player_name) : null)),
        el("span", { class: "spacer" }),
        // 录像删了：比赛页会先让重新下载
        m.replay ? null : el("span", { class: "gone" }, t("cmp.replayGone")),
        el("span", { class: "meta" }, modeTag(m.game_mode, m.lobby_type, m.league), el("span", {}, String(m.match_id))),
        el("span", { class: "chev", "aria-hidden": "true" }, "›")),
      m.clips.length ? el("div", { class: "cmp-clips" }, m.clips.map((p) => el("div", { class: "cmp-clip ro" },
        el("span", { class: "no" }, String(++no)),
        el("span", { class: "t" }, span(p.start, p.end), el("small", {}, length(p.duration))),
        el("span", { class: "hero-icons" }, p.victims.length ? p.victims.map((v) => heroIcon(v)) : el("span", { class: "muted" }, t("scene.roshan"))),
        el("span", { class: "end" }, ...sceneTags(p))))) : null);
  };

  root.replaceChildren(
    back,
    el("div", { class: "made-top" },
      el("div", { class: "vid" }, compilationThumb(c)),
      el("div", { class: "made-info" },
        el("h1", {}, el("span", { class: "n", title: c.name }, c.name), el("span", { class: "made-tag" }, t("videos.cmpTag"))),
        el("div", { class: "muted" }, t("made.summary", { date: date(c.time).split(" ")[0], matches: c.matches.length, n: c.clips })),
        el("div", { class: "made-acts" },
          c.exists ? el("button", { type: "button", onclick: () => api.reveal(c.path).catch((e) => alert(e.message)) }, t("videos.reveal")) : null,
          el("button", { type: "button", onclick: () => removeCompilation(c, nav) }, t("videos.delete.ok"))))),
    el("div", { class: "card" },
      el("div", { class: "clips-head" }, el("h2", {}, t("made.matches")),
        el("span", { class: "muted", style: "font-size:13px" }, t("made.matchesHint"))),
      c.matches.map(group)),
  );
}

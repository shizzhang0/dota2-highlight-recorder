// 高光视频：录好的视频（Rust 侧 history.rs 按比赛汇总的录制记录）。每个视频一张卡片，所有视频一整片网格（2026-11-25 起），
// 点缩略图在应用里播放，点英雄那一行去比赛页；合集卡片点下面那一块去合集页（made.js）。
// 只放录好的视频（2026-11-20 用户定）：没录成的不记、也不提示「接着录」，要再录在录制结果页点「重新录」，或者去比赛页勾
import * as api from "./api.js";
import { t } from "./i18n.js";
import { clock, collectionName, date, dim, el, heroIcon, heroKind, heroName, heroPic, heroRender, modeTag, productName, sceneTags, span } from "./format.js";
import { endPlayback, watchPlayback } from "./playlog.js";

// 缩略图一张一张取：第一次要 ffmpeg 现取一帧，同时开十几个 ffmpeg 会卡；取过的有缓存，很快
const thumbQueue = [];
let thumbBusy = false;
function loadThumb(img, path, at = null) {
  thumbQueue.push([img, path, at]);
  // 等这一轮把元素放进页面再开始，切走了的页面就不取了
  setTimeout(pumpThumbs, 0);
}
async function pumpThumbs() {
  if (thumbBusy) return;
  thumbBusy = true;
  while (thumbQueue.length) {
    const [img, path, at] = thumbQueue.shift();
    if (!img.isConnected) continue;
    try {
      img.src = await api.videoThumb(path, at);
    } catch {
      img.hidden = true;
    }
  }
  thumbBusy = false;
}

// 播放器：点缩略图在应用里放（2026-11-12 用户要的，原来是交给系统默认播放器）。
// 视频从本机的播放服务读（src-tauri/src/video.rs），播放前 video_url 只放行这一个文件、给出带令牌的地址。
// 2026-11-18 前用 Tauri 的 asset 协议，用户反馈有时卡顿
let player = null;
function playerDialog() {
  if (player) return player;
  const title = el("h2", {});
  const video = el("video", { controls: true, autoplay: true, preload: "auto" });
  const error = el("p", { class: "error", hidden: true }, t("videos.play.error"));
  const reveal = el("button", { type: "button" }, t("videos.reveal"));
  const external = el("button", { type: "button" }, t("videos.play.system"));
  const close = el("button", { type: "button", class: "close", "aria-label": t("videos.play.close"), title: t("videos.play.close") }, "×");
  const dialog = el("dialog", { class: "player" },
    el("div", { class: "player-head" }, title, close),
    video, error,
    el("div", { class: "dialog-actions" }, reveal, external));
  close.addEventListener("click", () => dialog.close());
  // 点遮罩（对话框外面）也关
  dialog.addEventListener("click", (e) => e.target === dialog && dialog.close());
  // 关了就停下、放掉文件，不然声音还在、文件也被占着
  dialog.addEventListener("close", () => {
    endPlayback();
    video.pause();
    video.removeAttribute("src");
    video.load();
  });
  video.addEventListener("error", () => { if (video.getAttribute("src")) error.hidden = false; });
  document.body.append(dialog);
  player = { dialog, title, video, error, reveal, external, close };
  return player;
}

let playSeq = 0;

/** 在应用里播放。`name` 是播放窗口的标题：文字，或者几个元素（英雄 + 内容 + 玩家名 + 比赛 ID，见 `videoTitle`） */
export async function play(path, name) {
  const seq = ++playSeq;
  const p = playerDialog();
  let url;
  try {
    url = await api.videoUrl(path);
  } catch (e) {
    if (seq === playSeq) alert(e.message);
    return;
  }
  if (seq !== playSeq) return;
  // 每次打开按当前语言刷新静态文案（切完语言不用重启）
  p.error.textContent = t("videos.play.error");
  p.reveal.textContent = t("videos.reveal");
  p.external.textContent = t("videos.play.system");
  p.close.setAttribute("aria-label", t("videos.play.close"));
  p.close.title = t("videos.play.close");
  p.title.replaceChildren(...[name].flat().filter(Boolean));
  p.error.hidden = true;
  p.reveal.onclick = () => api.reveal(path).catch((e) => alert(e.message));
  p.external.onclick = () => {
    p.dialog.close();
    api.openFile(path).catch((e) => alert(e.message));
  };
  p.video.src = url;
  // 播放情况记进应用日志（playlog.js），查卡顿用
  watchPlayback(p.video, path.split(/[\\/]/).pop());
  if (!p.dialog.open) p.dialog.showModal();
}

// 「在文件夹中显示」用文件夹图标（2026-11-12 用户要的，原来写着"文件夹"三个字）
const FOLDER_ICON = '<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round" aria-hidden="true"><path d="M3 6.5A1.5 1.5 0 0 1 4.5 5h4.3l2 2.2h8.7A1.5 1.5 0 0 1 21 8.7v9.8a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 18.5z"/></svg>';
// 「删除记录」也换成图标（垃圾桶），平时灰色不抢眼，鼠标移上去变红；点了照样先弹确认框
const TRASH_ICON = '<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 7h16M9.5 7V4.8c0-.4.3-.8.8-.8h3.4c.5 0 .8.4.8.8V7M6.5 7l.9 12.2c.1.9.8 1.8 1.8 1.8h5.6c1 0 1.7-.9 1.8-1.8L17.5 7M10 11v6M14 11v6"/></svg>';
/** 只有图标的按钮：`title` 同时当悬停提示和读屏文字 */
function iconButton(svg, { title, ...attrs }) {
  const b = el("button", { type: "button", title, "aria-label": title, ...attrs });
  b.innerHTML = svg;
  return b;
}
export const revealButton = (path) => iconButton(FOLDER_ICON, { class: "reveal", title: t("videos.reveal"), onclick: () => api.reveal(path).catch((e) => alert(e.message)) });

/** 播放窗口的标题：英雄（白）+ 内容（金）+ 时间，后面灰色的玩家名、比赛 ID（2026-11-25 起和卡片一个样式，原来用「·」连成一串） */
export function videoTitle({ hero, kind, when, player, matchId }) {
  return [...heroKind(hero, kind, when), player ? dim(player) : null, matchId ? dim(String(matchId)) : null];
}

/** 集锦封面（2026-12-10 用户选的方案 B，和合集的片头标题卡一套）：视频第 4 秒的画面压暗做底，左边英雄立绘，
 *  右边视频内容（金）、英雄名、战绩，排版照片头卡片。是界面上画的，视频文件不动，以前录的也一样显示。
 *  战绩 2026-12-10 起录的时候记下；之前录的读本地录像，录像删了就不写战绩。
 *  原来缩略图就是第 4 秒的画面，多半还在走路、对线，看不出是谁的什么视频 */
function videoCover(v, img) {
  const { p } = v;
  img.classList.add("bg");
  return el("div", { class: "cover" },
    img,
    heroRender(p.hero),
    el("div", { class: "tx" },
      el("div", { class: "k" }, [v.kind, v.when].filter(Boolean).join(" ")),
      el("div", { class: "h" }, heroName(p.hero)),
      p.kda ? el("div", { class: "kda" }, p.kda.join(" / ")) : null));
}

/** 一个视频一张卡片（2026-11-25 起高光视频页是一整片网格，不再按比赛分块）：
 *  缩略图（点了在应用里播放）是封面（`videoCover`），右上模式、右下时长，录像删了左下「录像已删除」。
 *  下面两行四角对齐（2026-12-01 用户选的 ⑥）：左上英雄名（白）、右上比赛 ID（灰）；左下玩家名（灰）、右下「在文件夹中显示」和删除。
 *  这一块点了去比赛页、选好这个英雄。
 *  不用「·」分隔（2026-11-25 用户定）。
 *  2026-11-25 用户要去掉的：玩家名后面的段数和本机账号的「你」；录制时间（放在比赛 ID 后面像是比赛时间，有歧义）。
 *  页面照旧按录制时间排，最近的在前 */
function videoCard(v, nav) {
  const { m, p, file } = v;
  const img = el("img", { alt: "" });
  const th = el("div", { class: "th", title: file.path },
    videoCover(v, img),
    file.exists ? el("div", { class: "play" }, el("span", {}, "▶")) : el("div", { class: "gone" }, t("videos.missingShort")),
    v.secs ? el("span", { class: "len" }, clock(v.secs)) : null,
    // 录像不在本地了：左下角小标签（视频照样能放，点进比赛页可以重新下载，2026-11-20 起）
    m.replay ? null : el("span", { class: "mid replay-gone" }, t("videos.replayGone")),
    // 左上角原来是视频内容（击杀集锦、三杀，2026-11-25 用户选的 B），2026-12-10 起写在封面上，这里只剩老的单段的场景标签
    v.clip ? el("div", { class: "tags" }, sceneTags(v.clip)) : null,
    // 右上角：模式标签（2026-12-01 从下面挪上来，给玩家名腾地方）
    el("div", { class: "corner-mode" }, modeTag(m.game_mode, m.lobby_type, m.league)),
  );
  if (file.exists) {
    loadThumb(img, file.path);
    th.addEventListener("click", () => play(file.path, videoTitle({ hero: p.hero, kind: v.kind, when: v.when, player: p.player_name, matchId: m.match_id })));
  }
  // 删除确认框里的名字：亚巴顿 击杀集锦（9103370970）；英文用半角括号（2026-12-01）
  const plain = t("videos.nameInMatch", { name: [heroName(p.hero), v.kind, v.when].filter(Boolean).join(" "), id: m.match_id });
  const remove = async () => {
    if (!(await askDelete(nav.dialog, t("videos.deleteOne.title"), t("videos.deleteOne.what", { name: plain })))) return;
    try {
      await api.deleteVideo(m.match_id, p.player, file.path);
      nav.videos();
    } catch (e) {
      alert(e.message);
    }
  };
  // 缩略图下面：头像跨两行，右边一个 2×2 的格子（2026-12-01 用户选的 ⑥「四角对齐」）。
  // 原来第二行是玩家名 + 比赛 ID，右边还有模式标签，玩家名只剩两三个字的地方（1100 宽时「辣酒煮雞子」都显示不全）；
  // 试过比赛 ID 紧跟英雄名、第二行只放玩家名（④），名字短时第二行右边空一大截。
  // 现在玩家名放不下才截断加省略号（1100 宽时约 14 个中文字）。
  // 整块点了去比赛页（键盘回车、空格也行），悬停时整块铺浅底；按钮照旧单独点。
  // 原来英雄那块是个 <button>，按钮放进第二行以后不能再套在 <button> 里，改成整块可聚焦
  const open = () => nav.openMatch(m.match_id, { from: "videos", player: p.player });
  return el("div", { class: "vid" }, th,
    el("div", {
      class: "info", role: "link", tabindex: 0,
      onclick: (e) => { if (!e.target.closest(".acts")) open(); },
      onkeydown: (e) => { if ((e.key === "Enter" || e.key === " ") && e.target === e.currentTarget) { e.preventDefault(); open(); } },
    },
      heroIcon(p.hero),
      el("span", { class: "t" }, heroName(p.hero)),
      el("span", { class: "mid" }, String(m.match_id)),
      el("span", { class: "name", title: p.player_name || null }, p.player_name),
      el("span", { class: "acts" },
        file.exists ? revealButton(file.path) : null,
        iconButton(TRASH_ICON, { class: "reveal del", title: t("videos.deleteOne.button"), onclick: remove })),
    ));
}

/** 合集封面的底图取第几秒：片头标题卡 3 秒（`media::intro::TITLE_SECS`），第一场的换场标签 2.6 秒起淡出，都过了 */
const CMP_BG_AT = 7;

/** 合集封面（2026-12-10 用户选的方案 B，和集锦封面一套）：排版照片头标题卡，画面压暗做底，
 *  居中金色「DOTA 2 合集」、合集名、用到的英雄图一排（比赛多了自动缩小）。是界面上画的，视频文件不动。
 *  之前直接用片头标题卡那一帧，缩小后字和英雄图都太小 */
function compilationCover(c, img) {
  img.classList.add("bg");
  // 名字长（大约一行放不下 9 个中文字）就用小一号的字，和片头标题卡一样缩字号，最多两行
  const width = [...c.name].reduce((w, ch) => w + (ch.charCodeAt(0) > 0x2e7f ? 1 : 0.55), 0);
  return el("div", { class: "cover cmp" },
    img,
    el("div", { class: "tx" },
      el("div", { class: "k" }, t("videos.cmpLabel")),
      el("div", { class: width > 8.5 ? "h long" : "h" }, c.name),
      el("div", { class: "row", style: `--n:${Math.max(c.matches.length, 1)}` }, c.matches.map((m) => heroPic(m.hero, "p")))));
}

/** 合集的缩略图：封面（`compilationCover`），右下时长，点了播放；文件不在了写「文件不存在」。
 *  高光视频的合集卡片和合集页（made.js）顶上用的是同一个，要放在 `.vid` 里（样式都挂在它下面） */
export function compilationThumb(c) {
  const img = el("img", { alt: "" });
  const th = el("div", { class: "th", title: c.path },
    compilationCover(c, img),
    c.exists ? el("div", { class: "play" }, el("span", {}, "▶")) : el("div", { class: "gone" }, t("videos.missingShort")),
    c.secs ? el("span", { class: "len" }, clock(c.secs)) : null);
  if (c.exists) {
    loadThumb(img, c.path, CMP_BG_AT);
    th.addEventListener("click", () => play(c.path, [el("span", { class: "hk-hero" }, c.name), el("span", { class: "hk-kind" }, t("videos.cmpTag"))]));
  }
  return th;
}

/** 删一个合集：先问一句，文件移到回收站、记录里去掉，然后回高光视频。卡片上的垃圾桶和合集页的「删除」都用它 */
export async function removeCompilation(c, nav) {
  if (!(await askDelete(nav.dialog, t("videos.deleteOne.title"), t("videos.deleteOne.what", { name: c.name })))) return;
  try {
    await api.deleteCompilation(c.path);
    nav.videos();
  } catch (e) {
    alert(e.message);
  }
}

/** 一个合集一张卡片（2026-12-10 起，在最上面一组「合集」里）：缩略图是封面（`compilationThumb`），右下时长，点了播放；
 *  下面两行和单场卡片一样：左上合集名、右上做好的日期；
 *  左下用到的英雄小图标（不写几场，2026-12-10 用户定），右下「在文件夹中显示」和删除。
 *  下面这一块点了去合集页（made.js，2026-12-12 起）：集锦卡片点了去比赛页，合集有好几场，去不了某一场，
 *  原来这一块点了没反应。试过的方案：点英雄图标去那一场（同一个英雄打了好几场时图标一样，分不清）、
 *  弹出比赛列表（用户：弹出不好，补一个页面） */
function compilationCard(c, nav) {
  const th = compilationThumb(c);
  const remove = () => removeCompilation(c, nav);
  const open = () => nav.openMade(c.path);
  return el("div", { class: "vid" }, th,
    el("div", {
      class: "cinfo", role: "link", tabindex: 0,
      onclick: (e) => { if (!e.target.closest(".acts")) open(); },
      onkeydown: (e) => { if ((e.key === "Enter" || e.key === " ") && e.target === e.currentTarget) { e.preventDefault(); open(); } },
    },
      el("span", { class: "t", title: c.name }, c.name),
      el("span", { class: "d" }, date(c.time).split(" ")[0]),
      el("span", { class: "heroes" }, c.matches.map((m) => heroIcon(m.hero, true))),
      el("span", { class: "acts" },
        c.exists ? revealButton(c.path) : null,
        iconButton(TRASH_ICON, { class: "reveal del", title: t("videos.deleteOne.button"), onclick: remove }))));
}

/** 一场比赛里一个英雄的所有视频：单段（2026-11-18 前留下的）和成品、集锦 */
function heroVideos(m, p) {
  const out = [];
  for (const c of p.clips) {
    // 2026-11-16 之前的记录没有类别，当成击杀片段。内容写「击杀」「助攻」，时间是起止
    const kind = c.kind ?? "kill";
    if (c.file) out.push({ m, p, file: c.file, time: c.time, secs: c.end - c.start, kind: t(kind === "assist" ? "scene.assist" : "scene.kill"), when: span(c.start, c.end), clip: { ...c, kind } });
  }
  // 成品和集锦（击杀集锦、三杀、自定义集锦）。以前拼的集锦按以前的叫法（击杀集锦、高光集锦），更早的叫"合集"。
  // 单个时刻原来带开始的游戏时间（「三杀 16:40」），2026-12-03 去掉：用户看不出是什么时间，太迷惑
  for (const comp of p.compilations) {
    const moment = comp.start != null;
    const kind = moment || comp.kind === "custom" || (comp.clips && comp.kind) ? productName(comp.kind) : collectionName(comp.kind);
    out.push({ m, p, file: comp.file, time: comp.time, secs: comp.secs ?? (moment ? comp.end - comp.start : 0), kind, when: null });
  }
  return out;
}

/** 删除前问一句，同意返回 true。删除都是把视频移到回收站、记录里去掉：原来整场删除时可以只去掉记录、
 * 留着文件（确认框里的勾），2026-11-19 用户定不要这个选项。删错了还能从回收站找回 */
function askDelete(dialog, title, what) {
  return new Promise((resolve) => {
    const onCancel = () => resolve(false);
    const done = (ok) => { dialog.removeEventListener("cancel", onCancel); dialog.close(); resolve(ok); };
    dialog.replaceChildren(
      el("h2", {}, title),
      el("p", {}, what),
      el("div", { class: "dialog-actions" },
        el("button", { type: "button", onclick: () => done(false) }, t("settings.cancel")),
        el("button", { type: "button", class: "primary", onclick: () => done(true) }, t("videos.delete.ok")),
      ),
    );
    dialog.addEventListener("cancel", onCancel, { once: true });
    if (dialog.open) dialog.close();
    dialog.showModal();
  });
}

/** 高光视频：所有视频一整片网格，最近录的在前（2026-11-25 用户定；原来一场比赛的一个英雄一块、右上角删整块，
 *  窗口宽的时候右边大半空着）。删视频只在卡片上一个一个删。录完的结果 2026-11-17 起在录制页上原地显示 */
export async function showVideos(view, nav) {
  const alive = nav?.alive ?? (() => true);
  view.replaceChildren(el("div", { class: "loading" }, "…"));
  const [list, made] = await Promise.all([
    api.recordedMatches().catch((e) => {
      if (alive()) view.replaceChildren(el("div", { class: "card error" }, e.message));
      return null;
    }),
    api.compilations().catch(() => []),
  ]);
  if (!list || !alive()) return;
  // 标题旁不写「5 场比赛 · 6 个视频」（2026-11-25 用户定，和比赛录像页一起去掉）
  const head = () => el("div", { class: "page-head" }, el("h1", {}, t("nav.videos")));
  const all = list.flatMap((m) => m.players.flatMap((p) => heroVideos(m, p)));
  if (!all.length && !made.length) {
    view.replaceChildren(head(), el("div", { class: "card" }, el("p", { class: "muted", style: "margin:0" }, t("videos.empty"))));
    return;
  }
  all.sort((a, b) => b.time - a.time);
  // 有合集时分两组：最上面「合集」，下面「集锦」（单场的视频，2026-12-10 用户定，起初叫「单场视频」）；没有合集就和原来一样一整片
  const singles = all.length ? el("div", { class: "vid-grid" }, all.map((v) => videoCard(v, nav))) : "";
  if (!made.length) {
    view.replaceChildren(head(), singles);
    return;
  }
  view.replaceChildren(head(),
    el("div", { class: "vgroup" }, t("videos.group.cmp")),
    el("div", { class: "vid-grid" }, made.map((c) => compilationCard(c, nav))),
    all.length ? el("div", { class: "vgroup" }, t("videos.group.single")) : "",
    singles);
}

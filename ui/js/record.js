// 录制：开始前确认 → 进度（事件来自 Rust 的 pipeline）→ 录完进度页原地变成结果（2026-11-17 用户定：
// 原来录完跳到"已录视频"、顶上显示结果卡片，用户觉得不好，改成在这个页面的基础上改文字）。
// 录制中可以切到别的页面，回到进度页时按保存的状态重画
// Dota 放在最前面录，发给它的点击和按键被拦下；Dota 左上角有置顶的进度窗（overlay.js），那里和这里都能停止
import * as api from "./api.js";
import { resolve, t, uiText } from "./i18n.js";
import { clock, el, heroIcon, heroName, heroPic, heroStrips, length, span } from "./format.js";
import { describe } from "./events.js";
import { settings } from "./state.js";

const listen = (name, fn) => window.__TAURI__.event.listen(name, (e) => fn(e.payload));

/** 开始前的确认框，返回用户是否点了开始 */
export function confirmStart(dialog, { count, secs, minutes, overwrite, matches }) {
  return new Promise((done) => {
    const onCancel = () => done(false);
    const close = (ok) => { dialog.removeEventListener("cancel", onCancel); dialog.close(); done(ok); };
    const native = settings.capture === "native";
    // 2026-11-20 起：一句录多少、多久，下面几条短要点。原来是四段话，最要紧的「录制时先别用电脑」埋在中间
    dialog.replaceChildren(
      el("h2", {}, t("rec.confirm.title")),
      // 合集（`matches` 场比赛）多说一句几场
      el("p", { class: "confirm-what" }, t(matches ? "cmp.confirm.what" : "rec.confirm.what", { n: count, matches, secs: length(secs), minutes })),
      el("ul", { class: "confirm-points" },
        el("li", { class: "key" }, t("rec.confirm.window")),
        el("li", {}, t("rec.confirm.block")),
        el("li", {}, t(native ? "rec.confirm.restartNative" : "rec.confirm.restart1080"))),
      // replaceChildren 会把 null 写成文字 "null"，没有就放空字符串
      overwrite ? el("p", { class: "muted" }, t("rec.confirm.overwrite", { n: overwrite })) : "",
      el("div", { class: "dialog-actions" },
        el("button", { type: "button", onclick: () => close(false) }, t("settings.cancel")),
        el("button", { type: "button", class: "primary", onclick: () => close(true) }, t("rec.confirm.start")),
      ),
    );
    dialog.addEventListener("cancel", onCancel, { once: true });
    if (dialog.open) dialog.close();
    dialog.showModal();
  });
}

/** 录制中途的是/否问题（例如要不要重启游戏） */
// 正在主窗口上问的问题：置顶对话框那边先回答了，就把这边收起（返回 null，不再回答一次）
let asking = null;

function ask(dialog, question, id) {
  return new Promise((done) => {
    const onCancel = () => { asking = null; done(false); };
    const close = (yes) => { dialog.removeEventListener("cancel", onCancel); asking = null; dialog.close(); done(yes); };
    asking = { id, close: () => close(null) };
    dialog.replaceChildren(
      el("h2", {}, t("rec.ask.title")),
      // 问题是「@键名 {参数}」（Rust 侧 pipeline::Ask），按当前语言翻译
      el("p", {}, uiText(question)),
      el("div", { class: "dialog-actions" },
        el("button", { type: "button", onclick: () => close(false) }, t("rec.ask.no")),
        el("button", { type: "button", class: "primary", onclick: () => close(true) }, t("rec.ask.yes")),
      ),
    );
    dialog.addEventListener("cancel", onCancel, { once: true });
    if (dialog.open) dialog.close();
    dialog.showModal();
  });
}

// 正在录的这一次：状态不跟着页面走。录制中可以切到别的页面（2026-11-10 放开：录制不再暂停，点主窗口不影响录制），
// 点导航上的"录制中"回到进度页，按这里的状态重画。null = 没在录
// { matchId, hero, clips（plan 的片段行）, current（正在录的片段序号）, done（录好的序号）, started（开录的时刻）,
//   step, bar（这一段的进度 0–1；null = 还没开始录）, frames: [已录帧, 共几帧], log: [文字], stopping,
//   videos（片段录完后要生成的视频的文件名；空 = 没有「生成视频」这一步）, compiling（正在生成第几个）,
//   encode: [已编码秒数, 视频总秒数],
//   result（录完后 Rust 发来的结果；有它就是录完了，进度页显示结果），
//   cmp（录的是合集时才有，见 `startCompilation`） }
let rec = null;
/** 当前进度页的刷新函数（切走后它的元素已经不在文档里，调了也不显示） */
let page = null;

/** 正在录的比赛 ID（合集为 0）；没在录（包括已经录完）返回 null */
export function recordingMatch() {
  return rec && !rec.result ? rec.matchId : null;
}

/** 录制徽章当前阶段（供切换语言后恢复导航栏标记文字） */
export function recordingPhase() {
  if (!rec || rec.result) return null;
  return rec.stopping ? "stopping" : rec.compiling ? "compiling" : "recording";
}

/** 录完的结果是哪种：录完 / 停止 / 出错 */
const resultKind = (f) => (f.error ? "error" : f.cancelled ? "stopped" : "done");
/** 合集录完的结果：另有「有场次没录成」（partial，没停、没出错，但有场次没录成，所以没合成） */
const cmpKind = (f) => (!f.error && !f.cancelled && f.failed?.length ? "partial" : resultKind(f));

/** 开始录制：`clips` 是要录的片段（plan 返回的行），`camera` 是比赛页上选的镜头。
 * 录制结束调 `onFinished(结果)`；没能开始调 `onFailed(原因)` */
export function startRecording(dialog, { matchId, player, hero, clips, products = [], camera, compile, onFinished, onFailed }) {
  return follow(dialog, fresh({ matchId, hero, clips }), {
    call: () => api.startRecording(matchId, player, clips.map((c) => c.index), products, camera, compile, resolve(settings.language)),
    isMine: (f) => !f.compilation && f.match_id === matchId,
    onFinished,
    onFailed,
  });
}

/** 开始录合集（2026-12-10 起）：`draft` 是合集页的待录片段（`compilation_draft`），还没录的按场次录，录完合成。
 * `onlyRecorded`：不录了，只用已经录好的片段合成（录制结果页的「用已录的合成」），没录的不进视频，页面上也不列。
 * 片段序号在整个合集里连着数（和 Rust 侧 `start_compilation` 给的一样，`clip_started` 的 index 对得上）；录好的一开始就算录完 */
export function startCompilation(dialog, { draft, camera, onlyRecorded = false, onFinished, onFailed }) {
  let n = 0;
  let groups = draft.groups.map((g) => ({ ...g, clips: g.clips.filter((c) => !onlyRecorded || c.recorded).map((c) => ({ ...c, index: ++n })) }));
  groups = groups.filter((g) => g.clips.length);
  const clips = groups.flatMap((g, gi) => g.clips.map((c) => ({ ...c, group: gi })));
  const mine = fresh({ matchId: 0, hero: groups[0]?.hero, clips });
  // name：合集名；groups：一场一组（片段带序号）；todo：要录的场次（有没录的片段的组的序号），和 match_started 的 n 对应；
  // group：正在录哪一组；failed：没录成的组 → {error, error_kind}
  mine.cmp = {
    name: draft.name.trim() || t("cmp.defaultName"),
    groups,
    onlyRecorded,
    todo: groups.map((g, gi) => (g.clips.some((c) => !c.recorded) ? gi : -1)).filter((gi) => gi >= 0),
    group: null,
    failed: new Map(),
  };
  for (const c of clips) if (c.recorded) mine.done.add(c.index);
  // 要生成的视频一开始就有（步骤条、「要生成的视频」不用等 record-started）
  mine.videos = [mine.cmp.name];
  return follow(dialog, mine, {
    call: () => api.startCompilation(camera, onlyRecorded, resolve(settings.language)),
    isMine: (f) => f.compilation,
    onFinished,
    onFailed,
  });
}

const fresh = ({ matchId, hero, clips }) => ({ matchId, hero, clips, current: null, done: new Set(), started: null, step: t("rec.starting"), bar: null, frames: null, log: [], stopping: false, videos: [], compiling: null, encode: null });

/** 跟着一次录制：听录制事件更新 `rec`、等录完。`call` 让 Rust 开始录；`isMine(结果)`：查询到的结果是不是这一次的。
 * 录制结束调 `onFinished(结果)`；没能开始调 `onFailed(原因)` */
async function follow(dialog, mine, { call, isMine, onFinished, onFailed }) {
  rec = mine;
  const update = () => page?.();
  let poll = null;
  const unlisten = [];
  // 录完：保留这次的状态，进度页原地改成结果。`record-finished` 和下面的查询谁先到用谁，只处理一次
  const finish = (f, how) => {
    if (mine.result) return;
    clearInterval(poll);
    unlisten.splice(0).forEach((u) => u());
    asking?.close();
    api.writeLog("界面", `${how}：${f.compilation ? "合集" : `比赛 ${f.match_id}`}`).catch(() => {});
    // 合集里没录成的场次（按比赛、玩家认）
    if (mine.cmp) {
      for (const x of f.failed ?? []) {
        const gi = mine.cmp.groups.findIndex((g) => g.match_id === x.match_id && g.player === x.player);
        if (gi >= 0) mine.cmp.failed.set(gi, x);
      }
    }
    mine.result = f;
    mine.current = null;
    update();
    onFinished(f);
  };

  try {
    // 顺序注册并在失败时清理已注册的监听，防止 Promise.all 半途报错泄漏监听
    unlisten.push(await listen("record-started", (s) => {
      if (rec !== mine) return;
      mine.estimated = s.estimated_secs;
      if (!mine.cmp) mine.videos = s.videos ?? [];
      update();
    }));
    unlisten.push(await listen("record-event", (e) => {
      if (rec !== mine) return;
      const text = describe(e);
      if (text) mine.log.push(text);
      if (e.kind === "recording") mine.started = Date.now();
      // 收尾时没恢复成功的，结果里要告诉用户
      else if (e.kind === "window_size_not_restored") mine.sizeNotRestored = text;
      else if (e.kind === "restore_failed") mine.restoreFailed = text;
      else if (e.kind === "clip_started") {
        mine.current = e.index; mine.bar = null; mine.frames = null;
        const c = mine.cmp && mine.clips.find((x) => x.index === e.index);
        if (c) { mine.cmp.group = c.group; mine.hero = mine.cmp.groups[c.group].hero; }
      }
      // 合集换下一场（加载录像）、某场没录成（接着录下一场）
      else if (e.kind === "match_started" && mine.cmp) {
        const gi = mine.cmp.todo[e.n - 1];
        if (gi != null) { mine.cmp.group = gi; mine.hero = mine.cmp.groups[gi].hero; }
        mine.current = null; mine.bar = null; mine.frames = null;
      }
      else if (e.kind === "match_failed" && mine.cmp) {
        const gi = mine.cmp.todo[e.n - 1];
        if (gi != null) mine.cmp.failed.set(gi, { error: e.reason, error_kind: e.fail });
        mine.current = null; mine.bar = null; mine.frames = null;
      }
      else if (e.kind === "clip_done") mine.done.add(e.index);
      // 这一段的进度：按游戏报来的帧数走
      else if (e.kind === "segment_started") { mine.bar = 0; mine.frames = [0, e.frames]; }
      else if (e.kind === "segment_progress") { mine.bar = e.frames / e.total; mine.frames = [e.frames, e.total]; }
      else if (e.kind === "segment_done") mine.bar = 1;
      // 片段录完、游戏已经退了，开始生成视频：页面换成「正在生成视频」。原来标题、导航还写「录制中」，
      // 大字停在最后一个片段上（2026-12-03 用户：录制完了，为啥还显示录制中）
      else if (e.kind === "compiling") {
        mine.compiling = { n: e.n, total: e.total, name: e.name };
        mine.current = null; mine.bar = 0; mine.frames = null; mine.encode = null;
        const badge = document.getElementById("recording-badge");
        if (badge && !mine.stopping) badge.textContent = t("nav.compiling");
      }
      // 生成视频的进度：ffmpeg 编到第几秒（2026-12-07 起，原来这一步没有进度）
      else if (e.kind === "compile_progress" && mine.compiling?.n === e.n && !mine.stopping) {
        mine.bar = e.total > 0 ? e.secs / e.total : 0;
        mine.encode = [e.secs, e.total];
      }
      if (text && e.kind !== "clip_started") mine.step = text;
      update();
    }));
    // 点了停止：标题、提示条、导航上的标记都改成「正在停止」，大字跟着收尾的事件走（让游戏退出、改回窗口大小）。
    // 2026-12-02 游戏卡死，停止收尾了 4 分钟，标题和导航一直写着「录制中」，用户以为没停下来
    unlisten.push(await listen("record-stopping", () => {
      if (rec !== mine) return;
      mine.stopping = true;
      asking?.close();
      // 生成视频时停止：游戏早就退了，只是停下编码
      mine.step = t(mine.compiling ? "rec.stoppingMaking" : "rec.stopping");
      if (mine.compiling) { mine.bar = null; mine.encode = null; }
      const badge = document.getElementById("recording-badge");
      if (badge) badge.textContent = t("nav.stopping");
      update();
    }));
    unlisten.push(await listen("record-confirm", async (q) => {
      if (rec !== mine) return;
      const yes = await ask(dialog, q.question, q.id);
      if (yes !== null) api.answerConfirm(q.id, yes).catch(() => {});
    }));
    unlisten.push(await listen("record-confirm-done", (id) => {
      if (rec !== mine) return;
      if (asking?.id === id) asking.close();
    }));
    unlisten.push(await listen("record-finished", (f) => {
      if (rec !== mine) return;
      finish(f, "收到录完");
    }));

    await call();
    // 保底：每 3 秒问一次后台还在不在录，不录了就直接取结果，免得 `record-finished` 万一没送到就一直停在「录制中」。
    // 2026-11-18/19 页面要点一下窗口才收到「录完了」：是录完后又切了一次前台，之后页面和后台之间的消息
    // （包括这里的查询）都卡住，2026-11-19 起桌面应用录完不再切（`Options::return_focus`）
    poll = setInterval(async () => {
      if (mine.result || (await api.isRecording().catch(() => true))) return;
      const f = await api.recordResult().catch(() => null);
      if (f && isMine(f)) finish(f, "没收到录完的消息，查询后才知道录完了");
    }, 3000);
    if (mine.result) clearInterval(poll);
  } catch (e) {
    unlisten.splice(0).forEach((u) => u());
    asking?.close();
    if (rec === mine) {
      rec = null;
      page = null;
    }
    onFailed(e.message ?? String(e));
  }
}

/** 进度页（2026-11-11 改版）：上面是正在录的片段（英雄大图、时间、被杀英雄、这一段的进度），
 * 下面一排小卡片是全部片段的状态，详细记录折叠起来。按 `rec` 画，录制状态变了就重画会变的部分。
 * 要生成视频时分两步（2026-12-07 起）：标题下的步骤条「① 录制片段 — ② 生成视频」，片段卡片下面列出要生成的视频；
 * 第二步大卡片显示正在生成的视频和真实的编码进度（原来片段录完就没有进度了，只在折叠的记录里有一行）。
 * 录完原地改文字：标题、中间大字换成结果，「停止录制」收起，左上角出现「← 已录视频」（`onVideos`）——
 * 和比赛页的返回一样固定在顶部，鼠标侧键也能用（2026-11-17 用户定：原来右上的蓝色「查看视频」按钮位置和说法都怪）。
 * 录合集时（2026-12-10 起，`rec.cmp`）：标题旁是合集名、第几场、第几个片段；英雄大图跟着正在录的那场换；
 * 全部片段按场次分组，每组右边是这场的状态；有场次没录成（或停下、出错）时给「重试没录成的」「用已录的 N 场合成」
 * （`cmp.retry`、`cmp.useRecorded`），左上角回合集页（`cmp.back`），做好了才回高光视频 */
export function showRecording(view, { onVideos, onRetry, cmp = {}, onCleanup }) {
  const title = el("h1", {}, t("rec.title"));
  const meta = el("span", { class: "meta rec-meta" });
  // 标题旁：英雄名（亮）、比赛 ID、第几个片段、用时，用间距分开（2026-11-25 起，原来用「·」连成一串）
  const setMeta = (...parts) => meta.replaceChildren(...parts.filter(Boolean).map((x, i) => el("span", { class: i === 0 ? "rm-hero" : "" }, x)));
  const stopBtn = el("button", {
    type: "button",
    onclick: () => { stopBtn.disabled = true; api.stopRecording().catch(() => {}); },
  }, t("rec.stop"));
  // 合集没做好时回合集页（录好的片段、没录的都在那里），其他回高光视频
  const backToCmp = () => Boolean(rec?.cmp && rec.result && !rec.result.products && cmp.back);
  const goBack = () => (backToCmp() ? cmp.back() : onVideos());
  const backBtn = el("button", { type: "button", class: "back", onclick: () => goBack() }, t("nav.backVideos"));
  const backBar = el("div", { class: "back-bar", hidden: true }, backBtn);
  // 录完后鼠标侧键的"后退"也去已录视频；切走后（页面元素不在文档里）就卸掉
  const onMouseBack = (e) => {
    if (!backBar.isConnected) {
      document.removeEventListener("mouseup", onMouseBack);
      return;
    }
    if (e.button === 3 && !backBar.hidden) {
      e.preventDefault();
      document.removeEventListener("mouseup", onMouseBack);
      goBack();
    }
  };
  document.addEventListener("mouseup", onMouseBack);
  onCleanup?.(() => document.removeEventListener("mouseup", onMouseBack));
  const stepper = el("div", { class: "stepper", hidden: true });
  const warn = el("p", { class: "warn" });
  const lbl = el("span", { class: "lbl" });
  const big = el("span", { class: "big" });
  const victims = el("span", { class: "hero-icons" });
  const fill = el("div", { class: "bar-fill" });
  const barBox = el("div", { class: "bar", hidden: true }, fill);
  const pct = el("div", { class: "pct" });
  const note = el("div", { class: "note", hidden: true });
  const steps = el("div", { class: "rec-steps" });
  const clipsHint = el("p", { class: "sub" }, t("rec.allClipsHint"));
  const videosHead = el("h2", { class: "rec-videos-head", hidden: true }, t("rec.videos"));
  const videosHint = el("p", { class: "sub", hidden: true }, t("rec.videosHint"));
  const videos = el("div", { class: "rec-steps rec-videos", hidden: true });
  const log = el("ol", { class: "log" });
  const logTitle = el("summary", {});
  // 英雄大图。录合集时（2026-12-10 用户选的 A）：在录某一场时是那场的英雄，换场就换；
  // 没在录哪一场（启动游戏、生成视频、录完）时是合集里几个英雄斜切拼在一起。
  // 原来录完停在最后一场的英雄上，看着像只录了那个英雄
  const picKey = () => {
    if (!rec) return "";
    const c = rec.cmp;
    return c && (rec.result || rec.compiling || c.onlyRecorded || c.group == null) ? "*" : rec.hero ?? "";
  };
  const picBox = el("div");
  let shownPic = null;
  const syncPic = () => {
    const key = picKey();
    if (key === shownPic) return;
    shownPic = key;
    picBox.replaceChildren(key === "*" ? heroStrips(rec.cmp.groups.map((g) => g.hero)) : key ? heroPic(key) : "");
  };
  syncPic();
  view.replaceChildren(
    backBar,
    el("div", { class: "page-head" }, title, meta, el("div", { class: "spacer" }), stopBtn),
    stepper,
    warn,
    el("div", { class: "card" }, el("div", { class: "rec-now" },
      picBox,
      el("div", { class: "what" }, lbl, big, victims, barBox, pct, note),
    )),
    el("div", { class: "card" }, el("h2", {}, t("rec.allClips")), clipsHint, steps, videosHead, videosHint, videos),
    el("details", { class: "card rec-log" }, logTitle, log),
  );
  // 录完：标题、按钮、中间大字换成结果；下面的片段卡片和详细记录照旧
  const finished = (f) => {
    if (rec.cmp) return finishedCmp(f);
    const kind = resultKind(f);
    title.textContent = t(`rec.title.${kind}`);
    setMeta(heroName(rec.hero), String(rec.matchId), t("rec.used", { time: clock(f.elapsed_secs) }));
    stopBtn.hidden = true;
    backBar.hidden = false;
    warn.hidden = true;
    lbl.textContent = "";
    big.className = `big result-${kind}`;
    big.style.fontSize = "24px";
    big.textContent = {
      // 做了成品（集锦、时刻）就说生成了几个视频，单段拼完已经删了
      done: f.products ? t("rec.result.doneProducts", { n: f.products }) : t("rec.result.done", { n: f.completed.length }),
      // 桌面应用只有一种停法（点了停止），不再写原因（原来是「已停止：点了停止」），2026-11-20 用户定叫「手动停止」
      stopped: t("rec.result.stoppedManual"),
      error: t("rec.result.error"),
    }[kind];
    victims.replaceChildren();
    barBox.hidden = true;
    pct.replaceChildren();
    // 用时只在标题旁写一次（「用时 0:21」）；这里原来还写「用时 0.4 分钟」，两处格式不一样，2026-11-20 去掉
    const sub = [t("rec.result.progress", { done: f.completed.length, total: f.selected.length })];
    // 恢复没成功就不说「游戏设置已恢复」，下面单独说哪里没恢复、要怎么改（2026-11-20 启动中途停止时窗口大小没改回去，却写着已恢复）
    const unrestored = [rec.sizeNotRestored, rec.restoreFailed].filter(Boolean);
    if (kind !== "done" && !unrestored.length) sub.push(t("rec.result.restored"));
    if (f.game_open) sub.push(t(kind === "done" ? "rec.result.gameOpen" : "rec.result.gameKept"));
    note.hidden = false;
    note.replaceChildren(
      el("p", { class: "muted" }, sub.join(" ")),
      // 出错：先说翻译好的原因（认得出的几类，pipeline::Fail），录制流程给的原文（中文、偏技术）收在「详细信息」里
      f.error ? el("p", { class: "error" }, t(`rec.fail.${f.error_kind ?? "other"}`)) : "",
      f.error ? el("details", { class: "fail-detail" }, el("summary", {}, t("rec.fail.detail")), el("p", { class: "muted" }, f.error)) : "",
      f.history_error ? el("p", { class: "error" }, t("rec.result.historyError", { error: f.history_error })) : "",
      ...unrestored.map((text) => el("p", { class: "error" }, text)),
      // 停止或出错了：去比赛页，上次选的都勾好，改不改都行（已录视频里不再提示没录成的，2026-11-20 用户定）
      kind !== "done" && onRetry ? el("div", { class: "retry" }, el("button", { type: "button", class: "primary", onclick: onRetry }, t("rec.result.retry"))) : "",
    );
  };
  // 合集录完（2026-12-10 起）：做好了说生成了合集；有场次没录成说哪场、为什么，给「重试没录成的」「用已录的 N 场合成」；
  // 停下、出错时也给这两个（录好的片段都留在合集里）
  const finishedCmp = (f) => {
    const c = rec.cmp;
    const kind = cmpKind(f);
    title.textContent = t(`rec.title.${kind}`);
    setMeta(c.name, t("videos.cmpMatches", { n: c.groups.length }), t("rec.used", { time: clock(f.elapsed_secs) }));
    stopBtn.hidden = true;
    backBar.hidden = false;
    backBtn.textContent = t(backToCmp() ? "rec.cmp.backCmp" : "nav.backVideos");
    // 有场次没录成：游戏已经退了，提示条换成平常的灰色告诉用户可以用电脑了
    warn.hidden = !(kind === "partial" && !f.game_open);
    warn.textContent = t("rec.cmp.gameQuit");
    warn.classList.add("calm");
    lbl.textContent = "";
    big.className = `big result-${kind === "partial" ? "stopped" : kind}`;
    big.style.fontSize = "24px";
    big.textContent = {
      done: t("rec.cmp.done"),
      partial: t("rec.cmp.partial", { total: c.groups.length, ok: c.groups.length - c.failed.size }),
      stopped: t("rec.result.stoppedManual"),
      error: t("rec.result.error"),
    }[kind];
    victims.replaceChildren();
    barBox.hidden = true;
    pct.replaceChildren();
    const has = (g) => g.clips.some((x) => rec.done.has(x.index));
    const recordedGroups = c.groups.filter(has).length;
    const missing = c.groups.some((g) => g.clips.some((x) => !rec.done.has(x.index)));
    const reason = (x) => (x.error_kind ? t(`rec.fail.${x.error_kind}`) : x.error);
    const sub = [];
    if (kind === "done") sub.push(t("rec.cmp.doneNote", { done: f.completed.length, total: f.selected.length }));
    if (kind === "stopped" || kind === "error") {
      sub.push(t("rec.result.progress", { done: rec.done.size, total: rec.clips.length }));
      const unrestored = [rec.sizeNotRestored, rec.restoreFailed].filter(Boolean);
      if (!unrestored.length && !c.onlyRecorded) sub.push(t("rec.result.restored"));
    }
    if (f.game_open) sub.push(t(kind === "done" ? "rec.result.gameOpen" : "rec.result.gameKept"));
    note.hidden = false;
    note.replaceChildren(
      sub.length ? el("p", { class: "muted" }, sub.join(" ")) : "",
      ...[...c.failed].map(([gi, x]) => el("p", { class: "error" },
        t("rec.cmp.failedOne", { n: gi + 1, hero: heroName(c.groups[gi].hero), id: c.groups[gi].match_id, reason: reason(x) }))),
      f.error ? el("p", { class: "error" }, t(`rec.fail.${f.error_kind ?? "other"}`)) : "",
      f.error ? el("details", { class: "fail-detail" }, el("summary", {}, t("rec.fail.detail")), el("p", { class: "muted" }, f.error)) : "",
      f.history_error ? el("p", { class: "error" }, t("rec.result.historyError", { error: f.history_error })) : "",
      ...[rec.sizeNotRestored, rec.restoreFailed].filter(Boolean).map((text) => el("p", { class: "error" }, text)),
      kind === "done" ? "" : el("p", { class: "muted" }, t(kind === "partial" ? "rec.cmp.keep" : kind === "stopped" ? "rec.cmp.stoppedKeep" : "rec.cmp.errorKeep")),
      kind === "done" || !cmp.retry ? "" : el("div", { class: "choice" },
        // 还有没录的：再录一次只录没录的；都录好了（合成时停下、出错）：重新合成
        el("button", { type: "button", class: "primary", onclick: cmp.retry }, t(!missing ? "cmp.make" : kind === "partial" ? "rec.cmp.retry" : "rec.cmp.continue")),
        missing && recordedGroups ? el("button", { type: "button", onclick: cmp.useRecorded }, t("rec.cmp.useRecorded", { n: recordedGroups })) : ""),
    );
  };
  // 录制中：标题旁的进度、正在录的片段和这一段的进度条
  const progress = () => {
    const total = rec.clips.length;
    const n = rec.current == null ? 0 : rec.clips.findIndex((c) => c.index === rec.current) + 1;
    const making = rec.compiling && !rec.stopping ? rec.compiling : null;
    const elapsed = rec.started ? t("rec.elapsed", { time: clock((Date.now() - rec.started) / 1000) }) : null;
    const g = rec.cmp?.group;
    if (rec.cmp) {
      // 合集：合集名（亮）、第几场、第几个片段（在整个合集里数）、已用
      setMeta(rec.cmp.name,
        !making && g != null ? t("rec.cmp.matchNth", { n: g + 1, total: rec.cmp.groups.length }) : null,
        making ? t("rec.videoNth", { n: making.n, total: making.total }) : n ? t("rec.nth", { n: rec.current, total }) : null,
        elapsed);
    } else {
      setMeta(heroName(rec.hero), String(rec.matchId),
        making ? t("rec.videoNth", { n: making.n, total: making.total }) : n ? t("rec.nth", { n, total }) : null,
        elapsed);
    }
    syncPic();
    stopBtn.disabled = rec.stopping;
    stopBtn.textContent = t(rec.compiling ? "rec.stopMaking" : "rec.stop");
    title.textContent = t(rec.stopping ? "rec.title.stopping" : making ? "rec.title.compiling" : "rec.title");
    // 预计时长还没报来（刚点开始的一瞬间）就先不写还要多久
    const win = rec.cmp ? "rec.cmp.window" : "rec.window";
    warn.textContent = rec.stopping ? t(rec.compiling ? "rec.stoppingMakingHint" : "rec.stoppingHint") : making || rec.cmp?.onlyRecorded ? t("rec.compilingHint")
      : rec.estimated == null ? t(`${win}NoTime`) : t(win, { left: timeLeft() });
    // 游戏已经退出，这条不再是要用户留意的提醒，换成平常的灰色
    warn.classList.toggle("calm", Boolean(rec.compiling));

    const c = rec.clips.find((x) => x.index === rec.current);
    if (making) {
      // 生成视频：小字「生成视频 1 / 2」，大字是视频的内容（文件名 比赛ID_英雄_内容 的最后一截，例如「击杀集锦」）
      lbl.textContent = t("rec.videoNth", { n: making.n, total: making.total });
      big.textContent = videoLabel(making.name);
      big.style.fontSize = "";
      victims.replaceChildren();
    } else if (c && !rec.stopping) {
      lbl.textContent = rec.cmp
        ? t("rec.cmp.nowClip", { m: c.group + 1, hero: heroName(rec.cmp.groups[c.group].hero), n: c.index })
        : t("rec.nowClip", { n: c.index });
      big.textContent = span(c.start, c.end);
      victims.replaceChildren(
        el("span", { class: "lbl", style: "margin-right:6px" }, t("rec.kills")),
        ...(c.victims.length ? c.victims.map((v) => heroIcon(v)) : [el("span", { class: "muted" }, t("scene.roshan"))]),
      );
    } else {
      // 启动游戏、加载录像、正在停下：没有正在录的片段，大字显示现在在做什么
      lbl.textContent = "";
      big.textContent = rec.step;
      big.style.fontSize = "20px";
      victims.replaceChildren();
    }
    if (c && !rec.stopping) big.style.fontSize = "";
    barBox.hidden = rec.bar === null;
    fill.style.width = `${Math.min(100, (rec.bar ?? 0) * 100)}%`;
    pct.replaceChildren(...(making ? [
      el("span", {}, `${Math.round((rec.bar ?? 0) * 100)}%`),
      rec.encode ? el("span", {}, t("rec.encoded", { done: clock(rec.encode[0]), total: clock(rec.encode[1]) })) : "",
    ] : rec.frames ? [
      el("span", {}, t("rec.segmentPct", { pct: Math.round((rec.bar ?? 0) * 100) })),
      el("span", {}, t("rec.frames", { done: rec.frames[0], total: rec.frames[1] })),
    ] : []));
  };
  // 步骤条：① 录制片段 — ② 生成视频。正在做的那步红底，做完的绿色对勾；录完后按结果打勾。没有要生成的视频就不显示
  const drawStepper = () => {
    stepper.hidden = !rec.videos.length;
    if (stepper.hidden) return;
    const f = rec.result;
    const skipClips = Boolean(rec.cmp && !rec.cmp.todo.length);
    const clipsDone = Boolean(rec.compiling) || skipClips || (f && rec.done.size === rec.clips.length);
    // 合集有场次没录成：第一步打「!」，等用户选重试还是用已录的合成
    const s1 = clipsDone ? "ok" : f ? (rec.cmp && cmpKind(f) === "partial" ? "attn" : "") : "on";
    const s2 = f ? (f.products ? "ok" : "") : rec.compiling || skipClips ? "on" : "";
    const item = (state, n, label) => el("span", { class: `s ${state}` }, el("span", { class: "n" }, state === "ok" ? "✓" : state === "attn" ? "!" : String(n)), label);
    const lineState = s2 === "ok" ? " done" : s1 === "ok" && s2 === "on" ? " active" : s1 === "ok" ? " half" : "";
    stepper.replaceChildren(item(s1, 1, t("rec.stepClips")), el("span", { class: `line${lineState}` }), item(s2, 2, t("rec.stepVideos")));
  };
  // 要生成的视频：等待 / 生成中 N% / 已生成；录完后没生成的写「未生成」。成品是全部做好才一起改名的，有一个就是全都有
  const drawVideos = () => {
    const has = rec.videos.length > 0;
    const f = rec.result;
    videosHead.hidden = videos.hidden = !has;
    // 录完后不再是「要生成的」；左上角已经有「← 高光视频」，不再说会出现在哪
    videosHead.textContent = t(f ? "rec.videosResult" : "rec.videos");
    videosHint.textContent = t(rec.cmp ? "rec.cmp.videosHint" : "rec.videosHint");
    videosHint.hidden = !has || Boolean(f);
    // 有成品时单段做完就删了，「会出现在高光视频里」说的是下面的视频
    clipsHint.hidden = has;
    videos.replaceChildren(...rec.videos.map((name, i) => {
      const n = i + 1;
      const done = f ? f.products > 0 : Boolean(rec.compiling) && n < rec.compiling.n;
      const cur = !f && !done && rec.compiling?.n === n;
      const pct = Math.round((rec.bar ?? 0) * 100);
      const label = done ? t("rec.vst.done") : cur ? (rec.stopping ? t("rec.vst.stopping") : t("rec.vst.cur", { pct }))
        : t(f ? (rec.cmp && cmpKind(f) === "partial" ? "rec.vst.choose" : "rec.vst.skipped") : "rec.vst.wait");
      return el("div", { class: `rec-step ${done ? "done" : cur ? "cur" : ""}` },
        el("span", { class: "nm" }, rec.cmp ? rec.cmp.name : videoLabel(name)),
        el("span", { class: "st" }, label));
    }));
  };
  // 横幅上的"还要多久"：预计录制时长减去已经录了多久（还没开始录就是整个预计时长，不含启动游戏），按分钟往上取整
  const timeLeft = () => {
    const left = rec.estimated - (rec.started ? (Date.now() - rec.started) / 1000 : 0);
    return left < 30 ? t("rec.left.soon") : t("rec.left.min", { n: Math.max(1, Math.ceil(left / 60)) });
  };
  // 跳转、切镜头的十几秒里没有进度事件，每秒自己刷新一次，"已用"和"还要多久"才会走；录完或切走就停
  const tick = setInterval(() => {
    if (!big.isConnected || !rec || rec.result) clearInterval(tick);
    else progress();
  }, 1000);
  onCleanup?.(() => clearInterval(tick));
  page = () => {
    if (!rec || !big.isConnected) return;
    if (rec.result) finished(rec.result);
    else progress();
    syncPic();
    drawStepper();
    drawVideos();
    // 录完后没录到的片段写「未录」，不再是「等待」
    const waiting = rec.result ? "rec.st.skipped" : "rec.st.wait";
    const step = (x, no) => {
      const state = rec.done.has(x.index) ? "done" : x.index === rec.current ? "cur" : "";
      const failed = rec.cmp?.failed.has(x.group);
      return el("div", { class: `rec-step ${state}` },
        el("span", { class: "tr" }, no ? el("small", {}, String(x.index)) : null, span(x.start, x.end)),
        el("span", { class: "hero-icons" }, x.victims.length ? x.victims.map((v) => heroIcon(v, true)) : el("span", { class: "muted" }, t("scene.roshan"))),
        el("span", { class: "st" }, t(state === "done" ? "rec.st.done" : state === "cur" ? "rec.st.cur" : failed ? "rec.st.skipped" : waiting)),
      );
    };
    if (rec.cmp) {
      // 合集：一场一组，组头是第几场、英雄、玩家、比赛 ID，右边这场的状态；片段序号在整个合集里数
      steps.className = "";
      steps.replaceChildren(...rec.cmp.groups.map((g, gi) => {
        const list = rec.clips.filter((x) => x.group === gi);
        const failed = rec.cmp.failed.has(gi);
        const [gs, gl] = failed ? ["fail", t("rec.cmp.failed")]
          : list.every((x) => rec.done.has(x.index)) ? ["done", t("rec.st.done")]
            : list.some((x) => x.index === rec.current) || (!rec.result && rec.cmp.group === gi) ? ["cur", t("rec.st.cur")]
              : ["", t(waiting)];
        return el("div", { class: `rgroup${failed ? " failed" : ""}` },
          el("div", { class: "rgroup-head" },
            el("span", { class: "ord" }, t("cmp.nth", { n: gi + 1 })),
            heroIcon(g.hero, true),
            el("b", {}, heroName(g.hero)),
            g.player_name ? el("span", { class: "pn" }, g.player_name) : null,
            el("span", { class: "mid" }, String(g.match_id)),
            el("span", { class: `gst ${gs}` }, gl)),
          el("div", { class: "rec-steps" }, list.map((x) => step(x, true))));
      }));
    } else {
      steps.replaceChildren(...rec.clips.map((x) => step(x, false)));
    }
    // 记录只追加新的几行，免得每半秒整个重画、展开状态和滚动位置跳掉
    for (const text of rec.log.slice(log.children.length)) log.append(el("li", {}, text));
    logTitle.textContent = t("rec.logN", { n: rec.log.length });
  };
  page();
}

/** 视频文件名（比赛ID_英雄_内容，`clips::file_name`）里给人看的那截，例如「击杀集锦」 */
const videoLabel = (name) => name.split("_").slice(2).join("_") || name;

/** 没能开始录制：显示原因和返回按钮 */
export function showRecordingFailed(view, message, back) {
  view.replaceChildren(
    el("button", { type: "button", onclick: back }, t("nav.back")),
    el("div", { class: "card error" }, message),
  );
}

/** 正在录别的时又点了开始录制：说明一下，可以去看进度。返回是否点了"查看进度" */
export function confirmBusy(dialog, matchId) {
  return new Promise((done) => {
    const onCancel = () => done(false);
    const close = (view) => { dialog.removeEventListener("cancel", onCancel); dialog.close(); done(view); };
    dialog.replaceChildren(
      el("h2", {}, t("rec.busy.title")),
      el("p", {}, matchId ? t("rec.busy.what", { id: matchId }) : t("rec.busy.cmp")),
      el("div", { class: "dialog-actions" },
        el("button", { type: "button", onclick: () => close(false) }, t("settings.cancel")),
        el("button", { type: "button", class: "primary", onclick: () => close(true) }, t("rec.busy.view")),
      ),
    );
    dialog.addEventListener("cancel", onCancel, { once: true });
    if (dialog.open) dialog.close();
    dialog.showModal();
  });
}

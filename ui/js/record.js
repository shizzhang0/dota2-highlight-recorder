// 录制：开始前确认 → 进度（事件来自 Rust 的 pipeline）→ 录完进度页原地变成结果（2026-11-17 用户定：
// 原来录完跳到"已录视频"、顶上显示结果卡片，用户觉得不好，改成在这个页面的基础上改文字）。
// 录制中可以切到别的页面，回到进度页时按保存的状态重画
// Dota 放在最前面录，发给它的点击和按键被拦下；Dota 左上角有置顶的进度窗（overlay.js），那里和这里都能停止
import * as api from "./api.js";
import { resolve, t, uiText } from "./i18n.js";
import { clock, el, heroIcon, heroName, heroPic, length, span } from "./format.js";
import { describe } from "./events.js";
import { settings } from "./state.js";

const listen = (name, fn) => window.__TAURI__.event.listen(name, (e) => fn(e.payload));

/** 开始前的确认框，返回用户是否点了开始 */
export function confirmStart(dialog, { count, secs, minutes, overwrite }) {
  return new Promise((done) => {
    const close = (ok) => { dialog.close(); done(ok); };
    const native = settings.capture === "native";
    // 2026-11-20 起：一句录多少、多久，下面几条短要点。原来是四段话，最要紧的「录制时先别用电脑」埋在中间
    dialog.replaceChildren(
      el("h2", {}, t("rec.confirm.title")),
      el("p", { class: "confirm-what" }, t("rec.confirm.what", { n: count, secs: length(secs), minutes })),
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
    dialog.addEventListener("cancel", () => done(false), { once: true });
    dialog.showModal();
  });
}

/** 录制中途的是/否问题（例如要不要重启游戏） */
// 正在主窗口上问的问题：置顶对话框那边先回答了，就把这边收起（返回 null，不再回答一次）
let asking = null;

function ask(dialog, question, id) {
  return new Promise((done) => {
    const close = (yes) => { asking = null; dialog.close(); done(yes); };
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
    dialog.addEventListener("cancel", () => { asking = null; done(false); }, { once: true });
    dialog.showModal();
  });
}

// 正在录的这一次：状态不跟着页面走。录制中可以切到别的页面（2026-11-10 放开：录制不再暂停，点主窗口不影响录制），
// 点导航上的"录制中"回到进度页，按这里的状态重画。null = 没在录
// { matchId, hero, clips（plan 的片段行）, current（正在录的片段序号）, done（录好的序号）, started（开录的时刻）,
//   step, bar（这一段的进度 0–1；null = 还没开始录）, frames: [已录帧, 共几帧], log: [文字], stopping,
//   videos（片段录完后要生成的视频的文件名；空 = 没有「生成视频」这一步）, compiling（正在生成第几个）,
//   encode: [已编码秒数, 视频总秒数],
//   result（录完后 Rust 发来的结果；有它就是录完了，进度页显示结果） }
let rec = null;
/** 当前进度页的刷新函数（切走后它的元素已经不在文档里，调了也不显示） */
let page = null;

/** 正在录的比赛 ID；没在录（包括已经录完）返回 null */
export function recordingMatch() {
  return rec && !rec.result ? rec.matchId : null;
}

/** 录完的结果是哪种：录完 / 停止 / 出错 */
const resultKind = (f) => (f.error ? "error" : f.cancelled ? "stopped" : "done");

/** 开始录制：`clips` 是要录的片段（plan 返回的行），`camera` 是比赛页上选的镜头。
 * 录制结束调 `onFinished(结果)`；没能开始调 `onFailed(原因)` */
export async function startRecording(dialog, { matchId, player, hero, clips, products = [], camera, compile, onFinished, onFailed }) {
  const mine = { matchId, hero, clips, current: null, done: new Set(), started: null, step: t("rec.starting"), bar: null, frames: null, log: [], stopping: false, videos: [], compiling: null, encode: null };
  rec = mine;
  const update = () => page?.();
  let poll = null;
  // 录完：保留这次的状态，进度页原地改成结果。`record-finished` 和下面的查询谁先到用谁，只处理一次
  const finish = (f, how) => {
    if (mine.result) return;
    clearInterval(poll);
    unlisten.forEach((u) => u());
    api.writeLog("界面", `${how}：比赛 ${f.match_id}`).catch(() => {});
    mine.result = f;
    mine.current = null;
    update();
    onFinished(f);
  };
  const unlisten = await Promise.all([
    // 预计要录多久（秒，从开始录算，不含启动游戏），横幅上算还要多久用
    listen("record-started", (s) => {
      rec.estimated = s.estimated_secs;
      rec.videos = s.videos ?? [];
      update();
    }),
    listen("record-event", (e) => {
      const text = describe(e);
      if (text) rec.log.push(text);
      if (e.kind === "recording") rec.started = Date.now();
      // 收尾时没恢复成功的，结果里要告诉用户
      else if (e.kind === "window_size_not_restored") rec.sizeNotRestored = text;
      else if (e.kind === "restore_failed") rec.restoreFailed = text;
      else if (e.kind === "clip_started") { rec.current = e.index; rec.bar = null; rec.frames = null; }
      else if (e.kind === "clip_done") rec.done.add(e.index);
      // 这一段的进度：按游戏报来的帧数走
      else if (e.kind === "segment_started") { rec.bar = 0; rec.frames = [0, e.frames]; }
      else if (e.kind === "segment_progress") { rec.bar = e.frames / e.total; rec.frames = [e.frames, e.total]; }
      else if (e.kind === "segment_done") rec.bar = 1;
      // 片段录完、游戏已经退了，开始生成视频：页面换成「正在生成视频」。原来标题、导航还写「录制中」，
      // 大字停在最后一个片段上（2026-12-03 用户：录制完了，为啥还显示录制中）
      else if (e.kind === "compiling") {
        rec.compiling = { n: e.n, total: e.total, name: e.name };
        rec.current = null; rec.bar = 0; rec.frames = null; rec.encode = null;
        const badge = document.getElementById("recording-badge");
        if (badge && !rec.stopping) badge.textContent = t("nav.compiling");
      }
      // 生成视频的进度：ffmpeg 编到第几秒（2026-12-07 起，原来这一步没有进度）
      else if (e.kind === "compile_progress" && rec.compiling?.n === e.n && !rec.stopping) {
        rec.bar = e.total > 0 ? e.secs / e.total : 0;
        rec.encode = [e.secs, e.total];
      }
      if (text && e.kind !== "clip_started") rec.step = text;
      update();
    }),
    // 点了停止：标题、提示条、导航上的标记都改成「正在停止」，大字跟着收尾的事件走（让游戏退出、改回窗口大小）。
    // 2026-12-02 游戏卡死，停止收尾了 4 分钟，标题和导航一直写着「录制中」，用户以为没停下来
    listen("record-stopping", (reason) => {
      rec.stopping = true;
      // 生成视频时停止：游戏早就退了，只是停下编码
      rec.step = t(rec.compiling ? "rec.stoppingMaking" : "rec.stopping");
      if (rec.compiling) { rec.bar = null; rec.encode = null; }
      const badge = document.getElementById("recording-badge");
      if (badge) badge.textContent = t("nav.stopping");
      update();
    }),
    listen("record-confirm", async (q) => {
      const yes = await ask(dialog, q.question, q.id);
      if (yes !== null) api.answerConfirm(q.id, yes);
    }),
    listen("record-confirm-done", (id) => { if (asking?.id === id) asking.close(); }),
    listen("record-finished", (f) => finish(f, "收到录完")),
  ]);

  try {
    await api.startRecording(matchId, player, clips.map((c) => c.index), products, camera, compile, resolve(settings.language));
    // 保底：每 3 秒问一次后台还在不在录，不录了就直接取结果，免得 `record-finished` 万一没送到就一直停在「录制中」。
    // 2026-11-18/19 页面要点一下窗口才收到「录完了」：是录完后又切了一次前台，之后页面和后台之间的消息
    // （包括这里的查询）都卡住，2026-11-19 起桌面应用录完不再切（`Options::return_focus`）
    poll = setInterval(async () => {
      if (mine.result || (await api.isRecording().catch(() => true))) return;
      const f = await api.recordResult().catch(() => null);
      if (f?.match_id === matchId) finish(f, "没收到录完的消息，查询后才知道录完了");
    }, 3000);
    if (mine.result) clearInterval(poll);
  } catch (e) {
    unlisten.forEach((u) => u());
    rec = null;
    page = null;
    onFailed(e.message);
  }
}

/** 进度页（2026-11-11 改版）：上面是正在录的片段（英雄大图、时间、被杀英雄、这一段的进度），
 * 下面一排小卡片是全部片段的状态，详细记录折叠起来。按 `rec` 画，录制状态变了就重画会变的部分。
 * 要生成视频时分两步（2026-12-07 起）：标题下的步骤条「① 录制片段 — ② 生成视频」，片段卡片下面列出要生成的视频；
 * 第二步大卡片显示正在生成的视频和真实的编码进度（原来片段录完就没有进度了，只在折叠的记录里有一行）。
 * 录完原地改文字：标题、中间大字换成结果，「停止录制」收起，左上角出现「← 已录视频」（`onVideos`）——
 * 和比赛页的返回一样固定在顶部，鼠标侧键也能用（2026-11-17 用户定：原来右上的蓝色「查看视频」按钮位置和说法都怪） */
export function showRecording(view, { onVideos, onRetry }) {
  const title = el("h1", {}, t("rec.title"));
  const meta = el("span", { class: "meta rec-meta" });
  // 标题旁：英雄名（亮）、比赛 ID、第几个片段、用时，用间距分开（2026-11-25 起，原来用「·」连成一串）
  const setMeta = (...parts) => meta.replaceChildren(...parts.filter(Boolean).map((x, i) => el("span", { class: i === 0 ? "rm-hero" : "" }, x)));
  const stopBtn = el("button", {
    type: "button",
    onclick: () => { stopBtn.disabled = true; api.stopRecording(); },
  }, t("rec.stop"));
  const backBar = el("div", { class: "back-bar", hidden: true }, el("button", { type: "button", class: "back", onclick: onVideos }, t("nav.backVideos")));
  // 录完后鼠标侧键的"后退"也去已录视频；切走后（页面元素不在文档里）就卸掉
  const onMouseBack = (e) => {
    if (!backBar.isConnected) {
      document.removeEventListener("mouseup", onMouseBack);
      return;
    }
    if (e.button === 3 && !backBar.hidden) {
      e.preventDefault();
      document.removeEventListener("mouseup", onMouseBack);
      onVideos();
    }
  };
  document.addEventListener("mouseup", onMouseBack);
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
  view.replaceChildren(
    backBar,
    el("div", { class: "page-head" }, title, meta, el("div", { class: "spacer" }), stopBtn),
    stepper,
    warn,
    el("div", { class: "card" }, el("div", { class: "rec-now" },
      rec ? heroPic(rec.hero) : "",
      el("div", { class: "what" }, lbl, big, victims, barBox, pct, note),
    )),
    el("div", { class: "card" }, el("h2", {}, t("rec.allClips")), clipsHint, steps, videosHead, videosHint, videos),
    el("details", { class: "card rec-log" }, logTitle, log),
  );
  // 录完：标题、按钮、中间大字换成结果；下面的片段卡片和详细记录照旧
  const finished = (f) => {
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
  // 录制中：标题旁的进度、正在录的片段和这一段的进度条
  const progress = () => {
    const total = rec.clips.length;
    const n = rec.current == null ? 0 : rec.clips.findIndex((c) => c.index === rec.current) + 1;
    const making = rec.compiling && !rec.stopping ? rec.compiling : null;
    setMeta(heroName(rec.hero), String(rec.matchId),
      making ? t("rec.videoNth", { n: making.n, total: making.total }) : n ? t("rec.nth", { n, total }) : null,
      rec.started ? t("rec.elapsed", { time: clock((Date.now() - rec.started) / 1000) }) : null);
    stopBtn.disabled = rec.stopping;
    stopBtn.textContent = t(rec.compiling ? "rec.stopMaking" : "rec.stop");
    title.textContent = t(rec.stopping ? "rec.title.stopping" : making ? "rec.title.compiling" : "rec.title");
    // 预计时长还没报来（刚点开始的一瞬间）就先不写还要多久
    warn.textContent = rec.stopping ? t(rec.compiling ? "rec.stoppingMakingHint" : "rec.stoppingHint") : making ? t("rec.compilingHint")
      : rec.estimated == null ? t("rec.windowNoTime") : t("rec.window", { left: timeLeft() });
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
      lbl.textContent = t("rec.nowClip", { n: c.index });
      big.textContent = span(c.start, c.end);
      victims.replaceChildren(el("span", { class: "lbl", style: "margin-right:6px" }, t("rec.kills")), ...c.victims.map((v) => heroIcon(v)));
    } else {
      // 启动游戏、加载录像、正在停下：没有正在录的片段，大字显示现在在做什么
      lbl.textContent = "";
      big.textContent = rec.step;
      big.style.fontSize = "20px";
      victims.replaceChildren();
    }
    if (c) big.style.fontSize = "";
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
    const clipsDone = Boolean(rec.compiling) || (f && rec.done.size === rec.clips.length);
    const s1 = clipsDone ? "ok" : f ? "" : "on";
    const s2 = f ? (f.products ? "ok" : "") : rec.compiling ? "on" : "";
    const item = (state, n, label) => el("span", { class: `s ${state}` }, el("span", { class: "n" }, state === "ok" ? "✓" : String(n)), label);
    stepper.replaceChildren(item(s1, 1, t("rec.stepClips")), el("span", { class: "line" }), item(s2, 2, t("rec.stepVideos")));
  };
  // 要生成的视频：等待 / 生成中 N% / 已生成；录完后没生成的写「未生成」。成品是全部做好才一起改名的，有一个就是全都有
  const drawVideos = () => {
    const has = rec.videos.length > 0;
    const f = rec.result;
    videosHead.hidden = videos.hidden = !has;
    // 录完后不再是「要生成的」；左上角已经有「← 高光视频」，不再说会出现在哪
    videosHead.textContent = t(f ? "rec.videosResult" : "rec.videos");
    videosHint.hidden = !has || Boolean(f);
    // 有成品时单段做完就删了，「会出现在高光视频里」说的是下面的视频
    clipsHint.hidden = has;
    videos.replaceChildren(...rec.videos.map((name, i) => {
      const n = i + 1;
      const done = f ? f.products > 0 : Boolean(rec.compiling) && n < rec.compiling.n;
      const cur = !f && !done && rec.compiling?.n === n;
      const pct = Math.round((rec.bar ?? 0) * 100);
      const label = done ? t("rec.vst.done") : cur ? (rec.stopping ? t("rec.vst.stopping") : t("rec.vst.cur", { pct })) : t(f ? "rec.vst.skipped" : "rec.vst.wait");
      return el("div", { class: `rec-step ${done ? "done" : cur ? "cur" : ""}` },
        el("span", { class: "nm" }, videoLabel(name)),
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
  page = () => {
    if (!rec || !big.isConnected) return;
    if (rec.result) finished(rec.result);
    else progress();
    drawStepper();
    drawVideos();
    // 录完后没录到的片段写「未录」，不再是「等待」
    const waiting = rec.result ? "rec.st.skipped" : "rec.st.wait";
    steps.replaceChildren(...rec.clips.map((x) => {
      const state = rec.done.has(x.index) ? "done" : x.index === rec.current ? "cur" : "";
      return el("div", { class: `rec-step ${state}` },
        el("span", { class: "tr" }, span(x.start, x.end)),
        el("span", { class: "hero-icons" }, x.victims.map((v) => heroIcon(v, true))),
        el("span", { class: "st" }, t(state === "done" ? "rec.st.done" : state === "cur" ? "rec.st.cur" : waiting)),
      );
    }));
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
    const close = (view) => { dialog.close(); done(view); };
    dialog.replaceChildren(
      el("h2", {}, t("rec.busy.title")),
      el("p", {}, t("rec.busy.what", { id: matchId })),
      el("div", { class: "dialog-actions" },
        el("button", { type: "button", onclick: () => close(false) }, t("settings.cancel")),
        el("button", { type: "button", class: "primary", onclick: () => close(true) }, t("rec.busy.view")),
      ),
    );
    dialog.addEventListener("cancel", () => done(false), { once: true });
    dialog.showModal();
  });
}

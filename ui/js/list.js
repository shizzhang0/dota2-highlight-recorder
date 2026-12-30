// 首页：本地录像（游戏 replays 目录里的 .dem），顶上输比赛 ID：本地有就打开，没有就加进下载列表（js/downloads.js，
// 导航栏右上角的「下载」，2026-12-02 起；原来进度条和取消按钮在输入框旁边，一次只能下一场）。
// 不查 OpenDota 的玩家比赛列表：它会落后几个月（2026-10-27 实测），按比赛查才可靠
import * as api from "./api.js";
import { t } from "./i18n.js";
import { clock, date, el, heroIcon, heroPic, kindIcon, lineupPic, modeTag, selfTag, sidesTag } from "./format.js";
import * as downloads from "./downloads.js";

// 卡片还是列表：记在本机浏览器存储里（只是个人习惯，丢了就回到卡片）
const VIEW_KEY = "d2hr.homeView";
function savedView() {
  try { return localStorage.getItem(VIEW_KEY) === "list" ? "list" : "cards"; } catch { return "cards"; }
}
function saveView(v) {
  try { localStorage.setItem(VIEW_KEY, v); } catch { /* 存不了就算了 */ }
}

/** 删除录像前确认（一场或多场），返回是否点了删除 */
function confirmDelete(dialog, ids) {
  return new Promise((resolve) => {
    const onCancel = () => resolve(false);
    const done = (ok) => { dialog.removeEventListener("cancel", onCancel); dialog.close(); resolve(ok); };
    dialog.replaceChildren(
      el("h2", {}, ids.length === 1 ? t("home.delete.title", { id: ids[0] }) : t("home.delete.titleMany", { n: ids.length })),
      el("p", {}, t("home.delete.what")),
      el("p", { class: "muted" }, t("home.delete.keep")),
      el("div", { class: "dialog-actions" },
        el("button", { type: "button", onclick: () => done(false) }, t("settings.cancel")),
        el("button", { type: "button", class: "primary", onclick: () => done(true) }, t("home.delete.ok")),
      ),
    );
    dialog.addEventListener("cancel", onCancel, { once: true });
    if (dialog.open) dialog.close();
    dialog.showModal();
  });
}

export async function showHome(view, dialog, { openMatch, alive = () => true, onCleanup }) {
  const idInput = el("input", { type: "text", placeholder: t("list.idPlaceholder"), inputmode: "numeric" });
  const idBtn = el("button", { type: "button" }, t("home.openId"));
  const idMsg = el("span", { class: "muted" });
  const tableBox = el("div", {}, el("div", { class: "loading" }, "…"));
  // 刷新：列表留在原地变淡，按钮上转圈，读完再换
  const refreshBtn = el("button", { type: "button" }, el("span", { class: "spin", "aria-hidden": "true" }), t("list.refresh"));
  let rows = [];

  const say = (cls, text) => { idMsg.className = cls; idMsg.textContent = text; };

  /** 本地有就打开；没有就加进下载列表（经 OpenDota 拿录像地址），打开下拉列表让人看到它开始了，输入框清空、可以接着输。
   * 下完不跳页（2026-12-02 用户定），这一页上自己刷新出这场的卡片 */
  const openTyped = () => {
    const id = idInput.value.trim();
    if (!/^\d+$/.test(id)) return say("error", t("home.badId"));
    if (rows.some((r) => String(r.match_id) === id && !r.error)) return openMatch(Number(id));
    idInput.value = "";
    // 已经在下或在排队：不再弹出下拉列表，输入框旁边说一句（2026-12-02 用户：重复输入会不停跳出下载框）
    if (!downloads.add(id)) return say("muted", t("dl.already", { id }));
    say("muted", "");
    downloads.reveal();
  };
  idBtn.addEventListener("click", openTyped);
  idInput.addEventListener("keydown", (e) => e.key === "Enter" && openTyped());

  // 录像变成卡片（2026-11-11 改版）：大图是你玩的英雄，角上标胜负、已录几段
  // 账号切换（2026-11-15 用户定）：本机玩过 Dota 的账号有两个及以上才出现，选了只在这次打开有效（见 src-tauri/src/account.rs）
  const acctBox = el("div", { class: "acct" });
  const batchBtn = el("button", { type: "button", class: "danger", hidden: true });
  // 全选 / 全不选（2026-11-12 用户要的，批量删除用），放在工具栏最左边：全勾上了就变成「全不选」，和比赛页的片段一样
  // 全选 / 取消（2026-12-02 用户定，原来「全不选」多一个字，按钮会变宽）
  const allBtn = el("button", { type: "button", class: "all-btn", hidden: true });
  let viewMode = savedView();
  const views = ["cards", "list"];
  const viewButtons = views.map((v) => el("button", { type: "button", role: "radio", onclick: () => setView(v) }, t(`home.view.${v}`)));
  const setView = (v) => {
    viewMode = v;
    saveView(v);
    viewButtons.forEach((b, i) => { b.classList.toggle("on", views[i] === v); b.setAttribute("aria-checked", String(views[i] === v)); });
    if (rows.length) renderTable();
  };
  viewButtons.forEach((b, i) => b.classList.toggle("on", views[i] === viewMode));
  view.replaceChildren(
    // 标题旁不写「11 场」（2026-11-25 用户：放在账号切换旁边很怪，卡片一眼就看得到有几场）
    el("div", { class: "page-head" }, el("h1", {}, t("list.title")), acctBox),
    // 输入框和工具栏并成一行（2026-12-02 用户选的 A，原来分两行、左右各空一大块）：
    // 左边输比赛 ID、「打开比赛」和提示，右边全选、删除选中的、卡片 / 列表、刷新。窗口窄了自己换行。
    // 点输入框那一组（data-keep-downloads）不收起下载列表
    el("div", { class: "row toolbar-row" },
      el("div", { class: "row", "data-keep-downloads": "" }, idInput, idBtn, idMsg),
      el("div", { class: "spacer" }),
      // 「删除选中的 N 场」放在「全选」左边：右边是靠右排的，它出现时只往左边多占地方，「全选」不挪位置
      // （2026-12-02 用户：点了全选，「全不选」位置变了，很怪）
      batchBtn,
      allBtn,
      el("div", { class: "segmented", role: "radiogroup", "aria-label": t("home.view") }, viewButtons),
      refreshBtn,
    ),
    tableBox,
    el("p", { class: "muted", style: "font-size:12.5px;margin-top:18px" }, t("home.where")),
  );

  let recorded = new Map();
  let picked = new Set();
  let loadSeq = 0;

  /** 读录像列表和已录段数，读不了就在列表位置显示错误、返回 false。打开页面和点「刷新」都走这里 */
  async function load() {
    const seq = ++loadSeq;
    try {
      const [list, history] = await Promise.all([api.listReplays(), api.recordedMatches().catch(() => [])]);
      if (seq !== loadSeq || !alive()) return false;
      rows = list;
      // 已录几个视频：从"已录视频"的记录里数（文件还在的才算），单段加上集锦、成品。
      // 原来只数单段，2026-11-18 起拼完就删单段，只录了成品的比赛就显示不出来
      recorded = new Map();
      for (const m of history) {
        const n = m.players.reduce((a, p) => a + p.clips.filter((c) => c.file?.exists).length + p.compilations.filter((c) => c.file.exists).length, 0);
        if (n) recorded.set(m.match_id, n);
      }
    } catch (e) {
      if (seq !== loadSeq || !alive()) return false;
      rows = [];
      tableBox.replaceChildren(el("p", { class: "error" }, e.message));
      return false;
    }
    // 比赛开始时间新的在前；读不了的录像按下载时间排
    rows.sort((a, b) => (b.start_time ?? b.modified) - (a.start_time ?? a.modified));
    // 勾着的录像要是已经不在了（在游戏里删了），去掉
    for (const id of picked) if (!rows.some((r) => r.match_id === id)) picked.delete(id);
    return true;
  }

  /** 重读列表：列表留在原地变淡，刷新按钮转圈。点「刷新」和切换账号都走这里 */
  async function refresh() {
    refreshBtn.disabled = true;
    refreshBtn.classList.add("busy");
    tableBox.classList.add("stale");
    // 读过的录像有缓存，刷新很快；至少转 0.4 秒，看得出刷新过
    const [ok] = await Promise.all([load(), new Promise((r) => setTimeout(r, 400))]);
    refreshBtn.disabled = false;
    refreshBtn.classList.remove("busy");
    tableBox.classList.remove("stale");
    if (ok && alive() && tableBox.isConnected) renderTable();
  }
  refreshBtn.addEventListener("click", refresh);
  // 下载列表里有一场下好了：在这页上就刷新，新卡片出来；离开这页立即摘掉
  const offDone = downloads.onDone(() => (tableBox.isConnected ? refresh() : offDone()));
  onCleanup?.(offDone);

  let acctSeq = 0;
  /** 标题旁的账号下拉：头像、昵称（读不到就是账号 ID）；展开后列出本机玩过 Dota 的账号 */
  async function loadAccounts() {
    const seq = ++acctSeq;
    const info = await api.accounts().catch(() => null);
    if (seq !== acctSeq || !alive()) return;
    if (!info || info.accounts.length < 2) return acctBox.replaceChildren();
    const cur = info.accounts.find((a) => a.id === info.current) ?? info.accounts[0];
    const label = (a) => a.name ?? String(a.id);
    const avatar = (a) => a.avatar
      ? el("img", { class: "av", src: a.avatar, alt: "" })
      : el("span", { class: "av", "aria-hidden": "true" }, label(a).slice(0, 1));
    const sub = (a) => a.steam_active ? t("home.account.active") : a.last_played ? t("home.account.played", { date: date(a.last_played) }) : "";
    const menu = el("div", { class: "acct-menu", role: "menu", hidden: true },
      info.accounts.map((a) => el("button", {
        type: "button", role: "menuitemradio", "aria-checked": String(a.id === cur.id),
        // 当前账号只是整行浅底色（2026-11-15 用户挑的，红对勾太扎眼，加小白点也多余）
        class: a.id === cur.id ? "on" : "",
        onclick: () => pick(a.id, cur.id),
      },
        avatar(a),
        el("span", { class: "who" }, el("span", {}, label(a)), el("span", { class: "sub" }, sub(a))),
      )),
      el("div", { class: "note" }, t("home.account.note")),
    );
    const chip = el("button", {
      type: "button", class: "acct-chip", title: t("home.account.switch"), "aria-haspopup": "menu",
      onclick: (e) => { e.stopPropagation(); menu.hidden = !menu.hidden; },
    }, avatar(cur), el("span", {}, label(cur)), el("span", { class: "caret", "aria-hidden": "true" }, "▾"));
    acctBox.replaceChildren(chip, menu);
  }
  const closeMenu = () => acctBox.querySelector(".acct-menu")?.setAttribute("hidden", "");
  const pick = async (id, current) => {
    closeMenu();
    if (id === current) return;
    try {
      await api.setAccount(id);
    } catch (e) {
      return say("error", e.message);
    }
    await Promise.all([loadAccounts(), refresh()]);
  };
  // 点别处或按 Esc 收起；离开这页后自己摘掉
  const onDoc = (e) => {
    if (!acctBox.isConnected) {
      document.removeEventListener("click", onDoc);
      document.removeEventListener("keydown", onDoc);
      return;
    }
    if (e.type === "click" ? !acctBox.contains(e.target) : e.key === "Escape") closeMenu();
  };
  document.addEventListener("click", onDoc);
  document.addEventListener("keydown", onDoc);
  onCleanup?.(() => {
    document.removeEventListener("click", onDoc);
    document.removeEventListener("keydown", onDoc);
  });

  /** 删掉这些录像（移到回收站），成功后从列表里去掉 */
  const remove = async (ids) => {
    if (!ids.length || !(await confirmDelete(dialog, ids))) return;
    try {
      await api.deleteReplays(ids);
      rows = rows.filter((r) => !ids.includes(r.match_id));
      for (const id of ids) picked.delete(id);
      say("muted", ids.length === 1 ? t("home.deleted", { id: ids[0] }) : t("home.deletedMany", { n: ids.length }));
      renderTable();
    } catch (err) {
      say("error", err.message);
    }
  };
  batchBtn.addEventListener("click", () => remove([...picked]));
  allBtn.addEventListener("click", () => {
    if (rows.every((r) => picked.has(r.match_id))) picked.clear();
    else for (const r of rows) picked.add(r.match_id);
    renderTable();
  });

  function renderTable() {
    if (!rows.length) {
      allBtn.hidden = batchBtn.hidden = true;
      tableBox.replaceChildren(el("p", { class: "muted" }, t("list.empty")));
      return;
    }
    const grid = el("div", { class: viewMode === "list" ? "match-rows" : "match-grid" });
    const sync = () => {
      batchBtn.hidden = picked.size === 0;
      batchBtn.textContent = t("home.delete.picked", { n: picked.size });
      allBtn.hidden = rows.length === 0;
      allBtn.textContent = t(rows.every((r) => picked.has(r.match_id)) ? "match.selectNone" : "match.selectAll");
      grid.classList.toggle("picking", picked.size > 0);
    };
    // 分两组（2026-12-09 用户提的）：先「我的比赛」，再「其他比赛」，各组里还是新的在前；读不到的录像放在其他比赛最后。
    // 两种比赛各一个格式（自己的「小小 负 3 / 9 / 6」，别人的「天辉 胜 49 : 22 夜魇 负」），分开放就不怪了。组标题不带场数（用户定）
    const isMine = (r) => !r.error && r.my_hero;
    const groups = [
      [t("home.group.mine"), rows.filter(isMine)],
      [t("home.group.others"), [...rows.filter((r) => !isMine(r) && !r.error), ...rows.filter((r) => r.error)]],
    ];
    for (const [title, group] of groups) {
      if (group.length) grid.append(el("div", { class: "match-group" }, title));
      for (const r of group) {
        const mine = isMine(r);
        // 勾选框悬停才出现，点它不打开比赛；勾了任意一个之后全都显示，方便连着勾
        const box = el("input", { type: "checkbox", class: "pick", title: t("home.pick") });
        box.checked = picked.has(r.match_id);
        // 勾选框外面包一圈能点的区域（列表里是行最左边整条，卡片里是右上角一块），点到那里也算勾选、不打开比赛：
        // 框本身只有 16px，2026-11-20 用户说点前面的勾选框很容易点进比赛
        const pickCell = el("label", { class: "pick-cell", title: t("home.pick") }, box);
        pickCell.addEventListener("click", (e) => e.stopPropagation());
        // 在这场：英雄名、胜负、战绩、评选（format.js selfTag，2026-12-09）。
        // 不在这场：两边、人头比、谁赢了（2026-12-08，职业比赛写队名）；读不到计分板才写「未参与本场」。
        // 图片：自己的比赛是英雄大图、小头像；别人的卡片放两队阵容，列表小图标按比赛类型（format.js lineupPic、kindIcon）；「?」只留给读不到的录像
        const sides = mine || r.error ? null : sidesTag(r);
        const heroLine = mine ? selfTag(r) : r.error ? el("span", { class: "error", title: r.error }, t("list.unreadable")) : sides ?? t("home.notMe");
        // 列表：一行一场，小图标
        const card = viewMode === "list"
          ? el("div", { class: `match-row${box.checked ? " picked" : ""}`, onclick: () => openMatch(r.match_id) },
            mine ? heroIcon(r.my_hero) : r.error ? el("span", { class: "hero-icon hero-fallback" }, "?") : kindIcon(r.game_mode, r.lobby_type, r.league),
            el("span", { class: "id" }, String(r.match_id)),
            el("span", {}, modeTag(r.game_mode, r.lobby_type, r.league)),
            // 一格写完：自己的比赛「英雄 胜负 战绩 评选」，别人的比赛两边比分（原来自己的比赛战绩、MVP、胜负各一列，2026-12-09 合成一格）
            el("span", { class: "hero" }, heroLine),
            el("span", { class: "num muted" }, r.duration == null ? "—" : clock(r.duration)),
            el("span", { class: "num muted" }, r.start_time ? date(r.start_time) : ""),
            el("span", {}, recorded.has(r.match_id) ? el("span", { class: "rec" }, t("home.recorded", { n: recorded.get(r.match_id) })) : ""))
          : el("div", { class: `match-card${box.checked ? " picked" : ""}`, onclick: () => openMatch(r.match_id) },
          el("div", { class: "pic" },
            mine ? heroPic(r.my_hero) : r.error ? el("div", { class: "hero-pic hero-fallback" }, t("list.unreadable")) : r.lineup ? lineupPic(r) : kindIcon(r.game_mode, r.lobby_type, r.league, true),
            recorded.has(r.match_id) ? el("span", { class: "rec" }, t("home.recorded", { n: recorded.get(r.match_id) })) : null,
          ),
          // 下面两行，每行左右对齐、按中线对齐（2026-11-20 用户定）：第一行比赛 ID、游戏模式、时长；第二行和列表那一格一样，右边日期。
          // 胜负原来是大图左上角的角标，2026-12-09 写进第二行（selfTag）后去掉。
          // 原来左边 ID 和英雄、右边时长和日期各成一列，模式标签贴在 ID 后面比数字高、往上翘；试过挪到图片左上，用户说还是放下面好
          el("div", { class: "info" },
            el("div", { class: "line" },
              el("span", { class: "id" }, String(r.match_id)),
              modeTag(r.game_mode, r.lobby_type, r.league),
              el("span", { class: "stats" }, r.duration == null ? "—" : clock(r.duration))),
            el("div", { class: "line" },
              // 放不下时只有英雄名、队名省略，胜负、战绩、评选不缩，右边日期不会被压住（2026-12-01：英文英雄名长，MVP 压到了日期上）
              el("span", { class: "hero" }, el("span", { class: "hn" }, heroLine)),
              el("span", { class: "stats" }, r.start_time ? date(r.start_time) : "")),
          ),
          pickCell,
        );
        // 列表里勾选区放在行最前面（不占网格的列，见 app.css .match-row .pick-cell）
        if (viewMode === "list") card.prepend(pickCell);
        box.addEventListener("click", (e) => e.stopPropagation());
        box.addEventListener("change", () => {
          box.checked ? picked.add(r.match_id) : picked.delete(r.match_id);
          card.classList.toggle("picked", box.checked);
          sync();
        });
        grid.append(card);
      }
    }
    tableBox.replaceChildren(grid);
    sync();
  }
  loadAccounts();
  if ((await load()) && alive()) renderTable();
}

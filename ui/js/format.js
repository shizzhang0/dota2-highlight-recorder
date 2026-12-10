import { t } from "./i18n.js";

/** 秒 → m:ss（号角前为负） */
export function clock(secs) {
  const sign = secs < 0 ? "-" : "";
  const s = Math.round(Math.abs(secs));
  return `${sign}${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

/** 起止时间："5:36–5:42"。结束也在号角前时两边加空格："-0:14 – -0:02"，不然连字符和负号挤成「--」 */
export function span(start, end) {
  return end < 0 ? `${clock(start)} – ${clock(end)}` : `${clock(start)}–${clock(end)}`;
}

/** 秒 → "12.3 秒" / "1:05" 这类时长 */
export function length(secs) {
  return secs < 60 ? `${secs.toFixed(1)}s` : clock(secs);
}

/** 大约的时长（推荐卡片上的「约 56s」）：一分钟以内取整秒，说了「约」就不带小数（2026-12-07） */
export function approxLength(secs) {
  return secs < 59.5 ? `${Math.round(secs)}s` : clock(secs);
}

let heroes = {};

/** 换语言时调用：英雄名表来自游戏自带的本地化文件 */
export function setHeroNames(map) {
  heroes = map || {};
}

/** 内部英雄名 → 显示名；游戏文件里读不到时把内部名整理成英文 */
export function heroName(id) {
  return heroes[id] ?? id.split("_").map((w) => w.charAt(0).toUpperCase() + w.slice(1)).join(" ");
}

// 英雄图片跟着安装包走（ui/img/heroes，tools/hero_images.py 生成；2026-11-24 起不再从网上加载）。
// 新英雄要等发版才有图，这之前显示文字
const HERO_IMG = "img/heroes/";

/** 没有图（安装包之后才出的新英雄）就换成写着英雄名的方块，大小和图片一样 */
function heroImg(src, id, cls, short) {
  const name = heroName(id);
  const img = el("img", { class: cls, src, alt: name, title: name, loading: "lazy" });
  img.addEventListener("error", () => img.replaceWith(el("span", { class: `${cls} hero-fallback`, title: name }, short ? name.slice(0, 1) : name)), { once: true });
  return img;
}

/** 英雄全身立绘（透明底，片头卡片上那张）：集锦封面左边用（2026-12-10）。没有图时换成的文字块由样式藏起来 */
export function heroRender(id) {
  return heroImg(`${HERO_IMG}renders/${id}.webp`, id, "hero-render", false);
}

/** 英雄立绘（16:9 大图）。`cls` 换样式名：合集封面上那一排用自己的（2026-12-10） */
export function heroPic(id, cls = "hero-pic") {
  return heroImg(`${HERO_IMG}${id}.webp`, id, cls, false);
}

/** 几个英雄斜切拼在一起（16:9，一个英雄一块，最多 5 块）：录合集的录制页上，没在录哪一场时用（2026-12-10） */
export function heroStrips(ids) {
  return el("div", { class: "hero-strips" }, ids.slice(0, 5).map((id) => el("span", {}, heroImg(`${HERO_IMG}${id}.webp`, id, "strip", false))));
}

/** 英雄小图标；`small` 用在时间线、缩略图下面这种挤的地方 */
export function heroIcon(id, small = false) {
  return heroImg(`${HERO_IMG}icons/${id}.webp`, id, small ? "hero-icon sm" : "hero-icon", true);
}

/** Unix 秒 → 本地时间 "10-26 21:10" */
export function date(secs) {
  const d = new Date(secs * 1000);
  const p = (n) => String(n).padStart(2, "0");
  return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

/** 生成元素：el("td", { class: "num" }, "文字", 子元素…) */
export function el(tag, attrs = {}, ...children) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === undefined || v === null || v === false) continue;
    if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else if (k === "class") e.className = v;
    else e.setAttribute(k, v === true ? "" : v);
  }
  e.append(...children.flat().filter((c) => c !== null && c !== undefined));
  return e;
}

/** 游戏模式名；没有模式或词条里没有这个模式（教程等）时为 null，不显示 */
export function modeName(mode) {
  if (mode == null) return null;
  const key = `mode.${mode}`;
  const name = t(key);
  return name === key ? null : name;
}

/** 视频的「英雄 + 内容」（2026-11-25 统一样式，不再用「·」连）：英雄名白色加粗；内容（击杀集锦、三杀）金色，
 * 和片头上视频类型一个颜色；单个时刻的时间灰色。高光视频卡片、播放窗口标题用 */
export function heroKind(hero, kind, when) {
  return [
    el("span", { class: "hk-hero" }, heroName(hero)),
    kind ? el("span", { class: "hk-kind" }, kind) : null,
    when ? el("span", { class: "hk-when" }, when) : null,
  ];
}

/** 跟在主信息后面的次要信息（玩家名、比赛 ID）：灰色常规字，前面空一点。
 * 英雄名和玩家名一起出现时统一这样（2026-11-25 用户定，照片头的样式）：英雄名在前、亮，玩家名在后或下一行、灰色，中间不用「·」 */
export const dim = (text) => el("span", { class: "dim" }, text);

const COPY_ICON = '<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round" aria-hidden="true"><rect x="8.5" y="8.5" width="11" height="11" rx="2"/><path d="M15.5 8.5V6a1.5 1.5 0 0 0-1.5-1.5H6A1.5 1.5 0 0 0 4.5 6v8A1.5 1.5 0 0 0 6 15.5h2.5"/></svg>';
const CHECK_ICON = '<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5 12.5l4.5 4.5L19 7.5"/></svg>';

/** 复制文字到剪贴板：先用系统剪贴板接口，不行再用老办法（临时文本框 + 复制命令） */
export async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return;
  } catch {
    // 接口用不了时走下面
  }
  const box = el("textarea", { style: "position:fixed;left:-9999px;top:0", readonly: true });
  box.value = text;
  document.body.append(box);
  box.select();
  document.execCommand("copy");
  box.remove();
}

/** 复制按钮（只有图标）：点了复制 `text`，图标变成对勾、提示「已复制」，1.5 秒后变回来（2026-12-02 用户要能复制比赛页的比赛 ID） */
export function copyButton(text, title) {
  const b = el("button", { type: "button", class: "copy-btn", title, "aria-label": title });
  b.innerHTML = COPY_ICON;
  let timer = null;
  b.addEventListener("click", async (e) => {
    e.stopPropagation();
    await copyText(text);
    b.innerHTML = CHECK_ICON;
    b.classList.add("done");
    b.title = t("common.copied");
    clearTimeout(timer);
    timer = setTimeout(() => { b.innerHTML = COPY_ICON; b.classList.remove("done"); b.title = title; }, 1500);
  });
  return b;
}

/** 比赛标签（比赛录像、高光视频），一场一个（2026-12-07 用户定）：天梯金色，写「天梯比赛」（2026-12-08 用户：两个字孤零零的，
 * 和职业比赛、普通匹配一样四个字；名字是游戏里的 DOTA_lobby_type_name_ranked）；普通匹配的全英雄选择写「普通匹配」蓝色；
 * 加速模式紫色；比赛类型读不到的全英雄选择照旧写模式名、蓝色；其他模式灰色。
 * 联赛里的比赛（`league`，录像文件信息里有联赛 ID）写「职业比赛」玫红色（2026-12-08 用户要标出职业比赛）。
 * `lobby` 是录像里的比赛类型：7 = 天梯，0 = 普通匹配（`replay::LOBBY_RANKED`） */
export function modeTag(mode, lobby, league) {
  const kind = modeKind(mode, lobby, league);
  const name = kind === "pro" ? t("mode.pro") : kind === "ranked" ? t("mode.ranked") : lobby === 0 && mode === 22 ? t("mode.unranked") : modeName(mode);
  return name && el("span", { class: kind ? `mode ${kind}` : "mode" }, name);
}

/** 比赛分哪一类，比赛标签的颜色和列表小图标（`kindIcon`）都按它：
 * "pro" 职业比赛、"ranked" 天梯、"turbo" 加速模式、"all-pick" 全英雄选择（普通匹配），其他模式为 "" */
function modeKind(mode, lobby, league) {
  if (league) return "pro";
  if (lobby === 7) return "ranked";
  if (mode === 23) return "turbo";
  return mode === 22 || mode === 1 ? "all-pick" : "";
}

/** 我不在场的比赛（比赛录像列表），代替原来的「未参与本场」（2026-12-08 用户提的）：
 * 两边、人头比、胜负，例如「XG 胜 32 : 18 CyberHero 负」「天辉 负 18 : 32 夜魇 胜」。职业比赛写战队简称（ICxI），其他写天辉、夜魇；
 * 队名灰色，放不下时省略，鼠标移上去看全名（Inner Circle x Insanity）。
 * 胜负和我自己的比赛一样绿、红；比分白色不加粗、不上色。用户试过几种后定的（2026-12-08）：
 * 赢的一方白色加粗、比分白色加粗、比分按阵营绿红都不合适，问题在只标了胜、输的一方什么都没有。
 * `r` 是 `list_replays` 的一行；读不到比分为 null，录像里没写谁赢时不标胜负 */
export function sidesTag(r) {
  if (!r.team_kills) return null;
  const [ta, tb] = r.league?.teams ?? [];
  const teams = Boolean(ta && tb);
  const names = teams ? [ta, tb] : [t("match.radiant"), t("match.dire")];
  const side = (i) => {
    const title = teams ? r.team_names?.[i] ?? names[i] : null;
    const won = r.radiant_won == null ? null : r.radiant_won === (i === 0);
    // 英文是 W / L，不用 Won / Lost：卡片里放不下，队名被挤成「Radi…」（2026-12-08 看英文界面时发现）
    return [el("span", { class: "side", title }, names[i]),
      won == null ? null : el("span", { class: `side-res ${won ? "win" : "lose"}` }, t(won ? "list.side.win" : "list.side.lose"))];
  };
  return el("span", { class: "sides" }, side(0), el("span", { class: "score" }, `${r.team_kills[0]} : ${r.team_kills[1]}`), side(1));
}

/** 我在场的比赛（比赛录像列表、卡片）：「小小 负 3 / 9 / 6 ★提名」——英雄名、胜负、战绩、评选。
 * 2026-12-09 用户定：别人的比赛一个格式（`sidesTag`），自己的比赛一个格式，两种分组放（list.js）；样子跟 `sidesTag` 一套：
 * 英雄名灰色、胜负小字紧跟名字、战绩用比分那种细白数字、评选放最后。原来胜负单独一列（列表）或是大图左上角的角标（卡片），战绩是粗体。
 * 试过、没要的：自己的比赛也写两边比分（你在哪边分不清；白字灰字区分太丑；「我方 / 敌方」不好）、别人的比赛写本场 MVP */
export function selfTag(r) {
  const won = r.my_won;
  const kda = r.my_score ? `${r.my_score.kills} / ${r.my_score.deaths} / ${r.my_score.assists}` : null;
  return el("span", { class: "sides self" },
    el("span", { class: "side" }, heroName(r.my_hero)),
    won == null ? null : el("span", { class: `side-res ${won ? "win" : "lose"}` }, t(won ? "list.side.win" : "list.side.lose")),
    kda ? el("span", { class: "score", title: t("home.kda") }, kda) : null,
    awardTag(r.my_award));
}

// 我不在场的比赛在列表里的小图标：按比赛类型一个图形，颜色和比赛标签一样、底色是灰的（2026-12-08 用户定）：
// 职业比赛奖杯、天梯奖牌、普通匹配双剑、加速模式闪电、其他模式四方格。「?」只留给读不到的录像和还没有图的新英雄。
// 双剑最早画成两道斜线，小图标里像「✕」（关闭、失败），加了护手和剑柄。卡片没有阵容（`lineupPic`）时也拿它当大图
const SWORD = '<path d="M12 1.2l1.5 2.6V14.6h-3V3.8z"/><rect x="7.6" y="14.6" width="8.8" height="2" rx="1"/><rect x="11" y="16.6" width="2" height="3.6"/><circle cx="12" cy="21.4" r="1.4"/>';
const KIND_ICONS = {
  pro: '<path d="M7 3h10v2h3v3a4 4 0 0 1-4 4h-.35A5 5 0 0 1 13 14.9V18h3v3H8v-3h3v-3.1A5 5 0 0 1 8.35 12H8a4 4 0 0 1-4-4V5h3V3zM6 7v1a2 2 0 0 0 1 1.73V7H6zm11 0v2.73A2 2 0 0 0 18 8V7h-1z"/>',
  ranked: '<path d="M6 1.5h4l2.6 5.2-2.3 1.7zM18 1.5h-4l-2.6 5.2 2.3 1.7z"/><path fill-rule="evenodd" d="M12 8.3a6.9 6.9 0 1 0 0 13.8a6.9 6.9 0 1 0 0-13.8zM12 11.8l.82 2.27 2.41.08-1.9 1.48.67 2.32L12 16.6l-2 1.35.67-2.32-1.9-1.48 2.41-.08z"/>',
  "all-pick": `<g transform="rotate(45 12 12)">${SWORD}</g><g transform="rotate(-45 12 12)">${SWORD}</g>`,
  turbo: '<path d="M14 1.5L4.5 13.5h6.2L9.5 22.5l10-12.5h-6.3z"/>',
  "": '<rect x="3" y="3" width="8" height="8" rx="2"/><rect x="13" y="3" width="8" height="8" rx="2"/><rect x="3" y="13" width="8" height="8" rx="2"/><rect x="13" y="13" width="8" height="8" rx="2"/>',
};

/** 比赛类型的图标（参数同 `modeTag`）：`big` = 卡片上的大图位置，否则是列表里的小图标位置 */
export function kindIcon(mode, lobby, league, big = false) {
  const kind = modeKind(mode, lobby, league);
  const e = el(big ? "div" : "span", { class: `${big ? "hero-pic" : "hero-icon"} hero-fallback kind ${kind || "other"}` });
  e.innerHTML = `<svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">${KIND_ICONS[kind]}</svg>`;
  return e;
}

/** 两队阵容，我不在场的比赛卡片大图（2026-12-08 用户定，代替「?」和奖杯）：上排天辉、下排夜魇，和下面「天辉 胜 49 : 22 夜魇 负」同一顺序；
 * 输的一排压暗，录像里没写谁赢就都不压。一排有几个英雄就平分几格，还没有图的新英雄那格是「?」。`r` 是 `list_replays` 的一行 */
export function lineupPic(r) {
  const cell = (id) => {
    const img = el("img", { src: `${HERO_IMG}${id}.webp`, alt: heroName(id), title: heroName(id), loading: "lazy" });
    img.addEventListener("error", () => img.replaceWith(el("span", { class: "hero-fallback", title: heroName(id) }, "?")), { once: true });
    return img;
  };
  const row = (heroes, radiant) => el("div", { class: r.radiant_won != null && r.radiant_won !== radiant ? "row lose" : "row" }, heroes.map(cell));
  return el("div", { class: "hero-pic lineup" }, row(r.lineup[0], true), row(r.lineup[1], false));
}

// 赛后评选的图标：MVP 皇冠，荣誉提名星星（2026-11-16 用户选的「图标加文字、不要底色」）
const AWARD_ICONS = {
  mvp: '<svg viewBox="0 0 24 22" width="14" height="13" fill="currentColor" aria-hidden="true"><path d="M2 6l5 5 5-9 5 9 5-5-2 14H4z"/></svg>',
  honorable: '<svg viewBox="0 0 24 24" width="13" height="13" fill="currentColor" aria-hidden="true"><path d="M12 2l3 7 7 .6-5.3 4.6L18.4 22 12 18l-6.4 4 1.7-7.8L2 9.6 9 9z"/></svg>',
};

/** 赛后评选标签："mvp" / "honorable"，其他（没拿到）为 null */
export function awardTag(award) {
  if (!AWARD_ICONS[award]) return null;
  const tag = el("span", { class: `award ${award}`, title: t(`award.${award}.title`) });
  tag.innerHTML = AWARD_ICONS[award];
  tag.append(t(`award.${award}`));
  return tag;
}

/** 片段的场景标签（比赛页的片段行、已录视频的缩略图共用）。`c` 有 kind、multi_kill、low_hp、teamwork、aegis_steal，
 * 比赛页的还有 assists（击杀片段里同一波的有效助攻次数）。2026-11-16 照完美时刻的场景加的 */
export function sceneTags(c) {
  return [
    c.multi_kill >= 2 ? el("span", { class: "multi" }, t(`tag.multi.${Math.min(c.multi_kill, 5)}`)) : null,
    c.low_hp ? el("span", { class: "scene low-hp" }, t("scene.lowHp")) : null,
    c.teamwork ? el("span", { class: "scene teamwork" }, t("scene.teamwork")) : null,
    c.aegis_steal ? el("span", { class: "scene aegis" }, t("scene.aegis")) : null,
    c.kind === "assist" ? el("span", { class: "scene assist" }, t("scene.assist")) : null,
  ].filter(Boolean);
}

/** 成品的显示名（`clips::ProductKind::key`，「自定义」拼的是 custom）：击杀集锦、三杀…… */
export function productName(kind) {
  return t(`product.${kind}`);
}

/** 2026-11-18 之前拼的集锦的显示名（按 clips::Collection 起的：击杀集锦、高光集锦……）；`key` 为空（2026-11-16 之前拼的）叫"合集" */
export function collectionName(key) {
  return t(key ? `collection.${key}` : "collection.old");
}

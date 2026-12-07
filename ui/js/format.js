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

/** 英雄立绘（16:9 大图） */
export function heroPic(id) {
  return heroImg(`${HERO_IMG}${id}.webp`, id, "hero-pic", false);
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

/** 比赛标签（比赛录像、高光视频），一场一个（2026-12-07 用户定）：天梯金色；普通匹配的全英雄选择写「普通匹配」蓝色；
 * 加速模式紫色；比赛类型读不到的全英雄选择照旧写模式名、蓝色；其他模式灰色。
 * `lobby` 是录像里的比赛类型：7 = 天梯，0 = 普通匹配（`replay::LOBBY_RANKED`） */
export function modeTag(mode, lobby) {
  if (lobby === 7) return el("span", { class: "mode ranked" }, t("mode.ranked"));
  if (lobby === 0 && mode === 22) return el("span", { class: "mode all-pick" }, t("mode.unranked"));
  const name = modeName(mode);
  const color = mode === 23 ? " turbo" : mode === 22 || mode === 1 ? " all-pick" : "";
  return name && el("span", { class: `mode${color}` }, name);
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

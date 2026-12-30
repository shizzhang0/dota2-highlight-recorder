// 设置页（导航第三项）。原先是对话框，2026-11-10 改成页面，和"比赛""已录视频"一样点了换页；
// 保留「保存」按钮（用户定的），改了没保存就切走时先问（`leaveSettings`）
import { LANGS, t } from "./i18n.js";
import { el } from "./format.js";
import { musicCount, openLogs, pickFolder, reveal } from "./api.js";
import { replaceSettings, settings } from "./state.js";
import { appVersion, checkUpdate, installUpdate, isInstalled, isInstalling, lastUpdate, onUpdate, openReleasePage } from "./update.js";
import { recordingMatch } from "./record.js";

/** 「关于」：版本号、检查更新、一键更新。不属于表单，不参与"有没有改过" */
function aboutRow(row, onCleanup) {
  const version = el("span", { class: "muted" });
  const status = el("span", { class: "muted" });
  const checkBtn = el("button", { type: "button" }, t("upd.check"));
  const actionBtn = el("button", { type: "button", class: "primary", hidden: true });
  const control = [status, actionBtn, checkBtn];
  const mb = (n) => (n / 1e6).toFixed(1);

  const show = (r) => {
    actionBtn.hidden = true;
    checkBtn.disabled = r?.state === "checking";
    status.className = "muted";
    if (!r) status.textContent = "";
    else if (r.state === "checking") status.textContent = t("upd.checking");
    else if (r.state === "latest") status.textContent = t("upd.latest");
    else if (r.state === "fail") status.textContent = t("upd.fail");
    else if (r.state === "new") {
      status.className = "upd-new";
      status.textContent = t("upd.new", { version: r.version });
      isInstalled().then((installed) => {
        if (!checkBtn.isConnected) return;
        actionBtn.hidden = false;
        actionBtn.textContent = t(installed ? "upd.install" : "upd.download");
        // 录制中或已在下载更新时不让再点
        const busy = installed && (recordingMatch() !== null || isInstalling());
        actionBtn.disabled = busy;
        actionBtn.title = !busy ? "" : isInstalling() ? t("upd.updating") : t("upd.recording");
        if (installed && isInstalling()) status.textContent = t("upd.updating");
        actionBtn.onclick = installed ? install : () => openReleasePage().catch((e) => alert(e.message ?? String(e)));
      });
    }
  };
  const install = async () => {
    actionBtn.disabled = checkBtn.disabled = true;
    status.className = "muted";
    status.textContent = t("upd.starting");
    const err = await installUpdate((done, total) => {
      status.textContent = total ? t("upd.downloading", { done: mb(done), total: mb(total) }) : t("upd.downloadingNoTotal", { done: mb(done) });
    });
    // 走到这里就是没装上
    checkBtn.disabled = false;
    actionBtn.disabled = false;
    status.className = err === "none" ? "muted" : "error";
    status.textContent = err === "recording" ? t("upd.recording")
      : err === "updating" ? t("upd.updating")
      : err === "portable" ? t("upd.portable")
      : err === "none" ? t("upd.latest")
      : t("upd.err", { error: err });
  };
  checkBtn.addEventListener("click", () => checkUpdate());
  appVersion().then((v) => { version.textContent = `v${v}`; }).catch(() => {});
  const off = onUpdate((r) => {
    if (!checkBtn.isConnected) return off();
    show(r);
  });
  onCleanup?.(off);
  show(lastUpdate());
  return row(t("upd.version"), version, control);
}

/** 当前设置页表单上的值与错误提示句柄；不在设置页时为 null */
let form = null;
let formCtrl = null;

/** 表单上的值和已保存的不一样 */
export function settingsDirty() {
  if (!form) return false;
  const v = form();
  return Object.keys(v).some((k) => v[k] !== settings[k]);
}

/** 保存表单上的值 */
async function saveForm() {
  const v = form();
  await replaceSettings({ ...settings, ...v, out_dir: v.out_dir || settings.out_dir });
}

/** 要离开设置页时调：没改过直接返回 true；改了没保存就问保存、不保存还是留下，返回能不能离开 */
export function leaveSettings(dialog, onSaved) {
  if (!settingsDirty()) {
    form = null;
    formCtrl = null;
    return Promise.resolve(true);
  }
  return new Promise((done) => {
    const onCancel = () => done(false);
    const close = async (choice) => {
      dialog.removeEventListener("cancel", onCancel);
      dialog.close();
      if (choice === "save") {
        try {
          await saveForm();
          await onSaved?.();
        } catch (e) {
          formCtrl?.showSaveError(e);
          done(false);
          return;
        }
      }
      if (choice !== "stay") {
        form = null;
        formCtrl = null;
      }
      done(choice !== "stay");
    };
    dialog.replaceChildren(
      el("h2", {}, t("settings.unsaved.title")),
      el("p", {}, t("settings.unsaved.what")),
      el("div", { class: "dialog-actions" },
        el("button", { type: "button", onclick: () => close("stay") }, t("settings.unsaved.stay")),
        el("button", { type: "button", onclick: () => close("discard") }, t("settings.unsaved.discard")),
        el("button", { type: "button", class: "primary", onclick: () => close("save") }, t("settings.save")),
      ),
    );
    // 按 Esc 当作留下
    dialog.addEventListener("cancel", onCancel, { once: true });
    if (dialog.open) dialog.close();
    dialog.showModal();
  });
}

/** 设置页：按用途分组（录制、输出、界面、高级），每项左边是名称和说明，右边是控件；底部固定一条保存栏。
 * 保存后调 `onSaved()`（语言可能改了，调用方重新加载词条、重画） */
export function showSettings(view, { onSaved, onCleanup }) {
  // 一项设置：名称 + 一句说明 + 控件。stack = 控件放到下面占满一行（路径之类长的输入框）
  const row = (label, desc, control, stack = false) => el("div", { class: stack ? "setting stack" : "setting" },
    el("div", {}, el("div", { class: "setting-name" }, label), desc ? el("div", { class: "setting-desc" }, desc) : ""),
    el("div", { class: "setting-control" }, control));
  const group = (title, ...rows) => el("section", { class: "settings-group" }, el("h3", {}, title), rows);
  // 几个选项里选一个的分段按钮（和比赛页的镜头一样）。`key`：词条前缀，按钮文字是 `${key}.${值}`
  const segmented = (key, values, initial) => {
    const s = { value: values.includes(initial) ? initial : values[0] };
    const buttons = values.map((v) => el("button", { type: "button", role: "radio", onclick: () => s.set(v) }, t(`${key}.${v}`)));
    s.set = (v) => {
      s.value = v;
      buttons.forEach((b, i) => {
        b.classList.toggle("on", values[i] === v);
        b.setAttribute("aria-checked", String(values[i] === v));
      });
      s.onset?.(v);
      sync();
    };
    s.node = el("div", { class: "segmented", role: "radiogroup", "aria-label": t(key) }, buttons);
    return s;
  };
  // 录制画面：1080p（较快）或跟游戏窗口一致。
  // 原来"跟游戏窗口一致"时下面还有一项「录完退出游戏」，2026-11-17 用户要去掉：全部录完一定退出
  const capture = segmented("settings.capture", ["1080p", "native"], settings.capture);
  // 文件夹后面的「选择」「打开」两个按钮（2026-12-08 用户要短一点、全页统一）：选择 = 系统的选文件夹对话框，
  // 从框里的文件夹打开，选好填进框里再调 `picked()`；打开 = 在资源管理器里打开框里的文件夹（空着时打开 `fallback`）
  const folderButtons = (input, fallback = "", picked = () => {}) => [
    el("button", { type: "button", onclick: async () => {
      const dir = await pickFolder(input.value.trim() || fallback).catch(() => null);
      if (!dir) return;
      input.value = dir;
      picked();
      sync();
    } }, t("settings.folder.pick")),
    el("button", { type: "button", onclick: () => {
      const dir = input.value.trim() || fallback;
      if (dir) reveal(dir).catch((e) => alert(e.message));
    } }, t("settings.folder.open")),
  ];
  const out = el("input", { type: "text", value: settings.out_dir, "aria-label": t("settings.outDir") });
  // 背景音乐（2026-12-07 定）：无 / 我的音乐（用户自己的文件夹，每个视频随机挑一首），音量三档
  const music = segmented("settings.music", ["off", "folder"], settings.music);
  const musicVolume = segmented("settings.music.volume", ["low", "mid", "high"], settings.music_volume);
  const musicDir = el("input", { type: "text", value: settings.music_dir, placeholder: t("settings.music.dir.empty"), "aria-label": t("settings.music.dir") });
  // 文件夹里有几首：跟在「音乐文件夹」这个名称后面，小一号的灰字「12 首」，没找到是红字。
  // 数是进页面后才数出来的：原来在说明下面单独占一行（2026-12-08，为了不跟在说明后面被折成两半），
  // 数出来那一刻多出一行、下面的内容全往下跳（2026-12-13 用户：不要多一行）。名称那一行本来就在，后面添几个字不动别的。
  // 文件夹改了就重新数：手输时等停一下再数（`wait`），进页面、点「选择」选好的马上数
  const musicFound = el("span", { class: "found" });
  let countTimer = 0;
  let countFor = null;
  const countMusic = (wait = 0) => {
    clearTimeout(countTimer);
    countTimer = setTimeout(async () => {
      const dir = musicDir.value.trim();
      countFor = dir;
      const n = dir ? await musicCount(dir).catch(() => 0) : -1;
      if (countFor !== dir) return;
      musicFound.className = n > 0 ? "found" : "found error";
      musicFound.textContent = n < 0 ? "" : n > 0 ? t("settings.music.found", { n }) : t("settings.music.none");
    }, wait);
  };
  musicDir.addEventListener("input", () => countMusic(300));
  const musicRows = [
    row([t("settings.music.dir"), musicFound], t("settings.music.dir.hint"), [musicDir, ...folderButtons(musicDir, "", () => countMusic())], true),
    row(t("settings.music.volume"), t("settings.music.volume.hint"), musicVolume.node),
  ];
  music.onset = (v) => musicRows.forEach((r) => { r.hidden = v !== "folder"; });
  const lang = el("select", { "aria-label": t("settings.language") },
    el("option", { value: "auto" }, t("settings.language.auto")),
    LANGS.map(([v, n]) => el("option", { value: v }, n)));
  lang.value = settings.language;

  form = () => ({
    out_dir: out.value.trim(),
    capture: capture.value,
    music: music.value,
    music_dir: musicDir.value.trim(),
    music_volume: musicVolume.value,
    language: lang.value,
  });

  // 底部保存栏：有没保存的修改时按钮亮起、显示提示；保存后显示"已保存"
  const status = el("span", { class: "muted" });
  const saveBtn = el("button", { type: "button", class: "primary" }, t("settings.save"));
  const revertBtn = el("button", { type: "button" }, t("settings.revert"));
  const showSaveError = (err) => {
    status.className = "error";
    status.textContent = err?.message || String(err);
    saveBtn.disabled = !settingsDirty();
  };
  formCtrl = { showSaveError };
  const sync = () => {
    const dirty = settingsDirty();
    saveBtn.disabled = revertBtn.disabled = !dirty;
    if (dirty) {
      status.className = "muted";
      status.textContent = t("settings.unsaved.hint");
    } else if (status.className === "error" || status.textContent === t("settings.unsaved.hint")) {
      status.className = "muted";
      status.textContent = "";
    }
  };
  saveBtn.addEventListener("click", async () => {
    saveBtn.disabled = true;
    try {
      await saveForm();
      await onSaved();
    } catch (e) {
      showSaveError(e);
    }
  });
  revertBtn.addEventListener("click", () => showSettings(view, { onSaved, onCleanup }));

  const card = el("div", { class: "card settings" },
    group(t("settings.group.record"),
      row(t("settings.capture"), t("settings.capture.hint"), capture.node)),
    group(t("settings.group.output"),
      row(t("settings.outDir"), t("settings.outDir.hint"), [out, ...folderButtons(out, settings.out_dir)], true)),
    group(t("settings.group.music"),
      row(t("settings.music"), t("settings.music.hint"), music.node),
      ...musicRows),
    group(t("settings.group.ui"),
      row(t("settings.language"), "", lang)),
    group(t("settings.group.about"), aboutRow(row, onCleanup),
      // 日志文件夹（d2hr.log）：平时用不到，出问题时找，所以放在「关于」里（2026-11-19 用户定）
      row(t("settings.logs"), t("settings.logs.hint"),
        el("button", { type: "button", onclick: () => openLogs().catch((e) => alert(e.message)) }, t("settings.folder.open")))),
  );
  card.addEventListener("input", sync);
  card.addEventListener("change", sync);
  onCleanup?.(() => clearTimeout(countTimer));

  // 包一层撑满窗口高度：内容不满一屏时保存栏也在窗口最底下（2026-11-16 用户要和比赛页一样贴底）
  view.replaceChildren(el("div", { class: "page-fill" },
    el("div", { class: "page-head" }, el("h1", {}, t("settings.title"))), card,
    el("div", { class: "footer-dock" }, el("div", { class: "footer-bar settings-bar" }, status, el("div", { class: "spacer" }), revertBtn, saveBtn))));
  capture.set(capture.value);
  music.set(music.value);
  musicVolume.set(musicVolume.value);
  countMusic();
  return { saved: () => { status.className = "muted"; status.textContent = t("settings.saved"); } };
}

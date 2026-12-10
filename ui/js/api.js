import { uiText } from "./i18n.js";

// 调用 Rust 侧的命令（src-tauri/src）。命令出错时 Rust 返回字符串，这里统一抛成 Error
// 等了超过 SLOW_MS 才回来的调用记进日志（write_log 自己除外）：查录完后页面和后台之间的消息卡住（2026-11-19）
const SLOW_MS = 3000;
const invoke = (cmd, args) => {
  const t0 = Date.now();
  return window.__TAURI__.core.invoke(cmd, args)
    .finally(() => {
      const ms = Date.now() - t0;
      if (ms > SLOW_MS && cmd !== "write_log") window.__TAURI__.core.invoke("write_log", { kind: "界面", text: `调用 ${cmd} 等了 ${(ms / 1000).toFixed(1)} 秒` }).catch(() => {});
    })
    // Rust 侧的报错是「@键名 {参数}」（src-tauri/src/uierr.rs），这里翻译成当前语言
    .catch((e) => { throw new Error(uiText(e)); });
};

export const listReplays = () => invoke("list_replays");
// 失败时抛的是 Rust 侧的 DownloadError（{kind, message?}），不包成 Error，界面按 kind 提示
export const downloadReplay = (matchId) => window.__TAURI__.core.invoke("download_replay", { matchId });
export const cancelDownload = (matchId) => invoke("cancel_download", { matchId });
export const deleteReplays = (matchIds) => invoke("delete_replays", { matchIds });
export const openMatch = (matchId) => invoke("open_match", { matchId });
// 这场的录像还在不在本地
export const hasReplay = (matchId) => invoke("has_replay", { matchId });
// lang：界面语言，成品和片段的文件名跟着它（2026-11-22 起）
export const plan = (matchId, player, rules, lang) => invoke("plan", { matchId, player, rules, lang });
export const defaultRules = () => invoke("default_rules");
export const heroNames = (language) => invoke("hero_names", { language });
export const reveal = (path) => invoke("reveal", { path });
// `at`：取第几秒的画面；不给就是第 4 秒（短视频取中间）。合集取第 7 秒当封面底图
export const videoThumb = (path, at = null) => invoke("video_thumb", { path, at });
export const openFile = (path) => invoke("open_file", { path });
export const videoUrl = (path) => invoke("video_url", { path });
// 应用日志（d2hr.log）：界面只能写「播放」「界面」两类
export const writeLog = (kind, text) => invoke("write_log", { kind, text });
export const openLogs = () => invoke("open_logs");
export const accounts = () => invoke("accounts");
export const setAccount = (id) => invoke("set_account", { id });
export const recordedMatches = () => invoke("recorded_matches");
// 删一个视频：文件移到回收站，记录里去掉它
export const deleteVideo = (matchId, player, path) => invoke("delete_video", { matchId, player, path });
// `products`：「推荐」选的成品标识，不空时按成品录（`clips` 是它们用到的片段，进度页显示用）；空时录「自定义」勾的 `clips`
export const startRecording = (matchId, player, clips, products, camera, compile, lang) => invoke("start_recording", { matchId, player, clips, products, camera, compile, lang });
export const stopRecording = () => invoke("stop_recording");
// 合集（2026-12-10 起，Rust 侧 compilation.rs）：待录片段、加入（比赛页「自定义」勾的片段序号）、移出（`start` 为 null 时整场移出）、
// 换场次顺序（`by` 往前为负）、清空、改名；做好的合集和删除；开始录（`onlyRecorded`：不录了，只用已经录好的片段合成）
export const compilationDraft = () => invoke("compilation_draft");
export const compilationAdd = (matchId, player, rules, clips) => invoke("compilation_add", { matchId, player, rules, clips });
export const compilationRemove = (matchId, player, start = null) => invoke("compilation_remove", { matchId, player, start });
export const compilationMove = (matchId, player, by) => invoke("compilation_move", { matchId, player, by });
export const compilationClear = () => invoke("compilation_clear");
export const compilationRename = (name) => invoke("compilation_rename", { name });
export const compilations = () => invoke("compilations");
export const deleteCompilation = (path) => invoke("delete_compilation", { path });
export const startCompilation = (camera, onlyRecorded, lang) => invoke("start_compilation", { camera, onlyRecorded, lang });
export const answerConfirm = (id, yes) => invoke("answer_confirm", { id, yes });
export const isRecording = () => invoke("is_recording");
// 上一次录制的结果（录完没收到 record-finished 时用）；还在录为 null
export const recordResult = () => invoke("record_result");
export const gameOpen = () => invoke("game_open");
export const quitGame = () => invoke("quit_game");
export const getSettings = () => invoke("get_settings");
export const saveSettings = (settings) => invoke("save_settings", { settings });
// 文件夹里能当背景音乐的文件有几个（设置页「找到 N 首」）
export const musicCount = (dir) => invoke("music_count", { dir });
// 选文件夹的系统对话框，从 start 打开；取消时为 null
export const pickFolder = (start) => invoke("pick_folder", { start });

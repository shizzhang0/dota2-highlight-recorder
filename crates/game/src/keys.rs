//! 观战热键：从用户的 `dotakeys_personal.lst` 读"追踪第 N 号玩家"用哪个键。
//!
//! 默认是数字键 1–9、0（`SpectatorCameraFocusPlayer1..10`）；用户改过就按改过的来。
//! 键只能用 PostMessage 发单个键，带修饰键（Shift、Alt 等）的组合发不出去，碰到就报错让用户改回单键。

use anyhow::{Result, anyhow};

/// 键名（热键文件里的写法）→ 虚拟键码
fn vk(name: &str) -> Option<u16> {
    let upper = name.to_ascii_uppercase();
    let c = upper.as_bytes();
    if c.len() == 1 && (c[0].is_ascii_uppercase() || c[0].is_ascii_digit()) {
        return Some(c[0] as u16);
    }
    if let Some(n) = upper.strip_prefix('F').and_then(|n| n.parse::<u16>().ok())
        && (1..=24).contains(&n)
    {
        return Some(0x70 + n - 1); // VK_F1..VK_F24
    }
    if let Some(n) = upper.strip_prefix("KP_").and_then(|n| n.parse::<u16>().ok())
        && n <= 9
    {
        return Some(0x60 + n); // VK_NUMPAD0..9
    }
    Some(match upper.as_str() {
        "SPACE" => 0x20,
        "TAB" => 0x09,
        "ENTER" => 0x0D,
        "UPARROW" => 0x26,
        "DOWNARROW" => 0x28,
        "LEFTARROW" => 0x25,
        "RIGHTARROW" => 0x27,
        "-" => 0xBD,
        "=" => 0xBB,
        "[" => 0xDB,
        "]" => 0xDD,
        "\\" => 0xDC,
        ";" => 0xBA,
        "'" => 0xDE,
        "," => 0xBC,
        "." => 0xBE,
        "/" => 0xBF,
        "`" => 0xC0,
        _ => return None,
    })
}

/// 默认的数字键
fn default_key(player: usize) -> u16 {
    b'0' as u16 + ((player + 1) % 10) as u16
}

fn parse_player_key(text: &str, player: usize) -> Result<u16> {
    let action = format!("SpectatorCameraFocusPlayer{}", player + 1);
    if let Some(m) = crate::steam::kv_path(text, &["Keys", &action, "Modifier"]).filter(|m| !m.trim().is_empty()) {
        return Err(anyhow!("观战热键「追踪第 {} 号玩家」带了修饰键 {m}，程序发不出组合键，请在游戏的热键设置里改成单个键", player + 1));
    }
    match crate::steam::kv_path(text, &["Keys", &action, "Key"]).filter(|n| !n.trim().is_empty()) {
        // 文件里没写这一项就是默认键
        None => Ok(default_key(player)),
        Some(n) => vk(&n).ok_or_else(|| anyhow!("认不出观战热键「追踪第 {} 号玩家」的键 {n}，请在游戏的热键设置里改成字母或数字键", player + 1)),
    }
}

fn parse_fog_key(text: &str, action: &str, default: u16) -> Result<u16> {
    if let Some(m) = crate::steam::kv_path(text, &["Keys", action, "Modifier"]).filter(|m| !m.trim().is_empty()) {
        return Err(anyhow!("观战热键「{action}」带了修饰键 {m}，程序发不出组合键，请在游戏的热键设置里改成单个键"));
    }
    match crate::steam::kv_path(text, &["Keys", action, "Key"]).filter(|n| !n.trim().is_empty()) {
        None => Ok(default),
        Some(n) => vk(&n).ok_or_else(|| anyhow!("认不出观战热键「{action}」的键 {n}")),
    }
}

/// 只看 `team` 一方视野（迷雾）用的虚拟键码：`SpectatorFOWRadient`（游戏里就是这么拼的）/ `SpectatorFOWDire`，
/// 默认 F2 / F3（技术验证 5，2026-10-19）
pub fn fog(team: crate::spectator::Team) -> Result<u16> {
    let (action, default) = match team {
        crate::spectator::Team::Radiant => ("SpectatorFOWRadient", 0x71),
        crate::spectator::Team::Dire => ("SpectatorFOWDire", 0x72),
    };
    let Some(text) = crate::steam::me()
        .and_then(|a| crate::steam::dota_user_dir(a).ok())
        .and_then(|d| std::fs::read_to_string(d.join(r"remote\cfg\dotakeys_personal.lst")).ok())
    else {
        return Ok(default);
    };
    parse_fog_key(&text, action, default)
}

/// 追踪玩家 `player`（0–9）用的虚拟键码。每次只解析目标玩家那一个槽位（不因其他未用槽位报错），
/// 长期运行的桌面应用里换 Steam 账号或在游戏里改完热键后不用重启软件
pub fn focus_player(player: usize) -> Result<u16> {
    if player >= 10 {
        return Err(anyhow!("玩家序号 {player} 超出 0–9"));
    }
    let Some(account) = crate::steam::me() else {
        return Ok(default_key(player));
    };
    let path = crate::steam::dota_user_dir(account)?.join(r"remote\cfg\dotakeys_personal.lst");
    // 没有这个文件说明用户没改过任何热键
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(default_key(player));
    };
    parse_player_key(&text, player)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_player_only_checks_target_slot_and_ignores_empty_modifier() {
        let cfg = r#"
"KeyBindings"
{
    "Keys"
    {
        "SpectatorCameraFocusPlayer1"
        {
            "Key" "Q"
            "Modifier" ""
        }
        "SpectatorCameraFocusPlayer2"
        {
            "Key" "W"
            "Modifier" "ALT"
        }
    }
}
"#;
        // 槽位 0 不受槽位 1 的 ALT 修饰键影响，空 Modifier 不误报
        assert_eq!(parse_player_key(cfg, 0).unwrap(), b'Q' as u16);
        assert!(parse_player_key(cfg, 1).is_err());
        assert_eq!(parse_player_key(cfg, 9).unwrap(), b'0' as u16);
    }
}

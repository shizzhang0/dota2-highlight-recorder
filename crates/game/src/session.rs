//! 一次录制会话：持有 netcon 连接，改游戏设置前记下原值，结束时（正常结束、出错、提前退出）一定恢复，
//! 并删掉我们的 GSI 配置。
//!
//! 我们改的设置都带 archive 标记，会写进用户的配置文件，所以必须恢复。

use anyhow::{Result, bail};

use crate::netcon::Netcon;

pub struct Session {
    con: Netcon,
    /// 改过的设置和原值，按修改顺序
    saved: Vec<(String, String)>,
    /// 结束时要不要删 GSI 配置
    remove_gsi: bool,
}

/// 控制台读出来的布尔值是 true/false，写回时用 1/0；字符串值加引号并防止换行/引号/分号命令注入
fn console_value(v: &str) -> Result<String> {
    if v.contains(['\r', '\n']) {
        bail!("控制台变量值包含换行符");
    }
    match v {
        "true" => Ok("1".into()),
        "false" => Ok("0".into()),
        v if v.parse::<f64>().is_ok_and(f64::is_finite) => Ok(v.into()),
        v => {
            let inner = v.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(v);
            if inner.contains('"') || inner.contains(';') {
                bail!("控制台变量值包含非法字符：{v}");
            }
            Ok(format!("\"{inner}\""))
        }
    }
}

/// 比对两个控制台变量值是否等价（兼容布尔 "0"/"false" 与 "1"/"true"）
fn same_value(a: &str, b: &str) -> bool {
    match (console_value(a), console_value(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

impl Session {
    pub fn new(con: Netcon) -> Session {
        Session { con, saved: Vec::new(), remove_gsi: false }
    }

    pub fn con(&mut self) -> &mut Netcon {
        &mut self.con
    }

    /// 结束时删掉 GSI 配置
    pub fn remove_gsi_on_exit(&mut self) {
        self.remove_gsi = true;
    }

    /// 改一个控制台变量；同一个变量只在第一次改时记原值
    pub fn set(&mut self, name: &str, value: &str) -> Result<()> {
        self.set_or_default(name, value, None)
    }

    /// 同 `set`，但如果当前值正好就是要设的值，说明是上一轮没恢复干净留下的，结束时恢复成游戏默认值 `default`
    /// （2026-10-26 测试时出现过一次输出目录、时间轴长度没恢复，没能复现出原因，所以加这道兜底）
    pub fn set_or_default(&mut self, name: &str, value: &str, default: Option<&str>) -> Result<()> {
        let encoded = console_value(value)?;
        if !self.saved.iter().any(|(n, _)| n == name) {
            let current = self.con.get(name)?;
            let original = match default {
                Some(d) if same_value(&current, value) => {
                    eprintln!("{name} 现在是 {current}，像是上次没恢复干净，结束时恢复成默认值 {d}");
                    d.to_owned()
                }
                _ => current,
            };
            self.saved.push((name.to_owned(), original));
        }
        self.con.send(&format!("{name} {encoded}"))
    }

    /// 按相反顺序恢复所有改过的设置，并核对恢复结果。某项失败（比如游戏崩溃、连接断了）也继续做完其余的，
    /// GSI 配置无论如何都删。游戏崩溃时改动还没写进配置文件（游戏退出时才写），不恢复也不会留下
    pub fn restore(&mut self) -> Result<()> {
        // 用户按了 Ctrl+C 也要恢复完
        let _hold = crate::cancel::hold();
        let mut failed = Vec::new();
        while let Some((name, original)) = self.saved.pop() {
            let restored = console_value(&original)
                .and_then(|val| self.con.send(&format!("{name} {val}")))
                .and_then(|()| self.con.get(&name));
            match restored {
                Ok(now) if same_value(&now, &original) => {}
                Ok(now) => failed.push(format!("{name}：应为 {original}，实际 {now}")),
                Err(e) => failed.push(format!("{name}：{e:#}")),
            }
        }
        if self.remove_gsi {
            if let Err(e) = crate::gsi::remove() {
                failed.push(format!("GSI 配置：{e:#}"));
            }
            self.remove_gsi = false;
        }
        if failed.is_empty() { Ok(()) } else { anyhow::bail!("这些设置没能恢复：{}", failed.join("；")) }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Err(e) = self.restore() {
            eprintln!("恢复游戏设置时出错：{e:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_value_normalizes_and_blocks_injection() {
        assert_eq!(console_value("true").unwrap(), "1");
        assert_eq!(console_value("false").unwrap(), "0");
        assert_eq!(console_value("42.5").unwrap(), "42.5");
        assert_eq!(console_value("NaN").unwrap(), "\"NaN\"");
        assert_eq!(console_value("inf").unwrap(), "\"inf\"");
        assert_eq!(console_value("\"hello\"").unwrap(), "\"hello\"");
        assert!(same_value("false", "0"));
        assert!(same_value("true", "1"));
        assert!(console_value("\"a\"; quit; \"b\"").is_err());
        assert!(console_value("foo\nquit").is_err());
    }
}

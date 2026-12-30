//! 读游戏的 VPK 包（`game\dota\pak01_dir.vpk` + `pak01_NNN.vpk`），只读，不改任何文件。
//!
//! VPK v2 格式：28 字节文件头，然后是目录树——按"扩展名 → 路径 → 文件名"三层，每层以空字符串结束；
//! 每个文件一条 18 字节的记录（CRC、预载字节数、所在分卷、偏移、长度、结束标记）后跟预载数据。
//! 分卷号 0x7FFF 表示数据就在目录文件里（目录树之后）。

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

const SIGNATURE: u32 = 0x55AA_1234;
const IN_DIR_FILE: u16 = 0x7FFF;
const ENTRY_TERMINATOR: u16 = 0xFFFF;
const MAX_CSTR_BYTES: usize = 4096;
/// 单个 VPK 文本资源读取上限（本地化文件通常 < 20 MiB），防止损坏 VPK 导致 OOM
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

fn read_u16(r: &mut impl Read) -> Result<u16> {
    let mut b = [0; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_le_bytes(b))
}

fn read_u32(r: &mut impl Read) -> Result<u32> {
    let mut b = [0; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_cstr(r: &mut impl BufRead) -> Result<String> {
    let mut buf = Vec::new();
    let mut limited = r.take(MAX_CSTR_BYTES as u64 + 1);
    limited.read_until(0, &mut buf)?;
    if buf.len() > MAX_CSTR_BYTES || buf.pop() != Some(0) {
        bail!("VPK 目录字符串截断或超长");
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// VPK 规范里空目录 / 无扩展名编码为单个空格 `" "`
fn vpk_part(s: &str) -> &str {
    if s.is_empty() { " " } else { s }
}

/// 从 `dir`（如 `...\game\dota`）的 pak01 包里读出 `path`（如 `resource/localization/abilities_schinese.txt`）
pub fn read(dir: &Path, path: &str) -> Result<Vec<u8>> {
    let (folder, file) = path.rsplit_once('/').unwrap_or(("", path));
    let (name, ext) = file.rsplit_once('.').unwrap_or((file, ""));
    let want_folder = vpk_part(folder);
    let want_ext = vpk_part(ext);
    let dir_path = dir.join("pak01_dir.vpk");
    let dir_file = File::open(&dir_path).with_context(|| format!("打不开 {}", dir_path.display()))?;
    let dir_len = dir_file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut r = BufReader::new(dir_file);
    if read_u32(&mut r)? != SIGNATURE {
        bail!("{} 不是 VPK 文件", dir_path.display());
    }
    let version = read_u32(&mut r)?;
    let tree_size = read_u32(&mut r)? as u64;
    let header: u64 = match version {
        1 => 12,
        2 => 28,
        v => bail!("不认识的 VPK 版本 {v}"),
    };
    let tree_end = header.checked_add(tree_size).filter(|&end| end <= dir_len).context("VPK 目录树大小越界")?;
    r.seek(SeekFrom::Start(header))?;
    loop {
        if r.stream_position()? >= tree_end {
            bail!("VPK 目录树越界");
        }
        let e = read_cstr(&mut r)?;
        if e.is_empty() {
            break;
        }
        loop {
            if r.stream_position()? >= tree_end {
                bail!("VPK 目录树越界");
            }
            let p = read_cstr(&mut r)?;
            if p.is_empty() {
                break;
            }
            loop {
                if r.stream_position()? >= tree_end {
                    bail!("VPK 目录树越界");
                }
                let n = read_cstr(&mut r)?;
                if n.is_empty() {
                    break;
                }
                let _crc = read_u32(&mut r)?;
                let preload = read_u16(&mut r)?;
                let archive = read_u16(&mut r)?;
                let offset = read_u32(&mut r)?;
                let length = read_u32(&mut r)?;
                let end_marker = read_u16(&mut r)?;
                if end_marker != ENTRY_TERMINATOR {
                    bail!("VPK 条目结束标记损坏（0x{end_marker:04x}）");
                }
                if e == want_ext && p == want_folder && n == name {
                    let total = (preload as u64).checked_add(length as u64).context("VPK 文件大小溢出")?;
                    if total > MAX_FILE_BYTES {
                        bail!("VPK 文件过大（{total} 字节）");
                    }
                    let mut data = vec![0; preload as usize];
                    r.read_exact(&mut data)?;
                    if length == 0 {
                        return Ok(data);
                    }
                    let (file, start): (PathBuf, u64) = if archive == IN_DIR_FILE {
                        (dir_path.clone(), tree_end.checked_add(offset as u64).context("VPK 偏移溢出")?)
                    } else {
                        (dir.join(format!("pak01_{archive:03}.vpk")), offset as u64)
                    };
                    let mut f = File::open(&file).with_context(|| format!("打不开 {}", file.display()))?;
                    let archive_len = f.metadata()?.len();
                    let end_pos = start.checked_add(length as u64).context("VPK 范围溢出")?;
                    if end_pos > archive_len {
                        bail!("VPK 文件范围越界（{}..{} > {}）", start, end_pos, archive_len);
                    }
                    f.seek(SeekFrom::Start(start))?;
                    let at = data.len();
                    data.resize(at + length as usize, 0);
                    f.read_exact(&mut data[at..])?;
                    return Ok(data);
                }
                r.seek(SeekFrom::Current(preload as i64))?;
            }
        }
    }
    bail!("VPK 里没有 {path}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_vpk_v1(ext: &str, folder: &str, name: &str, entry_len: u32, terminator: u16, payload: &[u8]) -> Vec<u8> {
        let mut tree = Vec::new();
        tree.extend_from_slice(ext.as_bytes());
        tree.push(0);
        tree.extend_from_slice(folder.as_bytes());
        tree.push(0);
        tree.extend_from_slice(name.as_bytes());
        tree.push(0);
        tree.extend_from_slice(&0u32.to_le_bytes()); // crc
        tree.extend_from_slice(&0u16.to_le_bytes()); // preload
        tree.extend_from_slice(&IN_DIR_FILE.to_le_bytes()); // archive
        tree.extend_from_slice(&0u32.to_le_bytes()); // offset
        tree.extend_from_slice(&entry_len.to_le_bytes()); // length
        tree.extend_from_slice(&terminator.to_le_bytes()); // terminator
        tree.extend_from_slice(&[0, 0, 0]); // end name, folder, ext

        let mut out = Vec::new();
        out.extend_from_slice(&SIGNATURE.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&(tree.len() as u32).to_le_bytes());
        out.extend_from_slice(&tree);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn vpk_reads_root_space_and_rejects_corrupt_length_or_terminator() {
        let dir = std::env::temp_dir().join(format!("d2hr_vpk_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 正常根目录文件（folder 编码为 " "）
        std::fs::write(dir.join("pak01_dir.vpk"), build_vpk_v1("txt", " ", "hello", 5, ENTRY_TERMINATOR, b"world")).unwrap();
        assert_eq!(read(&dir, "hello.txt").unwrap(), b"world");

        // 畸形超大 length（4 GiB）应报错而不是 OOM
        std::fs::write(dir.join("pak01_dir.vpk"), build_vpk_v1("txt", " ", "hello", u32::MAX, ENTRY_TERMINATOR, b"world")).unwrap();
        assert!(read(&dir, "hello.txt").is_err());

        // 损坏的结束标记应报错
        std::fs::write(dir.join("pak01_dir.vpk"), build_vpk_v1("txt", " ", "hello", 5, 0x1234, b"world")).unwrap();
        assert!(read(&dir, "hello.txt").is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}

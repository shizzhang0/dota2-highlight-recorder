//! 视频文件的检查与处理。
//!
//! 导出后核对时长不用 ffprobe：mp4 的总时长就写在 `moov/mvhd` 里，直接读，少一个外部依赖。
//! 裁剪、拼接调用 ffmpeg（`ffmpeg` 模块）；边录边编码见 `encode` 模块；成品的响度、背景音乐见 `audio` 模块。

pub mod audio;
pub mod encode;
pub mod ffmpeg;
pub mod intro;

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Context, Result, bail};

fn read_u32(r: &mut impl Read) -> Result<u32> {
    let mut b = [0; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}

fn read_u64(r: &mut impl Read) -> Result<u64> {
    let mut b = [0; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_be_bytes(b))
}

/// 在 `[start, end)` 里逐个跳过 box，找到类型为 `kind` 的，返回它内容的起止位置
fn find_box(r: &mut (impl Read + Seek), start: u64, end: u64, kind: &[u8; 4]) -> Result<Option<(u64, u64)>> {
    let mut pos = start;
    while let Some(min_end) = pos.checked_add(8)
        && min_end <= end
    {
        r.seek(SeekFrom::Start(pos))?;
        let size = read_u32(r)? as u64;
        let mut t = [0; 4];
        r.read_exact(&mut t)?;
        let (header, size) = match size {
            0 => (8u64, end - pos),
            1 => {
                if pos.checked_add(16).is_none_or(|p| p > end) {
                    bail!("mp4 结构损坏（位置 {pos} 的 64 位 box 头截断）");
                }
                (16u64, read_u64(r)?)
            }
            n => (8u64, n),
        };
        let Some(box_end) = pos.checked_add(size) else {
            bail!("mp4 结构损坏（位置 {pos} 的 box 大小 {size} 溢出）");
        };
        if size < header || box_end > end {
            bail!("mp4 结构损坏（位置 {pos} 的 box 大小 {size}）");
        }
        if &t == kind {
            return Ok(Some((pos + header, box_end)));
        }
        pos = box_end;
    }
    Ok(None)
}

fn mp4_duration_from(r: &mut (impl Read + Seek)) -> Result<f64> {
    let len = r.seek(SeekFrom::End(0))?;
    let (moov, moov_end) = find_box(r, 0, len, b"moov")?.context("不是完整的 mp4（没有 moov）")?;
    let (mvhd, mvhd_end) = find_box(r, moov, moov_end, b"mvhd")?.context("mp4 里没有 mvhd")?;
    let payload_len = mvhd_end.saturating_sub(mvhd);
    if payload_len < 4 {
        bail!("mvhd 截断");
    }
    r.seek(SeekFrom::Start(mvhd))?;
    let version = read_u32(r)? >> 24;
    let (timescale, duration) = match version {
        0 => {
            if payload_len < 20 {
                bail!("mvhd v0 长度不足");
            }
            r.seek(SeekFrom::Current(8))?;
            (read_u32(r)?, read_u32(r)? as u64)
        }
        1 => {
            if payload_len < 32 {
                bail!("mvhd v1 长度不足");
            }
            r.seek(SeekFrom::Current(16))?;
            (read_u32(r)?, read_u64(r)?)
        }
        v => bail!("不支持的 mvhd 版本：{v}"),
    };
    if timescale == 0 {
        bail!("mvhd 的 timescale 是 0");
    }
    Ok(duration as f64 / timescale as f64)
}

/// mp4 的总时长（秒），读 `moov/mvhd`
pub fn mp4_duration(path: &Path) -> Result<f64> {
    let mut r = BufReader::new(File::open(path).with_context(|| format!("打不开 {}", path.display()))?);
    mp4_duration_from(&mut r)
}

fn mp4_video_size_from(r: &mut (impl Read + Seek)) -> Result<(u32, u32)> {
    let len = r.seek(SeekFrom::End(0))?;
    let (moov, moov_end) = find_box(r, 0, len, b"moov")?.context("不是完整的 mp4（没有 moov）")?;
    let mut pos = moov;
    while let Some((trak, trak_end)) = find_box(r, pos, moov_end, b"trak")? {
        if let Some((tkhd, tkhd_end)) = find_box(r, trak, trak_end, b"tkhd")? {
            let payload_len = tkhd_end.saturating_sub(tkhd);
            if payload_len < 4 {
                bail!("tkhd 截断");
            }
            r.seek(SeekFrom::Start(tkhd))?;
            let version = read_u32(r)? >> 24;
            let offset: u64 = match version {
                0 => 76,
                1 => 88,
                v => bail!("不支持的 tkhd 版本：{v}"),
            };
            if payload_len < offset + 8 {
                bail!("tkhd 长度不足");
            }
            // 宽高是 16.16 定点数，在 tkhd 的最后 8 字节；版本 1 的时间字段是 64 位，多 12 字节
            r.seek(SeekFrom::Start(tkhd + offset))?;
            let (w, h) = (read_u32(r)? >> 16, read_u32(r)? >> 16);
            if w > 0 && h > 0 {
                return Ok((w, h));
            }
        }
        pos = trak_end;
    }
    bail!("mp4 里没有画面轨道")
}

/// mp4 里画面的宽和高，读第一条宽高不为 0 的轨道的 `moov/trak/tkhd`（声音轨的宽高是 0）
pub fn mp4_video_size(path: &Path) -> Result<(u32, u32)> {
    let mut r = BufReader::new(File::open(path).with_context(|| format!("打不开 {}", path.display()))?);
    mp4_video_size_from(&mut r)
}

fn mp4_has_audio_from(r: &mut (impl Read + Seek)) -> Result<bool> {
    let len = r.seek(SeekFrom::End(0))?;
    let (moov, moov_end) = find_box(r, 0, len, b"moov")?.context("不是完整的 mp4（没有 moov）")?;
    let mut pos = moov;
    while let Some((trak, trak_end)) = find_box(r, pos, moov_end, b"trak")? {
        if let Some((mdia, mdia_end)) = find_box(r, trak, trak_end, b"mdia")?
            && let Some((hdlr, hdlr_end)) = find_box(r, mdia, mdia_end, b"hdlr")?
            && hdlr_end.saturating_sub(hdlr) >= 12
        {
            // hdlr: version(1)+flags(3)+pre_defined(4)+handler_type(4)
            r.seek(SeekFrom::Start(hdlr + 8))?;
            let mut ht = [0u8; 4];
            r.read_exact(&mut ht)?;
            if &ht == b"soun" {
                return Ok(true);
            }
        }
        pos = trak_end;
    }
    Ok(false)
}

/// mp4 里有没有声音轨道（读 `moov/trak/mdia/hdlr` 的 `soun`）
pub fn mp4_has_audio(path: &Path) -> Result<bool> {
    let mut r = BufReader::new(File::open(path).with_context(|| format!("打不开 {}", path.display()))?);
    mp4_has_audio_from(&mut r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn mk_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = ((8 + body.len()) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(body);
        v
    }

    #[test]
    fn find_box_rejects_u64_overflow() {
        let mut data = Vec::new();
        data.extend_from_slice(&1u32.to_be_bytes());
        data.extend_from_slice(b"free");
        data.extend_from_slice(&u64::MAX.to_be_bytes());
        data.extend_from_slice(&[0u8; 8]);
        let mut cur = Cursor::new(data);
        assert!(find_box(&mut cur, 0, 24, b"moov").is_err());
    }

    #[test]
    fn mp4_duration_size_and_audio_checks_bounds_and_versions() {
        // 合法 v0 mvhd（timescale=1000, duration=5000 => 5.0s）
        let mut mvhd = vec![0u8; 20];
        mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&5000u32.to_be_bytes());
        // 合法 v0 tkhd（1920x1080）
        let mut tkhd = vec![0u8; 84];
        tkhd[76..80].copy_from_slice(&(1920u32 << 16).to_be_bytes());
        tkhd[80..84].copy_from_slice(&(1080u32 << 16).to_be_bytes());
        // 声音轨 mdia/hdlr = soun
        let mut hdlr = vec![0u8; 12];
        hdlr[8..12].copy_from_slice(b"soun");
        let audio_trak = mk_box(b"trak", &mk_box(b"mdia", &mk_box(b"hdlr", &hdlr)));
        let video_trak = mk_box(b"trak", &mk_box(b"tkhd", &tkhd));
        let mut moov_body = mk_box(b"mvhd", &mvhd);
        moov_body.extend_from_slice(&video_trak);
        moov_body.extend_from_slice(&audio_trak);
        let mp4 = mk_box(b"moov", &moov_body);

        assert!((mp4_duration_from(&mut Cursor::new(&mp4)).unwrap() - 5.0).abs() < 1e-9);
        assert_eq!(mp4_video_size_from(&mut Cursor::new(&mp4)).unwrap(), (1920, 1080));
        assert!(mp4_has_audio_from(&mut Cursor::new(&mp4)).unwrap());

        // 截断的 mvhd 必须报错而不是越界读下一个 box
        let bad_moov = mk_box(b"moov", &[mk_box(b"mvhd", &[0u8; 8]), video_trak].concat());
        assert!(mp4_duration_from(&mut Cursor::new(&bad_moov)).is_err());

        // 无效版本号（version = 2）必须报错
        let mut bad_ver = vec![0u8; 32];
        bad_ver[0] = 2;
        let bad_v_moov = mk_box(b"moov", &mk_box(b"mvhd", &bad_ver));
        assert!(mp4_duration_from(&mut Cursor::new(&bad_v_moov)).is_err());
    }
}

//! Reading an `.awp`: a zip archive whose entries are stored or deflated, nothing else
//! (no encryption, no archives split into parts, no ZIP64). Only what the format allows
//! is read, so the reader is small enough to check by eye.

use std::collections::HashMap;

use anyhow::{Context, Result, bail};

/// A plugin, unpacked, is at most this large; so is the archive.
pub const MOST: u64 = 64 * 1024 * 1024;

const END: u32 = 0x0605_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const LOCAL: u32 = 0x0403_4b50;

#[derive(Debug, Clone)]
struct Entry {
    method: u16,
    crc: u32,
    compressed: u64,
    size: u64,
    offset: u64,
}

/// An archive read into memory, by entry name.
pub struct Archive {
    bytes: Vec<u8>,
    entries: HashMap<String, Entry>,
}

fn u16_at(b: &[u8], at: usize) -> Result<u16> {
    let s = b.get(at..at + 2).context("the archive ends too soon")?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn u32_at(b: &[u8], at: usize) -> Result<u32> {
    let s = b.get(at..at + 4).context("the archive ends too soon")?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

impl Archive {
    pub fn read(bytes: Vec<u8>) -> Result<Archive> {
        if bytes.len() as u64 > MOST {
            bail!("the file is larger than 64 MB");
        }
        // The end record is in the last 22 bytes, or before a comment of up to 64 KB.
        let lowest = bytes.len().saturating_sub(22 + 0xffff);
        let end = (lowest..=bytes.len().saturating_sub(22))
            .rev()
            .find(|&i| u32_at(&bytes, i).is_ok_and(|s| s == END))
            .context("it is not a zip archive")?;
        if u16_at(&bytes, end + 4)? != 0 || u16_at(&bytes, end + 6)? != 0 {
            bail!("it is an archive split into parts");
        }
        let count = u16_at(&bytes, end + 10)? as usize;
        let mut at = u32_at(&bytes, end + 16)? as usize;
        if at == 0xffff_ffff || count == 0xffff {
            bail!("it is a ZIP64 archive");
        }
        let mut entries = HashMap::new();
        let mut total = 0u64;
        for _ in 0..count {
            if u32_at(&bytes, at)? != CENTRAL {
                bail!("its list of files is damaged");
            }
            let flags = u16_at(&bytes, at + 8)?;
            let method = u16_at(&bytes, at + 10)?;
            let crc = u32_at(&bytes, at + 16)?;
            let compressed = u32_at(&bytes, at + 20)? as u64;
            let size = u32_at(&bytes, at + 24)? as u64;
            let name_len = u16_at(&bytes, at + 28)? as usize;
            let extra_len = u16_at(&bytes, at + 30)? as usize;
            let comment_len = u16_at(&bytes, at + 32)? as usize;
            let offset = u32_at(&bytes, at + 42)? as u64;
            let name = bytes
                .get(at + 46..at + 46 + name_len)
                .context("its list of files is damaged")?;
            let name = std::str::from_utf8(name)
                .context("a file in it has a name that is not UTF-8")?
                .to_string();
            at += 46 + name_len + extra_len + comment_len;
            // Folders are only names; what is in them is listed on its own.
            if name.ends_with('/') {
                continue;
            }
            crate::check_path(&name)?;
            if flags & 1 != 0 {
                bail!("{name} is encrypted");
            }
            if method != 0 && method != 8 {
                bail!("{name} is compressed in a way other than stored or deflated");
            }
            total += size;
            if total > MOST {
                bail!("it holds more than 64 MB");
            }
            let entry = Entry {
                method,
                crc,
                compressed,
                size,
                offset,
            };
            if entries.insert(name.clone(), entry).is_some() {
                bail!("{name} is in it twice");
            }
        }
        Ok(Archive { bytes, entries })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// One file, unpacked and checked against its CRC.
    pub fn file(&self, name: &str) -> Result<Vec<u8>> {
        let e = self.entries.get(name).with_context(|| format!("{name} is not in the plugin"))?;
        let at = e.offset as usize;
        if u32_at(&self.bytes, at)? != LOCAL {
            bail!("{name} is damaged");
        }
        let start = at + 30 + u16_at(&self.bytes, at + 26)? as usize + u16_at(&self.bytes, at + 28)? as usize;
        let data = self
            .bytes
            .get(start..start + e.compressed as usize)
            .with_context(|| format!("{name} is cut short"))?;
        let out = match e.method {
            0 => data.to_vec(),
            _ => miniz_oxide::inflate::decompress_to_vec_with_limit(data, e.size as usize)
                .map_err(|err| anyhow::anyhow!("{name} could not be unpacked: {err:?}"))?,
        };
        if out.len() as u64 != e.size || crc32(&out) != e.crc {
            bail!("{name} is damaged");
        }
        Ok(out)
    }
}

/// The CRC-32 zip archives use (IEEE, reflected).
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A zip archive of `files`, the second of each pair deflated if `deflate`.
    pub fn zip(files: &[(&str, &[u8])], deflate: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in files {
            let packed = if deflate {
                miniz_oxide::deflate::compress_to_vec(data, 6)
            } else {
                data.to_vec()
            };
            let method: u16 = if deflate { 8 } else { 0 };
            let offset = out.len() as u32;
            let crc = crc32(data);
            out.extend_from_slice(&LOCAL.to_le_bytes());
            out.extend_from_slice(&[20, 0, 0, 0]);
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(packed.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&[0, 0]);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&packed);
            central.extend_from_slice(&CENTRAL.to_le_bytes());
            central.extend_from_slice(&[20, 0, 20, 0, 0, 0]);
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&[0; 4]);
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(packed.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0; 12]);
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let at = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&END.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&at.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out
    }

    #[test]
    fn stored_and_deflated_files_come_back() {
        let text = b"hello plugin, hello plugin, hello plugin".as_slice();
        for deflate in [false, true] {
            let a = Archive::read(zip(&[("plugin.toml", text), ("video/a.wgsl", b"x")], deflate)).unwrap();
            assert_eq!(a.file("plugin.toml").unwrap(), text);
            assert_eq!(a.file("video/a.wgsl").unwrap(), b"x");
            assert!(a.file("nope").is_err());
        }
    }

    #[test]
    fn bad_names_and_damage_are_refused() {
        assert!(Archive::read(zip(&[("../evil.exe", b"x")], false)).is_err());
        assert!(Archive::read(zip(&[("C:/evil.exe", b"x")], false)).is_err());
        assert!(Archive::read(b"not a zip at all".to_vec()).is_err());
        let mut damaged = zip(&[("plugin.toml", b"abcdef")], false);
        // A byte of the file itself: its CRC no longer matches.
        let at = 30 + "plugin.toml".len();
        damaged[at] ^= 1;
        let a = Archive::read(damaged).unwrap();
        assert!(a.file("plugin.toml").is_err());
    }

    #[test]
    fn crc_is_the_zip_one() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }
}

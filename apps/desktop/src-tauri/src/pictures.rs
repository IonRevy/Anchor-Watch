//! The pictures someone shows of themself (the round profile picture, and the header
//! behind their card), and the picture a group was given.
//!
//! Both are WebP files named by their hash. The page scales a chosen picture down and
//! encodes it; what arrives here, from the page or from a contact, is checked again: it
//! must be WebP, no larger in bytes than its kind allows, and no wider or taller. A
//! contact's file is shown by the web view, so one that claims a huge picture in a
//! small file is refused before it is ever decoded.

use anyhow::{Result, bail};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picture {
    /// The round profile picture.
    Avatar,
    /// The header: the band behind the profile in Settings, and the background of the
    /// card others see.
    Header,
    /// A group's picture: named in the group's log by its hash, held by its members.
    Group,
}

impl Picture {
    pub const ALL: [Picture; 3] = [Picture::Avatar, Picture::Header, Picture::Group];

    /// Its name in file-fetching keys and messages.
    pub fn name(self) -> &'static str {
        match self {
            Picture::Avatar => "avatar",
            Picture::Header => "header",
            Picture::Group => "group",
        }
    }

    /// The folder ours is kept in, inside the profile's folder.
    pub fn own_folder(self) -> &'static str {
        match self {
            Picture::Avatar => "profile",
            Picture::Header => "header",
            // A group's picture is nobody's own: one folder for all of them.
            Picture::Group => "group-icons",
        }
    }

    /// The folder contacts' are kept in.
    pub fn contacts_folder(self) -> &'static str {
        match self {
            Picture::Avatar => "avatars",
            Picture::Header => "headers",
            Picture::Group => "group-icons",
        }
    }

    /// The widest and tallest it may be, in pixels.
    pub fn max_side(self) -> u32 {
        match self {
            Picture::Avatar => 256,
            Picture::Header => 1028,
            // Never shown larger than this.
            Picture::Group => 64,
        }
    }

    /// The largest file it may be.
    pub fn max_bytes(self) -> usize {
        match self {
            Picture::Avatar => 512 * 1024,
            Picture::Header => 2 * 1024 * 1024,
            Picture::Group => 64 * 1024,
        }
    }

    /// Whether `bytes` are a picture of this kind: WebP, within its size in bytes and
    /// in pixels.
    pub fn check(self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > self.max_bytes() {
            bail!("That picture is too large.");
        }
        let Some((width, height)) = webp_size(bytes) else {
            bail!("That is not a WebP picture.");
        };
        let max = self.max_side();
        if width > max || height > max {
            bail!("That picture is {width}x{height}, larger than the {max}x{max} allowed.");
        }
        Ok(())
    }
}

/// The largest picture file that can be dropped on the app (it is made small by the page).
const MAX_DROPPED: u64 = 32 * 1024 * 1024;

/// The bytes of a picture file dropped on the app, for the page to cut and make small.
/// Refuses any file the user did not drop on a window (`dropped`), one that is not a
/// picture by its name, and one too large.
#[tauri::command]
pub fn dropped_picture(path: String) -> Result<tauri::ipc::Response, String> {
    let path = std::path::Path::new(&path);
    crate::dropped::chosen(path)?;
    let kind = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !["png", "jpg", "jpeg", "webp", "gif", "bmp", "avif"].contains(&kind.as_str()) {
        return Err("That is not a picture.".into());
    }
    let size = std::fs::metadata(path).map_err(|e| format!("Could not read the picture: {e}"))?.len();
    if size > MAX_DROPPED {
        return Err("That picture is too large.".into());
    }
    std::fs::read(path)
        .map(tauri::ipc::Response::new)
        .map_err(|e| format!("Could not read the picture: {e}"))
}

/// The file name of a picture with this hash.
pub fn file_name(hash: &str) -> String {
    format!("{hash}.webp")
}

/// The width and height a WebP file says it has, or None if it is not WebP. Reads the
/// header only: the three forms a file can take (lossy, lossless, extended).
pub fn webp_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(..4)? != b"RIFF" || bytes.get(8..12)? != b"WEBP" {
        return None;
    }
    let data = bytes.get(20..)?;
    let le24 = |b: &[u8]| b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32) << 16;
    match bytes.get(12..16)? {
        // Lossy: a three-byte frame tag, the start code, then two 14-bit sizes.
        b"VP8 " => {
            let d = data.get(..10)?;
            if d[3..6] != [0x9d, 0x01, 0x2a] {
                return None;
            }
            let width = u16::from_le_bytes([d[6], d[7]]) & 0x3fff;
            let height = u16::from_le_bytes([d[8], d[9]]) & 0x3fff;
            (width > 0 && height > 0).then_some((width as u32, height as u32))
        }
        // Lossless: a signature byte, then both sizes less one in 14 bits each.
        b"VP8L" => {
            let d = data.get(..5)?;
            if d[0] != 0x2f {
                return None;
            }
            let bits = u32::from_le_bytes([d[1], d[2], d[3], d[4]]);
            Some(((bits & 0x3fff) + 1, (bits >> 14 & 0x3fff) + 1))
        }
        // Extended (with transparency or animation): flags, then both sizes less one
        // in 24 bits each.
        b"VP8X" => {
            let d = data.get(..10)?;
            Some((le24(&d[4..7]) + 1, le24(&d[7..10]) + 1))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn riff(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut file = b"RIFF".to_vec();
        file.extend((4 + 8 + data.len() as u32).to_le_bytes());
        file.extend(b"WEBP");
        file.extend(kind);
        file.extend((data.len() as u32).to_le_bytes());
        file.extend(data);
        file
    }

    fn lossy(width: u16, height: u16) -> Vec<u8> {
        let mut data = vec![0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a];
        data.extend(width.to_le_bytes());
        data.extend(height.to_le_bytes());
        data.extend([0; 8]);
        riff(b"VP8 ", &data)
    }

    fn lossless(width: u32, height: u32) -> Vec<u8> {
        let bits = (width - 1) | (height - 1) << 14;
        let mut data = vec![0x2f];
        data.extend(bits.to_le_bytes());
        riff(b"VP8L", &data)
    }

    fn extended(width: u32, height: u32) -> Vec<u8> {
        let mut data = vec![0x10, 0, 0, 0];
        data.extend(&(width - 1).to_le_bytes()[..3]);
        data.extend(&(height - 1).to_le_bytes()[..3]);
        riff(b"VP8X", &data)
    }

    #[test]
    fn the_size_is_read_from_each_form_of_webp() {
        assert_eq!(webp_size(&lossy(256, 200)), Some((256, 200)));
        assert_eq!(webp_size(&lossless(1028, 640)), Some((1028, 640)));
        assert_eq!(webp_size(&extended(16384, 9)), Some((16384, 9)));
    }

    #[test]
    fn what_is_not_webp_has_no_size() {
        assert_eq!(webp_size(b""), None);
        assert_eq!(webp_size(b"\x89PNG\r\n\x1a\n0000000000000000000000"), None);
        // Cut short anywhere, it is refused rather than read past its end.
        for file in [lossy(64, 64), lossless(64, 64), extended(64, 64)] {
            for len in 0..file.len() - 8 {
                let _ = webp_size(&file[..len]);
            }
            assert_eq!(webp_size(&file[..24]), None);
        }
        // A lossy file without its start code, a lossless one without its signature.
        let mut bad = lossy(64, 64);
        bad[23] = 0;
        assert_eq!(webp_size(&bad), None);
        let mut bad = lossless(64, 64);
        bad[20] = 0;
        assert_eq!(webp_size(&bad), None);
        assert_eq!(webp_size(&lossy(0, 64)), None);
    }

    #[test]
    fn a_picture_must_fit_its_kind() {
        assert!(Picture::Avatar.check(&lossy(256, 256)).is_ok());
        assert!(Picture::Avatar.check(&lossy(257, 256)).is_err());
        assert!(Picture::Header.check(&lossy(1028, 400)).is_ok());
        assert!(Picture::Header.check(&extended(1029, 400)).is_err());
        // A small file that claims a huge picture is refused unread.
        assert!(Picture::Header.check(&extended(16384, 16384)).is_err());
        assert!(Picture::Avatar.check(b"not a picture").is_err());
        let mut big = lossy(64, 64);
        big.resize(Picture::Avatar.max_bytes() + 1, 0);
        assert!(Picture::Avatar.check(&big).is_err());
        // A group's icon is small: it is never shown larger than 64 pixels.
        assert!(Picture::Group.check(&lossy(64, 64)).is_ok());
        assert!(Picture::Group.check(&lossy(65, 64)).is_err());
        let mut big = lossy(64, 64);
        big.resize(Picture::Group.max_bytes() + 1, 0);
        assert!(Picture::Group.check(&big).is_err());
    }
}

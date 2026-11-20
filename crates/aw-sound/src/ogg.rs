//! Ogg pages (RFC 3533), the container an Ogg Opus file is cut into.
//!
//! A page carries a piece of one stream: a few packets, or part of one, with a checksum
//! over the whole page. Reading is strict and never trusts a length it has not checked,
//! because bites come from other people's PCs.

use anyhow::{Result, bail};

/// The page goes on with a packet the page before it started.
pub(crate) const CONTINUED: u8 = 0x01;
/// The stream's first page.
pub(crate) const FIRST: u8 = 0x02;
/// The stream's last page.
pub(crate) const LAST: u8 = 0x04;

/// Bytes before a page's segment table.
const HEADER: usize = 27;
/// Where the checksum sits in the header.
const CRC_AT: usize = 22;
/// A page's segment table holds at most this many lengths.
const MAX_LACING: usize = 255;

/// Ogg's CRC-32: polynomial 0x04C11DB7, starting at 0, bits not reflected, no final xor.
const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut r = (i as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            r = if r & 0x8000_0000 != 0 {
                (r << 1) ^ 0x04C1_1DB7
            } else {
                r << 1
            };
            bit += 1;
        }
        table[i] = r;
        i += 1;
    }
    table
};

/// Carries Ogg's checksum on over more bytes. Start at 0.
pub(crate) fn crc(mut crc: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        crc = (crc << 8) ^ CRC_TABLE[usize::from((crc >> 24) as u8 ^ b)];
    }
    crc
}

/// The checksum a whole page should carry: its bytes with the checksum field as zeros.
pub(crate) fn page_crc(page: &[u8]) -> u32 {
    if page.len() < HEADER {
        return 0;
    }
    let sum = crc(0, &page[..CRC_AT]);
    let sum = crc(sum, &[0; 4]);
    crc(sum, &page[CRC_AT + 4..])
}

/// One page as it lies in the file.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Page<'a> {
    pub flags: u8,
    /// Samples at 48 kHz decoded by the end of the last packet that ends on this page,
    /// or `u64::MAX` when no packet ends here.
    pub granule: u64,
    pub serial: u32,
    pub sequence: u32,
    /// The segment table: packet lengths in pieces of up to 255 bytes. A piece shorter
    /// than 255 ends a packet.
    pub lacing: &'a [u8],
    pub data: &'a [u8],
}

impl Page<'_> {
    pub fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

/// Cuts a file into pages, checking that each is whole and its checksum matches.
pub(crate) fn pages(bytes: &[u8]) -> Result<Vec<Page<'_>>> {
    let mut pages = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let (page, len) = page(rest)?;
        pages.push(page);
        rest = &rest[len..];
    }
    Ok(pages)
}

/// Reads the page at the start of `bytes` and says how many bytes it takes.
fn page(bytes: &[u8]) -> Result<(Page<'_>, usize)> {
    let Some(header) = bytes.get(..HEADER) else {
        bail!("the sound file is cut short");
    };
    if &header[..4] != b"OggS" {
        bail!("the sound file is damaged: a page does not start where it should");
    }
    if header[4] != 0 {
        bail!("the sound file uses an Ogg version this app does not know");
    }
    let flags = header[5];
    if flags & !(CONTINUED | FIRST | LAST) != 0 {
        bail!("the sound file is damaged: a page has unknown flags");
    }
    let granule = u64::from_le_bytes([
        header[6], header[7], header[8], header[9], header[10], header[11], header[12], header[13],
    ]);
    let serial = u32::from_le_bytes([header[14], header[15], header[16], header[17]]);
    let sequence = u32::from_le_bytes([header[18], header[19], header[20], header[21]]);
    let stored = u32::from_le_bytes([header[22], header[23], header[24], header[25]]);
    let count = usize::from(header[26]);
    let Some(lacing) = bytes.get(HEADER..HEADER + count) else {
        bail!("the sound file is cut short");
    };
    let data_len: usize = lacing.iter().map(|&l| usize::from(l)).sum();
    let end = HEADER + count + data_len;
    let Some(data) = bytes.get(HEADER + count..end) else {
        bail!("the sound file is cut short");
    };
    if page_crc(&bytes[..end]) != stored {
        bail!("the sound file is damaged: a page fails its checksum");
    }
    let page = Page {
        flags,
        granule,
        serial,
        sequence,
        lacing,
        data,
    };
    Ok((page, end))
}

/// The packets a stream's pages carry, put back together across page boundaries.
pub(crate) struct Packets {
    pub data: Vec<Vec<u8>>,
    /// For each page, how many packets are complete by its end.
    pub ends: Vec<usize>,
}

/// Puts the packets back together, refusing a packet that is cut off or a page that says
/// it goes on with a packet when there is none.
pub(crate) fn packets(pages: &[Page<'_>]) -> Result<Packets> {
    let mut data = Vec::new();
    let mut ends = Vec::with_capacity(pages.len());
    let mut open: Option<Vec<u8>> = None;
    for page in pages {
        if page.has(CONTINUED) != open.is_some() {
            bail!("the sound file is damaged: a packet is cut off between pages");
        }
        let mut offset = 0;
        for &lace in page.lacing {
            let len = usize::from(lace);
            let piece = page.data.get(offset..offset + len).unwrap_or_default();
            offset += len;
            open.get_or_insert_with(Vec::new).extend_from_slice(piece);
            if lace < 255 {
                data.push(open.take().unwrap_or_default());
            }
        }
        ends.push(data.len());
    }
    if open.is_some() {
        bail!("the sound file is cut short: its last packet is not finished");
    }
    Ok(Packets { data, ends })
}

/// The segment table entries for one packet of `len` bytes.
fn lacing(len: usize) -> impl Iterator<Item = u8> {
    std::iter::repeat_n(255, len / 255).chain(std::iter::once((len % 255) as u8))
}

/// Writes the pages of one stream, numbering them and filling in their checksums.
pub(crate) struct Writer {
    pub out: Vec<u8>,
    serial: u32,
    sequence: u32,
}

impl Writer {
    pub fn new(serial: u32) -> Self {
        Self {
            out: Vec::new(),
            serial,
            sequence: 0,
        }
    }

    /// Writes one page. `lacing` must hold at most 255 lengths that add up to `data`.
    pub fn page(&mut self, flags: u8, granule: u64, lacing: &[u8], data: &[u8]) {
        debug_assert!(lacing.len() <= MAX_LACING);
        debug_assert_eq!(
            lacing.iter().map(|&l| usize::from(l)).sum::<usize>(),
            data.len()
        );
        let start = self.out.len();
        self.out.extend_from_slice(b"OggS");
        self.out.push(0);
        self.out.push(flags);
        self.out.extend_from_slice(&granule.to_le_bytes());
        self.out.extend_from_slice(&self.serial.to_le_bytes());
        self.out.extend_from_slice(&self.sequence.to_le_bytes());
        self.out.extend_from_slice(&[0; 4]);
        self.out.push(lacing.len() as u8);
        self.out.extend_from_slice(lacing);
        self.out.extend_from_slice(data);
        let sum = page_crc(&self.out[start..]);
        self.out[start + CRC_AT..start + CRC_AT + 4].copy_from_slice(&sum.to_le_bytes());
        self.sequence += 1;
    }

    /// Writes a header packet on pages of its own with granule 0, as RFC 7845 wants for
    /// OpusHead and OpusTags. A packet too long for one page goes on over the next.
    pub fn header(&mut self, flags: u8, packet: &[u8]) {
        let table: Vec<u8> = lacing(packet.len()).collect();
        let mut offset = 0;
        for (i, chunk) in table.chunks(MAX_LACING).enumerate() {
            let len: usize = chunk.iter().map(|&l| usize::from(l)).sum();
            let flags = if i == 0 { flags } else { CONTINUED };
            self.page(flags, 0, chunk, &packet[offset..offset + len]);
            offset += len;
        }
    }

    /// Writes audio packets of `samples_each` samples, up to a second of them a page,
    /// and ends the stream. The last page's granule is `end`, which trims the padding
    /// that filled out the last packet.
    ///
    /// The last packet gets a page of its own. Then the first sound page's granule is
    /// exact and the trimming sits on a later page, the way longer files have it:
    /// players that take a short first-and-last page's trimming as a late start (VLC 3
    /// does) drop a packet otherwise.
    pub fn audio(&mut self, packets: &[Vec<u8>], samples_each: u64, end: u64) {
        let per_page = (48_000 / samples_each.max(1)).max(1) as usize;
        let mut table = Vec::new();
        let mut data = Vec::new();
        let mut on_page = 0;
        let mut granule = 0;
        for (i, packet) in packets.iter().enumerate() {
            let laces = packet.len() / 255 + 1;
            let full = on_page == per_page || table.len() + laces > MAX_LACING;
            if on_page > 0 && (full || i + 1 == packets.len()) {
                self.page(0, granule, &table, &data);
                table.clear();
                data.clear();
                on_page = 0;
            }
            table.extend(lacing(packet.len()));
            data.extend_from_slice(packet);
            on_page += 1;
            granule += samples_each;
        }
        self.page(LAST, end, &table, &data);
    }
}

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageDims {
    pub width: u32,
    pub height: u32,
}

impl ImageDims {
    pub fn aspect(self) -> f32 {
        if self.width > 0 && self.height > 0 {
            self.width as f32 / self.height as f32
        } else {
            1.0
        }
    }
}

fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

fn le16(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn le24(b: &[u8]) -> u32 {
    (b[2] as u32) << 16 | (b[1] as u32) << 8 | (b[0] as u32)
}

fn exif_orientation(tiff: &[u8]) -> u16 {
    if tiff.len() < 8 {
        return 1;
    }
    let le = &tiff[0..2] == b"II";
    if !le && &tiff[0..2] != b"MM" {
        return 1;
    }
    let r16 = |o: usize| if le { le16(&tiff[o..o + 2]) } else { be16(&tiff[o..o + 2]) };
    let r32 = |o: usize| if le { le32(&tiff[o..o + 4]) } else { be32(&tiff[o..o + 4]) };
    if r16(2) != 42 {
        return 1;
    }
    let ifd = r32(4) as usize;
    if ifd + 2 > tiff.len() {
        return 1;
    }
    let count = r16(ifd) as usize;
    for i in 0..count {
        let off = ifd + 2 + i * 12;
        if off + 12 > tiff.len() {
            break;
        }
        if r16(off) == 0x0112 {
            return r16(off + 8);
        }
    }
    1
}

/// Probes image width & height by reading only file header bytes (no full pixel decode).
pub fn probe_image_dims(path: &Path) -> Option<ImageDims> {
    let mut f = File::open(path).ok()?;
    let mut h = [0u8; 32];
    let got = f.read(&mut h).ok()?;
    if got >= 24 && &h[0..8] == b"\x89PNG\r\n\x1a\n" && &h[12..16] == b"IHDR" {
        let w = be32(&h[16..20]);
        let ht = be32(&h[20..24]);
        return (w > 0 && ht > 0).then_some(ImageDims { width: w, height: ht });
    }
    if got >= 10 && (&h[0..6] == b"GIF87a" || &h[0..6] == b"GIF89a") {
        let w = le16(&h[6..8]) as u32;
        let ht = le16(&h[8..10]) as u32;
        return (w > 0 && ht > 0).then_some(ImageDims { width: w, height: ht });
    }
    if got >= 26 && &h[0..2] == b"BM" {
        let dib = le32(&h[14..18]);
        let (w, ht) = if dib == 12 {
            (le16(&h[18..20]) as u32, le16(&h[20..22]) as u32)
        } else {
            (
                i32::from_le_bytes(h[18..22].try_into().ok()?).unsigned_abs(),
                i32::from_le_bytes(h[22..26].try_into().ok()?).unsigned_abs(),
            )
        };
        return (w > 0 && ht > 0).then_some(ImageDims { width: w, height: ht });
    }
    if got >= 30 && &h[0..4] == b"RIFF" && &h[8..12] == b"WEBP" {
        if &h[12..16] == b"VP8 " {
            let w = (le16(&h[26..28]) & 0x3FFF) as u32;
            let ht = (le16(&h[28..30]) & 0x3FFF) as u32;
            return (w > 0 && ht > 0).then_some(ImageDims { width: w, height: ht });
        }
        if &h[12..16] == b"VP8L" && h[20] == 0x2F {
            let b = &h[21..25];
            let w = 1 + (((b[1] as u32 & 0x3F) << 8) | b[0] as u32);
            let ht = 1 + (((b[3] as u32 & 0x0F) << 10) | ((b[2] as u32) << 2) | ((b[1] as u32 & 0xC0) >> 6));
            return (w > 0 && ht > 0).then_some(ImageDims { width: w, height: ht });
        }
        if &h[12..16] == b"VP8X" {
            let w = 1 + le24(&h[24..27]);
            let ht = 1 + le24(&h[27..30]);
            return (w > 0 && ht > 0).then_some(ImageDims { width: w, height: ht });
        }
    }
    if got >= 4 && h[0] == 0xFF && h[1] == 0xD8 {
        let mut pos = 2u64;
        let mut orient = 1u16;
        for _ in 0..256 {
            if f.seek(SeekFrom::Start(pos)).is_err() {
                return None;
            }
            let mut m = [0u8; 4];
            if f.read_exact(&mut m).is_err() {
                return None;
            }
            if m[0] != 0xFF {
                return None;
            }
            if m[1] == 0xFF {
                pos += 1;
                continue;
            }
            let marker = m[1];
            if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
                pos += 2;
                continue;
            }
            if marker == 0xD9 || marker == 0xDA {
                return None;
            }
            let len = be16(&m[2..4]) as u64;
            if len < 2 {
                return None;
            }
            let is_sof = (0xC0..=0xCF).contains(&marker)
                && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
            if is_sof {
                let mut sof = [0u8; 5];
                if f.read_exact(&mut sof).is_err() {
                    return None;
                }
                let raw_h = be16(&sof[1..3]) as u32;
                let raw_w = be16(&sof[3..5]) as u32;
                if raw_w == 0 || raw_h == 0 {
                    return None;
                }
                let swap = (5..=8).contains(&orient);
                return Some(if swap {
                    ImageDims { width: raw_h, height: raw_w }
                } else {
                    ImageDims { width: raw_w, height: raw_h }
                });
            }
            if marker == 0xE1 && orient == 1 && len > 14 {
                let read_n = (len - 2).min(65533) as usize;
                let mut buf = vec![0u8; read_n];
                if f.read_exact(&mut buf).is_ok() && buf.starts_with(b"Exif\0\0") {
                    orient = exif_orientation(&buf[6..]);
                }
            }
            pos += 2 + len;
        }
    }
    None
}

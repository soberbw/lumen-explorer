use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use image::imageops::FilterType;

#[derive(Debug, Clone)]
pub struct DecodedPsd {
    pub orig_width: u32,
    pub orig_height: u32,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

fn read_u16_be(r: &mut impl Read) -> std::io::Result<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_be_bytes(b))
}

fn read_u32_be(r: &mut impl Read) -> std::io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}

fn read_u64_be(r: &mut impl Read) -> std::io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_be_bytes(b))
}

/// Searches PSD/PSB Image Resources (`8BIM`) for Resource ID 1036 (embedded JPEG preview thumbnail).
fn extract_psd_jpeg_resource(data: &[u8]) -> Option<Vec<u8>> {
    let mut pos = 0usize;
    while pos + 12 <= data.len() {
        if &data[pos..pos + 4] != b"8BIM" {
            break;
        }
        let res_id = u16::from_be_bytes([data[pos + 4], data[pos + 5]]);
        let name_len = data[pos + 6] as usize;
        let name_padded = ((1 + name_len) + 1) & !1;
        let size_off = pos + 6 + name_padded;
        if size_off + 4 > data.len() {
            break;
        }
        let res_len = u32::from_be_bytes([
            data[size_off],
            data[size_off + 1],
            data[size_off + 2],
            data[size_off + 3],
        ]) as usize;
        let payload_off = size_off + 4;
        if payload_off + res_len > data.len() {
            break;
        }
        if res_id == 1036 && res_len > 28 {
            // 28-byte Photoshop ThumbnailHeader precedes raw JPEG bytes.
            let jpeg = &data[payload_off + 28..payload_off + res_len];
            if jpeg.starts_with(&[0xFF, 0xD8]) {
                return Some(jpeg.to_vec());
            }
        }
        let padded_len = (res_len + 1) & !1;
        pos = payload_off + padded_len;
    }
    None
}

fn decode_packbits(src: &[u8], expected_len: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(expected_len);
    let mut i = 0usize;
    while i < src.len() && out.len() < expected_len {
        let n = src[i] as i8;
        i += 1;
        if n >= 0 {
            let count = (n as usize) + 1;
            if i + count > src.len() {
                break;
            }
            let take = count.min(expected_len - out.len());
            out.extend_from_slice(&src[i..i + take]);
            i += count;
        } else if n != -128 {
            let count = ((-n as isize) + 1) as usize;
            if i >= src.len() {
                break;
            }
            let val = src[i];
            i += 1;
            let take = count.min(expected_len - out.len());
            out.resize(out.len() + take, val);
        }
    }
    if out.len() < expected_len {
        out.resize(expected_len, 0);
    }
    Some(out)
}

fn resize_rgba_if_needed(
    rgba: Vec<u8>,
    w: u32,
    h: u32,
    max_px: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    let img = image::RgbaImage::from_raw(w, h, rgba)?;
    let (out_w, out_h, buf) = if w.max(h) > max_px {
        let scale = max_px as f32 / w.max(h) as f32;
        let nw = ((w as f32 * scale).round() as u32).max(1);
        let nh = ((h as f32 * scale).round() as u32).max(1);
        let resized = image::imageops::resize(&img, nw, nh, FilterType::Triangle);
        (nw, nh, resized.into_raw())
    } else {
        (w, h, img.into_raw())
    };
    let mut bgra = buf;
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Some((out_w, out_h, bgra))
}

/// Decodes Adobe Photoshop `.psd` / `.psb` (`8BPS`) preview from a disk file.
pub fn decode_psd_preview(path: &Path, max_px: u32) -> Option<DecodedPsd> {
    let f = File::open(path).ok()?;
    decode_psd_reader(f, max_px)
}

/// Decodes Adobe Photoshop `.psd` / `.psb` (`8BPS`) preview from an in-memory buffer.
pub fn decode_psd_bytes(bytes: &[u8], max_px: u32) -> Option<DecodedPsd> {
    decode_psd_reader(Cursor::new(bytes), max_px)
}

fn decode_psd_reader<R: Read + Seek>(mut f: R, max_px: u32) -> Option<DecodedPsd> {
    let mut sig = [0u8; 4];
    f.read_exact(&mut sig).ok()?;
    if &sig != b"8BPS" {
        return None;
    }

    let version = read_u16_be(&mut f).ok()?;
    if version != 1 && version != 2 {
        return None;
    }
    let mut reserved = [0u8; 6];
    f.read_exact(&mut reserved).ok()?;
    let channels = read_u16_be(&mut f).ok()? as usize;
    let height = read_u32_be(&mut f).ok()?;
    let width = read_u32_be(&mut f).ok()?;
    let depth = read_u16_be(&mut f).ok()?;
    let color_mode = read_u16_be(&mut f).ok()?;
    if width == 0 || height == 0 || channels == 0 {
        return None;
    }

    // Color Mode Data
    let color_len = read_u32_be(&mut f).ok()? as i64;
    f.seek(SeekFrom::Current(color_len)).ok()?;

    // Image Resources
    let res_len = read_u32_be(&mut f).ok()? as usize;
    let mut jpeg_thumb: Option<Vec<u8>> = None;
    if res_len > 0 && res_len <= 16 * 1024 * 1024 {
        let mut res_buf = vec![0u8; res_len];
        if f.read_exact(&mut res_buf).is_ok() {
            jpeg_thumb = extract_psd_jpeg_resource(&res_buf);
        }
    } else {
        f.seek(SeekFrom::Current(res_len as i64)).ok()?;
    }

    // Layer and Mask Information
    let layer_len = if version == 1 {
        read_u32_be(&mut f).ok()? as i64
    } else {
        read_u64_be(&mut f).ok()? as i64
    };
    f.seek(SeekFrom::Current(layer_len)).ok()?;

    // Try full merged composite Image Data if dimensions are reasonable (<= 6000x6000) and 8-bit/16-bit Grayscale/RGB/CMYK
    let px_count = (width as u64).saturating_mul(height as u64);
    if px_count <= 36_000_000 && (depth == 8 || depth == 16) && matches!(color_mode, 1 | 3 | 4) {
        if let Ok(comp) = read_u16_be(&mut f) {
            let bps = (depth / 8) as usize;
            let row_bytes = (width as usize) * bps;
            let plane_bytes = row_bytes * (height as usize);
            let used_channels = channels.min(4);

            let planes: Option<Vec<Vec<u8>>> = match comp {
                0 => {
                    // Raw uncompressed planar data
                    let mut out = Vec::with_capacity(used_channels);
                    let mut ok = true;
                    for _ in 0..used_channels {
                        let mut plane = vec![0u8; plane_bytes];
                        if f.read_exact(&mut plane).is_err() {
                            ok = false;
                            break;
                        }
                        out.push(plane);
                    }
                    if ok { Some(out) } else { None }
                }
                1 => {
                    // PackBits RLE per scanline: height * channels row byte counts
                    let total_rows = (height as usize) * channels;
                    let mut counts = Vec::with_capacity(total_rows);
                    let mut counts_ok = true;
                    for _ in 0..total_rows {
                        let c = if version == 1 {
                            read_u16_be(&mut f).map(|v| v as usize)
                        } else {
                            read_u32_be(&mut f).map(|v| v as usize)
                        };
                        match c {
                            Ok(v) if v <= row_bytes * 2 + 64 => counts.push(v),
                            _ => {
                                counts_ok = false;
                                break;
                            }
                        }
                    }
                    if counts_ok {
                        let mut out = Vec::with_capacity(used_channels);
                        let mut ok = true;
                        for ch in 0..used_channels {
                            let mut plane = Vec::with_capacity(plane_bytes);
                            for row in 0..(height as usize) {
                                let cnt = counts[ch * (height as usize) + row];
                                let mut cbuf = vec![0u8; cnt];
                                if f.read_exact(&mut cbuf).is_err() {
                                    ok = false;
                                    break;
                                }
                                if let Some(dec) = decode_packbits(&cbuf, row_bytes) {
                                    plane.extend_from_slice(&dec);
                                } else {
                                    ok = false;
                                    break;
                                }
                            }
                            if !ok {
                                break;
                            }
                            out.push(plane);
                        }
                        if ok { Some(out) } else { None }
                    } else {
                        None
                    }
                }
                _ => None,
            };

            if let Some(planes) = planes {
                let n = (width as usize) * (height as usize);
                let mut rgba = vec![255u8; n * 4];
                let sample = |ch: usize, idx: usize| -> u8 {
                    if bps == 1 {
                        planes[ch][idx]
                    } else {
                        planes[ch][idx * 2]
                    }
                };
                match (color_mode, planes.len()) {
                    (1, ch_n) if ch_n >= 1 => {
                        for i in 0..n {
                            let g = sample(0, i);
                            let a = if ch_n >= 2 { sample(1, i) } else { 255 };
                            rgba[i * 4] = g;
                            rgba[i * 4 + 1] = g;
                            rgba[i * 4 + 2] = g;
                            rgba[i * 4 + 3] = a;
                        }
                    }
                    (3, ch_n) if ch_n >= 3 => {
                        for i in 0..n {
                            rgba[i * 4] = sample(0, i);
                            rgba[i * 4 + 1] = sample(1, i);
                            rgba[i * 4 + 2] = sample(2, i);
                            rgba[i * 4 + 3] = if ch_n >= 4 { sample(3, i) } else { 255 };
                        }
                    }
                    (4, ch_n) if ch_n >= 4 => {
                        // Adobe PSD stores CMYK inverted (255 = 0% ink, 0 = 100% ink).
                        for i in 0..n {
                            let c = sample(0, i) as u32;
                            let m = sample(1, i) as u32;
                            let y = sample(2, i) as u32;
                            let k = sample(3, i) as u32;
                            rgba[i * 4] = ((c * k + 127) / 255) as u8;
                            rgba[i * 4 + 1] = ((m * k + 127) / 255) as u8;
                            rgba[i * 4 + 2] = ((y * k + 127) / 255) as u8;
                            rgba[i * 4 + 3] = 255;
                        }
                    }
                    _ => {}
                }
                if let Some((out_w, out_h, bgra)) = resize_rgba_if_needed(rgba, width, height, max_px) {
                    return Some(DecodedPsd {
                        orig_width: width,
                        orig_height: height,
                        width: out_w,
                        height: out_h,
                        bgra,
                    });
                }
            }
        }
    }

    // Fallback: embedded Photoshop JPEG thumbnail (Resource 1036)
    if let Some(jpeg) = jpeg_thumb {
        if let Ok(img) = image::load_from_memory(&jpeg) {
            let rgba = img.into_rgba8();
            let (tw, th) = rgba.dimensions();
            if let Some((out_w, out_h, bgra)) = resize_rgba_if_needed(rgba.into_raw(), tw, th, max_px) {
                return Some(DecodedPsd {
                    orig_width: width,
                    orig_height: height,
                    width: out_w,
                    height: out_h,
                    bgra,
                });
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_uncompressed_rgb_psd() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("layer.psd");
        let mut data = Vec::new();
        data.extend_from_slice(b"8BPS");
        data.extend_from_slice(&1u16.to_be_bytes()); // v1
        data.extend_from_slice(&[0u8; 6]);
        data.extend_from_slice(&3u16.to_be_bytes()); // 3 channels RGB
        data.extend_from_slice(&2u32.to_be_bytes()); // height 2
        data.extend_from_slice(&2u32.to_be_bytes()); // width 2
        data.extend_from_slice(&8u16.to_be_bytes()); // 8-bit
        data.extend_from_slice(&3u16.to_be_bytes()); // RGB
        data.extend_from_slice(&0u32.to_be_bytes()); // color len
        data.extend_from_slice(&0u32.to_be_bytes()); // resources len
        data.extend_from_slice(&0u32.to_be_bytes()); // layer len
        data.extend_from_slice(&0u16.to_be_bytes()); // compression 0 (raw)
        data.extend_from_slice(&[200, 200, 200, 200]); // R
        data.extend_from_slice(&[100, 100, 100, 100]); // G
        data.extend_from_slice(&[50, 50, 50, 50]); // B
        std::fs::write(&p, data).unwrap();

        let psd = decode_psd_preview(&p, 512).expect("PSD decode should succeed");
        assert_eq!((psd.orig_width, psd.orig_height), (2, 2));
        assert_eq!(&psd.bgra[0..4], &[50, 100, 200, 255]);
    }
}

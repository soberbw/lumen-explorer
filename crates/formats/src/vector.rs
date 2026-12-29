use std::io::Read;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use flate2::read::GzDecoder;
use resvg::tiny_skia;
use resvg::usvg;

#[derive(Debug, Clone)]
pub struct RenderedSvg {
    pub orig_width: u32,
    pub orig_height: u32,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

fn shared_fontdb() -> Arc<usvg::fontdb::Database> {
    static DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    })
    .clone()
}

/// Renders `.svg` or `.svgz` bytes into premultiplied 32bpp BGRA pixels scaled to fit `max_px`.
pub fn render_svg_bytes_to_bgra(
    raw: &[u8],
    is_svgz: bool,
    resources_dir: Option<&Path>,
    max_px: u32,
) -> Option<RenderedSvg> {
    if raw.len() > 24 * 1024 * 1024 {
        return None;
    }

    let decoded_storage: Vec<u8>;
    let svg_bytes: &[u8] = if is_svgz {
        let gz = GzDecoder::new(raw);
        let mut buf = Vec::new();
        gz.take(24 * 1024 * 1024).read_to_end(&mut buf).ok()?;
        decoded_storage = buf;
        &decoded_storage
    } else {
        raw
    };

    let mut opt = usvg::Options::default();
    opt.resources_dir = resources_dir.map(|p| p.to_path_buf());
    opt.fontdb = shared_fontdb();

    let tree = usvg::Tree::from_data(svg_bytes, &opt).ok()?;
    let sz = tree.size();
    let base_w = sz.width().max(1.0);
    let base_h = sz.height().max(1.0);
    let target = max_px.clamp(32, 4096) as f32;
    let scale = (target / base_w.max(base_h)).clamp(0.05, 32.0);
    let out_w = (base_w * scale).round().clamp(1.0, target) as u32;
    let out_h = (base_h * scale).round().clamp(1.0, target) as u32;

    let mut pixmap = tiny_skia::Pixmap::new(out_w, out_h)?;
    let tf = tiny_skia::Transform::from_scale(out_w as f32 / base_w, out_h as f32 / base_h);
    resvg::render(&tree, tf, &mut pixmap.as_mut());

    // Convert premultiplied RGBA -> premultiplied BGRA directly for GPUI DX11 upload.
    let mut bgra = pixmap.take();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }

    Some(RenderedSvg {
        orig_width: base_w.round().max(1.0) as u32,
        orig_height: base_h.round().max(1.0) as u32,
        width: out_w,
        height: out_h,
        bgra,
    })
}

/// Renders `.svg` or `.svgz` into premultiplied 32bpp BGRA pixels scaled to fit `max_px`.
pub fn render_svg_to_bgra(path: &Path, max_px: u32) -> Option<RenderedSvg> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > 24 * 1024 * 1024 {
        return None;
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let raw_bytes = std::fs::read(path).ok()?;
    render_svg_bytes_to_bgra(&raw_bytes, ext == "svgz", path.parent(), max_px)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_simple_svg_into_non_empty_bgra() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("icon.svg");
        std::fs::write(
            &p,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60" viewBox="0 0 120 60">
                <rect x="0" y="0" width="120" height="60" fill="#ff2010"/>
               </svg>"##,
        )
        .unwrap();

        let rendered = render_svg_to_bgra(&p, 240).expect("svg should render");
        assert_eq!((rendered.orig_width, rendered.orig_height), (120, 60));
        assert_eq!((rendered.width, rendered.height), (240, 120));
        // #ff2010 in BGRA: B=0x10, G=0x20, R=0xff, A=0xff
        assert_eq!(&rendered.bgra[0..4], &[0x10, 0x20, 0xff, 0xff]);
    }
}

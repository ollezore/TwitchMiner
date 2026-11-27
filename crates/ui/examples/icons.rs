//! Renders ui/icons/app.svg into packaging/icon.ico (Windows) and packaging/drops-miner.png (Linux).
//! `cargo run -p miner-ui --example icons`
use std::io::Cursor;

fn render(svg: &str, size: u32) -> Vec<u8> {
    let tree = resvg::usvg::Tree::from_str(svg, &Default::default()).unwrap();
    let mut pm = resvg::tiny_skia::Pixmap::new(size, size).unwrap();
    let s = size as f32 / tree.size().width();
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(s, s), &mut pm.as_mut());
    // tiny-skia is premultiplied; PNG wants straight alpha
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for p in pm.pixels() {
        let c = p.demultiply();
        rgba.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    let img = image::RgbaImage::from_raw(size, size, rgba).unwrap();
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn main() {
    let svg = include_str!("../ui/icons/app.svg");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging");
    std::fs::create_dir_all(&root).unwrap();
    let sizes = [16u32, 24, 32, 48, 64, 128, 256];
    let pngs: Vec<Vec<u8>> = sizes.iter().map(|&s| render(svg, s)).collect();
    // ICO with PNG-compressed entries
    let mut ico = vec![0u8, 0, 1, 0];
    ico.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (s, png) in sizes.iter().zip(&pngs) {
        let b = if *s >= 256 { 0 } else { *s as u8 };
        ico.extend_from_slice(&[b, b, 0, 0, 1, 0, 32, 0]);
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for png in &pngs {
        ico.extend_from_slice(png);
    }
    std::fs::write(root.join("windows/icon.ico"), ico).unwrap();
    std::fs::write(root.join("linux/drops-miner.png"), render(svg, 256)).unwrap();
    println!("ok");
}

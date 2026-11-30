//! Regenerates the logo files in `assets/` from `src/logo.rs`:
//! `logo.svg`, `logo.png` (512 px) and `icon.ico` (the exe's icon).
//!
//! ```text
//! cargo run --example logo
//! ```

use std::fs;
use std::path::Path;

use anyhow::Result;
use fastload::logo;

/// Sizes Windows picks from for the exe icon (Explorer, taskbar, Alt+Tab).
const ICO_SIZES: &[u32] = &[16, 20, 24, 32, 40, 48, 64, 128, 256];

fn main() -> Result<()> {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    fs::create_dir_all(&assets)?;

    fs::write(assets.join("logo.svg"), logo::svg())?;
    fs::write(assets.join("logo.png"), png(512)?)?;
    fs::write(assets.join("icon.ico"), ico(ICO_SIZES)?)?;

    println!(
        "wrote logo.svg, logo.png and icon.ico to {}",
        assets.display()
    );
    Ok(())
}

fn png(size: u32) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, size, size);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::High);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&logo::rasterize(size))?;
    writer.finish()?;
    Ok(out)
}

/// An .ico holding one PNG per size (supported since Windows Vista).
fn ico(sizes: &[u32]) -> Result<Vec<u8>> {
    let images: Vec<Vec<u8>> = sizes.iter().map(|&s| png(s)).collect::<Result<_>>()?;

    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    out.extend_from_slice(&(sizes.len() as u16).to_le_bytes());

    let mut offset = 6 + 16 * sizes.len() as u32;
    for (&size, image) in sizes.iter().zip(&images) {
        let dim = if size >= 256 { 0 } else { size as u8 }; // 0 means 256
        out.extend_from_slice(&[dim, dim, 0, 0]); // width, height, palette, reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // colour planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&(image.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += image.len() as u32;
    }
    for image in images {
        out.extend_from_slice(&image);
    }
    Ok(out)
}

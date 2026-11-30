//! The Fastload logo: an F with an L tucked in behind it.
//!
//! The shapes are defined once here. The app draws its window icon from
//! them, and `examples/logo.rs` turns them into `assets/logo.svg`, the PNG
//! and the `.ico` embedded in the exe.

/// Logo coordinates run from 0 to this, on both axes.
pub const SIZE: f32 = 256.0;

/// The F, in front.
pub const F_COLOR: [u8; 3] = [0xFE, 0xFE, 0xFE];
/// The L, behind.
pub const L_COLOR: [u8; 3] = [0x02, 0xA9, 0xFF];

/// Clear space cut out of the L around the F, so the F reads as in front.
const GAP: f32 = 8.0;

/// An axis-aligned rectangle from (x0, y0) to (x1, y1).
#[derive(Debug, Clone, Copy)]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Rect {
    const fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self { x0, y0, x1, y1 }
    }

    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }

    fn grow(&self, by: f32) -> Self {
        Self::new(self.x0 - by, self.y0 - by, self.x1 + by, self.y1 + by)
    }
}

/// Stem, top arm, middle arm.
pub const F: [Rect; 3] = [
    Rect::new(36.0, 24.0, 84.0, 216.0),
    Rect::new(36.0, 24.0, 196.0, 68.0),
    Rect::new(36.0, 112.0, 172.0, 156.0),
];

/// Stem and foot. The stem runs behind the F's middle arm, so a bit of the
/// L shows above the arm and the rest below it.
pub const L: [Rect; 2] = [
    Rect::new(116.0, 84.0, 160.0, 232.0),
    Rect::new(116.0, 188.0, 220.0, 232.0),
];

/// The colour at a point, or `None` if it's transparent.
fn color_at(x: f32, y: f32) -> Option<[u8; 3]> {
    if F.iter().any(|r| r.contains(x, y)) {
        return Some(F_COLOR);
    }
    let in_gap = F.iter().any(|r| r.grow(GAP).contains(x, y));
    let in_l = L.iter().any(|r| r.contains(x, y));
    (in_l && !in_gap).then_some(L_COLOR)
}

/// Renders the logo to `size`×`size` RGBA pixels (straight alpha), with
/// 8×8 supersampling for smooth edges at small sizes.
pub fn rasterize(size: u32) -> Vec<u8> {
    const SAMPLES: u32 = 8;
    let scale = SIZE / size as f32;
    let total = (SAMPLES * SAMPLES) as f32;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);

    for py in 0..size {
        for px in 0..size {
            let mut sum = [0.0f32; 3];
            let mut covered = 0.0f32;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let x = (px as f32 + (sx as f32 + 0.5) / SAMPLES as f32) * scale;
                    let y = (py as f32 + (sy as f32 + 0.5) / SAMPLES as f32) * scale;
                    if let Some(c) = color_at(x, y) {
                        for i in 0..3 {
                            sum[i] += f32::from(c[i]);
                        }
                        covered += 1.0;
                    }
                }
            }
            if covered == 0.0 {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                for channel in sum {
                    rgba.push((channel / covered).round() as u8);
                }
                rgba.push((covered / total * 255.0).round() as u8);
            }
        }
    }
    rgba
}

/// The logo as an SVG document.
pub fn svg() -> String {
    let hex = |c: [u8; 3]| format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
    let rect = |r: &Rect| {
        format!(
            r#"<rect x="{}" y="{}" width="{}" height="{}"/>"#,
            r.x0,
            r.y0,
            r.x1 - r.x0,
            r.y1 - r.y0
        )
    };
    let join = |rects: &mut dyn Iterator<Item = Rect>| rects.map(|r| rect(&r)).collect::<String>();

    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}" width="{size}" height="{size}">
  <title>Fastload</title>
  <mask id="behind-f">
    <rect width="{size}" height="{size}" fill="white"/>
    <g fill="black">{gap}</g>
  </mask>
  <g fill="{l_color}" mask="url(#behind-f)">{l}</g>
  <g fill="{f_color}">{f}</g>
</svg>
"#,
        size = SIZE,
        gap = join(&mut F.iter().map(|r| r.grow(GAP))),
        l = join(&mut L.iter().copied()),
        f = join(&mut F.iter().copied()),
        l_color = hex(L_COLOR),
        f_color = hex(F_COLOR),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(rgba: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        rgba[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn colors_land_where_expected() {
        let rgba = rasterize(256);
        // F stem, L foot, empty corner, and the gap where the L meets the F's arm.
        assert_eq!(pixel(&rgba, 256, 60, 200), [0xFE, 0xFE, 0xFE, 255]);
        assert_eq!(pixel(&rgba, 256, 200, 210), [0x02, 0xA9, 0xFF, 255]);
        assert_eq!(pixel(&rgba, 256, 250, 5), [0, 0, 0, 0]);
        assert_eq!(pixel(&rgba, 256, 138, 160)[3], 0);
        // The L shows above the F's middle arm.
        assert_eq!(pixel(&rgba, 256, 138, 92), [0x02, 0xA9, 0xFF, 255]);
    }

    #[test]
    fn svg_uses_both_colors() {
        let svg = svg();
        assert!(svg.contains("#FEFEFE") && svg.contains("#02A9FF"));
    }
}

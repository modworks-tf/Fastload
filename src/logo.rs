//! The Fastload logo: an F with an L tucked in behind it, on a dark
//! rounded tile so the near-white F shows on light backgrounds too.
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
/// The rounded tile behind both letters.
pub const TILE_COLOR: [u8; 3] = [0x15, 0x17, 0x1C];

/// The tile: inset slightly from the edges, with rounded corners.
const TILE: Rect = Rect::new(8.0, 8.0, 248.0, 248.0);
const TILE_RADIUS: f32 = 52.0;

/// The letters are drawn at this scale around the centre, leaving padding
/// inside the tile.
const GLYPH_SCALE: f32 = 0.74;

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

    /// Like `contains`, but with corners rounded to `radius`.
    fn contains_rounded(&self, x: f32, y: f32, radius: f32) -> bool {
        if !self.contains(x, y) {
            return false;
        }
        // Distance from the nearest corner's circle centre, if in a corner.
        let cx = x.clamp(self.x0 + radius, self.x1 - radius);
        let cy = y.clamp(self.y0 + radius, self.y1 - radius);
        (x - cx).powi(2) + (y - cy).powi(2) <= radius * radius
    }
}

/// Stem, top arm, middle arm (in unscaled letter coordinates).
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

/// Where a point in letter coordinates ends up on the tile.
pub fn letter_to_tile(x: f32, y: f32) -> (f32, f32) {
    let c = SIZE / 2.0;
    (c + (x - c) * GLYPH_SCALE, c + (y - c) * GLYPH_SCALE)
}

/// The colour at a point, or `None` if it's transparent.
fn color_at(x: f32, y: f32) -> Option<[u8; 3]> {
    if !TILE.contains_rounded(x, y, TILE_RADIUS) {
        return None;
    }
    let c = SIZE / 2.0;
    let (lx, ly) = (c + (x - c) / GLYPH_SCALE, c + (y - c) / GLYPH_SCALE);
    if F.iter().any(|r| r.contains(lx, ly)) {
        return Some(F_COLOR);
    }
    let in_gap = F.iter().any(|r| r.grow(GAP).contains(lx, ly));
    let in_l = L.iter().any(|r| r.contains(lx, ly));
    Some(if in_l && !in_gap { L_COLOR } else { TILE_COLOR })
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
    let c = SIZE / 2.0;

    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}" width="{size}" height="{size}">
  <title>Fastload</title>
  <rect x="{tx}" y="{ty}" width="{tw}" height="{th}" rx="{radius}" fill="{tile_color}"/>
  <g transform="translate({c} {c}) scale({scale}) translate(-{c} -{c})">
    <mask id="behind-f">
      <rect width="{size}" height="{size}" fill="white"/>
      <g fill="black">{gap}</g>
    </mask>
    <g fill="{l_color}" mask="url(#behind-f)">{l}</g>
    <g fill="{f_color}">{f}</g>
  </g>
</svg>
"#,
        size = SIZE,
        tx = TILE.x0,
        ty = TILE.y0,
        tw = TILE.x1 - TILE.x0,
        th = TILE.y1 - TILE.y0,
        radius = TILE_RADIUS,
        scale = GLYPH_SCALE,
        gap = join(&mut F.iter().map(|r| r.grow(GAP))),
        l = join(&mut L.iter().copied()),
        f = join(&mut F.iter().copied()),
        tile_color = hex(TILE_COLOR),
        l_color = hex(L_COLOR),
        f_color = hex(F_COLOR),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The 256 px render's pixel at a point given in letter coordinates.
    fn pixel_at_letter(rgba: &[u8], x: f32, y: f32) -> [u8; 4] {
        let (tx, ty) = letter_to_tile(x, y);
        pixel(rgba, tx as u32, ty as u32)
    }

    fn pixel(rgba: &[u8], x: u32, y: u32) -> [u8; 4] {
        let i = ((y * 256 + x) * 4) as usize;
        rgba[i..i + 4].try_into().unwrap()
    }

    fn opaque(c: [u8; 3]) -> [u8; 4] {
        [c[0], c[1], c[2], 255]
    }

    #[test]
    fn colors_land_where_expected() {
        let rgba = rasterize(256);
        // F stem and L foot.
        assert_eq!(pixel_at_letter(&rgba, 60.0, 200.0), opaque(F_COLOR));
        assert_eq!(pixel_at_letter(&rgba, 200.0, 210.0), opaque(L_COLOR));
        // The L shows above the F's middle arm.
        assert_eq!(pixel_at_letter(&rgba, 138.0, 92.0), opaque(L_COLOR));
        // The gap where the L passes behind the arm shows the tile.
        assert_eq!(pixel_at_letter(&rgba, 138.0, 160.0), opaque(TILE_COLOR));
        // Tile padding, and the transparent rounded-off corner.
        assert_eq!(pixel(&rgba, 20, 128), opaque(TILE_COLOR));
        assert_eq!(pixel(&rgba, 10, 10), [0, 0, 0, 0]);
        assert_eq!(pixel(&rgba, 255, 128), [0, 0, 0, 0]);
    }

    #[test]
    fn svg_uses_all_colors() {
        let svg = svg();
        for color in ["#FEFEFE", "#02A9FF", "#15171C"] {
            assert!(svg.contains(color), "{color} missing");
        }
    }
}

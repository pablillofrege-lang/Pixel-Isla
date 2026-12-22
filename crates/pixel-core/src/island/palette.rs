//! What the island takes from the artwork of an album: a colour and a backdrop.

const MAX_SAMPLE_DIM: usize = 32;
/// Below this a channel is noise: a black cover must not look vivid.
const NEARLY_BLACK: u8 = 32;
/// How light the dots of the visualizer are, whatever the cover.
const DOT_LIGHTNESS: f32 = 0.66;

/// A colour of the cover for the dots of the visualizer: its hue and its
/// saturation, at a lightness that reads on the dark pill.
#[must_use]
pub fn dot_colour(rgb: [u8; 3]) -> [u8; 3] {
    let [r, g, b] = rgb.map(|channel| f32::from(channel) / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let span = max - min;
    // HSL saturation, which darkening the colour does not change.
    let saturation = if span <= 0.0 {
        0.0
    } else if max + min <= 1.0 {
        span / (max + min)
    } else {
        span / (2.0 - max - min)
    };
    let chroma = (1.0 - (2.0 * DOT_LIGHTNESS - 1.0).abs()) * saturation;
    let low = DOT_LIGHTNESS - chroma * 0.5;
    [r, g, b].map(|channel| {
        let place = if span <= 0.0 {
            0.0
        } else {
            (channel - min) / span
        };
        ((low + place * chroma) * 255.0).round().clamp(0.0, 255.0) as u8
    })
}

/// The colour of the dots and of the progress of a cover: the
/// mean of its pixels, in which the vivid ones weigh more, at `DOT_LIGHTNESS`.
#[must_use]
pub fn cover_colour(bgra: &[u8], width: u32, height: u32) -> Option<[u8; 3]> {
    let (width, height) = (usize::try_from(width).ok()?, usize::try_from(height).ok()?);
    if width == 0 || height == 0 || bgra.len() != width.checked_mul(height)?.checked_mul(4)? {
        return None;
    }
    let (step_x, step_y) = (
        width.div_ceil(MAX_SAMPLE_DIM),
        height.div_ceil(MAX_SAMPLE_DIM),
    );
    let (mut sum, mut weights) = ([0.0_f32; 3], 0.0_f32);
    for y in (0..height).step_by(step_y) {
        for x in (0..width).step_by(step_x) {
            let base = (y * width + x) * 4;
            let Some(&[b, g, r, a]) = bgra.get(base..base + 4) else {
                continue;
            };
            // The edges of a round picture are not its colour.
            if a < 200 {
                continue;
            }
            let (max, min) = (r.max(g).max(b), r.min(g).min(b));
            let saturation = f32::from(max - min) / f32::from(max.max(NEARLY_BLACK));
            // Never nothing: a grey cover has a colour too.
            let weight = saturation * saturation + 0.001;
            for (total, channel) in sum.iter_mut().zip([r, g, b]) {
                *total += f32::from(channel) * weight;
            }
            weights += weight;
        }
    }
    (weights > 0.0).then(|| dot_colour(sum.map(|total| (total / weights).round() as u8)))
}

/// The colour of a logo: the mean of its pixels, in which only the vivid and
/// light ones count. `None` for a grey, black or white one.
#[must_use]
pub fn brand_colour(bgra: &[u8]) -> Option<[u8; 3]> {
    let pixels = bgra.as_chunks::<4>().0;
    let (mut sum, mut weights) = ([0.0_f32; 3], 0.0_f32);
    for [b, g, r, a] in pixels {
        let (max, min) = (*r.max(g).max(b), *r.min(g).min(b));
        let saturation = f32::from(max - min) / f32::from(max.max(60));
        let weight = saturation * saturation * f32::from(max) / 255.0 * f32::from(*a) / 255.0;
        for (total, channel) in sum.iter_mut().zip([r, g, b]) {
            *total += f32::from(*channel) * weight;
        }
        weights += weight;
    }
    (weights > pixels.len() as f32 * 0.01).then(|| sum.map(|total| (total / weights).round() as u8))
}

/// Size of the picture `backdrop` paints. The compositor stretches it over the
/// whole shape, so it only needs enough steps for the shade at the bottom.
pub const BACKDROP_SIZE: (u32, u32) = (64, 48);
/// Tiles per side the cover is reduced to: only its patches of colour are left.
const TILES: usize = 7;
/// Weight of the neighbours of a tile, for one in the middle.
const NEIGHBOUR: f32 = 0.135;
/// Part of the cover left out above and below.
const CROP: f32 = 0.1;
const BACKDROP_SATURATION: f32 = 1.3;
const BACKDROP_LIGHT: f32 = 0.6;
/// Where the shade at the bottom begins, and the light left at the very end.
const SHADE_FROM: f32 = 0.7;
const SHADE_LIGHT: f32 = 0.33;

/// The cover itself as a backdrop: reduced to a few
/// blurred patches where they were, more vivid, darker, and darker still at
/// the bottom. Opaque BGRA of `BACKDROP_SIZE`; the numbers were
/// fitted by eye.
#[must_use]
pub fn backdrop(bgra: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let (width, height) = (usize::try_from(width).ok()?, usize::try_from(height).ok()?);
    if width == 0 || height == 0 || bgra.len() != width.checked_mul(height)?.checked_mul(4)? {
        return None;
    }
    // The mean of each tile. Its pixels are premultiplied, so what is
    // transparent already counts as black.
    let mut tiles = [[[0.0_f32; 3]; TILES]; TILES];
    for (ty, row) in tiles.iter_mut().enumerate() {
        let (top, bottom) = span(ty, height);
        for (tx, tile) in row.iter_mut().enumerate() {
            let (left, right) = span(tx, width);
            let mut count = 0.0;
            for y in top..bottom {
                let line = bgra.get((y * width + left) * 4..(y * width + right) * 4)?;
                for pixel in line.as_chunks::<4>().0 {
                    for (sum, channel) in tile.iter_mut().zip(pixel) {
                        *sum += f32::from(*channel);
                    }
                    count += 1.0;
                }
            }
            *tile = tile.map(|sum| sum / count);
        }
    }
    let tiles = soften(&soften(&tiles));

    let (out_w, out_h) = (BACKDROP_SIZE.0 as usize, BACKDROP_SIZE.1 as usize);
    let mut out = Vec::with_capacity(out_w * out_h * 4);
    for y in 0..out_h {
        let v = (y as f32 + 0.5) / out_h as f32;
        let shade = 1.0 - (1.0 - SHADE_LIGHT) * ((v - SHADE_FROM) / (1.0 - SHADE_FROM)).max(0.0);
        let (y0, y1, fy) = between(CROP + v * (1.0 - 2.0 * CROP));
        for x in 0..out_w {
            let (x0, x1, fx) = between((x as f32 + 0.5) / out_w as f32);
            let mixed: [f32; 3] = std::array::from_fn(|c| {
                let at = |ty: usize, tx: usize| tiles[ty][tx][c];
                let above = at(y0, x0) + (at(y0, x1) - at(y0, x0)) * fx;
                let below = at(y1, x0) + (at(y1, x1) - at(y1, x0)) * fx;
                above + (below - above) * fy
            });
            let grey = mixed[2] * 0.2126 + mixed[1] * 0.7152 + mixed[0] * 0.0722;
            for channel in mixed {
                let vivid = (grey + (channel - grey) * BACKDROP_SATURATION).clamp(0.0, 255.0);
                out.push((vivid * BACKDROP_LIGHT * shade).round() as u8);
            }
            out.push(255);
        }
    }
    Some(out)
}

/// The pixels of one of the `TILES` parts of `length`, never none.
fn span(tile: usize, length: usize) -> (usize, usize) {
    let from = (tile * length / TILES).min(length - 1);
    (from, ((tile + 1) * length / TILES).max(from + 1))
}

/// The two tiles around `at` (0..1) and how far it is from the first.
fn between(at: f32) -> (usize, usize, f32) {
    let last = TILES - 1;
    let place = (at * TILES as f32 - 0.5).clamp(0.0, last as f32);
    let first = (place as usize).min(last);
    (first, (first + 1).min(last), place - first as f32)
}

/// Blurs each row with its neighbours and swaps rows and columns: twice does both.
fn soften(tiles: &[[[f32; 3]; TILES]; TILES]) -> [[[f32; 3]; TILES]; TILES] {
    std::array::from_fn(|x| {
        std::array::from_fn(|y| {
            let row = &tiles[y];
            let (before, after) = (row[x.saturating_sub(1)], row[(x + 1).min(TILES - 1)]);
            std::array::from_fn(|c| {
                (row[x][c] + (before[c] + after[c]) * NEIGHBOUR) / (1.0 + 2.0 * NEIGHBOUR)
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dots_take_the_hue_of_the_cover_at_one_lightness() {
        // A dark blue cover gives (82, 122, 255).
        let [r, g, b] = dot_colour([1, 27, 115]);
        assert!(r.abs_diff(82) <= 3 && g.abs_diff(122) <= 3 && b.abs_diff(255) <= 3);
        // A dull brown stays dull: (204, 157, 132) there.
        let [r, g, b] = dot_colour([115, 72, 55]);
        assert!(r > g && g > b);
        assert!((u16::from(r) + u16::from(b)).abs_diff(2 * 168) <= 2);
        // Black, grey and white all read.
        for grey in [0, 128, 255] {
            assert_eq!(dot_colour([grey; 3]), [168; 3]);
        }
    }

    #[test]
    fn the_backdrop_keeps_the_colours_where_they_were_and_darkens_the_bottom() {
        // Red on the left half, blue on the right one.
        let side = 20_u32;
        let bgra: Vec<u8> = (0..side * side)
            .flat_map(|i| {
                if i % side < side / 2 {
                    [0, 0, 200, 255]
                } else {
                    [200, 0, 0, 255]
                }
            })
            .collect();
        let Some(out) = backdrop(&bgra, side, side) else {
            panic!("a whole picture");
        };
        let (w, h) = (BACKDROP_SIZE.0 as usize, BACKDROP_SIZE.1 as usize);
        assert_eq!(out.len(), w * h * 4);
        let at = |x: usize, y: usize| &out[(y * w + x) * 4..(y * w + x) * 4 + 4];
        let (left, right) = (at(0, h / 2), at(w - 1, h / 2));
        assert!(left[2] > 100 && left[0] < 10, "{left:?}");
        assert!(right[0] > 100 && right[2] < 10, "{right:?}");
        assert!(at(0, h - 1)[2] < left[2] / 2, "darker at the bottom");
        assert_eq!(at(0, 0)[2], left[2], "but not at the top");
        assert!(out.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255));
    }

    #[test]
    fn the_vivid_part_of_a_cover_gives_its_colour() {
        // Three quarters grey, one quarter blue.
        let mut bgra = [120, 120, 120, 255].repeat(48);
        bgra.extend([200, 40, 10, 255].repeat(16));
        let Some([r, g, b]) = cover_colour(&bgra, 8, 8) else {
            panic!("a whole picture");
        };
        assert!(b > 240 && r < 110 && g < 140, "{r} {g} {b}");
        let Some([r, g, b]) = cover_colour(&[90, 90, 90, 255].repeat(4), 2, 2) else {
            panic!("a grey picture");
        };
        assert!(r == g && g == b, "grey stays grey");
        assert_eq!(cover_colour(&[0; 16], 2, 2), None, "nothing to see");
        assert_eq!(cover_colour(&[0; 10], 2, 2), None, "broken");
    }

    #[test]
    fn the_backdrop_takes_any_size_and_refuses_broken_pictures() {
        for (w, h) in [(1, 1), (3, 2), (1, 300), (128, 128)] {
            assert!(backdrop(&vec![90; w * h * 4], w as u32, h as u32).is_some());
        }
        assert!(backdrop(&[], 0, 0).is_none());
        assert!(backdrop(&[1, 2, 3], 1, 1).is_none());
    }
}

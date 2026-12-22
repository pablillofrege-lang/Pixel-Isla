//! A small, strict GIF decoder for the bar's GIF widget: every frame already
//! composed on the full canvas (BGRA, alpha 0 or 255), with its delay.
//!
//! No dependencies and no Windows calls, so it is tested with GIFs built in the
//! tests. It refuses what it cannot decode rather than guessing: a truncated
//! file, a frame outside the canvas, an oversize canvas or too many frames give
//! `None`.

/// One frame, composed on the whole canvas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GifFrame {
    /// `width * height * 4` bytes, BGRA (alpha is 0 or 255).
    pub bgra: Vec<u8>,
    pub delay_ms: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gif {
    pub width: u32,
    pub height: u32,
    pub frames: Vec<GifFrame>,
}

/// Shortest pause a frame may have; GIFs that ask for 0 or 10 ms play at this
/// speed in every browser, and the bar must not redraw faster than it needs.
const MIN_DELAY_MS: u32 = 100;

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let slice = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }
    fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }
    /// Concatenates a chain of length-prefixed sub-blocks up to the empty one.
    fn sub_blocks(&mut self) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            let len = usize::from(self.byte()?);
            if len == 0 {
                return Some(out);
            }
            out.extend_from_slice(self.take(len)?);
        }
    }
}

fn palette(reader: &mut Reader<'_>, flags: u8) -> Option<Vec<[u8; 3]>> {
    if flags & 0x80 == 0 {
        return Some(Vec::new());
    }
    let entries = 1usize << ((flags & 7) + 1);
    let raw = reader.take(entries * 3)?;
    let (triples, _) = raw.as_chunks::<3>();
    Some(triples.to_vec())
}

/// Decodes the LZW pixel codes of one frame into color indices.
fn lzw(data: &[u8], min_code_size: u8, pixels: usize) -> Option<Vec<u8>> {
    if !(2..=8).contains(&min_code_size) {
        return None;
    }
    let clear = 1u16 << min_code_size;
    let end = clear + 1;
    let mut prefix = [0u16; 4096];
    let mut suffix = [0u8; 4096];
    let mut stack: Vec<u8> = Vec::new();
    let mut out = Vec::with_capacity(pixels);
    let mut width = u32::from(min_code_size) + 1;
    let mut next = end + 1;
    let mut previous: Option<u16> = None;
    let (mut bits, mut nbits) = (0u32, 0u32);
    for &byte in data {
        bits |= u32::from(byte) << nbits;
        nbits += 8;
        while nbits >= width {
            let code = (bits & ((1 << width) - 1)) as u16;
            bits >>= width;
            nbits -= width;
            if code == clear {
                width = u32::from(min_code_size) + 1;
                next = end + 1;
                previous = None;
                continue;
            }
            if code == end {
                return (out.len() == pixels).then_some(out);
            }
            let first;
            match previous {
                None => {
                    if code >= clear {
                        return None;
                    }
                    first = code as u8;
                    stack.push(first);
                }
                Some(prev) => {
                    let mut walk = if code < next {
                        code
                    } else if code == next {
                        stack.push(0); // placeholder, replaced below
                        prev
                    } else {
                        return None;
                    };
                    while walk >= clear {
                        stack.push(suffix[usize::from(walk)]);
                        walk = prefix[usize::from(walk)];
                    }
                    first = walk as u8;
                    stack.push(first);
                    if code == next {
                        // The unseen code is the previous string plus its own first byte.
                        stack[0] = first;
                    }
                    if next < 4096 {
                        prefix[usize::from(next)] = prev;
                        suffix[usize::from(next)] = first;
                        next += 1;
                        if next == (1 << width) && width < 12 {
                            width += 1;
                        }
                    }
                }
            }
            // The stack holds the string backwards, except the placeholder case
            // which put its (late) last byte first.
            while let Some(b) = stack.pop() {
                if out.len() >= pixels {
                    return None;
                }
                out.push(b);
            }
            previous = Some(code);
        }
    }
    // No end code: the file is cut.
    None
}

fn deinterlace(indices: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; indices.len()];
    let mut src = 0;
    for (start, step) in [(0, 8), (4, 8), (2, 4), (1, 2)] {
        let mut row = start;
        while row < h {
            out[row * w..(row + 1) * w].copy_from_slice(&indices[src * w..(src + 1) * w]);
            src += 1;
            row += step;
        }
    }
    out
}

/// How to undo the previous frame: its disposal method, its area and (for
/// method 3) the canvas as it was before it was drawn.
type Undo = (u8, (usize, usize, usize, usize), Vec<u8>);

struct Pending {
    delay_ms: u32,
    transparent: Option<u8>,
    dispose: u8,
}

/// Decodes `bytes`, keeping at most `max_frames` frames. `max_pixels` bounds the
/// canvas (width x height).
#[must_use]
pub fn decode(bytes: &[u8], max_frames: usize, max_pixels: u64) -> Option<Gif> {
    let mut r = Reader { bytes, pos: 0 };
    let header = r.take(6)?;
    if header != b"GIF89a" && header != b"GIF87a" {
        return None;
    }
    let (width, height) = (u32::from(r.u16()?), u32::from(r.u16()?));
    let screen_flags = r.byte()?;
    r.take(2)?; // background color and aspect ratio
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > max_pixels {
        return None;
    }
    let global = palette(&mut r, screen_flags)?;
    let (w, h) = (width as usize, height as usize);
    let mut canvas = vec![0u8; w * h * 4];
    let mut frames = Vec::new();
    let mut pending = Pending {
        delay_ms: MIN_DELAY_MS,
        transparent: None,
        dispose: 0,
    };
    // How the previous frame must be undone before the next one is drawn.
    let mut undo: Option<Undo> = None;
    loop {
        match r.byte()? {
            0x3B => break,
            0x21 => {
                let label = r.byte()?;
                let body = r.sub_blocks()?;
                if label == 0xF9 && body.len() >= 4 {
                    let centis = u32::from(u16::from_le_bytes([body[1], body[2]]));
                    pending = Pending {
                        delay_ms: if centis <= 1 {
                            MIN_DELAY_MS
                        } else {
                            centis * 10
                        },
                        transparent: (body[0] & 1 == 1).then_some(body[3]),
                        dispose: (body[0] >> 2) & 7,
                    };
                }
            }
            0x2C => {
                let (fx, fy) = (usize::from(r.u16()?), usize::from(r.u16()?));
                let (fw, fh) = (usize::from(r.u16()?), usize::from(r.u16()?));
                let flags = r.byte()?;
                let local = palette(&mut r, flags)?;
                let colors = if local.is_empty() { &global } else { &local };
                let min_code = r.byte()?;
                let data = r.sub_blocks()?;
                if fw == 0 || fh == 0 || fx + fw > w || fy + fh > h {
                    return None;
                }
                let mut indices = lzw(&data, min_code, fw * fh)?;
                if flags & 0x40 != 0 {
                    indices = deinterlace(&indices, fw, fh);
                }
                // Undo the previous frame.
                if let Some((how, (ux, uy, uw, uh), saved)) = undo.take() {
                    match how {
                        2 => {
                            for row in uy..uy + uh {
                                canvas[(row * w + ux) * 4..(row * w + ux + uw) * 4].fill(0);
                            }
                        }
                        3 => canvas = saved,
                        _ => {}
                    }
                }
                let before = (pending.dispose == 3).then(|| canvas.clone());
                for row in 0..fh {
                    for col in 0..fw {
                        let index = indices[row * fw + col];
                        if pending.transparent == Some(index) {
                            continue;
                        }
                        let [red, green, blue] = colors.get(usize::from(index)).copied()?;
                        let at = ((fy + row) * w + fx + col) * 4;
                        canvas[at..at + 4].copy_from_slice(&[blue, green, red, 255]);
                    }
                }
                if frames.len() < max_frames {
                    frames.push(GifFrame {
                        bgra: canvas.clone(),
                        delay_ms: pending.delay_ms,
                    });
                }
                undo = Some((
                    pending.dispose,
                    (fx, fy, fw, fh),
                    before.unwrap_or_default(),
                ));
                pending = Pending {
                    delay_ms: MIN_DELAY_MS,
                    transparent: None,
                    dispose: 0,
                };
            }
            _ => return None,
        }
    }
    (!frames.is_empty()).then_some(Gif {
        width,
        height,
        frames,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes a GIF whose pixels are coded without any compression: a clear code
    /// before every pixel keeps the code table at its start size, which is valid.
    fn encode(w: u16, h: u16, palette: &[[u8; 3]], frames: &[TestFrame]) -> Vec<u8> {
        let mut out = b"GIF89a".to_vec();
        out.extend(w.to_le_bytes());
        out.extend(h.to_le_bytes());
        out.extend([0x80 | 0x01, 0, 0]); // global table of 4 colors
        for i in 0..4 {
            out.extend(palette.get(i).copied().unwrap_or([0, 0, 0]));
        }
        for f in frames {
            out.extend([0x21, 0xF9, 4]);
            out.push((f.dispose << 2) | u8::from(f.transparent.is_some()));
            out.extend(f.delay_cs.to_le_bytes());
            out.push(f.transparent.unwrap_or(0));
            out.push(0);
            out.push(0x2C);
            out.extend(f.x.to_le_bytes());
            out.extend(f.y.to_le_bytes());
            out.extend(f.w.to_le_bytes());
            out.extend(f.h.to_le_bytes());
            out.push(0);
            out.push(2); // minimum code size
            let (mut bits, mut nbits) = (0u32, 0u32);
            let mut data = Vec::new();
            let mut push = |code: u32, data: &mut Vec<u8>| {
                bits |= code << nbits;
                nbits += 3;
                while nbits >= 8 {
                    data.push((bits & 0xFF) as u8);
                    bits >>= 8;
                    nbits -= 8;
                }
            };
            for &p in &f.pixels {
                push(4, &mut data);
                push(u32::from(p), &mut data);
            }
            push(5, &mut data);
            if nbits > 0 {
                data.push((bits & 0xFF) as u8);
            }
            for chunk in data.chunks(255) {
                out.push(chunk.len() as u8);
                out.extend(chunk);
            }
            out.push(0);
        }
        out.push(0x3B);
        out
    }

    struct TestFrame {
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        pixels: Vec<u8>,
        delay_cs: u16,
        transparent: Option<u8>,
        dispose: u8,
    }

    const PALETTE: [[u8; 3]; 4] = [[0, 0, 0], [255, 0, 0], [0, 255, 0], [0, 0, 255]];

    fn must<T>(value: Option<T>) -> T {
        match value {
            Some(v) => v,
            None => panic!("expected a value"),
        }
    }

    fn px(gif: &Gif, frame: usize, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * gif.width + x) * 4) as usize;
        let mut out = [0u8; 4];
        out.copy_from_slice(&gif.frames[frame].bgra[i..i + 4]);
        out
    }

    #[test]
    fn a_still_gif_decodes_to_one_frame_with_its_colors_as_bgra() {
        let bytes = encode(
            2,
            2,
            &PALETTE,
            &[TestFrame {
                x: 0,
                y: 0,
                w: 2,
                h: 2,
                pixels: vec![1, 2, 3, 0],
                delay_cs: 0,
                transparent: None,
                dispose: 0,
            }],
        );
        let gif = must(decode(&bytes, 100, 1_000_000));
        assert_eq!((gif.width, gif.height, gif.frames.len()), (2, 2, 1));
        assert_eq!(px(&gif, 0, 0, 0), [0, 0, 255, 255]); // red as BGRA
        assert_eq!(px(&gif, 0, 1, 0), [0, 255, 0, 255]);
        assert_eq!(px(&gif, 0, 0, 1), [255, 0, 0, 255]);
        assert_eq!(px(&gif, 0, 1, 1), [0, 0, 0, 255]);
    }

    #[test]
    fn delays_are_centiseconds_and_too_short_ones_get_the_browser_minimum() {
        let frame = |delay_cs| TestFrame {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
            pixels: vec![1],
            delay_cs,
            transparent: None,
            dispose: 0,
        };
        let bytes = encode(1, 1, &PALETTE, &[frame(25), frame(0), frame(1)]);
        let gif = must(decode(&bytes, 100, 1_000_000));
        let delays: Vec<u32> = gif.frames.iter().map(|f| f.delay_ms).collect();
        assert_eq!(delays, vec![250, 100, 100]);
    }

    #[test]
    fn a_partial_frame_with_transparency_is_drawn_over_the_previous_canvas() {
        let first = TestFrame {
            x: 0,
            y: 0,
            w: 2,
            h: 1,
            pixels: vec![1, 2],
            delay_cs: 10,
            transparent: None,
            dispose: 1, // leave in place
        };
        let second = TestFrame {
            x: 1,
            y: 0,
            w: 1,
            h: 1,
            pixels: vec![3],
            delay_cs: 10,
            transparent: None,
            dispose: 0,
        };
        let see_through = TestFrame {
            x: 0,
            y: 0,
            w: 2,
            h: 1,
            pixels: vec![0, 1],
            delay_cs: 10,
            transparent: Some(0),
            dispose: 0,
        };
        let bytes = encode(2, 1, &PALETTE, &[first, second, see_through]);
        let gif = must(decode(&bytes, 100, 1_000_000));
        assert_eq!(
            px(&gif, 1, 0, 0),
            [0, 0, 255, 255],
            "left kept from frame 0"
        );
        assert_eq!(
            px(&gif, 1, 1, 0),
            [255, 0, 0, 255],
            "right replaced by blue"
        );
        // Transparent index 0 leaves what was there; the new red covers the right.
        assert_eq!(px(&gif, 2, 0, 0), [0, 0, 255, 255]);
        assert_eq!(px(&gif, 2, 1, 0), [0, 0, 255, 255]);
    }

    #[test]
    fn restoring_to_background_clears_the_frame_area_for_the_next_frame() {
        let first = TestFrame {
            x: 0,
            y: 0,
            w: 2,
            h: 1,
            pixels: vec![1, 1],
            delay_cs: 10,
            transparent: None,
            dispose: 2, // restore to background
        };
        let second = TestFrame {
            x: 1,
            y: 0,
            w: 1,
            h: 1,
            pixels: vec![2],
            delay_cs: 10,
            transparent: None,
            dispose: 0,
        };
        let bytes = encode(2, 1, &PALETTE, &[first, second]);
        let gif = must(decode(&bytes, 100, 1_000_000));
        assert_eq!(px(&gif, 1, 0, 0), [0, 0, 0, 0], "cleared to transparent");
        assert_eq!(px(&gif, 1, 1, 0), [0, 255, 0, 255]);
    }

    #[test]
    fn broken_or_oversized_files_are_refused() {
        assert!(decode(b"", 10, 100).is_none());
        assert!(decode(b"GIF89a", 10, 100).is_none());
        assert!(decode(b"PNG....", 10, 100).is_none());
        let ok = encode(
            2,
            2,
            &PALETTE,
            &[TestFrame {
                x: 0,
                y: 0,
                w: 2,
                h: 2,
                pixels: vec![1, 2, 3, 0],
                delay_cs: 5,
                transparent: None,
                dispose: 0,
            }],
        );
        assert!(decode(&ok[..ok.len() - 6], 10, 100).is_none(), "truncated");
        assert!(decode(&ok, 10, 3).is_none(), "canvas over the pixel limit");
        let out_of_canvas = encode(
            2,
            2,
            &PALETTE,
            &[TestFrame {
                x: 1,
                y: 1,
                w: 2,
                h: 2,
                pixels: vec![1; 4],
                delay_cs: 5,
                transparent: None,
                dispose: 0,
            }],
        );
        assert!(decode(&out_of_canvas, 10, 100).is_none());
    }

    #[test]
    fn frames_beyond_the_limit_are_dropped_not_the_whole_gif() {
        let frame = || TestFrame {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
            pixels: vec![1],
            delay_cs: 5,
            transparent: None,
            dispose: 0,
        };
        let bytes = encode(1, 1, &PALETTE, &[frame(), frame(), frame(), frame()]);
        let gif = must(decode(&bytes, 2, 100));
        assert_eq!(gif.frames.len(), 2);
    }

    /// A real LZW compressor, so the decoder meets growing code widths and the
    /// "code not in the table yet" case.
    fn lzw_encode(indices: &[u8], min_code: u8) -> Vec<u8> {
        use std::collections::HashMap;
        let clear = 1u32 << min_code;
        let end = clear + 1;
        let (mut bits, mut nbits, mut out) = (0u32, 0u32, Vec::new());
        let mut emit = |code: u32, width: u32, out: &mut Vec<u8>| {
            bits |= code << nbits;
            nbits += width;
            while nbits >= 8 {
                out.push((bits & 0xFF) as u8);
                bits >>= 8;
                nbits -= 8;
            }
        };
        let mut width = u32::from(min_code) + 1;
        let mut next = end + 1;
        let mut table: HashMap<(u32, u8), u32> = HashMap::new();
        emit(clear, width, &mut out);
        let mut current = u32::from(indices[0]);
        for &k in &indices[1..] {
            if let Some(&code) = table.get(&(current, k)) {
                current = code;
                continue;
            }
            emit(current, width, &mut out);
            table.insert((current, k), next);
            next += 1;
            if next == (1 << width) + 1 && width < 12 {
                width += 1;
            }
            if next == 4096 {
                emit(clear, width, &mut out);
                table.clear();
                width = u32::from(min_code) + 1;
                next = end + 1;
            }
            current = u32::from(k);
        }
        emit(current, width, &mut out);
        emit(end, width, &mut out);
        if nbits > 0 {
            out.push((bits & 0xFF) as u8);
        }
        out
    }

    #[test]
    fn real_lzw_streams_round_trip_through_the_decoder() {
        let flat = vec![1u8; 900]; // runs trigger the "next code" case
        let mut noisy = Vec::new();
        let mut seed = 12345u32;
        for i in 0..6000 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            noisy.push(if i % 7 < 3 {
                2
            } else {
                ((seed >> 24) % 4) as u8
            });
        }
        for indices in [flat, noisy] {
            let compressed = lzw_encode(&indices, 2);
            assert_eq!(lzw(&compressed, 2, indices.len()), Some(indices));
        }
    }

    #[test]
    fn an_lzw_stream_that_stops_short_or_overruns_is_refused() {
        let indices = vec![1u8; 100];
        let compressed = lzw_encode(&indices, 2);
        assert_eq!(lzw(&compressed, 2, 99), None, "more pixels than the frame");
        assert_eq!(
            lzw(&compressed, 2, 101),
            None,
            "fewer pixels than the frame"
        );
        assert_eq!(lzw(&compressed[..compressed.len() - 2], 2, 100), None);
    }
}

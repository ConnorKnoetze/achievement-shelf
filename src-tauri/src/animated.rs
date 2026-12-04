//! Animated exports: the exporter's shelf picture drawn over every frame of a GIF backdrop, as
//! a GIF. The exporter draws everything but the backdrop (the shelf, its title and the shade)
//! as one see-through picture, the overlay; this places each frame of the backdrop under it as
//! `.export-backdrop` places the still one (shelf.css), since a page drawn to a canvas only ever
//! shows a GIF's first frame.

use std::borrow::Cow;
use std::io::Cursor;
use std::sync::atomic::{AtomicU16, Ordering};
use std::thread;

use color_quant::NeuQuant;
use image::codecs::gif::GifDecoder;
use image::imageops::{self, FilterType};
use image::{AnimationDecoder, Delay, Frame, Rgba, RgbaImage};

/// The cinematic frame's own colour, under backdrops with see-through parts (`.export-frame.cinematic`).
const FRAME_COLOR: Rgba<u8> = Rgba([7, 8, 10, 255]);
/// `.export-backdrop`'s `saturate()`.
const SATURATE: f32 = 1.08;
/// How many frames, spread through the animation, the palette is learned from.
const PALETTE_FRAMES: usize = 8;
/// The palette learner's sampling, 1 (every pixel, slowest) to 30; 10 is its usual. Finer
/// sampling made no measurable difference to the colours, only to the time.
const PALETTE_SAMPLING: i32 = 10;
/// How far ordered dithering nudges each channel before it is matched to the palette, in levels.
const DITHER_SPREAD: f32 = 10.0;
/// The narrowest an animation is made to fit a size limit, in pixels.
const MIN_WIDTH: u32 = 320;
/// The most threads frames are drawn on at once; each holds a few full-size pictures.
const MAX_WORKERS: usize = 8;

/// How the backdrop sits behind the shelf, in the overlay's pixels.
pub struct Placement {
    /// The `blur()` on the backdrop.
    pub blur: f32,
    /// How far it overhangs each edge, so its blurred edges fall outside the picture.
    pub bleed: u32,
}

/// `overlay` over every frame of the GIF `backdrop`, as a looping GIF the overlay's size, made
/// smaller until it is at most `max_bytes` when given. `None` when the backdrop has one frame,
/// as a still picture shows it as well.
pub fn compose(backdrop: &[u8], overlay: &RgbaImage, placement: &Placement, max_bytes: Option<usize>) -> Result<Option<Vec<u8>>, String> {
    let mut scale = 1.0f32;
    loop {
        let Some(bytes) = encode(backdrop, overlay, placement, scale)? else { return Ok(None) };
        let Some(max) = max_bytes.filter(|&max| bytes.len() > max) else { return Ok(Some(bytes)) };
        // The size goes roughly with the area: aimed a little under, and at least a fifth smaller.
        scale *= ((max as f32 / bytes.len() as f32).sqrt() * 0.95).min(0.8);
        if (overlay.width() as f32 * scale) < MIN_WIDTH as f32 {
            return Err("The animated shelf is too large to post, even made small. Try a shorter or smaller GIF.".into());
        }
    }
}

fn read_error(e: image::ImageError) -> String {
    format!("The animated backdrop couldn't be read: {e}")
}

fn write_error(e: gif::EncodingError) -> String {
    format!("The animated shelf couldn't be made: {e}")
}

/// The backdrop's frames, one at a time, as whole pictures.
fn frames(backdrop: &[u8]) -> Result<impl Iterator<Item = Result<Frame, String>> + '_, String> {
    Ok(GifDecoder::new(Cursor::new(backdrop)).map_err(read_error)?.into_frames().map(|f| f.map_err(read_error)))
}

/// The animation at `scale` times the overlay's size, or `None` for a backdrop of one frame.
///
/// Every frame shares one palette, learned from frames across the whole animation, and is
/// matched to it with ordered dithering. A palette per frame would shift the colours of what
/// stays still, the shelf above all, so it flickers; and without dithering the blur and the
/// shade fall into bands. Ordered dithering, unlike error diffusion, puts the same pattern on
/// the same colour every frame, so still parts stay still.
fn encode(backdrop: &[u8], overlay: &RgbaImage, placement: &Placement, scale: f32) -> Result<Option<Vec<u8>>, String> {
    let count = frames(backdrop)?.take(2).count();
    if count == 0 {
        return Err("The animated backdrop has no pictures in it.".into());
    }
    if count == 1 {
        return Ok(None);
    }
    let count = frames(backdrop)?.count();

    let overlay = if scale == 1.0 {
        Cow::Borrowed(overlay)
    } else {
        let width = ((overlay.width() as f32 * scale).round() as u32).max(1);
        let height = ((overlay.height() as f32 * scale).round() as u32).max(1);
        Cow::Owned(imageops::resize(overlay, width, height, FilterType::Triangle))
    };
    let placement = Placement { blur: placement.blur * scale, bleed: (placement.bleed as f32 * scale).round() as u32 };
    let (width, height) = overlay.dimensions();
    let (Ok(gif_width), Ok(gif_height)) = (u16::try_from(width), u16::try_from(height)) else {
        return Err("The shelf picture is too large to animate.".into());
    };

    // The palette, from a few frames spread evenly through the animation.
    let step = count.div_ceil(PALETTE_FRAMES);
    let sampled = frames(backdrop)?.step_by(step).collect::<Result<Vec<_>, _>>()?;
    let mut samples = Vec::new();
    for picture in in_parallel(&sampled, |frame| draw(frame.buffer(), &overlay, &placement)) {
        samples.extend_from_slice(picture.as_raw());
    }
    drop(sampled);
    let palette = Palette::learn(&samples);
    drop(samples);

    // The frames, a batch at a time so a long animation is never all in memory at once: each
    // drawn, matched to the palette and compressed on its own thread, then written in order.
    let mut out = Vec::new();
    {
        let mut encoder = gif::Encoder::new(&mut out, gif_width, gif_height, &palette.rgb()).map_err(write_error)?;
        encoder.set_repeat(gif::Repeat::Infinite).map_err(write_error)?;
        let mut decoded = frames(backdrop)?;
        loop {
            let batch = decoded.by_ref().take(4 * workers()).collect::<Result<Vec<_>, _>>()?;
            if batch.is_empty() {
                break;
            }
            let encoded = in_parallel(&batch, |frame| {
                let picture = draw(frame.buffer(), &overlay, &placement);
                let mut gif_frame = gif::Frame {
                    width: gif_width,
                    height: gif_height,
                    delay: centiseconds(frame.delay()),
                    buffer: Cow::Owned(palette.dither(&picture)),
                    ..gif::Frame::default()
                };
                gif_frame.make_lzw_pre_encoded();
                gif_frame
            });
            for gif_frame in &encoded {
                encoder.write_lzw_pre_encoded_frame(gif_frame).map_err(write_error)?;
            }
        }
    }
    Ok(Some(out))
}

/// How many threads frames are drawn on.
fn workers() -> usize {
    thread::available_parallelism().map_or(1, |n| n.get()).min(MAX_WORKERS)
}

/// `work` done to every item, spread over the workers, the results in the items' order.
fn in_parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let per_worker = items.len().div_ceil(workers()).max(1);
    let work = &work;
    thread::scope(|scope| {
        let handles: Vec<_> = items.chunks(per_worker).map(|chunk| scope.spawn(move || chunk.iter().map(work).collect::<Vec<_>>())).collect();
        handles.into_iter().flat_map(|handle| handle.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
    })
}

/// A frame's delay in the hundredths of a second GIF counts in.
fn centiseconds(delay: Delay) -> u16 {
    let (numer, denom) = delay.numer_denom_ms();
    let ms = f64::from(numer) / f64::from(denom.max(1));
    (ms / 10.0).round().clamp(0.0, f64::from(u16::MAX)) as u16
}

/// The 8x8 Bayer matrix, the thresholds of ordered dithering.
const BAYER: [[u8; 8]; 8] = [
    [0, 32, 8, 40, 2, 34, 10, 42],
    [48, 16, 56, 24, 50, 18, 58, 26],
    [12, 44, 4, 36, 14, 46, 6, 38],
    [60, 28, 52, 20, 62, 30, 54, 22],
    [3, 35, 11, 43, 1, 33, 9, 41],
    [51, 19, 59, 27, 49, 17, 57, 25],
    [15, 47, 7, 39, 13, 45, 5, 37],
    [63, 31, 55, 23, 61, 29, 53, 21],
];

/// The animation's one palette, and the colours already matched to it.
struct Palette {
    /// The palette's colours, RGB.
    colors: Vec<[u8; 3]>,
    /// Palette indices by colour, 6 bits a channel; `u16::MAX` until looked up. Shared by the
    /// threads frames are matched on: any of them may fill an entry, all with the same index.
    cache: Vec<AtomicU16>,
}

impl Palette {
    /// The palette is learned by NeuQuant, but colours are matched to it here: NeuQuant's own
    /// lookup (`index_of`) stops searching early and often returns a colour that isn't nearest.
    fn learn(rgba: &[u8]) -> Self {
        let rgb = NeuQuant::new(PALETTE_SAMPLING, 256, rgba).color_map_rgb();
        Self { colors: rgb.as_chunks::<3>().0.to_vec(), cache: (0..1 << 18).map(|_| AtomicU16::new(u16::MAX)).collect() }
    }

    fn rgb(&self) -> Vec<u8> {
        self.colors.concat()
    }

    /// The palette's colour nearest `color`.
    fn nearest(&self, color: [u8; 3]) -> usize {
        let distance = |c: &[u8; 3]| (0..3).map(|i| (i32::from(c[i]) - i32::from(color[i])).pow(2)).sum::<i32>();
        (0..self.colors.len()).min_by_key(|&i| distance(&self.colors[i])).unwrap_or(0)
    }

    /// `picture` as palette indices, ordered-dithered.
    fn dither(&self, picture: &RgbaImage) -> Vec<u8> {
        picture
            .enumerate_pixels()
            .map(|(x, y, pixel)| {
                let nudge = (f32::from(BAYER[(y % 8) as usize][(x % 8) as usize]) + 0.5) / 64.0 - 0.5;
                let [r, g, b] = [0, 1, 2].map(|c| (f32::from(pixel.0[c]) + nudge * DITHER_SPREAD).round().clamp(0.0, 255.0) as u8);
                let key = (usize::from(r >> 2) << 12) | (usize::from(g >> 2) << 6) | usize::from(b >> 2);
                let mut index = self.cache[key].load(Ordering::Relaxed);
                if index == u16::MAX {
                    // Matched by the middle of its 6-bit cell, so every colour in it gets the same index.
                    let middle = |v: u8| (v & !3) | 2;
                    index = self.nearest([middle(r), middle(g), middle(b)]) as u16;
                    self.cache[key].store(index, Ordering::Relaxed);
                }
                index as u8
            })
            .collect()
    }
}

/// One backdrop frame under the overlay: fitted to cover the picture and its bleed, blurred and
/// saturated as the stylesheet does, on the frame's colour.
fn draw(art: &RgbaImage, overlay: &RgbaImage, placement: &Placement) -> RgbaImage {
    let (width, height) = overlay.dimensions();
    let bleed = placement.bleed;
    let (box_width, box_height) = (width + 2 * bleed, height + 2 * bleed);

    // `object-fit: cover`: the middle of the art, cut to the box's shape, then scaled to it.
    let (art_width, art_height) = art.dimensions();
    let fit = (box_width as f32 / art_width as f32).max(box_height as f32 / art_height as f32);
    let cut_width = ((box_width as f32 / fit).round() as u32).clamp(1, art_width);
    let cut_height = ((box_height as f32 / fit).round() as u32).clamp(1, art_height);
    let cut = imageops::crop_imm(art, (art_width - cut_width) / 2, (art_height - cut_height) / 2, cut_width, cut_height).to_image();
    // Blurred and saturated at whichever of the art's size and the box's is smaller, the blur
    // scaled to match: the result looks the same, and the art is usually enlarged, so this is
    // most often many times fewer pixels.
    let blur_and_saturate = |mut image: RgbaImage, blur: f32| {
        if blur >= 0.5 {
            image = imageops::fast_blur(&image, blur);
        }
        saturate(&mut image, SATURATE);
        image
    };
    let fitted = if cut_width < box_width {
        let shrink = cut_width as f32 / box_width as f32;
        imageops::resize(&blur_and_saturate(cut, placement.blur * shrink), box_width, box_height, FilterType::Triangle)
    } else {
        blur_and_saturate(imageops::resize(&cut, box_width, box_height, FilterType::Triangle), placement.blur)
    };

    let mut picture = RgbaImage::from_pixel(width, height, FRAME_COLOR);
    imageops::overlay(&mut picture, &fitted, -i64::from(bleed), -i64::from(bleed));
    imageops::overlay(&mut picture, overlay, 0, 0);
    picture
}

/// CSS's `saturate(amount)`, in place.
fn saturate(image: &mut RgbaImage, amount: f32) {
    let s = amount;
    let matrix = [
        [0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s],
        [0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s],
        [0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s],
    ];
    for pixel in image.pixels_mut() {
        let [r, g, b, _] = pixel.0.map(f32::from);
        for (channel, row) in pixel.0.iter_mut().zip(matrix) {
            *channel = (row[0] * r + row[1] * g + row[2] * b).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// The width and height a GIF says it is, from its header.
pub fn gif_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(b"GIF8") || bytes.len() < 10 {
        return None;
    }
    Some((u32::from(u16::from_le_bytes([bytes[6], bytes[7]])), u32::from(u16::from_le_bytes([bytes[8], bytes[9]]))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;

    /// A GIF of `count` frames, each a flat colour.
    fn gif(count: u8, width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut out);
            for i in 0..count {
                let frame = RgbaImage::from_pixel(width, height, Rgba([i.wrapping_mul(60), 100, 200, 255]));
                encoder.encode_frame(Frame::from_parts(frame, 0, 0, Delay::from_numer_denom_ms(80, 1))).unwrap();
            }
        }
        out
    }

    fn frames(bytes: &[u8]) -> Vec<Frame> {
        GifDecoder::new(Cursor::new(bytes)).unwrap().into_frames().collect_frames().unwrap()
    }

    #[test]
    fn draws_the_overlay_over_every_frame() {
        let overlay = RgbaImage::from_fn(80, 40, |x, _| if x < 40 { Rgba([255, 255, 255, 255]) } else { Rgba([0, 0, 0, 0]) });
        let out = compose(&gif(3, 30, 30), &overlay, &Placement { blur: 2.0, bleed: 4 }, None).unwrap().unwrap();
        assert_eq!(gif_size(&out), Some((80, 40)));
        let frames = frames(&out);
        assert_eq!(frames.len(), 3);
        for frame in &frames {
            assert_eq!(frame.delay().numer_denom_ms(), (80, 1), "keeps each frame's timing");
            let solid = frame.buffer().get_pixel(10, 20).0;
            assert!(solid[0] > 240 && solid[1] > 240 && solid[2] > 240, "the overlay is on top: {solid:?}");
        }
        // Where the overlay is see-through, each frame's own art shows.
        let art: Vec<u8> = frames.iter().map(|f| f.buffer().get_pixel(60, 20).0[0]).collect();
        assert!(art[0] != art[1] && art[1] != art[2], "the backdrop moves: {art:?}");
    }

    #[test]
    fn leaves_a_still_backdrop_to_the_still_picture() {
        let overlay = RgbaImage::new(20, 20);
        assert!(compose(&gif(1, 10, 10), &overlay, &Placement { blur: 0.0, bleed: 0 }, None).unwrap().is_none());
        assert!(compose(b"not a gif", &overlay, &Placement { blur: 0.0, bleed: 0 }, None).is_err());
    }

    #[test]
    fn shrinks_to_fit_a_size_limit() {
        let noisy = RgbaImage::from_fn(1200, 600, |x, y| Rgba([((x * 7) ^ (y * 13)) as u8, (x * y) as u8, (x + y * 3) as u8, 120]));
        let backdrop = gif(4, 64, 64);
        let placement = Placement { blur: 0.0, bleed: 0 };
        let full = compose(&backdrop, &noisy, &placement, None).unwrap().unwrap();
        let limit = full.len() / 2;
        let fitted = compose(&backdrop, &noisy, &placement, Some(limit)).unwrap().unwrap();
        assert!(fitted.len() <= limit);
        let (width, height) = gif_size(&fitted).unwrap();
        assert!(width < 1200 && (width * 600 / 1200).abs_diff(height) <= 1, "smaller, same shape: {width}x{height}");
    }

    /// A backdrop of soft gradients that drift, as blurred art does.
    fn drifting_gradient(count: u32, width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut out);
            for i in 0..count {
                let frame = RgbaImage::from_fn(width, height, |x, y| {
                    let t = (x + i * 6) as f32 / width as f32;
                    Rgba([(40.0 + 160.0 * t) as u8, (30.0 + 90.0 * (y as f32 / height as f32)) as u8, (120.0 - 80.0 * t).max(0.0) as u8, 255])
                });
                encoder.encode_frame(Frame::from_parts(frame, 0, 0, Delay::from_numer_denom_ms(100, 1))).unwrap();
            }
        }
        out
    }

    /// An overlay like the exporter's: a solid slab, over a shade that darkens toward the foot.
    fn shelf_overlay(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            if (40..120).contains(&x) && (30..90).contains(&y) {
                Rgba([200 + (y % 40) as u8, 170, 90, 255])
            } else {
                Rgba([4, 5, 7, (60.0 + 160.0 * y as f32 / height as f32) as u8])
            }
        })
    }

    #[test]
    fn keeps_what_stays_still_the_same_every_frame() {
        let out = compose(&drifting_gradient(6, 120, 80), &shelf_overlay(240, 140), &Placement { blur: 3.0, bleed: 6 }, None)
            .unwrap()
            .unwrap();
        let frames = frames(&out);
        let first = frames[0].buffer();
        for frame in &frames[1..] {
            for y in 30..90 {
                for x in 40..120 {
                    assert_eq!(frame.buffer().get_pixel(x, y), first.get_pixel(x, y), "the slab flickers at {x},{y}");
                }
            }
        }
    }

    #[test]
    #[ignore = "writes pictures to look at: ANIMATED_DUMP=<dir> cargo test --lib -- --ignored dump"]
    fn dump() {
        let dir = std::path::PathBuf::from(std::env::var("ANIMATED_DUMP").unwrap());
        let out = compose(&drifting_gradient(10, 315, 177), &shelf_overlay(1260, 708), &Placement { blur: 16.0, bleed: 48 }, None)
            .unwrap()
            .unwrap();
        std::fs::write(dir.join("out.gif"), &out).unwrap();
        for (i, frame) in frames(&out).iter().enumerate().take(2) {
            frame.buffer().save(dir.join(format!("frame{i}.png"))).unwrap();
        }
    }

    #[test]
    fn saturates_as_css_does() {
        let mut grey = RgbaImage::from_pixel(1, 1, Rgba([128, 128, 128, 255]));
        saturate(&mut grey, SATURATE);
        assert_eq!(grey.get_pixel(0, 0).0, [128, 128, 128, 255], "greys stay grey");
    }
}

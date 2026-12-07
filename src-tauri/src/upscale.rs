//! Enlarges small achievement icons four times with a neural network: Real-ESRGAN's compact
//! general model (`realesr-general-x4v3`, blended half and half with its denoising variant;
//! BSD-3-Clause, see `models/LICENSE`). Unlike a resize filter, it draws in sharp edges and
//! clears up JPEG artefacts, so a 64-pixel icon holds up on a large slab.
//!
//! The network is small enough to run here directly: 34 3x3 convolutions of 64 channels with
//! PReLU between them, then a pixel shuffle added onto a nearest-neighbour copy of the input.
//! A 64x64 icon takes a fraction of a second. `models/convert.py` builds the weights file.

use std::sync::LazyLock;

use image::RgbImage;

/// Every weight, in layer order, as little-endian f32.
const WEIGHTS: &[u8] = include_bytes!("../models/upscaler.bin");

/// Channels between the convolutions.
const FEATURES: usize = 64;
/// Convolutions between the first and the last.
const BODY_CONVS: usize = 32;
/// How many times larger each side comes out.
pub const SCALE: u32 = 4;
const R: usize = SCALE as usize;

struct Conv {
    inputs: usize,
    outputs: usize,
    /// `outputs` rows of `inputs * 9`: each output channel's 3x3 kernel over every input channel.
    weight: Vec<f32>,
    bias: Vec<f32>,
}

struct Model {
    /// The first convolution, those of the body, then the last (into the pixel shuffle).
    convs: Vec<Conv>,
    /// Each PReLU's slope for every channel: one after every convolution but the last.
    slopes: Vec<Vec<f32>>,
}

/// Reads [`WEIGHTS`] in order.
struct Reader<I: Iterator<Item = f32>>(I);

impl<I: Iterator<Item = f32>> Reader<I> {
    fn take(&mut self, n: usize) -> Vec<f32> {
        let values: Vec<f32> = self.0.by_ref().take(n).collect();
        assert_eq!(values.len(), n, "the upscaler's weights are too short");
        values
    }

    fn conv(&mut self, inputs: usize, outputs: usize) -> Conv {
        Conv { inputs, outputs, weight: self.take(inputs * 9 * outputs), bias: self.take(outputs) }
    }
}

static MODEL: LazyLock<Model> = LazyLock::new(|| {
    let mut reader = Reader(WEIGHTS.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)));
    let mut convs = vec![reader.conv(3, FEATURES)];
    let mut slopes = vec![reader.take(FEATURES)];
    for _ in 0..BODY_CONVS {
        convs.push(reader.conv(FEATURES, FEATURES));
        slopes.push(reader.take(FEATURES));
    }
    convs.push(reader.conv(FEATURES, 3 * R * R));
    assert!(reader.0.next().is_none(), "the upscaler's weights are too long");
    Model { convs, slopes }
});

impl Conv {
    /// The convolution of `input` (`inputs` planes of `width` x `height`), padded with zeros.
    fn apply(&self, input: &[f32], width: usize, height: usize) -> Vec<f32> {
        let area = width * height;
        debug_assert_eq!(input.len(), self.inputs * area);
        // Each row holds one input plane shifted by one kernel offset, so the convolution
        // becomes a single matrix product: weight (outputs x inputs*9) x rows (inputs*9 x area).
        let mut rows = vec![0f32; self.inputs * 9 * area];
        for c in 0..self.inputs {
            let plane = &input[c * area..(c + 1) * area];
            for ky in 0..3 {
                for kx in 0..3 {
                    let row = &mut rows[(c * 9 + ky * 3 + kx) * area..][..area];
                    // Output x reads input x + kx - 1; the columns that would read past an edge stay 0.
                    let (x0, x1) = (usize::from(kx == 0), width - usize::from(kx == 2));
                    for y in 0..height {
                        let Some(sy) = (y + ky).checked_sub(1).filter(|&sy| sy < height) else { continue };
                        row[y * width + x0..y * width + x1]
                            .copy_from_slice(&plane[sy * width + x0 + kx - 1..sy * width + x1 + kx - 1]);
                    }
                }
            }
        }
        let mut output: Vec<f32> = self.bias.iter().flat_map(|&b| std::iter::repeat_n(b, area)).collect();
        let k = self.inputs * 9;
        // SAFETY: the three buffers are exactly outputs x k, k x area and outputs x area, row-major
        // with the strides given, and `output` doesn't overlap the others.
        unsafe {
            matrixmultiply::sgemm(
                self.outputs,
                k,
                area,
                1.0,
                self.weight.as_ptr(),
                k as isize,
                1,
                rows.as_ptr(),
                area as isize,
                1,
                1.0,
                output.as_mut_ptr(),
                area as isize,
                1,
            );
        }
        output
    }
}

fn prelu(planes: &mut [f32], slopes: &[f32], area: usize) {
    for (plane, &slope) in planes.chunks_exact_mut(area).zip(slopes) {
        for v in plane.iter_mut().filter(|v| **v < 0.0) {
            *v *= slope;
        }
    }
}

/// `image` enlarged [`SCALE`] times on each side.
pub fn enlarge(image: &RgbImage) -> RgbImage {
    let model = &*MODEL;
    let (width, height) = (image.width() as usize, image.height() as usize);
    let area = width * height;
    let mut input = vec![0f32; 3 * area];
    for (i, pixel) in image.pixels().enumerate() {
        for c in 0..3 {
            input[c * area + i] = f32::from(pixel[c]) / 255.0;
        }
    }

    let (last, hidden) = model.convs.split_last().expect("the upscaler has layers");
    let mut features = input.clone();
    for (conv, slopes) in hidden.iter().zip(&model.slopes) {
        features = conv.apply(&features, width, height);
        prelu(&mut features, slopes, area);
    }
    let shuffled = last.apply(&features, width, height);

    // Pixel shuffle: channel c * R * R + dy * R + dx gives output pixel (y * R + dy, x * R + dx)
    // of colour c, added to the input pixel (y, x) it enlarges.
    RgbImage::from_fn((width * R) as u32, (height * R) as u32, |ox, oy| {
        let (ox, oy) = (ox as usize, oy as usize);
        let (x, y, dx, dy) = (ox / R, oy / R, ox % R, oy % R);
        image::Rgb(std::array::from_fn(|c| {
            let residual = shuffled[(c * R * R + dy * R + dx) * area + y * width + x];
            ((input[c * area + y * width + x] + residual).clamp(0.0, 1.0) * 255.0).round() as u8
        }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enlarges_four_times() {
        let image = RgbImage::from_fn(5, 3, |x, y| image::Rgb([(x * 50) as u8, (y * 80) as u8, 128]));
        let enlarged = enlarge(&image);
        assert_eq!((enlarged.width(), enlarged.height()), (20, 12));
    }

    #[test]
    fn keeps_a_flat_colour() {
        let image = RgbImage::from_pixel(8, 8, image::Rgb([200, 120, 40]));
        let enlarged = enlarge(&image);
        let centre = enlarged.get_pixel(16, 16);
        for (got, want) in centre.0.iter().zip([200u8, 120, 40]) {
            assert!(got.abs_diff(want) <= 6, "{centre:?}");
        }
    }
}

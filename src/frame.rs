//! Pictures of a display: cropping, comparing and encoding.

use clap::ValueEnum;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::{self, FilterType};
use image::{DynamicImage, RgbaImage};

use crate::geometry::Rect;

/// One capture of a display (or a part of it), in the display's own pixels.
#[derive(Debug, Clone)]
pub struct Frame {
    /// Index of the display.
    pub display: usize,
    /// The screen area it shows.
    pub area: Rect,
    pub image: RgbaImage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ImageFormat {
    Jpeg,
    Png,
}

/// An image ready to send.
#[derive(Debug, Clone)]
pub struct Encoded {
    pub data: Vec<u8>,
    pub mime: &'static str,
    pub width: u32,
    pub height: u32,
}

/// Pixels compared per row and column: every 8th is plenty to see a change and keeps a Retina frame fast.
const STEP: u32 = 8;
/// How far a color channel may move without counting as a change (video noise, subpixel text).
const NOISE: u8 = 12;

/// What differs between two frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Change {
    /// Share of the compared pixels that differ, 0 to 1.
    pub share: f64,
    /// The screen area that holds every difference.
    pub area: Rect,
}

impl Change {
    /// A blinking caret or a clock: too small to keep waiting for.
    pub fn is_minor(&self) -> bool {
        self.share < 0.001
    }
}

impl Frame {
    /// The part of this frame that shows `area`.
    pub fn crop(&self, area: Rect) -> Option<Frame> {
        let area = self.area.intersect(&area)?;
        let scale_x = self.image.width() as f64 / self.area.width;
        let scale_y = self.image.height() as f64 / self.area.height;
        let x = ((area.x - self.area.x) * scale_x).round() as u32;
        let y = ((area.y - self.area.y) * scale_y).round() as u32;
        let width = ((area.width * scale_x).round() as u32).min(self.image.width() - x);
        let height = ((area.height * scale_y).round() as u32).min(self.image.height() - y);
        (width > 0 && height > 0).then(|| Frame {
            display: self.display,
            area,
            image: imageops::crop_imm(&self.image, x, y, width, height).to_image(),
        })
    }

    /// What changed since `before`: `None` when nothing did. Frames of different places differ everywhere.
    pub fn changed_since(&self, before: &Frame) -> Option<Change> {
        let (width, height) = self.image.dimensions();
        if before.display != self.display
            || before.area != self.area
            || before.image.dimensions() != (width, height)
        {
            return Some(Change {
                share: 1.0,
                area: self.area,
            });
        }
        let (mut changed, mut compared) = (0u32, 0u32);
        let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
        for y in (0..height).step_by(STEP as usize) {
            for x in (0..width).step_by(STEP as usize) {
                compared += 1;
                let (a, b) = (self.image.get_pixel(x, y), before.image.get_pixel(x, y));
                if (0..3).any(|c| a.0[c].abs_diff(b.0[c]) > NOISE) {
                    changed += 1;
                    left = left.min(x);
                    top = top.min(y);
                    right = right.max((x + STEP).min(width));
                    bottom = bottom.max((y + STEP).min(height));
                }
            }
        }
        (changed > 0).then(|| {
            let scale_x = self.area.width / width as f64;
            let scale_y = self.area.height / height as f64;
            Change {
                share: changed as f64 / compared as f64,
                area: Rect::new(
                    self.area.x + left as f64 * scale_x,
                    self.area.y + top as f64 * scale_y,
                    (right - left) as f64 * scale_x,
                    (bottom - top) as f64 * scale_y,
                ),
            }
        })
    }

    /// Encode it with its longer side at most `max_edge` pixels. It is never enlarged.
    pub fn encode(&self, max_edge: u32, format: ImageFormat) -> Result<Encoded, String> {
        let (width, height) = self.image.dimensions();
        let scale = (max_edge as f64 / width.max(height) as f64).min(1.0);
        let size = |v: u32| ((v as f64 * scale).round() as u32).max(1);
        let (width, height) = (size(width), size(height));
        let rgb = if scale < 1.0 {
            let small = imageops::resize(&self.image, width, height, FilterType::Triangle);
            DynamicImage::ImageRgba8(small).into_rgb8()
        } else {
            DynamicImage::ImageRgba8(self.image.clone()).into_rgb8()
        };
        let mut data = Vec::new();
        let mime = match format {
            ImageFormat::Jpeg => {
                JpegEncoder::new_with_quality(&mut data, 85)
                    .encode_image(&rgb)
                    .map_err(|e| format!("couldn't encode the screenshot: {e}"))?;
                "image/jpeg"
            }
            ImageFormat::Png => {
                rgb.write_to(
                    &mut std::io::Cursor::new(&mut data),
                    image::ImageFormat::Png,
                )
                .map_err(|e| format!("couldn't encode the screenshot: {e}"))?;
                "image/png"
            }
        };
        Ok(Encoded {
            data,
            mime,
            width,
            height,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn frame(width: u32, height: u32) -> Frame {
        Frame {
            display: 0,
            area: Rect::new(0.0, 0.0, width as f64 / 2.0, height as f64 / 2.0),
            image: RgbaImage::from_pixel(width, height, Rgba([200, 200, 200, 255])),
        }
    }

    fn paint(frame: &mut Frame, x: u32, y: u32, width: u32, height: u32) {
        for py in y..y + height {
            for px in x..x + width {
                frame.image.put_pixel(px, py, Rgba([0, 0, 0, 255]));
            }
        }
    }

    #[test]
    fn equal_frames_have_no_change() {
        assert_eq!(frame(800, 600).changed_since(&frame(800, 600)), None);
    }

    #[test]
    fn noise_is_not_a_change() {
        let before = frame(800, 600);
        let mut after = before.clone();
        for p in after.image.pixels_mut() {
            p.0[0] += NOISE;
        }
        assert_eq!(after.changed_since(&before), None);
    }

    #[test]
    fn a_change_says_where_in_screen_units() {
        let before = frame(800, 600);
        let mut after = before.clone();
        paint(&mut after, 160, 80, 80, 40);
        let change = after.changed_since(&before).unwrap();
        assert_eq!(change.area, Rect::new(80.0, 40.0, 40.0, 20.0));
        assert!(!change.is_minor());
    }

    #[test]
    fn a_caret_is_minor() {
        let before = frame(2940, 1912);
        let mut after = before.clone();
        paint(&mut after, 160, 80, 2, 40);
        assert!(after.changed_since(&before).unwrap().is_minor());
    }

    #[test]
    fn another_display_is_a_full_change() {
        let mut other = frame(800, 600);
        other.display = 1;
        assert_eq!(other.changed_since(&frame(800, 600)).unwrap().share, 1.0);
    }

    #[test]
    fn crops_by_screen_area() {
        let mut full = frame(800, 600);
        paint(&mut full, 200, 100, 20, 20);
        let part = full.crop(Rect::new(100.0, 50.0, 10.0, 10.0)).unwrap();
        assert_eq!(part.image.dimensions(), (20, 20));
        assert!(part.image.pixels().all(|p| p.0[0] == 0));
        assert!(full.crop(Rect::new(500.0, 0.0, 10.0, 10.0)).is_none());
    }

    #[test]
    fn encoding_shrinks_but_never_enlarges() {
        let big = frame(2940, 1912).encode(1568, ImageFormat::Jpeg).unwrap();
        assert_eq!(
            (big.width, big.height, big.mime),
            (1568, 1020, "image/jpeg")
        );
        assert_eq!(&big.data[..3], &[0xFF, 0xD8, 0xFF]);
        let small = frame(100, 50).encode(1568, ImageFormat::Png).unwrap();
        assert_eq!(
            (small.width, small.height, small.mime),
            (100, 50, "image/png")
        );
        assert_eq!(&small.data[1..4], b"PNG");
    }
}

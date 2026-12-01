//! Series cover thumbnails.

use image::codecs::jpeg::JpegEncoder;
use image::{ImageReader, Limits};
use std::io::Cursor;

const MAX_WIDTH: u32 = 400;

/// Decodes an image and returns a JPEG at most 400 px wide (never upscaled).
/// Tall webtoon strips are cropped to a 2:3 cover from the top first.
pub fn make_thumbnail(img: &[u8]) -> Result<Vec<u8>, String> {
    let mut reader = ImageReader::new(Cursor::new(img)).with_guessed_format().map_err(|e| e.to_string())?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(256 << 20);
    reader.limits(limits);
    let mut image = reader.decode().map_err(|e| e.to_string())?;
    let (w, h) = (image.width(), image.height());
    if h > w.saturating_mul(2) {
        image = image.crop_imm(0, 0, w, w * 3 / 2);
    }
    if w > MAX_WIDTH {
        image = image.thumbnail(MAX_WIDTH, u32::MAX);
    }
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, 80).encode_image(&image.into_rgb8()).map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageFormat, RgbImage};

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut buf = Vec::new();
        DynamicImage::ImageRgb8(RgbImage::new(w, h)).write_to(&mut Cursor::new(&mut buf), ImageFormat::Png).unwrap();
        buf
    }

    fn dims(jpeg: &[u8]) -> (u32, u32) {
        let img = image::load_from_memory_with_format(jpeg, ImageFormat::Jpeg).unwrap();
        (img.width(), img.height())
    }

    #[test]
    fn downscales_keeping_aspect() {
        assert_eq!(dims(&make_thumbnail(&png(1000, 1500)).unwrap()), (400, 600));
    }

    #[test]
    fn never_upscales() {
        assert_eq!(dims(&make_thumbnail(&png(200, 300)).unwrap()), (200, 300));
    }

    #[test]
    fn crops_webtoon_strips() {
        assert_eq!(dims(&make_thumbnail(&png(800, 12000)).unwrap()), (400, 600));
    }

    #[test]
    fn rejects_garbage() {
        assert!(make_thumbnail(b"not an image").is_err());
    }
}

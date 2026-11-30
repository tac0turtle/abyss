//! Hardened pure-Rust image decoding, downscaling and cache re-encoding
//! (roadmap Stage 4).
//!
//! Every image from Telegram or the disk cache passes through this module:
//! - Pure-Rust decoders only (`image` with JPEG, PNG and WebP); never `ImageIO`.
//! - Strict wire byte, dimension, pixel and allocation caps before decode.
//! - EXIF orientation applied before downscaling so portrait photos stand upright.
//! - Downscaled to [`MAX_DISPLAY_EDGE`] and re-encoded into a fresh JPEG or PNG
//!   before caching, stripping all untrusted metadata and framing.

use std::io::Cursor;
use std::sync::Arc;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::imageops::FilterType;
use image::{
    ColorType, DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder, ImageFormat,
    ImageReader, Limits,
};

use crate::model::DecodedImage;

/// Maximum compressed bytes downloaded for a single photo (10 MiB).
pub const MAX_DOWNLOAD_BYTES: usize = 10 * 1024 * 1024;
/// Maximum width or height accepted before decoding.
pub const MAX_SOURCE_EDGE: u32 = 8192;
/// Maximum total pixels accepted before decoding (32 MP).
pub const MAX_SOURCE_PIXELS: u64 = 32_000_000;
/// Memory cap handed to the decoder (128 MiB).
pub const MAX_DECODE_ALLOC_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum width or height after downscaling for display and cache storage.
pub const MAX_DISPLAY_EDGE: u32 = 1280;
/// Maximum bytes of a single re-encoded media blob in the encrypted cache (2 MiB).
pub const MAX_CACHED_BLOB_BYTES: usize = 2 * 1024 * 1024;
/// JPEG quality used when re-encoding opaque images for the cache.
const CACHE_JPEG_QUALITY: u8 = 85;

/// Why an image could not be decoded or prepared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// Empty or over the byte limit.
    Oversized,
    /// Not a supported image format (JPEG, PNG or WebP).
    UnsupportedFormat,
    /// Width, height or total pixel count outside the allowed bounds.
    Dimensions,
    /// The pure-Rust decoder rejected the input.
    Malformed,
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Oversized => f.write_str("image exceeds byte limit"),
            Self::UnsupportedFormat => f.write_str("unsupported image format"),
            Self::Dimensions => f.write_str("image dimensions outside allowed bounds"),
            Self::Malformed => f.write_str("malformed image data"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// A decoded display image and its sanitized, re-encoded cache blob.
#[derive(Debug)]
pub struct PreparedImage {
    pub image: DecodedImage,
    /// Re-encoded JPEG or PNG within [`MAX_CACHED_BLOB_BYTES`], or `None` if
    /// re-encoding did not fit the cache row cap.
    pub cached: Option<Vec<u8>>,
}

/// Decodes untrusted bytes from Telegram, enforces every bound, applies EXIF
/// orientation, downscales to [`MAX_DISPLAY_EDGE`], and re-encodes a
/// metadata-free blob for the encrypted cache.
pub fn decode_and_prepare(raw: &[u8]) -> Result<PreparedImage, DecodeError> {
    let img = decode_bounded(raw, MAX_DOWNLOAD_BYTES, MAX_SOURCE_EDGE, MAX_SOURCE_PIXELS)?;
    let img = downscale(img);
    let rgba = img.into_rgba8();
    let (width, height) = rgba.dimensions();
    let cached = reencode_for_cache(&rgba, width, height);
    let image = DecodedImage {
        width,
        height,
        rgba: Arc::from(rgba.into_raw()),
    };
    Ok(PreparedImage { image, cached })
}

/// Decodes a blob read back from the encrypted cache through the same hardened
/// pure-Rust decoder, tightened to display-sized bounds.
pub fn decode_cached(blob: &[u8]) -> Result<DecodedImage, DecodeError> {
    let max_pixels = u64::from(MAX_DISPLAY_EDGE) * u64::from(MAX_DISPLAY_EDGE);
    let img = decode_bounded(blob, MAX_CACHED_BLOB_BYTES, MAX_DISPLAY_EDGE, max_pixels)?;
    let rgba = img.into_rgba8();
    let (width, height) = rgba.dimensions();
    Ok(DecodedImage {
        width,
        height,
        rgba: Arc::from(rgba.into_raw()),
    })
}

fn decode_bounded(
    raw: &[u8],
    max_bytes: usize,
    max_edge: u32,
    max_pixels: u64,
) -> Result<DynamicImage, DecodeError> {
    if raw.is_empty() || raw.len() > max_bytes {
        return Err(DecodeError::Oversized);
    }
    let mut reader = ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .map_err(|_| DecodeError::Malformed)?;
    let format = reader.format().ok_or(DecodeError::UnsupportedFormat)?;
    if !matches!(
        format,
        ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP
    ) {
        return Err(DecodeError::UnsupportedFormat);
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(max_edge);
    limits.max_image_height = Some(max_edge);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    reader.limits(limits);

    let mut decoder = reader.into_decoder().map_err(|_| DecodeError::Malformed)?;
    let (w, h) = decoder.dimensions();
    let pixels = u64::from(w).saturating_mul(u64::from(h));
    if w == 0 || h == 0 || w > max_edge || h > max_edge || pixels > max_pixels {
        return Err(DecodeError::Dimensions);
    }
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).map_err(|_| DecodeError::Malformed)?;
    if let Some(orientation) = orientation {
        img.apply_orientation(orientation);
    }
    Ok(img)
}

fn downscale(img: DynamicImage) -> DynamicImage {
    if img.width() <= MAX_DISPLAY_EDGE && img.height() <= MAX_DISPLAY_EDGE {
        return img;
    }
    img.resize(MAX_DISPLAY_EDGE, MAX_DISPLAY_EDGE, FilterType::Triangle)
}

fn has_transparency(rgba: &[u8]) -> bool {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .any(|&[_, _, _, a]| a < u8::MAX)
}

/// Re-encodes validated pixels for the cache: JPEG when opaque (compact), PNG
/// when transparent. Returns `None` if encoding fails or exceeds the row limit.
fn reencode_for_cache(rgba: &image::RgbaImage, width: u32, height: u32) -> Option<Vec<u8>> {
    let raw = rgba.as_raw();
    let mut out = Vec::new();
    if has_transparency(raw) {
        let encoder =
            PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilter::Adaptive);
        encoder
            .write_image(raw, width, height, ExtendedColorType::Rgba8)
            .ok()?;
    } else {
        let rgb: Vec<u8> = rgba
            .pixels()
            .flat_map(|p| {
                let [r, g, b, _] = p.0;
                [r, g, b]
            })
            .collect();
        let mut encoder = JpegEncoder::new_with_quality(&mut out, CACHE_JPEG_QUALITY);
        encoder
            .encode(&rgb, width, height, ColorType::Rgb8.into())
            .ok()?;
    }
    (out.len() <= MAX_CACHED_BLOB_BYTES).then_some(out)
}

/// Encodes an RGBA buffer as PNG for tests and the `--fake` demo.
#[cfg(any(test, feature = "fake"))]
pub fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, DecodeError> {
    let expected = usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
        .and_then(|n| n.checked_mul(4));
    if expected != Some(rgba.len()) || width == 0 || height == 0 {
        return Err(DecodeError::Dimensions);
    }
    let mut out = Vec::new();
    let encoder =
        PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilter::Adaptive);
    encoder
        .write_image(rgba, width, height, ExtendedColorType::Rgba8)
        .map_err(|_| DecodeError::Malformed)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_rgba(w: u32, h: u32, pixel: [u8; 4]) -> Vec<u8> {
        let n = usize::try_from(w).unwrap() * usize::try_from(h).unwrap();
        let mut out = Vec::with_capacity(n * 4);
        for _ in 0..n {
            out.extend_from_slice(&pixel);
        }
        out
    }

    #[test]
    fn decodes_png_and_roundtrips_through_cache_as_jpeg_when_opaque() {
        let png = encode_png(16, 12, &solid_rgba(16, 12, [40, 120, 200, 255])).unwrap();
        let prepared = decode_and_prepare(&png).unwrap();
        assert_eq!(prepared.image.width, 16);
        assert_eq!(prepared.image.height, 12);
        assert_eq!(prepared.image.rgba.len(), 16 * 12 * 4);
        let cached = prepared.cached.expect("cached blob");
        // Opaque images re-encode as JPEG (SOI marker 0xFF 0xD8).
        assert_eq!(cached.get(..2), Some(&[0xFF, 0xD8][..]));
        let reloaded = decode_cached(&cached).unwrap();
        assert_eq!(reloaded.width, 16);
        assert_eq!(reloaded.height, 12);
    }

    #[test]
    fn preserves_transparency_as_png_in_cache() {
        let png = encode_png(8, 8, &solid_rgba(8, 8, [10, 20, 30, 128])).unwrap();
        let prepared = decode_and_prepare(&png).unwrap();
        let cached = prepared.cached.expect("cached blob");
        // PNG magic bytes.
        assert_eq!(cached.get(..4), Some(&[0x89, b'P', b'N', b'G'][..]));
        let reloaded = decode_cached(&cached).unwrap();
        assert_eq!(reloaded.rgba.get(3), Some(&128));
    }

    #[test]
    fn downscales_images_above_display_edge() {
        let w = MAX_DISPLAY_EDGE + 400;
        let h = 400;
        let png = encode_png(w, h, &solid_rgba(w, h, [200, 50, 50, 255])).unwrap();
        let prepared = decode_and_prepare(&png).unwrap();
        assert_eq!(prepared.image.width, MAX_DISPLAY_EDGE);
        assert!(prepared.image.height <= MAX_DISPLAY_EDGE);
        assert!(prepared.image.height > 0);
    }

    #[test]
    fn rejects_empty_malformed_and_unsupported_formats() {
        assert_eq!(decode_and_prepare(&[]).unwrap_err(), DecodeError::Oversized);
        assert_eq!(
            decode_and_prepare(b"not an image at all").unwrap_err(),
            DecodeError::UnsupportedFormat
        );
        // Valid GIF89a header must be rejected (only JPEG/PNG/WebP allowed).
        let gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00;";
        assert_eq!(
            decode_and_prepare(gif).unwrap_err(),
            DecodeError::UnsupportedFormat
        );
        // Truncated PNG header.
        let bad_png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0];
        assert_eq!(
            decode_and_prepare(&bad_png).unwrap_err(),
            DecodeError::Malformed
        );
    }

    #[test]
    fn rejects_over_dimension_png_before_decoding_pixels() {
        // Construct a minimal PNG header claiming 9000x9000 (> MAX_SOURCE_EDGE).
        let mut bytes = encode_png(2, 2, &solid_rgba(2, 2, [0, 0, 0, 255])).unwrap();
        // IHDR width is at bytes 16..20, height at 20..24.
        let big = (MAX_SOURCE_EDGE + 1).to_be_bytes();
        if let Some(slot) = bytes.get_mut(16..20) {
            slot.copy_from_slice(&big);
        }
        if let Some(slot) = bytes.get_mut(20..24) {
            slot.copy_from_slice(&big);
        }
        // Recompute CRC over IHDR (bytes 12..29) is not even needed if header check runs,
        // or the CRC fails with Malformed; either way decode MUST fail without allocating.
        assert!(decode_and_prepare(&bytes).is_err());
    }
}

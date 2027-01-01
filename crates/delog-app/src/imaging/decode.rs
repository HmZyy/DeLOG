use std::io::Cursor;

use delog_core::images::FrameFormat;
use delog_parsers::mcap::FrameError;
use image::{ImageError, ImageFormat, ImageReader};

const MAX_PIXELS: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub fn decode(data: &[u8], format: &FrameFormat, max_side: u32) -> Result<Picture, FrameError> {
    match format {
        FrameFormat::Raw {
            width,
            height,
            step,
            encoding,
        } => decode_raw(data, (*width, *height), *step, encoding, max_side),
        FrameFormat::Compressed => decode_compressed(data, max_side),
    }
}

fn check_size(width: u32, height: u32, max_side: u32) -> Result<(), FrameError> {
    if width == 0 || height == 0 {
        return Err(FrameError::Damaged("it has no pixels".into()));
    }
    if width.max(height) > max_side || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(FrameError::TooLarge(format!("{width}x{height}")));
    }
    Ok(())
}

fn decode_raw(
    data: &[u8],
    (width, height): (u32, u32),
    step: u32,
    encoding: &str,
    max_side: u32,
) -> Result<Picture, FrameError> {
    let pixel = match encoding {
        "mono8" | "8UC1" => 1,
        "mono16" | "16UC1" => 2,
        "rgb8" | "bgr8" | "8UC3" => 3,
        "rgba8" | "bgra8" => 4,
        other => return Err(FrameError::Unsupported(other.to_owned())),
    };
    check_size(width, height, max_side)?;
    let row = width as usize * pixel;
    let step = if step == 0 { row } else { step as usize };
    let needed = step
        .checked_mul(height as usize - 1)
        .and_then(|rows| rows.checked_add(row));
    if step < row || needed.is_none_or(|needed| needed > data.len()) {
        return Err(FrameError::Damaged(
            "its size does not match its data".into(),
        ));
    }
    let rows = || (0..height as usize).map(|y| &data[y * step..][..row]);
    let pixels = || rows().flat_map(|row| row.chunks_exact(pixel));
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    match encoding {
        "mono8" | "8UC1" => {
            for &[v] in pixels().filter_map(|p| p.first_chunk()) {
                rgba.extend([v, v, v, 255]);
            }
        }
        "mono16" | "16UC1" => {
            let values = || {
                pixels()
                    .filter_map(|p| p.first_chunk())
                    .map(|p| u32::from(u16::from_le_bytes(*p)))
            };
            let low = values().min().unwrap_or(0);
            let span = (values().max().unwrap_or(0) - low).max(1);
            for value in values() {
                let v = ((value - low) * 255 / span) as u8;
                rgba.extend([v, v, v, 255]);
            }
        }
        "rgb8" => {
            for &[r, g, b] in pixels().filter_map(|p| p.first_chunk()) {
                rgba.extend([r, g, b, 255]);
            }
        }
        "bgr8" | "8UC3" => {
            for &[b, g, r] in pixels().filter_map(|p| p.first_chunk()) {
                rgba.extend([r, g, b, 255]);
            }
        }
        "bgra8" => {
            for &[b, g, r, a] in pixels().filter_map(|p| p.first_chunk()) {
                rgba.extend([r, g, b, a]);
            }
        }
        _ => rows().for_each(|row| rgba.extend_from_slice(row)),
    }
    Ok(Picture {
        width,
        height,
        rgba,
    })
}

fn decode_compressed(data: &[u8], max_side: u32) -> Result<Picture, FrameError> {
    let damaged = |error: ImageError| FrameError::Damaged(error.to_string());
    if data.is_empty() {
        return Err(FrameError::Damaged("it has no data".into()));
    }
    let format = match image::guess_format(data) {
        Ok(format @ (ImageFormat::Png | ImageFormat::Jpeg)) => format,
        Ok(other) => return Err(FrameError::Unsupported(other.to_mime_type().to_owned())),
        Err(_) => return Err(FrameError::Unsupported("not a PNG or JPEG picture".into())),
    };
    let (width, height) = ImageReader::with_format(Cursor::new(data), format)
        .into_dimensions()
        .map_err(damaged)?;
    check_size(width, height, max_side)?;
    let picture = ImageReader::with_format(Cursor::new(data), format)
        .decode()
        .map_err(damaged)?
        .into_rgba8();
    Ok(Picture {
        width: picture.width(),
        height: picture.height(),
        rgba: picture.into_raw(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIDE: u32 = 8192;

    fn raw(width: u32, height: u32, step: u32, encoding: &str) -> FrameFormat {
        FrameFormat::Raw {
            width,
            height,
            step,
            encoding: encoding.into(),
        }
    }

    fn rgba(data: &[u8], width: u32, height: u32, step: u32, encoding: &str) -> Vec<u8> {
        let picture = decode(data, &raw(width, height, step, encoding), SIDE).expect(encoding);
        assert_eq!((picture.width, picture.height), (width, height));
        picture.rgba
    }

    fn greys(values: &[u8]) -> Vec<u8> {
        values.iter().flat_map(|&v| [v, v, v, 255]).collect()
    }

    fn encoded(format: image::ImageFormat, width: u32, height: u32) -> (image::RgbImage, Vec<u8>) {
        let source = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x * 7) as u8, (y * 5) as u8, 90])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        source.write_to(&mut out, format).unwrap();
        (source, out.into_inner())
    }

    #[test]
    fn every_raw_encoding_becomes_rgba() {
        for name in ["mono8", "8UC1"] {
            assert_eq!(
                rgba(&[0, 1, 128, 255], 2, 2, 2, name),
                greys(&[0, 1, 128, 255])
            );
        }
        let wide: Vec<u8> = [100u16, 200, 300, 1100]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        for name in ["mono16", "16UC1"] {
            assert_eq!(rgba(&wide, 2, 2, 4, name), greys(&[0, 25, 51, 255]));
            assert_eq!(rgba(&[9; 8], 2, 2, 4, name), greys(&[0; 4]));
        }
        let three: Vec<u8> = (1..=12).collect();
        let rgb = [1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255];
        let bgr = [3, 2, 1, 255, 6, 5, 4, 255, 9, 8, 7, 255, 12, 11, 10, 255];
        assert_eq!(rgba(&three, 2, 2, 6, "rgb8"), rgb);
        assert_eq!(rgba(&three, 2, 2, 6, "bgr8"), bgr);
        assert_eq!(rgba(&three, 2, 2, 6, "8UC3"), bgr);
        let four: Vec<u8> = (1..=16).collect();
        assert_eq!(rgba(&four, 2, 2, 8, "rgba8"), four);
        assert_eq!(
            rgba(&four, 2, 2, 8, "bgra8"),
            [3, 2, 1, 4, 7, 6, 5, 8, 11, 10, 9, 12, 15, 14, 13, 16]
        );
    }

    #[test]
    fn padded_rows_are_not_skewed() {
        assert_eq!(
            rgba(&[1, 2, 9, 9, 3, 4, 9, 9], 2, 2, 4, "mono8"),
            greys(&[1, 2, 3, 4])
        );
        assert_eq!(
            rgba(&[1, 2, 9, 9, 3, 4], 2, 2, 4, "mono8"),
            greys(&[1, 2, 3, 4])
        );
        assert_eq!(rgba(&[1, 2, 3, 4], 2, 2, 0, "mono8"), greys(&[1, 2, 3, 4]));
    }

    #[test]
    fn inconsistent_sizes_are_reported_without_a_crash() {
        let damaged = |data: &[u8], format| {
            let error = decode(data, &format, SIDE).unwrap_err();
            assert!(matches!(error, FrameError::Damaged(_)), "{error:?}");
        };
        damaged(&[1, 2, 3], raw(2, 2, 2, "mono8"));
        damaged(&[1, 2, 3, 4], raw(2, 2, 1, "mono8"));
        damaged(&[1, 2, 3, 4], raw(2, 2, u32::MAX, "mono8"));
        damaged(&[], raw(0, 2, 2, "mono8"));
        damaged(&[], raw(2, 0, 2, "mono8"));
        damaged(&[], FrameFormat::Compressed);
        for (width, height) in [(u32::MAX, u32::MAX), (5000, 4000), (9000, 1), (1, 9000)] {
            let error = decode(&[0; 4], &raw(width, height, u32::MAX, "rgba8"), SIDE).unwrap_err();
            assert_eq!(error, FrameError::TooLarge(format!("{width}x{height}")));
        }
    }

    #[test]
    fn unknown_encodings_are_named() {
        assert_eq!(
            decode(&[0; 4], &raw(1, 1, 2, "yuv422"), SIDE),
            Err(FrameError::Unsupported("yuv422".into()))
        );
        assert!(matches!(
            decode(b"RIFF\0\0\0\0WEBPVP8 ", &FrameFormat::Compressed, SIDE),
            Err(FrameError::Unsupported(_))
        ));
        assert!(matches!(
            decode(b"\0\0\0\x01not a picture", &FrameFormat::Compressed, SIDE),
            Err(FrameError::Unsupported(_))
        ));
    }

    #[test]
    fn png_is_exact_and_jpeg_is_close() {
        let (source, png) = encoded(image::ImageFormat::Png, 32, 24);
        let picture = decode(&png, &FrameFormat::Compressed, SIDE).unwrap();
        assert_eq!((picture.width, picture.height), (32, 24));
        let expected: Vec<u8> = source
            .pixels()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect();
        assert_eq!(picture.rgba, expected);

        let (_, jpeg) = encoded(image::ImageFormat::Jpeg, 32, 24);
        let picture = decode(&jpeg, &FrameFormat::Compressed, SIDE).unwrap();
        assert_eq!((picture.width, picture.height), (32, 24));
        let worst = picture
            .rgba
            .iter()
            .zip(&expected)
            .map(|(a, b)| a.abs_diff(*b))
            .max();
        assert!(worst.unwrap() <= 8, "off by {worst:?}");
    }

    #[test]
    fn large_compressed_pictures_are_refused_from_the_header() {
        let (_, mut png) = encoded(image::ImageFormat::Png, 5000, 4000);
        png.truncate(200);
        assert_eq!(
            decode(&png, &FrameFormat::Compressed, SIDE),
            Err(FrameError::TooLarge("5000x4000".into()))
        );
        let (_, png) = encoded(image::ImageFormat::Png, 64, 2);
        assert_eq!(
            decode(&png, &FrameFormat::Compressed, 63),
            Err(FrameError::TooLarge("64x2".into()))
        );
    }

    #[test]
    fn damaged_pictures_never_panic() {
        for format in [image::ImageFormat::Png, image::ImageFormat::Jpeg] {
            let (_, good) = encoded(format, 32, 24);
            for cut in 0..good.len() {
                let _ = decode(&good[..cut], &FrameFormat::Compressed, SIDE);
            }
            for index in 0..good.len() {
                let mut bad = good.clone();
                bad[index] ^= 0xa5;
                let _ = decode(&bad, &FrameFormat::Compressed, SIDE);
            }
        }
    }
}

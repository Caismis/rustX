use super::*;
use crate::model::images::measure_png;
use image::{ExtendedColorType, ImageEncoder as _};

fn rgba_png(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_compression(png::Compression::NoCompression);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(pixels).unwrap();
    writer.finish().unwrap();
    bytes
}

#[test]
fn jpeg_exif_rotation_is_applied_once_and_only_png_is_frozen() {
    let mut bytes = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 96);
    // Little-endian TIFF IFD with one SHORT entry, Orientation = 6 (90° CW).
    encoder
        .set_exif_metadata(vec![
            0x49, 0x49, 42, 0, 8, 0, 0, 0, 1, 0, 0x12, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0,
        ])
        .unwrap();
    let mut pixels = [0; 16 * 8];
    for row in pixels.as_chunks_mut::<16>().0 {
        row[8..].fill(255);
    }
    encoder
        .encode(&pixels, 16, 8, ExtendedColorType::L8)
        .unwrap();
    let prepared = prepare_image(bytes.clone(), Some(OsStr::new("JPEG"))).unwrap();
    assert_eq!(prepared.original.as_ref(), Some(&bytes));
    assert_eq!(
        prepared.source,
        ImageMeasurement {
            width: 16,
            height: 8
        }
    );
    let view = image::load_from_memory(prepared.image.as_bytes())
        .unwrap()
        .into_luma8();
    assert_eq!(view.dimensions(), (8, 16));
    assert!(view.get_pixel(0, 0)[0] < 16 && view.get_pixel(0, 15)[0] > 239);
    let direct = FrozenImage::new(bytes.clone()).unwrap();
    assert_eq!(direct, prepared.image);
    let restored: FrozenImage =
        serde_json::from_slice(&serde_json::to_vec(&direct).unwrap()).unwrap();
    assert_eq!(restored, direct);
    assert_eq!(
        restored.measurement().unwrap(),
        ImageMeasurement {
            width: 8,
            height: 16
        }
    );
    // Restoring a source as if it were a previously validated variant must fail.
    let wrong: FrozenImage = serde_json::from_slice(&serde_json::to_vec(&bytes).unwrap()).unwrap();
    assert!(wrong.measurement().is_err());
    assert!(prepare_image(bytes.clone(), Some(OsStr::new("png"))).is_err());
    assert!(prepare_image(bytes[..bytes.len() / 2].to_vec(), None).is_err());
}

#[test]
fn oversized_rgba_png_reencodes_losslessly_when_pixels_fit() {
    let pixels = [127, 30, 210, 112].repeat(512 * 192);
    let bytes = rgba_png(512, 192, &pixels);
    assert!(bytes.len() > MAX_REQUEST_PNG_BYTES);
    let prepared = prepare_image(bytes.clone(), None).unwrap();
    assert_eq!(prepared.original, Some(bytes));
    let output = image::load_from_memory(prepared.image.as_bytes())
        .unwrap()
        .into_rgba8();
    assert_eq!(output.dimensions(), (512, 192));
    assert_eq!(output.into_raw(), pixels);
}

#[test]
fn high_entropy_png_reduces_dimensions_to_fit_the_frozen_byte_budget() {
    let mut state = 1_u32;
    let pixels: Vec<_> = (0..512 * 512)
        .flat_map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state.to_le_bytes()
        })
        .collect();
    let bytes = rgba_png(512, 512, &pixels);
    let frozen = FrozenImage::new(bytes.clone()).unwrap();
    let size = measure_png(&frozen).unwrap();
    assert!(size.width < 512 && size.width > 0);
    assert_eq!(size.height, size.width);
    assert!(frozen.len() <= MAX_REQUEST_PNG_BYTES);
    assert_eq!(FrozenImage::new(bytes).unwrap(), frozen);
}

#[test]
fn png_rows_handle_long_and_over_area_sources_without_weakening_snapshot_limits() {
    for (width, height, expected) in [(4097, 1, (2049, 1)), (2049, 2048, (1025, 1024))] {
        let mut bytes = Vec::new();
        let mut writer = png::Encoder::new(&mut bytes, width, height)
            .write_header()
            .unwrap();
        writer
            .write_image_data(&vec![42; width as usize * height as usize])
            .unwrap();
        writer.finish().unwrap();
        assert!(measure_png(&bytes).is_err());
        let view = prepare_image(bytes.clone(), None).unwrap();
        let size = view.image.measurement().unwrap();
        assert_eq!((size.width, size.height), expected);
        bytes.truncate(bytes.len() - 8);
        assert!(prepare_image(bytes, None).is_err());
    }
}

#[test]
fn webp_preserves_transparency_and_rejects_truncation_and_oversized_chunks() {
    let mut bytes = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut bytes)
        .write_image(&[20, 40, 60, 128], 1, 1, ExtendedColorType::Rgba8)
        .unwrap();
    let prepared = prepare_image(bytes.clone(), Some(OsStr::new("webp"))).unwrap();
    assert_eq!(prepared.mime_type, "image/webp");
    assert_eq!(prepared.original.as_ref(), Some(&bytes));
    assert_eq!(
        image::load_from_memory(&prepared.image)
            .unwrap()
            .into_rgba8()
            .into_raw(),
        [20, 40, 60, 128]
    );
    assert!(prepare_image(bytes[..bytes.len() - 1].to_vec(), None).is_err());
    bytes[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(prepare_image(bytes, None).is_err());
}

#[test]
fn source_limits_precede_decoding_and_animation_is_never_flattened() {
    assert!(source_size(4096, 4096).is_ok());
    assert!(source_size(4096, 4097).is_err());
    assert!(source_size(4 * MAX_EDGE, 1).is_ok());
    assert!(source_size(4 * MAX_EDGE + 1, 1).is_err());
    assert!(
        prepare_image(vec![0; MAX_IMAGE_SOURCE_BYTES + 1], None)
            .unwrap_err()
            .contains("source read budget")
    );
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
    encoder.set_animated(1, 0).unwrap();
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[0]).unwrap();
    writer.finish().unwrap();
    assert!(prepare_image(bytes, None).unwrap_err().contains("animated"));
    assert!(prepare_image(b"GIF89a".to_vec(), None).is_err());
}

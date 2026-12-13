//! Source admission is independent of the frozen provider payload. The source
//! stays with its file owner. Only a verified, orientation-correct PNG crosses
//! the request boundary, including when reading a managed source directly.
use std::ffi::OsStr;
use std::io::{Cursor, Write as _};

use image::{DynamicImage, ImageDecoder, ImageFormat, metadata::Orientation};
use jpeg_decoder::{CodingProcess, PixelFormat};

#[cfg(test)]
mod tests;

use super::{
    FrozenImage, ImageMeasurement, MAX_DECODE, MAX_DECODER_INTERNAL, MAX_EDGE, MAX_PIXELS,
    MAX_REQUEST_PNG_BYTES,
};

/// One pinned source read per conversion slot, separate from file uploads.
pub const MAX_IMAGE_SOURCE_BYTES: usize = 16 * 1024 * 1024;

/// Source and variant share one owner when the original PNG already fits.
#[derive(Debug)]
pub struct PreparedImage {
    pub original: Option<Vec<u8>>,
    pub mime_type: &'static str,
    pub source: ImageMeasurement,
    pub image: FrozenImage,
}

struct Raster {
    source: ImageMeasurement,
    pixels: DynamicImage,
    orientation: Orientation,
}

/// Prepare a static image off the async reactor. An extension, when present,
/// must agree with the signature. It never selects the decoder by itself.
/// # Errors
/// Returns an error before publication on corrupt, unsupported or oversized input.
pub fn prepare_image(bytes: Vec<u8>, extension: Option<&OsStr>) -> Result<PreparedImage, String> {
    if bytes.len() > MAX_IMAGE_SOURCE_BYTES {
        return Err("image exceeds the source read budget".into());
    }
    let format = image::guess_format(&bytes).map_err(|_| "unknown image format")?;
    if extension.is_some_and(|ext| ImageFormat::from_extension(ext) != Some(format)) {
        return Err("image extension does not match its content".into());
    }
    let mime_type = format.to_mime_type();
    let mut raster = match format {
        ImageFormat::Jpeg => jpeg(&bytes)?,
        ImageFormat::WebP => webp(&bytes)?,
        ImageFormat::Png => {
            let Some(raster) = png_source(&bytes)? else {
                let image = FrozenImage::from_png(bytes)?;
                return Ok(PreparedImage {
                    original: None,
                    mime_type,
                    source: image.measurement()?,
                    image,
                });
            };
            raster
        }
        ImageFormat::Gif | ImageFormat::Bmp => {
            let mut reader = image::ImageReader::with_format(Cursor::new(&bytes), format);
            let mut limits = image::Limits::default();
            limits.max_alloc = Some(MAX_DECODE as u64);
            reader.limits(limits);
            let decoder = reader.into_decoder().map_err(|_| "invalid image header")?;
            let (width, height) = decoder.dimensions();
            let source = source_size(width, height)?;
            if decoder.total_bytes() > MAX_DECODE as u64 {
                return Err("image exceeds decoder working memory budget".into());
            }
            let pixels =
                DynamicImage::from_decoder(decoder).map_err(|_| "invalid or truncated image")?;
            Raster {
                source,
                pixels,
                orientation: Orientation::NoTransforms,
            }
        }
        _ => return Err("expected PNG, JPEG, WebP, GIF or BMP".into()),
    };
    raster.pixels.apply_orientation(raster.orientation);
    Ok(PreparedImage {
        original: Some(bytes),
        mime_type,
        source: raster.source,
        image: request_png(raster.pixels)?,
    })
}

// A half-size decode can cover four times the normalized pixel count. Limit
// the work even for highly compressible streams. Narrow panoramas can use a
// quarter-size decode. Neither case allocates a full source-sized raster.
fn source_size(width: u32, height: u32) -> Result<ImageMeasurement, String> {
    if width == 0
        || height == 0
        || width.max(height) > 4 * MAX_EDGE
        || u64::from(width) * u64::from(height) > 4 * MAX_PIXELS
    {
        return Err("image exceeds source dimension or pixel budget".into());
    }
    Ok(ImageMeasurement { width, height })
}

fn divisor(size: ImageMeasurement) -> u32 {
    let mut step = 1;
    while !(ImageMeasurement {
        width: size.width.div_ceil(step),
        height: size.height.div_ceil(step),
    })
    .fits_request()
    {
        step *= 2;
    }
    step
}

fn jpeg(bytes: &[u8]) -> Result<Raster, String> {
    let mut decoder = jpeg_decoder::Decoder::new(bytes);
    decoder.set_max_decoding_buffer_size(MAX_DECODE);
    decoder.read_info().map_err(|_| "invalid JPEG header")?;
    let info = decoder.info().ok_or("missing JPEG frame")?;
    let source = source_size(info.width.into(), info.height.into())?;
    if !matches!(info.pixel_format, PixelFormat::L8 | PixelFormat::RGB24)
        || info.coding_process == CodingProcess::Lossless
    {
        return Err("unsupported JPEG color or coding process".into());
    }
    // Progressive scans retain source-sized i16 coefficients before IDCT.
    // Account for up to three components and MCU padding before decode.
    if info.coding_process == CodingProcess::DctProgressive
        && u64::from(source.width.next_multiple_of(32))
            * u64::from(source.height.next_multiple_of(32))
            * 6
            > MAX_DECODER_INTERNAL as u64
    {
        return Err("progressive JPEG exceeds decoder working memory budget".into());
    }
    let step = u16::try_from(divisor(source)).map_err(|_| "invalid JPEG scale")?;
    let (width, height) = if step == 1 {
        (info.width, info.height)
    } else {
        decoder
            .scale(info.width.div_ceil(step), info.height.div_ceil(step))
            .map_err(|_| "invalid JPEG scale")?
    };
    let size = ImageMeasurement {
        width: width.into(),
        height: height.into(),
    };
    if !size.fits_request() {
        return Err("JPEG exceeds scaled decode budget".into());
    }
    let data = decoder.decode().map_err(|_| "invalid or truncated JPEG")?;
    let orientation = orientation(decoder.exif_data());
    let pixels = raster8(size, info.pixel_format.pixel_bytes(), data)?;
    Ok(Raster {
        source,
        pixels,
        orientation,
    })
}

fn orientation(exif: Option<&[u8]>) -> Orientation {
    exif.and_then(Orientation::from_exif_chunk)
        .unwrap_or(Orientation::NoTransforms)
}

fn raster8(size: ImageMeasurement, channels: usize, data: Vec<u8>) -> Result<DynamicImage, String> {
    let ImageMeasurement { width, height } = size;
    match channels {
        1 => image::GrayImage::from_raw(width, height, data).map(DynamicImage::ImageLuma8),
        2 => image::GrayAlphaImage::from_raw(width, height, data).map(DynamicImage::ImageLumaA8),
        3 => image::RgbImage::from_raw(width, height, data).map(DynamicImage::ImageRgb8),
        4 => image::RgbaImage::from_raw(width, height, data).map(DynamicImage::ImageRgba8),
        _ => None,
    }
    .ok_or_else(|| "invalid decoded image layout".into())
}

// None requests byte-exact validation by the frozen PNG owner. For larger
// inputs only the normalized raster and a scanline need to be resident.
fn png_source(bytes: &[u8]) -> Result<Option<Raster>, String> {
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes),
        png::Limits {
            bytes: MAX_DECODER_INTERNAL,
        },
    );
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let header = decoder
        .read_header_info()
        .map_err(|_| "invalid PNG header")?;
    let source = source_size(header.width, header.height)?;
    let mut reader = decoder.read_info().map_err(|_| "invalid PNG metadata")?;
    let info = reader.info();
    if info.animation_control.is_some() {
        return Err("animated PNG is unsupported".into());
    }
    let step = divisor(source);
    if step == 1
        && bytes.len() <= MAX_REQUEST_PNG_BYTES
        && info.exif_metadata.is_none()
        && info.raw_bytes() - source.height as usize <= MAX_DECODE
    {
        return Ok(None);
    }
    let size = ImageMeasurement {
        width: source.width.div_ceil(step),
        height: source.height.div_ceil(step),
    };
    let channels = reader.output_color_type().0.samples();
    let len = size.width as usize * size.height as usize * channels;
    if len > MAX_DECODE || (step > 1 && info.interlaced) {
        return Err("PNG exceeds bounded frame decode budget".into());
    }
    let mut data = if step == 1 {
        vec![0; len]
    } else {
        Vec::with_capacity(len)
    };
    if step == 1 {
        reader
            .next_frame(&mut data)
            .map_err(|_| "invalid or truncated PNG frame")?;
    } else {
        for y in 0..source.height {
            let row = reader
                .next_row()
                .map_err(|_| "invalid PNG row")?
                .ok_or("missing PNG row")?;
            if y.is_multiple_of(step) {
                for sample in row.data().chunks_exact(channels).step_by(step as usize) {
                    data.extend_from_slice(sample);
                }
            }
        }
    }
    reader
        .finish()
        .map_err(|_| "invalid or truncated PNG end")?;
    let orientation = orientation(reader.info().exif_metadata.as_deref());
    Ok(Some(Raster {
        source,
        pixels: raster8(size, channels, data)?,
        orientation,
    }))
}

fn webp(bytes: &[u8]) -> Result<Raster, String> {
    check_webp_chunks(bytes)?;
    let mut decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))
        .map_err(|_| "invalid WebP header")?;
    if decoder.has_animation() {
        return Err("animated WebP is unsupported".into());
    }
    let (width, height) = decoder.dimensions();
    let source = source_size(width, height)?;
    if !source.fits_request() || decoder.total_bytes() > MAX_DECODE as u64 {
        return Err("WebP exceeds bounded frame decode budget".into());
    }
    let orientation = decoder.orientation().map_err(|_| "invalid WebP metadata")?;
    let pixels = DynamicImage::from_decoder(decoder).map_err(|_| "invalid or truncated WebP")?;
    Ok(Raster {
        source,
        pixels,
        orientation,
    })
}

// Extended WebP can declare a small canvas around a larger VP8 frame. The
// decoder checks that mismatch only after allocating the inner frame. Check
// its dimensions and the declared metadata lengths before entering the codec.
fn check_webp_chunks(bytes: &[u8]) -> Result<(), String> {
    let Some((header, mut chunks)) = bytes.split_first_chunk::<12>() else {
        return Err("truncated WebP".into());
    };
    if u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize != bytes.len() - 8 {
        return Err("invalid WebP container length".into());
    }
    while !chunks.is_empty() {
        let (header, data) = chunks
            .split_first_chunk::<8>()
            .ok_or("truncated WebP chunk")?;
        let len = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
        let payload = data.get(..len).ok_or("truncated WebP payload")?;
        match &header[..4] {
            b"ANIM" | b"ANMF" => return Err("animated WebP is unsupported".into()),
            b"VP8L" => {
                let frame = payload.first_chunk::<5>().ok_or("truncated VP8L header")?;
                let bits = u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]);
                let width = (bits & 0x3fff) + 1;
                let height = ((bits >> 14) & 0x3fff) + 1;
                if !source_size(width, height)?.fits_request() {
                    return Err("VP8L exceeds bounded frame decode budget".into());
                }
            }
            b"VP8 " => {
                let frame = payload.first_chunk::<10>().ok_or("truncated VP8 header")?;
                let width = u16::from_le_bytes([frame[6], frame[7]]) & 0x3fff;
                let height = u16::from_le_bytes([frame[8], frame[9]]) & 0x3fff;
                if !source_size(width.into(), height.into())?.fits_request() {
                    return Err("VP8 exceeds bounded frame decode budget".into());
                }
            }
            _ => {}
        }
        chunks = data
            .get(len.next_multiple_of(2)..)
            .ok_or("missing WebP padding")?;
    }
    Ok(())
}

// Each iteration strictly reduces the raster. PNG preserves screenshot alpha
// and text without a lossy round trip. Only the final encoding is frozen.
fn request_png(mut pixels: DynamicImage) -> Result<FrozenImage, String> {
    let mut bytes = vec![0; MAX_REQUEST_PNG_BYTES];
    loop {
        let mut output = bytes.as_mut_slice();
        let mut encoder = png::Encoder::new(&mut output, pixels.width(), pixels.height());
        encoder.set_color(match pixels.color() {
            image::ColorType::L8 => png::ColorType::Grayscale,
            image::ColorType::La8 => png::ColorType::GrayscaleAlpha,
            image::ColorType::Rgb8 => png::ColorType::Rgb,
            image::ColorType::Rgba8 => png::ColorType::Rgba,
            _ => return Err("unsupported normalized color type".into()),
        });
        encoder.set_compression(png::Compression::Fast);
        // Stop at the carrier boundary instead of staging an oversized PNG.
        let result = (|| -> Result<(), png::EncodingError> {
            let mut writer = encoder.write_header()?;
            let mut stream = writer.stream_writer()?;
            stream.write_all(pixels.as_bytes())?;
            stream.finish()?;
            writer.finish()
        })();
        if result.is_ok() {
            let len = MAX_REQUEST_PNG_BYTES - output.len();
            bytes.truncate(len);
            bytes.shrink_to_fit();
            return FrozenImage::from_png(bytes);
        }
        if !output.is_empty() {
            return Err("cannot encode request PNG".into());
        }
        let width = pixels.width();
        let height = pixels.height();
        if width == 1 && height == 1 {
            return Err("cannot fit request PNG".into());
        }
        pixels = pixels.thumbnail((width * 3 / 4).max(1), (height * 3 / 4).max(1));
    }
}

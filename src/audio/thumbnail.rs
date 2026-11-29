use image::{
    DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, codecs::jpeg::JpegEncoder,
};
use std::{io::Cursor, sync::Arc};

const EDGE: u32 = 160;
const MAX_BYTES: usize = 128 * 1024;
pub(super) type Image = (&'static str, Arc<[u8]>);

pub(super) fn generate(mime: &'static str, data: &Arc<[u8]>) -> Option<Image> {
    let format = ImageFormat::from_mime_type(mime)?;
    let mut reader = ImageReader::with_format(Cursor::new(data.as_ref()), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if width.max(height) <= EDGE && data.len() <= MAX_BYTES {
        return Some((mime, Arc::clone(data)));
    }
    let orientation = decoder.orientation().ok();
    let original = DynamicImage::from_decoder(decoder).ok()?;
    let mut thumbnail = original.thumbnail(EDGE, EDGE);
    if let Some(orientation) = orientation {
        thumbnail.apply_orientation(orientation);
    }
    let mut encoded = Vec::new();
    let mime = if thumbnail.color().has_alpha() {
        thumbnail
            .write_to(&mut Cursor::new(&mut encoded), ImageFormat::Png)
            .ok()?;
        "image/png"
    } else {
        JpegEncoder::new_with_quality(&mut encoded, 86)
            .encode_image(&thumbnail.to_rgb8())
            .ok()?;
        "image/jpeg"
    };
    (encoded.len() <= MAX_BYTES).then(|| (mime, Arc::from(encoded)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduces_and_caches_embedded_artwork() -> anyhow::Result<()> {
        use lofty::{
            config::WriteOptions,
            picture::Picture,
            tag::{Tag, TagExt, TagType},
        };

        let directory = tempfile::tempdir()?;
        let path = directory.path().join("Artwork.wav");
        crate::audio::write_demo(&path, 118, 43, 0)?;
        let mut original = Vec::new();
        DynamicImage::new_rgb8(1280, 640)
            .write_to(&mut Cursor::new(&mut original), ImageFormat::Png)?;
        let mut tag = Tag::new(TagType::Id3v2);
        tag.push_picture(Picture::from_reader(&mut Cursor::new(original))?);
        tag.save_to_path(&path, WriteOptions::default())?;

        let (mime, thumbnail) = crate::audio::cover_thumbnail(&path).unwrap();
        assert_eq!(mime, "image/jpeg");
        let image = image::load_from_memory(&thumbnail)?;
        assert_eq!((image.width(), image.height()), (EDGE, EDGE / 2));
        let (_, cached) = crate::audio::cover_thumbnail(&path).unwrap();
        assert!(Arc::ptr_eq(&thumbnail, &cached));
        Ok(())
    }
}

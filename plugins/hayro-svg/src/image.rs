use crate::Id;
use crate::SvgRenderer;
use crate::mask::{ImageLuminanceMask, MaskKind};
use base64::Engine;
use hayro_interpret::{
    BlendMode, Device, DrawMode, DrawProps, FillRule, ImageData, LumaData, Paint,
};
use hayro_interpret::RasterImage;
use hayro_interpret::hayro_syntax::object::{Array, Name, Stream};
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{DynamicImage, ImageBuffer};
use kurbo::{Affine, Rect, Shape};
use std::sync::Arc;

impl<'a> SvgRenderer<'a> {
    pub(crate) fn draw_rgba_image(
        &mut self,
        image_data: ImageData,
        transform: Affine,
        alpha: Option<LumaData>,
    ) {
        let (rgb_data, width, height, interpolate) = match image_data {
            ImageData::Rgb(rgb) => {
                let w = rgb.width;
                let h = rgb.height;
                let i = rgb.interpolate;
                (rgb.data, w, h, i)
            }
            ImageData::Luma(luma) if alpha.is_none() => {
                let interpolate = luma.interpolate;
                let image = DynamicImage::ImageLuma8(
                    ImageBuffer::from_raw(luma.width, luma.height, luma.data).unwrap(),
                );

                self.write_image(&image, interpolate, None, transform);
                return;
            }
            ImageData::Luma(luma) => {
                let w = luma.width;
                let h = luma.height;
                let i = luma.interpolate;
                let rgb = luma
                    .data
                    .iter()
                    .flat_map(|g| [*g, *g, *g])
                    .collect::<Vec<_>>();
                (rgb, w, h, i)
            }
        };

        if let Some(alpha) = alpha {
            if alpha.interpolate == interpolate && alpha.width == width && alpha.height == height {
                let interleaved = rgb_data
                    .chunks(3)
                    .zip(alpha.data)
                    .flat_map(|(rgb, a)| [rgb[0], rgb[1], rgb[2], a])
                    .collect::<Vec<u8>>();

                let image = DynamicImage::ImageRgba8(
                    ImageBuffer::from_raw(width, height, interleaved).unwrap(),
                );

                self.write_image(&image, interpolate, None, transform);
            } else {
                let image = DynamicImage::ImageRgb8(
                    ImageBuffer::from_raw(width, height, rgb_data.clone()).unwrap(),
                );

                let alpha = {
                    let image = DynamicImage::ImageLuma8(
                        ImageBuffer::from_raw(alpha.width, alpha.height, alpha.data).unwrap(),
                    );

                    let transform = transform
                        * Affine::scale_non_uniform(
                            width as f64 / alpha.width as f64,
                            height as f64 / alpha.height as f64,
                        );

                    ImageLuminanceMask {
                        image,
                        transform,
                        interpolate: alpha.interpolate,
                    }
                };

                self.push_transparency_group_inner(
                    1.0,
                    Some(MaskKind::Image(Arc::new(alpha))),
                    BlendMode::Normal,
                );
                self.write_image(&image, interpolate, None, transform);
                self.pop_transparency_group();
            }
        } else {
            let image = DynamicImage::ImageRgb8(
                ImageBuffer::from_raw(width, height, rgb_data.clone()).unwrap(),
            );

            self.write_image(&image, interpolate, None, transform);
        };
    }

    /// Write a JPEG image as it is. `false`: it needs more than a reader of JPEG files would do.
    pub(crate) fn draw_jpeg(&mut self, raster: &RasterImage<'_>, transform: Affine) -> bool {
        let stream = raster.stream();
        let dict = stream.dict();
        let data = stream.raw_data();
        // With one filter alone and a JPEG header, that filter is the one for JPEG.
        if stream.filters().len() != 1 || !data.starts_with(&[0xFF, 0xD8, 0xFF]) {
            return false;
        }
        let special: [&[u8]; 5] = [b"SMask", b"Mask", b"Decode", b"DecodeParms", b"DP"];
        if special.iter().any(|k| dict.contains_key(*k)) {
            return false;
        }
        let colors = if let Some(name) = dict.get::<Name<'_>>(b"ColorSpace") {
            match name.as_ref() {
                b"DeviceRGB" => 3,
                b"DeviceGray" => 1,
                _ => return false,
            }
        } else if let Some(array) = dict.get::<Array<'_>>(b"ColorSpace") {
            let mut items = array.flex_iter();
            let kind = items.next::<Name<'_>>();
            let profile = items.next::<Stream<'_>>();
            match (kind.as_deref(), profile) {
                (Some(b"ICCBased"), Some(p)) => p.dict().get::<u8>(b"N").unwrap_or(0),
                (Some(b"CalRGB"), _) => 3,
                (Some(b"CalGray"), _) => 1,
                _ => return false,
            }
        } else {
            return false;
        };
        if !matches!(colors, 1 | 3) || jpeg_components(&data) != Some(colors) {
            return false;
        }
        let mut url = "data:image/jpeg;base64,".to_string();
        base64::engine::general_purpose::STANDARD.encode_string(&data, &mut url);
        let interpolate = dict.get::<bool>(b"Interpolate").unwrap_or(false);
        let size = (raster.width(), raster.height());
        self.write_encoded(&url, size, interpolate, None, transform);
        true
    }

    pub(crate) fn draw_stencil_image(
        &mut self,
        stencil: LumaData,
        transform: Affine,
        paint: &Paint<'a>,
    ) {
        let interpolate = stencil.interpolate;

        match &paint {
            Paint::Color(c) => {
                let color = c.to_rgba().to_rgba8();
                let image = stencil
                    .data
                    .iter()
                    .flat_map(|d| if *d == 255 { color } else { [0, 0, 0, 0] })
                    .collect::<Vec<u8>>();

                let image = DynamicImage::ImageRgba8(
                    ImageBuffer::from_raw(stencil.width, stencil.height, image).unwrap(),
                );

                self.write_image(&image, interpolate, None, transform);
            }
            Paint::Pattern(_) => {
                let mask = {
                    let image = DynamicImage::ImageLuma8(
                        ImageBuffer::from_raw(stencil.width, stencil.height, stencil.data).unwrap(),
                    );

                    ImageLuminanceMask {
                        image,
                        transform,
                        interpolate,
                    }
                };

                self.push_transparency_group_inner(
                    1.0,
                    Some(MaskKind::Image(Arc::new(mask))),
                    BlendMode::Normal,
                );
                self.draw_path(
                    &Rect::new(0.0, 0.0, stencil.width as f64, stencil.height as f64).to_path(0.1),
                    DrawProps {
                        transform,
                        paint: paint.clone(),
                        soft_mask: None,
                        blend_mode: BlendMode::Normal,
                    },
                    &DrawMode::Fill(FillRule::NonZero),
                );
                self.pop_transparency_group();
            }
        };
    }

    pub(crate) fn write_image(
        &mut self,
        image: &DynamicImage,
        interpolate: bool,
        id: Option<Id>,
        transform: Affine,
    ) {
        self.write_encoded(
            &to_base64(image),
            (image.width(), image.height()),
            interpolate,
            id,
            transform,
        );
    }

    /// Write an image that is already a data URL.
    fn write_encoded(
        &mut self,
        base64: &str,
        (width, height): (u32, u32),
        interpolate: bool,
        id: Option<Id>,
        transform: Affine,
    ) {
        let scaling = if interpolate { "smooth" } else { "pixelated" };

        self.xml.start_element("image");
        if let Some(id) = id {
            self.xml.write_attribute("id", &id);
        }
        self.write_transform(transform);
        self.xml.write_attribute("xlink:href", base64);
        self.xml.write_attribute("width", &width);
        self.xml.write_attribute("height", &height);
        self.xml.write_attribute("preserveAspectRatio", "none");
        self.xml
            .write_attribute("style", &format_args!("image-rendering: {scaling}"));
        self.xml.end_element();
    }
}

/// The number of colour components in the header of a baseline or progressive JPEG file.
fn jpeg_components(data: &[u8]) -> Option<u8> {
    let mut at = 2;
    loop {
        match (data.get(at)?, data.get(at + 1)?) {
            (0xFF, 0xFF) => at += 1,
            (0xFF, 0xC0..=0xC2) => return data.get(at + 9).copied(),
            (0xFF, 0xDA | 0xD9) => return None,
            (0xFF, _) => at += 2 + u16::from_be_bytes([*data.get(at + 2)?, *data.get(at + 3)?]) as usize,
            _ => return None,
        }
    }
}

pub(crate) fn to_base64(image: &DynamicImage) -> String {
    let mut png_buffer = Vec::new();
    let encoder = PngEncoder::new_with_quality(
        &mut png_buffer,
        CompressionType::Uncompressed,
        FilterType::NoFilter,
    );
    image.write_with_encoder(encoder).unwrap();

    let mut url = "data:image/png;base64,".to_string();
    base64::engine::general_purpose::STANDARD.encode_string(png_buffer, &mut url);

    url
}

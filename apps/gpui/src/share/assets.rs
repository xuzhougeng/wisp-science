//! Prepared resource lookup. Export never resolves a path or URL on its own.
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{collections::HashMap, io::Cursor, sync::Arc};
use wisp_dto::{native_conversations::PreparedShare, notebook_preview::ATTACHMENT_URI_PREFIX};

#[derive(Clone)]
pub(super) struct Raster {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

impl Raster {
    /// Bilinear sampling in premultiplied alpha avoids dark/coloured fringes
    /// around transparent figures when fitting them to a narrower export.
    pub fn sample(&self, x: usize, y: usize, width: usize, height: usize) -> [u8; 4] {
        let sx = ((x as f32 + 0.5) * self.width as f32 / width as f32 - 0.5)
            .clamp(0., (self.width - 1) as f32);
        let sy = ((y as f32 + 0.5) * self.height as f32 / height as f32 - 0.5)
            .clamp(0., (self.height - 1) as f32);
        let (x0, y0) = (sx.floor() as usize, sy.floor() as usize);
        let (fx, fy) = (sx.fract(), sy.fract());
        let mut value = [0.; 4];
        for (xx, yy, weight) in [
            (x0, y0, (1. - fx) * (1. - fy)),
            ((x0 + 1).min(self.width - 1), y0, fx * (1. - fy)),
            (x0, (y0 + 1).min(self.height - 1), (1. - fx) * fy),
            (
                (x0 + 1).min(self.width - 1),
                (y0 + 1).min(self.height - 1),
                fx * fy,
            ),
        ] {
            let p = &self.rgba[(yy * self.width + xx) * 4..][..4];
            let alpha = p[3] as f32 * weight;
            for channel in 0..3 {
                value[channel] += p[channel] as f32 * alpha;
            }
            value[3] += alpha;
        }
        if value[3] <= 0. {
            return [0; 4];
        }
        [
            (value[0] / value[3]).round() as u8,
            (value[1] / value[3]).round() as u8,
            (value[2] / value[3]).round() as u8,
            value[3].round() as u8,
        ]
    }
}

pub(super) fn decode(png: &[u8]) -> Result<Raster, String> {
    if png.len() > super::LIMIT {
        return Err("Prepared image exceeds the byte limit".into());
    }
    let mut decoder = png::Decoder::new(Cursor::new(png));
    decoder.set_limits(png::Limits {
        bytes: 64 * 1024 * 1024,
    });
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let info = reader.info();
    let (width, height) = (info.width as usize, info.height as usize);
    if width == 0
        || height == 0
        || width > 16_384
        || height > 16_384
        || width * height > 16 * 1024 * 1024
        || info.color_type != png::ColorType::Rgba
        || info.bit_depth != png::BitDepth::Eight
    {
        return Err("Invalid prepared share image".into());
    }
    let mut rgba = vec![0; width * height * 4];
    let frame = reader.next_frame(&mut rgba).map_err(|e| e.to_string())?;
    if frame.width as usize != width
        || frame.height as usize != height
        || frame.buffer_size() != rgba.len()
    {
        return Err("Invalid prepared share image frame".into());
    }
    Ok(Raster {
        width,
        height,
        rgba,
    })
}

pub(super) fn rasters(share: &PreparedShare) -> Result<HashMap<String, Arc<Raster>>, String> {
    if share.images.len() + share.animations.len() > 64 {
        return Err("Too many shared images".into());
    }
    let mut result = HashMap::new();
    let mut pixels = 0;
    for (uri, png) in share
        .images
        .iter()
        .map(|a| (a.uri.as_str(), a.png.as_slice()))
        .chain(share.animations.iter().map(|a| {
            (
                a.uri.as_str(),
                a.image
                    .frames
                    .first()
                    .map(|f| f.png.as_slice())
                    .unwrap_or_default(),
            )
        }))
    {
        if !uri.starts_with(ATTACHMENT_URI_PREFIX) || result.contains_key(uri) {
            return Err("Invalid shared image reference".into());
        }
        let raster = decode(png)?;
        pixels += raster.width * raster.height;
        if pixels > 16 * 1024 * 1024 {
            return Err("Shared images exceed the pixel limit".into());
        }
        result.insert(uri.to_owned(), Arc::new(raster));
    }
    Ok(result)
}

pub(super) struct HtmlImages<'a> {
    share: &'a PreparedShare,
    cache: HashMap<String, String>,
    bytes: usize,
}
impl<'a> HtmlImages<'a> {
    pub fn new(share: &'a PreparedShare) -> Self {
        Self {
            share,
            cache: HashMap::new(),
            bytes: 0,
        }
    }
    pub fn resolve(&mut self, uri: &str) -> anyhow::Result<Option<String>> {
        if !uri.starts_with(ATTACHMENT_URI_PREFIX) {
            return Ok(None);
        }
        if let Some(cached) = self.cache.get(uri) {
            return Ok(Some(cached.clone()));
        }
        let data = if let Some(image) = self.share.images.iter().find(|a| a.uri == uri) {
            decode(&image.png).map_err(anyhow::Error::msg)?;
            format!("data:image/png;base64,{}", STANDARD.encode(&image.png))
        } else if let Some(image) = self.share.animations.iter().find(|a| a.uri == uri) {
            format!(
                "data:image/gif;base64,{}",
                STANDARD.encode(wisp_app::notebook::encode_share_gif(&image.image)?)
            )
        } else {
            return Ok(None);
        };
        self.bytes = self.bytes.saturating_add(data.len());
        anyhow::ensure!(
            self.bytes <= super::LIMIT,
            "Shared images exceed the output limit"
        );
        self.cache.insert(uri.to_owned(), data.clone());
        Ok(Some(data))
    }
}

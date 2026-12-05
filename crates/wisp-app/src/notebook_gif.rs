//! Bounded GIF decoding and playback metadata for native notebook previews.
use anyhow::{bail, ensure, Context, Result};
use image::{codecs::gif::GifDecoder, AnimationDecoder, ImageDecoder, ImageFormat};
use std::io::Cursor;
use wisp_dto::notebook_preview::{Animation, AnimationFrame};

pub(crate) const MAX_FRAMES: usize = 256;

/// Re-encode prepared, composited native frames for a standalone shared page.
/// GIF timing has 10 ms precision, matching the original decoder's input.
pub fn encode_share_gif(animation: &Animation) -> Result<Vec<u8>> {
    use image::{
        codecs::gif::{GifEncoder, Repeat},
        Delay, Frame, ImageReader,
    };
    use std::io::Write;
    const LIMIT: usize = 16 * 1024 * 1024;
    let pixels = u64::from(animation.width) * u64::from(animation.height);
    ensure!(
        animation.width > 0
            && animation.height > 0
            && animation.width <= 16_384
            && animation.height <= 16_384,
        "Invalid shared GIF dimensions"
    );
    ensure!(
        !animation.frames.is_empty()
            && animation.frames.len() <= MAX_FRAMES
            && pixels * animation.frames.len() as u64 <= LIMIT as u64,
        "Shared GIF exceeds the frame budget"
    );
    struct Output(Vec<u8>);
    impl Write for Output {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.0.len().saturating_add(bytes.len()) > LIMIT {
                return Err(std::io::Error::other("Shared GIF exceeds the output limit"));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut output = Output(Vec::new());
    {
        let mut encoder = GifEncoder::new_with_speed(&mut output, 10);
        match animation.total_plays {
            None => encoder.set_repeat(Repeat::Infinite)?,
            Some(1) => {}
            Some(plays @ 2..=65_536) => encoder.set_repeat(Repeat::Finite((plays - 1) as u16))?,
            _ => anyhow::bail!("Invalid shared GIF repeat count"),
        }
        for frame in &animation.frames {
            ensure!(
                frame.png.len() <= LIMIT && frame.delay_millis <= 655_350,
                "Shared GIF frame exceeds the limit"
            );
            let reader = || ImageReader::with_format(Cursor::new(&frame.png), ImageFormat::Png);
            ensure!(
                reader().into_dimensions()? == (animation.width, animation.height),
                "Shared GIF frame dimensions differ"
            );
            let rgba = reader().decode()?.into_rgba8();
            encoder.encode_frame(Frame::from_parts(
                rgba,
                0,
                0,
                Delay::from_numer_denom_ms(frame.delay_millis, 1),
            ))?;
        }
    }
    Ok(output.0)
}

struct Blocks<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl<'a> Blocks<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let end = self
            .at
            .checked_add(count)
            .context("Invalid GIF block size")?;
        let bytes = self
            .bytes
            .get(self.at..end)
            .context("Incomplete GIF block")?;
        self.at = end;
        Ok(bytes)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn sub_block(&mut self) -> Result<&'a [u8]> {
        let size = self.byte()? as usize;
        self.take(size)
    }
    fn skip_blocks(&mut self) -> Result<()> {
        while !self.sub_block()?.is_empty() {}
        Ok(())
    }
    fn palette(&mut self, flags: u8) -> Result<()> {
        if flags & 0x80 != 0 {
            self.take(3 * (2_usize << (flags & 7)))?;
        }
        Ok(())
    }
}

fn word(bytes: &[u8]) -> u32 {
    u16::from_le_bytes([bytes[0], bytes[1]]) as u32
}

/// Scan framed blocks, never search compressed pixel bytes for extension names.
/// The scan bounds every canvas before the image decoder allocates pixels.
fn metadata(
    bytes: &[u8],
    remaining_pixels: u64,
    max_edge: u32,
) -> Result<(u32, u32, usize, Option<u32>)> {
    let mut input = Blocks { bytes, at: 0 };
    ensure!(
        matches!(input.take(6)?, b"GIF87a" | b"GIF89a"),
        "Invalid GIF header"
    );
    let screen = input.take(7)?;
    let (width, height) = (word(&screen[..2]), word(&screen[2..4]));
    ensure!(
        width > 0 && height > 0 && width <= max_edge && height <= max_edge,
        "GIF dimensions exceed the preview limit"
    );
    let pixels = u64::from(width) * u64::from(height);
    ensure!(
        pixels <= remaining_pixels,
        "GIF exceeds the notebook pixel budget"
    );
    input.palette(screen[4])?;
    let mut count = 0;
    let mut total_plays = Some(1);
    loop {
        match input.byte()? {
            0x3b => break,
            0x2c => {
                let frame = input.take(9)?;
                let (left, top, w, h) = (
                    word(&frame[..2]),
                    word(&frame[2..4]),
                    word(&frame[4..6]),
                    word(&frame[6..8]),
                );
                ensure!(
                    w > 0 && h > 0 && left + w <= width && top + h <= height,
                    "GIF frame exceeds its canvas"
                );
                count += 1;
                ensure!(
                    count <= MAX_FRAMES,
                    "GIF exceeds the 256-frame preview limit"
                );
                ensure!(
                    pixels * count as u64 <= remaining_pixels,
                    "GIF exceeds the notebook pixel budget"
                );
                input.palette(frame[8])?;
                input.byte()?; // LZW minimum code size; validated by the decoder.
                input.skip_blocks()?;
            }
            0x21 => {
                let label = input.byte()?;
                if label == 0xff {
                    let app = input.sub_block()?;
                    ensure!(!app.is_empty(), "Missing GIF application identifier");
                    let looping = matches!(app, b"NETSCAPE2.0" | b"ANIMEXTS1.0");
                    loop {
                        let block = input.sub_block()?;
                        if block.is_empty() {
                            break;
                        }
                        if looping && block.first() == Some(&1) {
                            ensure!(block.len() == 3, "Invalid GIF loop extension");
                            let repeats = word(&block[1..3]);
                            // Netscape counts repetitions after the first play.
                            // https://bugs.webkit.org/show_bug.cgi?id=39857
                            total_plays = if repeats == 0 {
                                None
                            } else {
                                Some(repeats + 1)
                            };
                        }
                    }
                } else {
                    input.skip_blocks()?;
                }
            }
            _ => bail!("Invalid GIF block"),
        }
    }
    ensure!(count > 0, "GIF has no frames");
    Ok((width, height, count, total_plays))
}

pub(crate) fn decode(bytes: &[u8], remaining_pixels: u64, max_edge: u32) -> Result<Animation> {
    let (width, height, count, total_plays) = metadata(bytes, remaining_pixels, max_edge)?;
    let mut decoder = GifDecoder::new(Cursor::new(bytes))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(max_edge);
    limits.max_image_height = Some(max_edge);
    limits.max_alloc = Some(128 * 1024 * 1024);
    decoder.set_limits(limits)?;
    let mut frames = Vec::with_capacity(count);
    for frame in decoder.into_frames() {
        ensure!(frames.len() < count, "Unexpected GIF frame count");
        let frame = frame?;
        ensure!(
            frame.buffer().dimensions() == (width, height),
            "Unexpected GIF frame dimensions"
        );
        let (numerator, denominator) = frame.delay().numer_denom_ms();
        let delay_millis = numerator / denominator.max(1);
        // A zero delay must not spin continuously. Other saved delays stay exact.
        let delay_millis = if delay_millis == 0 { 100 } else { delay_millis };
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(frame.into_buffer())
            .write_to(&mut png, ImageFormat::Png)?;
        frames.push(AnimationFrame {
            png: png.into_inner(),
            delay_millis,
        });
    }
    ensure!(frames.len() == count, "Incomplete GIF animation");
    Ok(Animation {
        width,
        height,
        frames,
        total_plays,
    })
}

/// Choose a composited frame from elapsed time, catching up after a slow draw.
/// The boolean asks the view to keep animating; finite playback rests on the last frame.
pub fn frame_at(delays: &[u32], total_plays: Option<u32>, elapsed_millis: u64) -> (usize, bool) {
    if delays.len() <= 1 {
        return (0, false);
    }
    let cycle: u64 = delays.iter().map(|delay| u64::from((*delay).max(1))).sum();
    if total_plays
        .is_some_and(|plays| elapsed_millis >= cycle.saturating_mul(u64::from(plays.max(1))))
    {
        return (delays.len() - 1, false);
    }
    let mut time = elapsed_millis % cycle;
    for (index, delay) in delays.iter().enumerate() {
        let delay = u64::from((*delay).max(1));
        if time < delay {
            return (index, true);
        }
        time -= delay;
    }
    (delays.len() - 1, true)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use image::{
        codecs::gif::{GifEncoder, Repeat},
        Delay, Frame, Rgba, RgbaImage,
    };

    pub(crate) fn fixture(count: usize, repeat: Option<Repeat>) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut bytes);
            if let Some(repeat) = repeat {
                encoder.set_repeat(repeat).unwrap();
            }
            for index in 0..count {
                let color = if index % 2 == 0 {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                };
                let delay = if index % 2 == 0 { 50 } else { 150 };
                encoder
                    .encode_frame(Frame::from_parts(
                        RgbaImage::from_pixel(2, 1, Rgba(color)),
                        0,
                        0,
                        Delay::from_numer_denom_ms(delay, 1),
                    ))
                    .unwrap();
            }
        }
        bytes
    }
    fn pixel(frame: &AnimationFrame, x: u32) -> [u8; 4] {
        image::load_from_memory(&frame.png)
            .unwrap()
            .to_rgba8()
            .get_pixel(x, 0)
            .0
    }

    #[test]
    fn share_gif_roundtrip_preserves_composited_pixels_delays_and_repeats() {
        for repeat in [None, Some(Repeat::Infinite), Some(Repeat::Finite(2))] {
            let original = decode(&fixture(2, repeat), 100, 100).unwrap();
            let bytes = encode_share_gif(&original).unwrap();
            let saved = decode(&bytes, 100, 100).unwrap();
            assert_eq!(saved.total_plays, original.total_plays);
            assert_eq!(saved.frames.len(), 2);
            for (before, after) in original.frames.iter().zip(&saved.frames) {
                assert_eq!(before.delay_millis, after.delay_millis);
                assert_eq!(pixel(before, 0), pixel(after, 0));
            }
        }
    }

    #[test]
    fn share_gif_rejects_inconsistent_or_unbounded_prepared_frames() {
        let original = decode(&fixture(2, None), 100, 100).unwrap();
        let mut bad = original.clone();
        bad.width = 10;
        assert!(encode_share_gif(&bad).is_err());
        let mut bad = original.clone();
        bad.frames.clear();
        assert!(encode_share_gif(&bad).is_err());
        let mut bad = original.clone();
        bad.total_plays = Some(0);
        assert!(encode_share_gif(&bad).is_err());
        let mut bad = original.clone();
        bad.frames[0].delay_millis = u32::MAX;
        assert!(encode_share_gif(&bad).is_err());
        let mut bad = original;
        bad.width = 16_384;
        bad.height = 16_384;
        assert!(encode_share_gif(&bad).is_err());
    }

    #[test]
    fn notebook_gif_decodes_every_frame_in_order_with_its_timing() {
        let image = decode(&fixture(2, None), 100, 100).unwrap();
        assert_eq!((image.width, image.height), (2, 1));
        assert_eq!(image.total_plays, Some(1));
        assert_eq!(
            image
                .frames
                .iter()
                .map(|f| f.delay_millis)
                .collect::<Vec<_>>(),
            [50, 150]
        );
        assert_eq!(pixel(&image.frames[0], 0), [255, 0, 0, 255]);
        assert_eq!(pixel(&image.frames[1], 0), [0, 0, 255, 255]);
    }

    #[test]
    fn notebook_gif_distinguishes_absent_finite_and_infinite_loop_extensions() {
        for (repeat, plays) in [
            (None, Some(1)),
            (Some(Repeat::Finite(1)), Some(2)),
            (Some(Repeat::Finite(3)), Some(4)),
            (Some(Repeat::Infinite), None),
        ] {
            assert_eq!(
                decode(&fixture(2, repeat), 100, 100).unwrap().total_plays,
                plays
            );
        }
        // An application identifier in a comment is ordinary data.
        let mut bytes = fixture(2, None);
        let at = bytes.len() - 1;
        let fake = b"NETSCAPE2.0\x03\x01\x00\x00";
        bytes.splice(
            at..at,
            [vec![0x21, 0xfe, fake.len() as u8], fake.to_vec(), vec![0]].concat(),
        );
        assert_eq!(decode(&bytes, 100, 100).unwrap().total_plays, Some(1));
    }

    #[test]
    fn notebook_gif_rejects_truncated_empty_and_oversized_animations_before_playback() {
        let bytes = fixture(2, None);
        for end in 0..bytes.len() {
            assert!(
                decode(&bytes[..end], 100, 100).is_err(),
                "accepted cut at {end}"
            );
        }
        assert!(decode(&bytes, 3, 100)
            .unwrap_err()
            .to_string()
            .contains("pixel budget"));
        assert!(decode(&bytes, 100, 1).is_err());
        assert!(decode(&fixture(MAX_FRAMES + 1, None), u64::MAX, 100)
            .unwrap_err()
            .to_string()
            .contains("256-frame"));
        let empty = b"GIF89a\x01\x00\x01\x00\x00\x00\x00\x3b";
        assert!(decode(empty, 100, 100)
            .unwrap_err()
            .to_string()
            .contains("no frames"));
        let mut malformed = bytes.clone();
        let descriptor = malformed
            .windows(9)
            .position(|p| p == [0x2c, 0, 0, 0, 0, 2, 0, 1, 0])
            .unwrap();
        malformed[descriptor + 1] = 2;
        assert!(decode(&malformed, 100, 100)
            .unwrap_err()
            .to_string()
            .contains("canvas"));
    }

    #[test]
    fn notebook_gif_composites_partial_frames_and_previous_disposal() {
        let mut bytes = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut bytes);
            for (w, color) in [
                (2, [255, 0, 0, 255]),
                (1, [0, 0, 255, 255]),
                (1, [0, 255, 0, 255]),
            ] {
                encoder
                    .encode_frame(Frame::from_parts(
                        RgbaImage::from_pixel(w, 1, Rgba(color)),
                        0,
                        0,
                        Delay::from_numer_denom_ms(50, 1),
                    ))
                    .unwrap();
            }
        }
        let controls = bytes
            .windows(3)
            .enumerate()
            .filter(|(_, b)| *b == [0x21, 0xf9, 4])
            .map(|(at, _)| at)
            .collect::<Vec<_>>();
        assert_eq!(controls.len(), 3);
        bytes[controls[0] + 3] = (bytes[controls[0] + 3] & !0x1c) | 4; // Keep first canvas.
        bytes[controls[1] + 3] = (bytes[controls[1] + 3] & !0x1c) | 12; // Restore previous after second.
        let small = bytes
            .windows(9)
            .enumerate()
            .filter(|(_, b)| *b == [0x2c, 0, 0, 0, 0, 1, 0, 1, 0])
            .map(|(at, _)| at)
            .collect::<Vec<_>>();
        assert_eq!(small.len(), 2);
        bytes[small[0] + 1] = 1; // Blue updates only the right pixel.
        let image = decode(&bytes, 100, 100).unwrap();
        assert_eq!(pixel(&image.frames[1], 0), [255, 0, 0, 255]);
        assert_eq!(pixel(&image.frames[1], 1), [0, 0, 255, 255]);
        assert_eq!(pixel(&image.frames[2], 0), [0, 255, 0, 255]);
        assert_eq!(pixel(&image.frames[2], 1), [255, 0, 0, 255]);
        // Background disposal clears the changed region instead of restoring it.
        bytes[controls[1] + 3] = (bytes[controls[1] + 3] & !0x1c) | 8;
        let image = decode(&bytes, 100, 100).unwrap();
        assert_eq!(pixel(&image.frames[2], 1)[3], 0);
    }

    #[test]
    fn notebook_gif_transparency_preserves_previous_pixels_and_zero_delay_is_bounded() {
        let mut bytes = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut bytes);
            encoder
                .encode_frame(Frame::from_parts(
                    RgbaImage::from_pixel(2, 1, Rgba([255, 0, 0, 255])),
                    0,
                    0,
                    Delay::from_numer_denom_ms(0, 1),
                ))
                .unwrap();
            let mut overlay = RgbaImage::from_pixel(2, 1, Rgba([0, 0, 0, 0]));
            overlay.put_pixel(1, 0, Rgba([0, 0, 255, 255]));
            encoder
                .encode_frame(Frame::from_parts(
                    overlay,
                    0,
                    0,
                    Delay::from_numer_denom_ms(10, 1),
                ))
                .unwrap();
        }
        let control = bytes.windows(3).position(|b| b == [0x21, 0xf9, 4]).unwrap();
        bytes[control + 3] = (bytes[control + 3] & !0x1c) | 4;
        let image = decode(&bytes, 100, 100).unwrap();
        assert_eq!(image.frames[0].delay_millis, 100);
        assert_eq!(image.frames[1].delay_millis, 10);
        assert_eq!(pixel(&image.frames[1], 0), [255, 0, 0, 255]);
        assert_eq!(pixel(&image.frames[1], 1), [0, 0, 255, 255]);
    }

    #[test]
    fn notebook_gif_playback_catches_up_and_finite_loops_stop_on_the_last_frame() {
        let delays = [50, 150];
        for (time, index) in [
            (0, 0),
            (49, 0),
            (50, 1),
            (199, 1),
            (200, 0),
            (250, 1),
            (399, 1),
        ] {
            assert_eq!(frame_at(&delays, Some(2), time), (index, true));
        }
        assert_eq!(frame_at(&delays, Some(2), 400), (1, false));
        assert_eq!(frame_at(&delays, Some(2), u64::MAX), (1, false));
        assert_eq!(frame_at(&delays, None, 10_250), (1, true));
        assert_eq!(frame_at(&[100], None, 300), (0, false));
        assert_eq!(frame_at(&[], None, 300), (0, false));
        assert_eq!(frame_at(&[0, 0], Some(1), 2), (1, false));
    }
}

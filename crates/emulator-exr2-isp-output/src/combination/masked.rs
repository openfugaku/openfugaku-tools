//! Packed-422 mask blend, as the X-E2S computes it (camera, 2026-11-30 and
//! 2026-12-03): out = (s0 * 256 + (s1 - s0) * w + 128) >> 8 per byte, where w is
//! the 8-bit mask upsampled by 2 or 4 (control bits 12-13) with bilinear
//! interpolation, across first and then down, each cut to 8 bits. A mask byte
//! of 255 so leaves 1/256 of s0. Every raster starts at its address register; a
//! pixel pair's chroma takes its first pixel's weight.
//! The right and bottom edges interpolate toward the bytes after the mask.
//! The engine works in tiles as wide as the output window, and a tile fetches
//! the mask of the input window. Where a tile's last pixels need the mask byte
//! after that, they read the one 8 before it: stock's driver gives the last
//! strip of a wide picture an input window no wider than its output.
//! Three sources (control 0x33) were measured only on 32 x 64 rasters on the
//! X-E2S (2026-11-30): the third source is not added as a residual; the output
//! differs from the two-source law by the blend term itself a second time, so
//! out = s0 + 2 * (s1 - s0) * w / 256, clamped. The third source's raster is
//! validated but its bytes do not enter that measured law. A mask at full
//! scale was not measured and refuses.
use super::{Prepared, read_rows};
use fujimod_emulator_devices::Cx;
use fujimod_emulator_imaging::exr2_isp::dma::{MAX_BYTES, Raster};

pub(super) fn prepare(cx: &Cx<'_>, word: impl Fn(u16) -> u32) -> Result<Prepared, String> {
    let control = word(4);
    let source_count = match control & !0x3000 {
        0x23 => 2,
        0x33 => 3,
        _ => 0,
    };
    let scale = 1usize << ((control >> 12) & 3);
    let width = (word(0x38) & 8191) as usize;
    let height = (word(0x38) >> 16 & 8191) as usize;
    let input_window = (word(0x3c) & 1023) as usize;
    let output_window = (word(0x3c) >> 16 & 1023) as usize;
    let format = word(0xd0);
    let input_alignment = 1usize << (format >> 12 & 7);
    let output_alignment = 1usize << (format >> 28 & 7);
    if source_count == 0
        || !(scale == 2 || scale == 4)
        || width == 0
        || !width.is_multiple_of(2)
        || height == 0
        || !width.is_multiple_of(scale)
        || !height.is_multiple_of(scale)
        || word(0x38) & !0x1fff1fff != 0
        || word(0x3c) & !0x03ff03ff != 0
        || output_window == 0
        || input_window < output_window
        || format & !0x70007000 != 0
        || input_alignment > 16
        || output_alignment > 16
        || source_count == 2 && (word(0x20) != 0 || word(0x24) != 0)
        || source_count == 3 && word(0x20) == 0
        || word(0x40) != 0
        || word(0x4c) != 0
    {
        let registers = [
            0x10, 0x14, 0x18, 0x1c, 0x20, 0x24, 0x28, 0x2c, 0x30, 0x34, 0x38, 0x3c, 0x40, 0x4c,
            0xd0,
        ]
        .map(|offset| (offset, word(offset)));
        return Err(format!(
            "unsupported combination mask-blend format or geometry: control={control:#x} size={:#x} windows={:#x} format={format:#x} registers={registers:x?}",
            word(0x38),
            word(0x3c)
        ));
    }
    let raster = |offset: u16, width, height, units| -> Result<Raster, String> {
        let address = word(offset);
        let pitch = word(offset + 4);
        if address & !0x3fffffff != 0 || pitch & !0x7fff != 0 {
            return Err("invalid combination mask-blend address/pitch".into());
        }
        Ok(Raster {
            address: u64::from(address),
            width,
            height,
            pitch: pitch as usize * units,
        })
    };
    let destination = raster(0x30, width, height, 2)?;
    destination.validate(width * 2)?;
    if destination.pitch % output_alignment != 0 {
        return Err("misaligned combination mask-blend destination".into());
    }
    let mut sources = Vec::new();
    let mut bytes = width * height * 2;
    for offset in [0x10, 0x18, 0x20].into_iter().take(source_count) {
        let source = raster(offset, width, height, 2)?;
        if source.pitch % input_alignment != 0
            || source != destination
                && source.active_rows_overlap(width * 2, destination, width * 2)?
        {
            return Err("misaligned or partially overlapping combination mask-blend source".into());
        }
        // The third source's bytes do not enter the measured three-source law,
        // so they are neither read nor staged.
        if offset != 0x20 {
            bytes += width * height * 2;
            if bytes > MAX_BYTES {
                return Err("combination mask-blend staging exceeds bound".into());
            }
            sources.push(read_rows(cx, source, width * 2)?);
        }
    }
    let mask_width = width / scale;
    let mask = raster(0x28, mask_width, height / scale, 1)?;
    if mask.active_rows_overlap(mask_width, destination, width * 2)? {
        return Err("combination blend mask overlaps destination".into());
    }
    bytes += mask_width * mask.height;
    if bytes > MAX_BYTES {
        return Err("combination blend mask staging exceeds bound".into());
    }
    mask.validate(mask_width)?;
    // The last pixels of each row and the last rows interpolate toward the
    // bytes after the mask, as the camera does: read two rows past it.
    let pitch = mask.pitch;
    let span = read_rows(
        cx,
        Raster {
            width: pitch,
            height: mask.height + 2,
            ..mask
        },
        pitch,
    )?;
    let fetched = input_window.div_ceil(scale).next_multiple_of(8);
    let sample = |u: usize, v: usize| -> usize { usize::from(span[v * pitch + u]) };
    let weight = |x: usize, y: usize| -> u16 {
        let (u, fu, v, fv) = (x / scale, x % scale, y / scale, y % scale);
        let right = if x % output_window / scale + 1 == fetched {
            u - 7
        } else {
            u + 1
        };
        let across = |v| (sample(u, v) * (scale - fu) + sample(right, v) * fu) / scale;
        ((across(v) * (scale - fv) + across(v + 1) * fv) / scale) as u16
    };
    let mut pixels = vec![0; width * height * 2];
    for y in 0..height {
        for x in (0..width).step_by(2) {
            for component in 0..4 {
                let offset = y * width * 2 + (x / 2) * 4 + component;
                let w = i32::from(weight(x + usize::from(component == 1), y));
                let s0 = i32::from(sources[0][offset]);
                let s1 = i32::from(sources[1][offset]);
                let value = if source_count == 3 {
                    (s0 * 256 + 2 * (s1 - s0) * w + 128) >> 8
                } else {
                    (s0 * (256 - w) + s1 * w + 128) >> 8
                };
                pixels[offset] = value.clamp(0, 255) as u8;
            }
        }
    }
    Ok(Prepared {
        destination,
        pixels,
        bytes,
    })
}

#[cfg(test)]
#[path = "masked_tests.rs"]
pub(super) mod tests;

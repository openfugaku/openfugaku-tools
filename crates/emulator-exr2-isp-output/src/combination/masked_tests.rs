use super::*;
use fujimod_emulator_devices::test_host::TestHost;
use std::collections::BTreeMap;
pub(in super::super) fn fixture() -> (TestHost, BTreeMap<u16, u32>) {
    let mut host = TestHost::new();
    for y in 0..4 {
        host.ram[0x10000 + y * 16..0x10010 + y * 16].copy_from_slice(&[
            100, 200, 0, 255, 10, 20, 30, 40, 50, 60, 70, 80, 200, 100, 255, 0,
        ]);
        host.ram[0x20000 + y * 16..0x20010 + y * 16].copy_from_slice(&[
            20, 40, 200, 0, 100, 200, 250, 10, 30, 40, 50, 60, 0, 200, 0, 255,
        ]);
    }
    host.ram[0x40000..0x40004].copy_from_slice(&[0, 64, 128, 255]);
    (
        host,
        BTreeMap::from([
            (4, 0x1023),
            (0x10, 0x10000),
            (0x14, 8),
            (0x18, 0x20000),
            (0x1c, 8),
            (0x28, 0x40000),
            (0x2c, 4),
            (0x30, 0x30000),
            (0x34, 8),
            (0x38, 0x00040008),
            (0x3c, 0x00080010),
            (0xd0, 0x30004000),
        ]),
    )
}
/// The X-E2S job: source k's luma 64 k + 2 x, chroma 64 k + 2 y + 1 and
/// 64 k + 63 - 2 y, 16 pixels by 8 rows.
fn coded_sources(host: &mut TestHost) {
    for k in 0..2 {
        for y in 0..8 {
            for x in (0..16).step_by(2) {
                let at = 0x10000 * (k + 1) + y * 32 + x * 2;
                host.ram[at..at + 4].copy_from_slice(&[
                    (64 * k + 2 * x) as u8,
                    (64 * k + 2 * x + 2) as u8,
                    (64 * k + 2 * y + 1) as u8,
                    (64 * k + 63 - 2 * y) as u8,
                ]);
            }
        }
    }
}
fn camera_job(
    host: &mut TestHost,
    scale: usize,
    mask: impl Fn(usize, usize) -> u8,
) -> BTreeMap<u16, u32> {
    coded_sources(host);
    // The whole pitch and two rows past the mask, as in memory around a real mask.
    for v in 0..8 / scale + 2 {
        for u in 0..16 {
            host.ram[0x40000 + v * 16 + u] = mask(u, v);
        }
    }
    BTreeMap::from([
        (4, if scale == 2 { 0x1023 } else { 0x2023 }),
        (0x10, 0x10000),
        (0x14, 16),
        (0x18, 0x20000),
        (0x1c, 16),
        (0x28, 0x40000),
        (0x2c, 16),
        (0x30, 0x30000),
        (0x34, 16),
        (0x38, 0x00080010),
        (0x3c, 0x00100020),
        (0xd0, 0x30004000),
    ])
}
/// Source 1 is source 0 plus 64 in every byte, so each output byte gives its weight: out = s0 + w / 4.
fn weights(pixels: &[u8], y: usize) -> Vec<u16> {
    (0..32)
        .map(|byte| {
            let x = byte / 4 * 2 + usize::from(byte % 4 == 1);
            let s0 = match byte % 4 {
                0 | 1 => 2 * x,
                2 => 2 * y + 1,
                _ => 63 - 2 * y,
            };
            (u16::from(pixels[y * 32 + byte]) - s0 as u16) * 4
        })
        .collect()
}
#[test]
fn column_masks_interpolate_as_the_camera_measured() {
    // X-E2S, column mask 8 u: at scale 2 a pair's first pixel takes 8 g and its second
    // 8 g + 4; at scale 4 the pairs step by 4 and the second pixel's 2 more round up to 4 in the output.
    // The last pair interpolates toward the byte after the mask row.
    for (scale, step) in [(2, 8), (4, 4)] {
        let mut host = TestHost::new();
        let words = camera_job(&mut host, scale, |u, _| (8 * u) as u8);
        let pixels = prepare(&host.cx(), |o| words.get(&o).copied().unwrap_or(0))
            .unwrap()
            .pixels;
        for y in 0..8 {
            let expected: Vec<u16> = (0..8u16)
                .flat_map(|g| {
                    let w = g * step;
                    [w, w + 4, w, w]
                })
                .collect();
            assert_eq!(weights(&pixels, y), expected, "scale {scale} row {y}");
        }
        assert!(host.effects.is_empty());
    }
}
#[test]
fn row_masks_interpolate_as_the_camera_measured() {
    // X-E2S, row mask 4 v at scale 2: row y takes 2 y, which the output shows as 4 * ceil(y / 2).
    let mut host = TestHost::new();
    let words = camera_job(&mut host, 2, |_, v| (4 * v) as u8);
    let pixels = prepare(&host.cx(), |o| words.get(&o).copied().unwrap_or(0))
        .unwrap()
        .pixels;
    for y in 0..8usize {
        let w = (4 * y.div_ceil(2)) as u16;
        assert_eq!(weights(&pixels, y), vec![w; 32], "row {y}");
    }
}
/// The first 204 rows of an X-E2S blend of 4896 x 1632 pixels (camera, 2026-12-03), in the two jobs the
/// stock driver makes of it: 4800 pixels in tiles of 480, then 96. The camera gave their CRC-32.
#[test]
fn a_full_width_blend_gives_the_camera_checksum() {
    const WIDTH: usize = 4896;
    const ROWS: usize = 204;
    const PITCH: u32 = WIDTH as u32;
    let mut host = TestHost::new();
    host.ram.resize(0x600000, 0);
    for n in 0..WIDTH * ROWS / 2 {
        let word = n as u32;
        let base = word.wrapping_mul(0x9e3779b1);
        let picture = word.wrapping_mul(0x85ebca6b).wrapping_add(0x12345678);
        host.ram[0x100000 + n * 4..][..4].copy_from_slice(&base.to_le_bytes());
        host.ram[0x300000 + n * 4..][..4].copy_from_slice(&picture.to_le_bytes());
    }
    for v in 0..ROWS / 4 + 2 {
        for u in 0..1232 {
            host.ram[0x500000 + v * 1232 + u] = if u & 32 != 0 {
                255
            } else {
                (u * 5 + v * 3) as u8
            };
        }
    }
    let mut blend = |first: u32, width: u32, windows: u32| {
        let words = BTreeMap::from([
            (4, 0x2023),
            (0x10, 0x100000 + first * 2),
            (0x14, PITCH),
            (0x18, 0x300000 + first * 2),
            (0x1c, PITCH),
            (0x28, 0x500000 + first / 4),
            (0x2c, 1232),
            (0x30, 0x100000 + first * 2),
            (0x34, PITCH),
            (0x38, ((ROWS as u32) << 16) | width),
            (0x3c, windows),
            (0xd0, 0x30004000),
        ]);
        prepare(&host.cx(), |o| words.get(&o).copied().unwrap_or(0))
            .unwrap()
            .pixels
    };
    let left = blend(0, 4800, (480 << 16) | 512);
    let right = blend(4800, 96, (96 << 16) | 96);
    let mut crc = !0u32;
    for (left, right) in left.chunks(9600).zip(right.chunks(192)) {
        for byte in left.iter().chain(right) {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ ((crc & 1) * 0xedb88320);
            }
        }
    }
    assert_eq!(!crc, 872122874);
}
#[test]
fn three_sources_add_the_blend_term_twice() {
    let (mut host, mut words) = fixture();
    // A constant 64 mask gives every pixel weight 64.
    host.ram[0x40000..0x40040].fill(64);
    for y in 0..4 {
        host.ram[0x50000 + y * 16..0x50010 + y * 16].fill(0x80);
    }
    words.insert(4, 0x1033);
    words.insert(0x20, 0x50000);
    words.insert(0x24, 8);
    let result = prepare(&host.cx(), |o| words.get(&o).copied().unwrap_or(0)).unwrap();
    for y in 0..4 {
        for x in (0..8).step_by(2) {
            for component in 0..4 {
                let offset = y * 16 + (x / 2) * 4 + component;
                let s0 = i32::from(host.ram[0x10000 + offset]);
                let s1 = i32::from(host.ram[0x20000 + offset]);
                let expected = ((s0 * 256 + 2 * (s1 - s0) * 64 + 128) >> 8).clamp(0, 255);
                assert_eq!(i32::from(result.pixels[offset]), expected, "byte {offset}");
            }
        }
    }
    assert_eq!(result.bytes, 4 * 8 * 2 * 3 + 2 * 4);
    assert!(host.effects.is_empty());
}
/// The X100T REC ADV MODE FILTER job (X100T 1.11, walkthrough 2026-12-28):
/// 496 x 480 pixels at scale 2, pitch 720, input window 512 and output
/// window 496, format 0x20004000, three sources.
#[test]
fn x100t_three_source_choice_screen_job_is_accepted() {
    let mut host = TestHost::new();
    host.ram.resize(0x400000, 0);
    let words = BTreeMap::from([
        (4, 0x1033),
        (0x10, 0x10000),
        (0x14, 0x2d0),
        (0x18, 0xb0000),
        (0x1c, 0x2d0),
        (0x20, 0x150000),
        (0x24, 0x2d0),
        (0x28, 0x1f0000),
        (0x2c, 0x2d0),
        (0x30, 0x290000),
        (0x34, 0x2d0),
        (0x38, 0x01e001f0),
        (0x3c, 0x01f00200),
        (0xd0, 0x20004000),
    ]);
    let result = prepare(&host.cx(), |o| words.get(&o).copied().unwrap_or(0)).unwrap();
    assert_eq!(result.pixels.len(), 496 * 480 * 2);
    assert_eq!(result.bytes, 496 * 480 * 2 * 3 + 248 * 240);
    assert_eq!(result.destination.pitch, 1440);
    assert!(host.effects.is_empty());
}
#[test]
fn unsupported_source_count_bad_scale_and_output_mask_alias_refuse() {
    for (offset, value) in [
        (0x20, 0x50000),
        (4, 0x3033),
        (4, 0x0023),
        (4, 0x3023),
        (4, 0x1043),
        (0x30, 0x40000),
        (0x1c, 0),
        (0xd0, 0x30004100),
    ] {
        let (mut host, mut words) = fixture();
        words.insert(offset, value);
        assert!(prepare(&host.cx(), |o| words.get(&o).copied().unwrap_or(0)).is_err());
        assert!(host.effects.is_empty());
    }
}

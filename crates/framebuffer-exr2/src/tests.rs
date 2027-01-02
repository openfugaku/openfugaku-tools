use super::*;
use crate::Observation;

fn model(width: u32, height: u32, pipe: usize) -> Compositor {
    let mut model = Compositor {
        pipes: Default::default(),
        packing: "yycbcr".into(),
        matrix: "bt601-full".into(),
        graphics_profile: Some(GraphicsProfile::Abgr8888Straight),
        backdrop_profile: Some(BackdropProfile::Black),
        rectangle_composition: None,
        ram_bytes: 0x10000,
        max_pixels: 1000,
    };
    put(&mut model, pipe, 0x10, (width - 1) << 16 | (height - 1));
    model
}

fn put(model: &mut Compositor, pipe: usize, offset: u64, value: u32) {
    model.pipes[pipe].regs.insert(offset as u32, value);
    model.pipes[pipe].written.insert(offset as u32);
}

fn window(
    model: &mut Compositor,
    pipe: usize,
    layer: u32,
    channel: u32,
    source: u32,
    dimensions: [u32; 2],
    origin: u32,
    alpha: u32,
) {
    let base = u64::from(layer * 0x50);
    let delta = u64::from(channel * 4);
    let enabled = model.read(BASES[pipe] + base + 0x40, 4).unwrap();
    let old_alpha = model
        .read(BASES[pipe] + 0xe0 + u64::from(layer * 4), 4)
        .unwrap();
    for (offset, value) in [
        (base + 0x34, 1),
        (base + 0x40, enabled | 1 << (channel * 4)),
        (base + delta + 0x44, origin),
        (
            base + delta + 0x54,
            (dimensions[0] - 1) << 16 | (dimensions[1] - 1),
        ),
        (base + delta + 0x64, source),
        (base + delta + 0x74, 0),
        (
            0xe0 + u64::from(layer * 4),
            (old_alpha & !(255 << (channel * 8))) | alpha << (channel * 8),
        ),
    ] {
        put(model, pipe, offset, value);
    }
}

fn render(model: &Compositor, pipe: usize, memory: &[u8]) -> Frame {
    let before = model.clone();
    let mut read = |address: u64, count: usize| {
        let begin = (address & 0x3fffffff) as usize;
        memory
            .get(begin..begin + count)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "test scanout read escaped RAM".into())
    };
    let mut observation = Observation {
        read: &mut read,
        diagnostic_hashes: true,
    };
    let frame = model
        .frame(pipe, 0, true, &mut observation)
        .unwrap()
        .unwrap();
    assert_eq!(model, &before);
    frame
}

#[test]
fn rectangle_registers_survive_a_disabled_display_without_publishing_a_frame() {
    let mut model = model(2, 2, 1);
    model.rectangle_composition = Some(RectangleComposition::DeclaredLuma);
    for (offset, value) in [
        (0x108, 1),
        (0x11c, 0),
        (0x120, 0x10001),
        (0x174, 0),
        (0x188, 0),
        (0x190, 0),
        (0x18c, 128),
        (0x178, 220),
        (0x16c, 1),
    ] {
        put(&mut model, 1, offset, value);
    }
    let mut read = |_, _| Err("disabled display must not read pixels".into());
    let mut observation = Observation {
        read: &mut read,
        diagnostic_hashes: true,
    };
    assert!(model.frame(1, 0, true, &mut observation).unwrap().is_none());
    window(&mut model, 1, 0, 0, 0x2000, [2, 2], 0, 128);
    let memory = vec![0; 0x10000];
    assert_eq!(render(&model, 1, &memory).rgb.unwrap(), [220; 12]);
    put(&mut model, 1, 0x40, 0);
    assert!(model.frame(1, 0, true, &mut observation).unwrap().is_none());
    put(&mut model, 1, 0x40, 1);
    assert_eq!(render(&model, 1, &memory).rgb.unwrap(), [220; 12]);
}

#[test]
fn group1_abgr_pixels_use_byte_zero_alpha_on_both_outputs() {
    let raw = [
        255, 30, 60, 210, 0, 20, 40, 60, 255, 100, 150, 200, 64, 40, 80, 120,
    ];
    for pipe in 0..2 {
        let mut model = model(2, 2, pipe);
        put(&mut model, pipe, 0, 11 << 24);
        window(&mut model, pipe, 1, 0, 0x2000, [2, 2], 0, 128);
        let mut memory = vec![0; 0x10000];
        memory[0x2000..0x2010].copy_from_slice(&raw);
        let frame = render(&model, pipe, &memory);
        assert_eq!(frame.raw, raw);
        assert_eq!(
            frame.rgb.unwrap(),
            [210, 60, 30, 0, 0, 0, 200, 150, 100, 30, 20, 10]
        );
        assert_eq!(&memory[0x2000..0x2010], raw);
    }
}

#[test]
fn group1_blends_over_group0_and_at_its_edge_on_both_outputs() {
    for pipe in 0..2 {
        for x in 0..3 {
            for alpha in [128, 64] {
                let mut model = model(4, 2, pipe);
                put(&mut model, pipe, 0, 11 << 24 | 3 << 20);
                window(&mut model, pipe, 0, 0, 0x2000, [2, 2], 0, 128);
                window(&mut model, pipe, 1, 3, 0x3000, [1, 1], x << 16, alpha);
                let mut memory = vec![0; 0x10000];
                memory[0x2000..0x2010].copy_from_slice(&[20, 80, 160, 255].repeat(4));
                memory[0x3000..0x3004].copy_from_slice(&[255, 40, 80, 200]);
                let frame = render(&model, pipe, &memory);
                let mut expected = vec![0; 4 * 2 * 3];
                for row in 0..2 {
                    expected[row * 12..row * 12 + 6].copy_from_slice(&[160, 80, 20, 160, 80, 20]);
                }
                let front = if alpha == 128 {
                    [200, 80, 40]
                } else if x < 2 {
                    [180, 80, 30]
                } else {
                    [100, 40, 20]
                };
                expected[x as usize * 3..x as usize * 3 + 3].copy_from_slice(&front);
                assert_eq!(frame.rgb.unwrap(), expected);
            }
        }
    }
}

#[test]
fn group1_lower_window_is_above_higher_window_and_scale_moves_its_origin() {
    for pipe in 0..2 {
        let mut model = model(4, 4, pipe);
        put(&mut model, pipe, 0, 11 << 24);
        put(&mut model, pipe, 8, 0x500);
        window(&mut model, pipe, 1, 3, 0x2000, [1, 1], 0x10001, 128);
        window(&mut model, pipe, 1, 0, 0x3000, [1, 1], 0x10001, 128);
        let mut memory = vec![0; 0x10000];
        memory[0x2000..0x2004].copy_from_slice(&[255, 30, 40, 220]);
        memory[0x3000..0x3004].copy_from_slice(&[255, 70, 100, 150]);
        let frame = render(&model, pipe, &memory);
        let mut expected = vec![0; 4 * 4 * 3];
        for y in 2..4 {
            for x in 2..4 {
                expected[(y * 4 + x) * 3..(y * 4 + x) * 3 + 3].copy_from_slice(&[150, 100, 70]);
            }
        }
        assert_eq!(frame.rgb.unwrap(), expected);
    }
}

#[test]
fn every_group0_source_format_keeps_its_byte_order_or_refuses() {
    let orders = [
        [0, 1, 2],
        [1, 0, 2],
        [0, 2, 1],
        [2, 1, 0],
        [2, 0, 1],
        [1, 2, 0],
    ];
    for format in 0..16 {
        let mut model = model(1, 1, 0);
        put(&mut model, 0, 0, format << 20);
        window(&mut model, 0, 0, 0, 0x2000, [1, 1], 0, 128);
        let mut memory = vec![0; 0x10000];
        memory[0x2000..0x2004].copy_from_slice(&[20, 80, 200, 255]);
        if (6..12).contains(&format) {
            let mut read = |_: u64, _: usize| panic!("unsupported format read pixel bytes");
            let mut observation = Observation {
                read: &mut read,
                diagnostic_hashes: true,
            };
            assert!(
                model
                    .frame(0, 0, true, &mut observation)
                    .err()
                    .unwrap()
                    .0
                    .contains("formats 6-11")
            );
        } else {
            let order = orders[if format < 6 { format as usize } else { 0 }];
            let expected = order.map(|index| [20, 80, 200][index]);
            assert_eq!(render(&model, 0, &memory).rgb.unwrap(), expected);
        }
    }
}

/// A 4 x 2 canvas: full-canvas video of luma 10, 20, ... 80, a group 0 window at
/// (0, 0) and a group 1 window at (1, 0), one pixel each.
fn mirrored(pipe: usize, register: u32) -> Vec<u8> {
    let mut model = model(4, 2, pipe);
    for (offset, value) in [
        (0, 1 | 11 << 24 | 3 << 20),
        (4, register),
        (0x1c, 0),
        (0x20, 3 << 16 | 1),
        (0x24, 0),
        (0x28, 3 << 16 | 1),
        (0x2c, 0x1000),
        (0x30, 0),
        (0xd4, 0x10001000),
        (0xd8, 0),
        (0xdc, 0),
    ] {
        put(&mut model, pipe, offset, value);
    }
    window(&mut model, pipe, 0, 0, 0x2000, [1, 1], 0, 128);
    window(&mut model, pipe, 1, 0, 0x3000, [1, 1], 1 << 16, 128);
    let mut memory = vec![0; 0x10000];
    for pair in 0..4 {
        let luma = 20 * pair as u8;
        memory[0x1000 + pair * 4..0x1004 + pair * 4].copy_from_slice(&[
            10 + luma,
            20 + luma,
            128,
            128,
        ]);
    }
    memory[0x2000..0x2004].copy_from_slice(&[200, 200, 200, 255]);
    memory[0x3000..0x3004].copy_from_slice(&[255, 250, 250, 250]);
    let rgb = render(&model, pipe, &memory).rgb.unwrap();
    rgb.as_chunks::<3>()
        .0
        .iter()
        .map(|pixel| pixel[1])
        .collect()
}

#[test]
fn register_4_mirrors_each_plane_about_the_canvas_by_its_own_bits() {
    for pipe in 0..2 {
        for (register, expected) in [
            (0, [200, 250, 30, 40, 50, 60, 70, 80]),
            // Video alone: down, across, both.
            (0x01, [200, 250, 70, 80, 10, 20, 30, 40]),
            (0x02, [200, 250, 20, 10, 80, 70, 60, 50]),
            (0x03, [200, 250, 60, 50, 40, 30, 20, 10]),
            // Group 0 alone.
            (0x04, [10, 250, 30, 40, 200, 60, 70, 80]),
            (0x08, [10, 250, 30, 200, 50, 60, 70, 80]),
            (0x0c, [10, 250, 30, 40, 50, 60, 70, 200]),
            // Group 1 alone.
            (0x10, [200, 20, 30, 40, 50, 250, 70, 80]),
            (0x20, [200, 20, 250, 40, 50, 60, 70, 80]),
            (0x30, [200, 20, 30, 40, 50, 60, 250, 80]),
        ] {
            assert_eq!(mirrored(pipe, register), expected, "{register:#x}");
        }
    }
}

#[test]
fn a_mirrored_window_is_covered_where_it_shows() {
    // Without a backdrop, a frame is complete only where its planes lie.
    let mut model = model(2, 1, 1);
    model.backdrop_profile = None;
    put(&mut model, 1, 0, 11 << 24 | 3 << 20);
    put(&mut model, 1, 4, 0x20);
    window(&mut model, 1, 0, 0, 0x2000, [1, 1], 0, 128);
    let memory = vec![255; 0x10000];
    for (origin, complete) in [(0, true), (1 << 16, false)] {
        window(&mut model, 1, 1, 0, 0x3000, [1, 1], origin, 128);
        for pixels in [false, true] {
            let mut read = |_: u64, count: usize| Ok(memory[..count].to_vec());
            let mut observation = Observation {
                read: &mut read,
                diagnostic_hashes: true,
            };
            let frame = model.frame(1, 0, pixels, &mut observation);
            assert_eq!(frame.is_ok(), complete, "{origin:#x} {pixels}");
        }
    }
}

#[test]
fn mirrored_video_refuses_an_off_center_clipping_rectangle() {
    let mut model = model(4, 2, 1);
    for offset in MAIN_REQUIRED.iter().filter(|offset| **offset != 0x10) {
        put(&mut model, 1, u64::from(*offset), 0);
    }
    for (offset, value) in [
        (0, 1),
        (0x1c, 1 << 16),
        (0x20, 2 << 16 | 1),
        (0x28, 3 << 16 | 1),
        (0xd4, 0x10001000),
    ] {
        put(&mut model, 1, offset, value);
    }
    for (register, accepted) in [(0, true), (1, true), (2, false), (3, false)] {
        put(&mut model, 1, 4, register);
        let mut read = |_: u64, count: usize| Ok(vec![0; count]);
        let mut observation = Observation {
            read: &mut read,
            diagnostic_hashes: true,
        };
        let frame = model.frame(1, 0, true, &mut observation);
        assert_eq!(frame.is_ok(), accepted, "{register}");
    }
}

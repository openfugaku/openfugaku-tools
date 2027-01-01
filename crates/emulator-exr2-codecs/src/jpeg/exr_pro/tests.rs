use super::*;
use fujimod_emulator_devices::test_host::{
    TestHost, advance, advance_from_checkpoint, read, write,
};
use fujimod_emulator_image_codecs::jpeg::decode;

const CODEC: u64 = 0xfff3c000;
const DMA: u64 = 0xfff3f000;
const SOURCE: u32 = 0x10000;
const OUTPUT: u32 = 0x40000;

fn device() -> ExrProJpeg {
    ExrProJpeg::new(Options {
        codec_base: CODEC,
        dma_base: DMA,
        codec_irq: Irq { core: 0, line: 52 },
        dma_irq: Irq { core: 0, line: 53 },
        completion_ticks: 10,
    })
    .unwrap()
}

/// A 160x120 packed 4:2:2 picture: luma ramps across, chroma steps down.
fn picture(h: &mut TestHost) -> Vec<u8> {
    let mut source = vec![0; 160 * 120 * 2];
    for y in 0..120 {
        for pair in 0..80 {
            let at = (y * 80 + pair) * 4;
            source[at] = (pair * 3) as u8;
            source[at + 1] = (pair * 3 + 1) as u8;
            source[at + 2] = 96 + (y / 15 * 8) as u8;
            source[at + 3] = 160 - (y / 15 * 8) as u8;
        }
    }
    h.ram[SOURCE as usize..SOURCE as usize + source.len()].copy_from_slice(&source);
    source
}

fn table(d: &mut ExrProJpeg, h: &mut TestHost, base: u64, bytes: &[u8]) {
    for (i, &b) in bytes.iter().enumerate() {
        write(d, h, CODEC + base + 4 * i as u64, u32::from(b));
    }
}

/// The still path's thumbnail encode as the X-Pro1 3.82 firmware writes it.
fn start(d: &mut ExrProJpeg, h: &mut TestHost, capacity: u32) {
    for (o, v) in [
        (0x20, 0x8040_2000),
        (0x04, 0x10000),
        (0x24, SOURCE),
        (0x28, 160 * 120 * 2),
        (0x2c, 7),
        (0x30, 4),
        (0x34, 0x100),
        (0x38, 0x0fff_f740),
        (0x3c, 0),
        (0xa0, 0x8040_1000),
        (0x84, 0x10000),
        (0xa4, OUTPUT),
        (0xa8, capacity),
        (0x04, 0x10001),
        (0x84, 0x10001),
    ] {
        write(d, h, DMA + o, v);
    }
    for (o, v) in [
        (0x00, 0x81),
        (0x14, 0),
        (0x18, 4),
        (0x1c, 0),
        (0x20, 120),
        (0x24, 0),
        (0x28, 160),
        (0x0c, 0x24),
        (0x10, 0x3c),
    ] {
        write(d, h, CODEC + o, v);
    }
    let luma: Vec<u8> = (0..64).map(|i| 1 + (i / 8 + i % 8) as u8 / 4).collect();
    let chroma: Vec<u8> = (0..64).map(|i| 1 + (i / 8 + i % 8) as u8 / 2).collect();
    table(d, h, 0x400, &luma);
    table(d, h, 0x500, &chroma);
    table(d, h, 0x600, &chroma);
    table(
        d,
        h,
        0x800,
        &[&DC_LUMA_BITS[..], &DC_LUMA_VALUES[..]].concat(),
    );
    table(
        d,
        h,
        0x880,
        &[&AC_LUMA_BITS[..], &AC_LUMA_VALUES[..]].concat(),
    );
    table(
        d,
        h,
        0xc00,
        &[&DC_CHROMA_BITS[..], &DC_CHROMA_VALUES[..]].concat(),
    );
    table(
        d,
        h,
        0xc80,
        &[&AC_CHROMA_BITS[..], &AC_CHROMA_VALUES[..]].concat(),
    );
    write(d, h, CODEC + 0x6c, 0x8);
    write(d, h, CODEC + 0x6c, 0x88);
}

fn size(d: &mut ExrProJpeg, h: &mut TestHost) -> usize {
    (read(d, h, CODEC + 0x2c) << 16 | read(d, h, CODEC + 0x30) << 8 | read(d, h, CODEC + 0x34))
        as usize
}

#[test]
fn an_encode_reads_the_block_program_and_writes_a_decodable_stream() {
    let (mut d, mut h) = (device(), TestHost::new());
    let source = picture(&mut h);
    start(&mut d, &mut h, 0x2580 * 4);
    assert_eq!(read(&mut d, &mut h, CODEC + 0x6c) & 0x100, 0x100);
    assert_eq!(read(&mut d, &mut h, DMA + 0x04) & 1, 0);
    advance(&mut d, &mut h, 9);
    assert!(h.irqs.is_empty());
    advance_from_checkpoint(&mut d, &mut h, 10);
    assert_eq!(h.irqs, [(0, 53), (0, 52)]);
    assert_eq!(read(&mut d, &mut h, CODEC + 0x6c) & 0x100, 0);
    assert_eq!(read(&mut d, &mut h, CODEC + 0x40) & 0xf, 0);
    let n = size(&mut d, &mut h);
    let stream = &h.ram[OUTPUT as usize..OUTPUT as usize + n];
    assert_eq!(
        (&stream[..2], &stream[n - 2..]),
        (&[0xff, 0xd8][..], &[0xff, 0xd9][..])
    );
    assert!(stream.windows(4).any(|w| w == [0xff, 0xdd, 0, 4]));
    let (pixels, width, height) = decode(stream, 160, 120).unwrap();
    assert_eq!((width, height), (160, 120));
    // Decoded luma follows the ramp in every block column: a wrong block
    // order or width would move it by whole blocks.
    for y in [0, 37, 119] {
        for x in [0, 31, 32, 95, 159] {
            let expected = i32::from(source[(y * 80 + x / 2) * 4 + x % 2]);
            let decoded = i32::from(pixels[(y * 160 + x) * 3]);
            assert!(
                (expected - decoded).abs() <= 6,
                "({x},{y}) {expected} {decoded}"
            );
        }
    }
    // Channel 0 moved everything; channel 1 has the rest of its count left.
    assert_eq!(read(&mut d, &mut h, DMA + 0x08), 1);
    assert_eq!(read(&mut d, &mut h, DMA + 0x88), 0);
    assert_eq!(read(&mut d, &mut h, DMA + 0x28), 0);
    assert_eq!(read(&mut d, &mut h, DMA + 0xa8) as usize, 0x2580 * 4 - n);
    write(&mut d, &mut h, DMA + 0x0c, 1);
    assert_eq!(read(&mut d, &mut h, DMA + 0x08), 0);
}

#[test]
fn a_stream_past_the_output_count_stops_at_it_and_reports_the_input_left() {
    let (mut d, mut h) = (device(), TestHost::new());
    let source = picture(&mut h);
    start(&mut d, &mut h, 512);
    advance(&mut d, &mut h, 10);
    assert_eq!(h.irqs, [(0, 53)]);
    assert_eq!(size(&mut d, &mut h), 512);
    assert_eq!(read(&mut d, &mut h, DMA + 0x88), 1);
    assert_eq!(read(&mut d, &mut h, DMA + 0x90) & 4, 4);
    assert_eq!(read(&mut d, &mut h, DMA + 0xa8), 0);
    let left = read(&mut d, &mut h, DMA + 0x28) as usize;
    assert!(left > 0 && left < source.len());
    assert_eq!(read(&mut d, &mut h, DMA + 0x08), 0);
    assert_eq!(h.ram[OUTPUT as usize + 512], 0);
    // A new start of channel 1 clears the stop.
    write(&mut d, &mut h, DMA + 0x84, 0x10001);
    assert_eq!(read(&mut d, &mut h, DMA + 0x90) & 4, 0);
}

#[test]
fn a_reset_cancels_a_running_encode() {
    let (mut d, mut h) = (device(), TestHost::new());
    picture(&mut h);
    start(&mut d, &mut h, 0x10000);
    write(&mut d, &mut h, CODEC + 0x6c, 4);
    assert_eq!(d.next_deadline(0), None);
    advance(&mut d, &mut h, 10);
    assert!(h.irqs.is_empty());
}

#[test]
fn uploaded_tables_outside_the_modeled_law_refuse() {
    let (mut d, mut h) = (device(), TestHost::new());
    picture(&mut h);
    start(&mut d, &mut h, 0x10000);
    write(&mut d, &mut h, CODEC + 0x880 + 4 * 20, 0x55);
    h.now = 10;
    let mut cx = h.cx();
    d.advance(&mut cx);
    assert!(cx.refusal().unwrap().contains("Annex K"));
}

#[test]
fn construction_requires_two_distinct_pages() {
    let options = |dma_base| Options {
        codec_base: CODEC,
        dma_base,
        codec_irq: Irq { core: 0, line: 52 },
        dma_irq: Irq { core: 0, line: 53 },
        completion_ticks: 1,
    };
    assert!(ExrProJpeg::new(options(CODEC)).is_err());
    assert!(ExrProJpeg::new(options(DMA + 4)).is_err());
}

#[test]
fn a_measuring_pass_reports_the_stream_size_and_writes_nothing() {
    let (mut d, mut h) = (device(), TestHost::new());
    picture(&mut h);
    start(&mut d, &mut h, 0x10000);
    advance(&mut d, &mut h, 10);
    let encoded = size(&mut d, &mut h);

    let (mut d, mut h) = (device(), TestHost::new());
    picture(&mut h);
    start(&mut d, &mut h, 0x10000);
    // The original X100 stops both channels and arms only the source.
    write(&mut d, &mut h, CODEC + 0x6c, 4);
    write(&mut d, &mut h, DMA + 0x84, 0x10000);
    write(&mut d, &mut h, CODEC + 0x6c, 0x81);
    advance(&mut d, &mut h, 20);
    assert_eq!(h.irqs, [(0, 53), (0, 52)]);
    assert_eq!(size(&mut d, &mut h), encoded);
    assert_eq!(read(&mut d, &mut h, DMA + 0x08), 1);
    assert_eq!(read(&mut d, &mut h, DMA + 0x88), 0);
    assert!(h.ram[OUTPUT as usize..][..encoded].iter().all(|&b| b == 0));
}

#[test]
fn a_measuring_pass_may_sample_every_other_block_and_block_row() {
    let measure = |sampled: bool| {
        let (mut d, mut h) = (device(), TestHost::new());
        // A 160x112 picture; its even blocks and block rows form an 80x56 one.
        let mut picture = vec![128; 160 * 112 * 2];
        let mut quarter = Vec::new();
        for y in 0..112u32 {
            for x in 0..320u32 {
                let kept = x / 32 % 2 == 0 && y / 8 % 2 == 0;
                let value = if kept { (x * 7 + y * 13) as u8 } else { 0x55 };
                picture[(y * 320 + x) as usize] = value;
                if kept {
                    quarter.push(value);
                }
            }
        }
        let source = if sampled { &picture } else { &quarter };
        h.ram[SOURCE as usize..][..source.len()].copy_from_slice(source);
        start(&mut d, &mut h, 0x10000);
        write(&mut d, &mut h, CODEC + 0x6c, 4);
        let (gap, step, row_step) = if sampled {
            // Two blocks on, then from the row's last block to two rows down.
            (288, 64 - (7 * 320i32 + 32), 9 * 320 - 288)
        } else {
            (128, -(7 * 160i32), 0)
        };
        for (o, v) in [
            (0x20, 0x8030_2000),
            (0x28, 80 * 56 * 2),
            (0x30, 4),
            (0x34, gap),
            (0x38, step as u32 & 0x0fff_ffff),
            (0x3c, row_step),
        ] {
            write(&mut d, &mut h, DMA + o, v);
        }
        for (o, v) in [(0x20, 56), (0x28, 80), (0x6c, 0x81)] {
            write(&mut d, &mut h, CODEC + o, v);
        }
        advance(&mut d, &mut h, 20);
        assert_eq!(h.irqs, [(0, 53), (0, 52)]);
        size(&mut d, &mut h)
    };
    assert!(measure(true) > 1000);
    assert_eq!(measure(true), measure(false));
}

/// A decode as the original X100 2.11 firmware programs it, into a buffer
/// with 16 bytes of margin on each side of a line.
fn start_decode(d: &mut ExrProJpeg, h: &mut TestHost, stream: u32, count: u32, width: u32) {
    let line = width * 2 + 32;
    for (o, v) in [
        (0x20, 0x8030_1000),
        (0x04, 0x10000),
        (0x24, stream),
        (0x28, count),
        (0xa0, 0x8030_2000),
        (0x84, 0x10000),
        (0xa4, OUTPUT + 16),
        (0xa8, width * 120 * 2),
        (0xac, 7),
        (0xb0, width / 16 - 1),
        (0xb4, line - 32),
        (0xb8, (32u32.wrapping_sub(7 * line + 32)) & 0x0fff_ffff),
        (0xbc, 32),
        (0x04, 0x10001),
        (0x84, 0x10001),
    ] {
        write(d, h, DMA + o, v);
    }
    for (o, v) in [(0x00, 0x89), (0x38, 0x60), (0x48, 0), (0x6c, 0x80)] {
        write(d, h, CODEC + o, v);
    }
}

/// An encoded picture at SOURCE, zero-padded to a multiple of 64 bytes.
fn encoded(h: &mut TestHost) -> (Vec<u8>, u32) {
    let mut d = device();
    let source = picture(h);
    start(&mut d, h, 0x10000);
    advance(&mut d, h, 10);
    let n = size(&mut d, h);
    let stream = h.ram[OUTPUT as usize..OUTPUT as usize + n].to_vec();
    h.ram[SOURCE as usize..OUTPUT as usize + 0x10000].fill(0);
    h.ram[SOURCE as usize..SOURCE as usize + n].copy_from_slice(&stream);
    h.irqs.clear();
    (source, n.next_multiple_of(64) as u32)
}

#[test]
fn a_decode_writes_the_packed_picture_through_the_block_program() {
    let mut h = TestHost::new();
    let (source, count) = encoded(&mut h);
    let mut d = device();
    start_decode(&mut d, &mut h, SOURCE, count, 160);
    advance_from_checkpoint(&mut d, &mut h, 20);
    assert_eq!(h.irqs, [(0, 53), (0, 52)]);
    assert_eq!(read(&mut d, &mut h, CODEC + 0x40) & 0xf, 0);
    assert_eq!(read(&mut d, &mut h, DMA + 0x08), 1);
    assert_eq!(read(&mut d, &mut h, DMA + 0x88), 1);
    for y in 0..120 {
        let line = &h.ram[OUTPUT as usize + y * 352..][..352];
        assert!(line[..16].iter().chain(&line[336..]).all(|&b| b == 0));
        for (at, (&expected, &decoded)) in source[y * 320..][..320]
            .iter()
            .zip(&line[16..336])
            .enumerate()
        {
            // Chroma steps between block rows, luma ramps along the line.
            assert!(
                expected.abs_diff(decoded) <= 6,
                "line {y} byte {at}: {expected} {decoded}"
            );
        }
    }
}

#[test]
fn a_decode_outside_the_modeled_law_refuses() {
    let refusal = |count: Option<u32>, width: u32| {
        let mut h = TestHost::new();
        let (_, whole) = encoded(&mut h);
        // An end marker before the tail, as an embedded thumbnail has.
        if count.is_some() {
            h.ram[SOURCE as usize + 100..][..2].copy_from_slice(&[0xff, 0xd9]);
        }
        let mut d = device();
        start_decode(&mut d, &mut h, SOURCE, count.unwrap_or(whole), width);
        h.now = 20;
        let mut cx = h.cx();
        d.advance(&mut cx);
        cx.refusal().unwrap().to_string()
    };
    assert!(refusal(Some(1536), 160).contains("complete stream"));
    assert!(refusal(None, 176).contains("160x120 differs"));
}

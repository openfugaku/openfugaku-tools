use crate::exr_resizer::{ExrResizer, Options};
use fujimod_emulator_devices::Device;
use fujimod_emulator_devices::exr2::irq_routes::Irq;
use fujimod_emulator_devices::test_host::*;

const BASE: u64 = 0xfff35000;
const SOURCE: u32 = 0x8000;
const OUTPUT: u32 = 0x40000;

fn device() -> ExrResizer {
    ExrResizer::new(
        Options {
            base: BASE,
            completion_ticks: 4,
        },
        Irq { core: 0, line: 47 },
    )
    .unwrap()
}

struct Job {
    source_pitch: u32,
    window: [u32; 2],
    output: [u32; 2],
    step: [u32; 2],
    first: [u32; 2],
    count: [u32; 2],
}

fn start(d: &mut ExrResizer, h: &mut TestHost, job: &Job) {
    // The driver's order: reset, format, geometry, steps, enable, start.
    let control = read(d, h, BASE) as u32;
    write(d, h, BASE, control & !0x10000);
    assert_ne!(read(d, h, BASE) & 0x10000, 0);
    let pair = |v: [u32; 2]| v[1] << 16 | v[0];
    for (o, v) in [
        (0x04, 0x00cc_0000),
        (0x10, SOURCE),
        (0x14, job.source_pitch),
        (0x20, OUTPUT),
        (0x24, job.output[0]),
        (0x40, pair(job.first)),
        (0x44, pair(job.count)),
        (0x48, 0x200),
        (0x4c, 0x0008_0008),
        (0x60, job.step[0]),
        (0x64, job.step[1]),
        (0x78, pair(job.window.map(|v| v - 1))),
        (0x7c, pair(job.output.map(|v| v - 1))),
        (0xb8, 1),
    ] {
        write(d, h, BASE + o, v);
    }
    let control = read(d, h, BASE) as u32;
    write(d, h, BASE, control | 0x100);
    assert_eq!(read(d, h, BASE) & 0x100, 0);
}

/// Writes packed pixels of `pitch` per line from a (luma, Cb, Cr) function.
fn fill(h: &mut TestHost, pitch: u32, lines: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) {
    for y in 0..lines {
        for x in (0..pitch).step_by(2) {
            let (a, b) = (pixel(x, y), pixel(x + 1, y));
            let at = (SOURCE + (y * pitch + x) * 2) as usize;
            h.ram[at..at + 4].copy_from_slice(&[a[0], b[0], a[1], a[2]]);
        }
    }
}

#[test]
fn strips_at_step_one_copy_the_centered_picture() {
    let (mut d, mut h) = (device(), TestHost::new());
    // A 48x20 picture with 8 columns and 10 lines of margin.
    let sample = |x: u32, y: u32| (x * 5 + y * 3) as u8;
    fill(&mut h, 64, 40, |x, y| {
        [sample(x, y), sample(x, y) ^ 0x55, sample(x, y) ^ 0xaa]
    });
    for (first, count) in [(0, 32), (32, 16)] {
        h.irqs.clear();
        let job = Job {
            source_pitch: 64,
            window: [64, 40],
            output: [48, 20],
            step: [0x0c00_1000; 2],
            first: [first, 0],
            count: [count, 20],
        };
        start(&mut d, &mut h, &job);
        let now = h.now;
        advance(&mut d, &mut h, now + 3);
        assert!(h.irqs.is_empty());
        advance_from_checkpoint(&mut d, &mut h, now + 4);
        assert_eq!(h.irqs, [(0, 47)]);
    }
    for y in 0..20usize {
        let from = SOURCE as usize + ((y + 10) * 64 + 8) * 2;
        let to = OUTPUT as usize + y * 48 * 2;
        assert_eq!(h.ram[to..to + 96], h.ram[from..from + 96], "line {y}");
    }
    assert_eq!(read(&mut d, &mut h, BASE + 0xb0), 1);
    write(&mut d, &mut h, BASE + 0xb4, 1);
    assert_eq!(read(&mut d, &mut h, BASE + 0xb0), 0);
}

#[test]
fn a_reduction_averages_what_each_sample_covers() {
    let (mut d, mut h) = (device(), TestHost::new());
    // Four columns and two lines per output sample; the margin is loud.
    fill(&mut h, 80, 48, |x, y| {
        if !(8..72).contains(&x) || !(8..40).contains(&y) {
            return [255; 3];
        }
        let (column, row) = ((x - 8) / 4, (y - 8) / 2);
        let around = if (x + y) % 2 == 0 { 3 } else { 0 };
        [
            (column * 9 + row * 4 + around) as u8,
            (40 + column / 2 * 6) as u8,
            (90 + row * 5) as u8,
        ]
    });
    let job = Job {
        source_pitch: 80,
        window: [80, 48],
        output: [16, 16],
        // 4.0 as 1.0 doubled twice and 2.0 as 1.0 doubled once.
        step: [0xcc33_1000, 0x0c11_1000],
        first: [0, 0],
        count: [16, 16],
    };
    start(&mut d, &mut h, &job);
    advance(&mut d, &mut h, 4);
    for y in 0..16u32 {
        for x in 0..16u32 {
            let at = (OUTPUT + y * 32 + x / 2 * 4) as usize;
            let (luma, cb, cr) = (h.ram[at + x as usize % 2], h.ram[at + 2], h.ram[at + 3]);
            assert_eq!(u32::from(luma), x * 9 + y * 4 + 2, "luma ({x},{y})");
            assert_eq!(u32::from(cb), 40 + x / 2 * 6, "Cb ({x},{y})");
            assert_eq!(u32::from(cr), 90 + y * 5, "Cr ({x},{y})");
        }
    }
}

#[test]
fn a_reset_cancels_a_job_and_unmodeled_programs_refuse() {
    let job = Job {
        source_pitch: 32,
        window: [32, 32],
        output: [16, 16],
        step: [0x0c00_1000; 2],
        first: [0, 0],
        count: [16, 16],
    };
    let (mut d, mut h) = (device(), TestHost::new());
    start(&mut d, &mut h, &job);
    write(&mut d, &mut h, BASE, 1);
    assert_eq!(d.next_deadline(0), None);

    for (offset, value, reason) in [
        (0x04, 0x00cc_0001, "packed 4:2:2"),
        (0x68, 1, "+0x68"),
        (0x60, 0x0c00_4000, "source window"),
        (0x44, 0x0010_0012, "outside its output"),
        (0x14, 16, "pitch"),
    ] {
        let (mut d, mut h) = (device(), TestHost::new());
        start(&mut d, &mut h, &job);
        write(&mut d, &mut h, BASE + offset, value);
        h.now = 4;
        let mut cx = h.cx();
        d.advance(&mut cx);
        let refusal = cx.refusal().unwrap();
        assert!(refusal.contains(reason), "{offset:#x}: {refusal}");
        assert!(h.irqs.is_empty());
    }
}

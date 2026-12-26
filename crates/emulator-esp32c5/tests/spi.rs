#![cfg(not(target_arch = "wasm32"))]

use fujimod_emulator_devices::{
    exr2::gpio::{self, Gpio},
    graph::DeviceGraph,
    parts::pins::Pin,
    test_host::ram::Ram,
};
use fujimod_emulator_esp32c5::{Accessory, Framing};
use fujimod_emulator_exr2_boot_serial::{BootSerialBlocks, Wiring};
use fujimod_emulator_exr2_plan::serial::{Options, PinLevel, Spi0Connection};
use fujimod_emulator_parts_io::spi::{Endpoint, Shift};

fn image(words: &[u32]) -> Vec<u8> {
    words.iter().copied().flat_map(u32::to_le_bytes).collect()
}

// RV32I polling program. The running sum lives exclusively in guest a0.
fn program() -> Vec<u8> {
    image(&[
        0x600812b7, // lui t0, 0x60081
        0x04000337, // lui t1, 0x4000
        0x0e62a023, // sw t1, SLAVE(t0)
        0x18000337, // lui t1, 0x18000
        0x00130313, // addi t1, t1, 1
        0x0062a823, // sw t1, USER(t0)
        0x00700313, // li t1, 7
        0x0062ae23, // sw t1, MS_DLEN(t0)
        0x010003b7, // lui t2, 0x1000
        0x00001e37, // lui t3, 1
        0x00000513, // li a0, 0
        0x08a2ac23, // loop: sw a0, W0(t0)
        0x03c2ac23, // sw t3, INT_CLR(t0)
        0x0072a023, // sw t2, CMD(t0)
        0x03c2ae83, // poll: lw t4, INT_RAW(t0)
        0x01cefeb3, // and t4, t4, t3
        0xfe0e8ce3, // beqz t4, poll
        0x0982ae83, // lw t4, W0(t0)
        0x01d50533, // add a0, a0, t4
        0x0ff57513, // andi a0, a0, 255
        0xfddff06f, // j loop
    ])
}

const SPI: u64 = 0xfff8_4000;

fn serial(rate: u32) -> DeviceGraph {
    wired(rate).0
}

fn wired(rate: u32) -> (DeviceGraph, Gpio) {
    let select = PinLevel {
        pin: Pin { port: 11, pin: 2 },
        high: false,
    };
    let gpio = Gpio::new(
        gpio::Options {
            input_levels: [0; 16],
            output_levels: vec![gpio::InitialOutput {
                pin: select.pin,
                high: false,
            }],
            high_port_input_levels: None,
        },
        gpio::Wiring { irqs: vec![] },
    )
    .unwrap();
    let peer = Accessory::new(&program(), 0, rate.try_into().unwrap(), Framing::EachByte).unwrap();
    let blocks = BootSerialBlocks::with_spi0(
        Options {
            transfer_ticks: 4,
            max_program_bytes: 1024,
            spi0: Some(Spi0Connection {
                required: [0xc0, 0x30, 0],
                selection: select,
                presence: select,
            }),
        },
        Wiring { gpio: gpio.pads() },
        Box::new(peer),
    )
    .unwrap();
    let mut graph = DeviceGraph::new();
    for (mapping, device) in blocks.devices() {
        if let Some(m) = mapping {
            graph.register(m.base, m.size, device).unwrap();
        } else {
            graph.attach(device);
        }
    }
    (graph, gpio)
}

fn exchange() -> Vec<(u64, u64)> {
    let mut graph = serial(1);
    let mut host = Ram::new(4096);
    let index = graph.at(SPI).unwrap();
    let spi = &mut graph.nodes[index].device;
    assert!(spi.checkpoint().is_err());
    for (offset, value) in [(0, 0xc0), (4, 0x30), (8, 0)] {
        let mut cx = host.cx();
        spi.write(&mut cx, SPI + offset, 4, value);
        assert_eq!(cx.take_refusal(), None);
    }
    let mut trace = vec![];
    for byte in [0x12, 0x34, 0xff, 0] {
        host.now += 32;
        {
            let mut cx = host.cx();
            graph.nodes[index]
                .device
                .write(&mut cx, SPI + 0x1c, 4, byte);
            assert_eq!(cx.take_refusal(), None);
        }
        for delta in [3, 1] {
            host.now += delta;
            for node in &mut graph.nodes {
                let mut cx = host.cx();
                node.device.advance(&mut cx);
                assert_eq!(cx.take_refusal(), None);
            }
            let mut cx = host.cx();
            assert_eq!(
                graph.nodes[index].device.read(&mut cx, SPI, 4) & 1,
                u64::from(delta == 3)
            );
            assert_eq!(cx.take_refusal(), None);
        }
        let now = host.now;
        let mut cx = host.cx();
        trace.push((now, graph.nodes[index].device.read(&mut cx, SPI + 0x18, 4)));
        assert_eq!(cx.take_refusal(), None);
    }
    trace
}

#[test]
fn checksum_returns_on_the_next_byte_on_two_cold_boots() {
    let trace = exchange();
    assert_eq!(trace, [(36, 0), (72, 0x12), (108, 0x46), (144, 0x45)]);
    assert_eq!(exchange(), trace);
}

#[test]
fn guest_must_arm_before_the_first_edge() {
    let mut peer = Accessory::new(&program(), 0, 1.try_into().unwrap(), Framing::EachByte).unwrap();
    let mut host = Ram::new(4096);
    assert!(
        peer.advance(&mut host.cx(), 0)
            .unwrap_err()
            .contains("not armed")
    );
    assert!(
        peer.advance(&mut host.cx(), 13)
            .unwrap_err()
            .contains("not armed")
    );
    peer.advance(&mut host.cx(), 14).unwrap();
    assert!(
        peer.advance(&mut host.cx(), 13)
            .unwrap_err()
            .contains("backwards")
    );
}

#[test]
fn unsupported_register_stops_the_guest() {
    // lui t0, 0x60081; lw t4, 4(t0)
    let mut peer = Accessory::new(
        &image(&[0x600812b7, 0x0042ae83]),
        0,
        1.try_into().unwrap(),
        Framing::EachByte,
    )
    .unwrap();
    let mut host = Ram::new(4096);
    let fault = peer.advance(&mut host.cx(), 8).unwrap_err();
    assert!(fault.contains("SPI2 read +0x4"), "{fault}");
    assert_eq!(peer.advance(&mut host.cx(), 9).unwrap_err(), fault);
}

#[test]
fn arm_polls_spi0_while_the_rv32_guest_accumulates_bytes() {
    use fujimod_emulator_cpu::{Cpu, Mmio, Model, Run, arm};
    use fujimod_emulator_cpu_unicorn::Library;
    use std::ffi::c_void;

    struct Bus {
        graph: DeviceGraph,
        spi: usize,
        host: Ram,
        fault: Option<String>,
    }
    impl Bus {
        fn access(&mut self, offset: u64, size: u32, write: Option<u64>) -> u64 {
            let device = &mut self.graph.nodes[self.spi].device;
            let mut cx = self.host.cx();
            let result = if let Some(word) = write {
                device.write(&mut cx, SPI + offset, size as u8, word);
                0
            } else {
                device.read(&mut cx, SPI + offset, size as u8)
            };
            self.fault = cx.take_refusal();
            result
        }
    }
    // The ARM guest configures the shifter, sends three bytes and clocks out
    // the sum. The only wait in each exchange is the SPI0 busy-bit loop.
    let mut code = vec![
        0xe3040000, 0xe34f0ff8, // movw/movt r0, SPI
        0xe3a010c0, 0xe5801000, // mov r1,#0xc0; str r1,[r0]
        0xe3a01030, 0xe5801004, // mov r1,#0x30; str r1,[r0,#4]
    ];
    for byte in [0x12, 0x34, 0xff, 0] {
        code.extend([
            0xe3a01000 | byte, // mov r1,#byte
            0xe580101c,        // str r1,[r0,#28]
            0xe5902000,        // poll: ldr r2,[r0]
            0xe3120001,        // tst r2,#1
            0x1afffffc,        // bne poll
            0xe5903018,        // ldr r3,[r0,#24]
        ]);
    }
    let graph = serial(8);
    let mut bus = Bus {
        spi: graph.at(SPI).unwrap(),
        graph,
        host: Ram::new(4096),
        fault: None,
    };
    let cpu = Library::linked()
        .unwrap()
        .open(Model::CortexR5F, 1 << 20)
        .unwrap();
    cpu.map_zeroed(0x1000, 4096, 7).unwrap();
    cpu.write_memory(0x1000, &image(&code)).unwrap();
    // SAFETY: bus outlives cpu and is accessed exclusively by synchronous
    // callbacks during each single-instruction slice. No host borrow spans run.
    unsafe {
        cpu.map_mmio(
            SPI,
            4096,
            Mmio {
                data: std::ptr::from_mut(&mut bus).cast::<c_void>(),
                read: |offset, size, data| (&mut *data.cast::<Bus>()).access(offset, size, None),
                write: |offset, size, value, data| {
                    (&mut *data.cast::<Bus>()).access(offset, size, Some(value));
                },
            },
        )
        .unwrap();
    }
    let mut pc = 0x1000;
    // Six setup instructions, then four transfers with two polling iterations.
    for tick in 0..42 {
        bus.host.now = tick;
        for node in &mut bus.graph.nodes {
            let mut cx = bus.host.cx();
            node.device.advance(&mut cx);
            assert_eq!(cx.take_refusal(), None);
        }
        cpu.run(Run {
            begin: pc,
            until: None,
            instructions: Some(1),
            watchdog_us: 0,
        })
        .unwrap();
        assert_eq!(bus.fault, None);
        let mut bytes = [0; 4];
        cpu.read_register(arm::PC, &mut bytes).unwrap();
        pc = u32::from_le_bytes(bytes).into();
    }
    assert_eq!(pc, 0x1000 + code.len() as u64 * 4);
    let mut reply = [0; 4];
    cpu.read_register(arm::CORE[3], &mut reply).unwrap();
    assert_eq!(u32::from_le_bytes(reply), 0x45);
}

// These budgets count model ticks. The GPIO fixture and four-tick shifter
// deliberately have no conversion to wall time or a particular divider.
#[test]
fn bounded_shift_releases_selection_and_recovers_after_timeout() {
    use fujimod_emulator_devices::{Device, parts::pins::Pins};

    const SELECT: Pin = Pin { port: 11, pin: 2 };
    let (mut graph, mut gpio) = wired(1);
    let mut pads = gpio.pads();
    let mut host = Ram::new(4096);
    let index = graph.at(SPI).unwrap();

    let mut shift = |now: u64, budget: u64, command: u64, present: bool| {
        host.now = now;
        let mut cx = host.cx();
        pads.input(&mut cx, SELECT, !present).unwrap();
        gpio.write(&mut cx, 0xfff8_92c0, 4, 0x40000);
        let device = &mut graph.nodes[index].device;
        for (offset, value) in [(0, 0xc0), (4, 0x30), (8, 0), (0x1c, command)] {
            device.write(&mut cx, SPI + offset, 4, value);
        }
        let refusal = cx.take_refusal();
        let mut result = Err("timeout".to_string());
        if let Some(message) = refusal {
            result = Err(message);
        } else {
            for _ in 0..budget {
                host.now += 1;
                for node in &mut graph.nodes {
                    let mut cx = host.cx();
                    node.device.advance(&mut cx);
                    assert_eq!(cx.take_refusal(), None);
                }
                let mut cx = host.cx();
                let device = &mut graph.nodes[index].device;
                if device.read(&mut cx, SPI + 0x10, 4) & 31 != 0 {
                    result = Ok(device.read(&mut cx, SPI + 0x18, 4));
                    assert_eq!(cx.take_refusal(), None);
                    break;
                }
            }
        }
        let mut cx = host.cx();
        let device = &mut graph.nodes[index].device;
        if result.is_err() {
            // Exercise the modeled controller's existing cancel semantics.
            device.write(&mut cx, SPI + 8, 4, 1 << 28);
            device.write(&mut cx, SPI + 8, 4, 0);
        }
        device.write(&mut cx, SPI, 4, 0x40);
        gpio.write(&mut cx, 0xfff8_92c0, 4, 0x40004);
        assert_eq!(pads.output_level(SELECT).unwrap(), Some(true));
        assert_eq!(cx.take_refusal(), None);
        // Walk past the old deadline, checking for a stale completion.
        host.now += 6;
        for node in &mut graph.nodes {
            let mut cx = host.cx();
            node.device.advance(&mut cx);
            assert_eq!(cx.take_refusal(), None);
        }
        let mut cx = host.cx();
        let device = &mut graph.nodes[index].device;
        assert_eq!(device.read(&mut cx, SPI, 4), 0x40);
        assert_eq!(device.read(&mut cx, SPI + 0x10, 4) & 31, 0);
        assert_eq!(cx.take_refusal(), None);
        result
    };

    assert!(shift(0, 4, 1, false).unwrap_err().contains("presence"));
    assert!(shift(8, 4, 2, true).unwrap_err().contains("not armed"));
    assert_eq!(shift(20, 3, 4, true), Err("timeout".into()));
    assert_eq!(shift(40, 4, 0x12, true), Ok(0));
    assert_eq!(shift(72, 4, 0x34, true), Ok(0x12));
    assert_eq!(shift(104, 4, 0, true), Ok(0x46));
}

#[test]
fn guest_does_not_retire_past_a_bus_edge() {
    use fujimod_emulator_esp32c5::machine::Machine;

    let mut guest = Machine::bare(&program()).unwrap();
    for edge in 1..=32 {
        guest.run_instructions(1).unwrap();
        assert_eq!(guest.cpu().retired(), edge);
    }
}

#[test]
fn selected_frame_uses_all_sixteen_words_and_rearms_only_after_release() {
    let mut peer =
        Accessory::new(&program(), 0, 1.try_into().unwrap(), Framing::ChipSelect).unwrap();
    let mut host = Ram::new(4096);
    let shift = |word| Shift {
        word,
        bits: 8,
        receive: true,
    };
    assert!(peer.end_transfer().is_err());
    for i in 0..64 {
        let at = 32 + 32 * i;
        peer.advance(&mut host.cx(), at).unwrap();
        assert_eq!(
            peer.transfer(&mut host.cx(), shift(i as u16 + 1), at + 4)
                .unwrap(),
            0
        );
    }
    // Even with time to poll, no next transaction can start under the same CS.
    assert!(
        peer.transfer(&mut host.cx(), shift(0), 2112)
            .unwrap_err()
            .contains("64-byte")
    );
    peer.end_transfer().unwrap();
    assert!(peer.advance(&mut host.cx(), 2112).is_err());
    // The guest replaces W0 with its running sum. W1 through W15
    // hold exactly the preceding receive bytes, in little-endian order.
    for i in 0..64 {
        let at = 2144 + 32 * i;
        peer.advance(&mut host.cx(), at).unwrap();
        let reply = peer.transfer(&mut host.cx(), shift(0), at + 4).unwrap();
        assert_eq!(
            reply,
            match i {
                0 => 1,
                1..=3 => 0,
                _ => i as u16 + 1,
            }
        );
    }
    peer.end_transfer().unwrap();
    assert!(peer.end_transfer().is_err());
}

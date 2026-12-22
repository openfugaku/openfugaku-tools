#![cfg(not(target_arch = "wasm32"))]

use fujimod_emulator_devices::{
    exr2::gpio::{self, Gpio},
    graph::DeviceGraph,
    parts::pins::Pin,
    test_host::ram::Ram,
};
use fujimod_emulator_esp32c5::Accessory;
use fujimod_emulator_exr2_boot_serial::{BootSerialBlocks, Wiring};
use fujimod_emulator_exr2_plan::serial::{Options, PinLevel, Spi0Connection};
use fujimod_emulator_parts_io::spi::Endpoint;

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

fn exchange() -> Vec<(u64, u64)> {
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
    let peer = Accessory::new(&program(), 0, 1.try_into().unwrap()).unwrap();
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
    let mut host = Ram::new(4096);
    const SPI: u64 = 0xfff8_4000;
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
    let mut peer = Accessory::new(&program(), 0, 1.try_into().unwrap()).unwrap();
    let mut host = Ram::new(4096);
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
    let mut peer =
        Accessory::new(&image(&[0x600812b7, 0x0042ae83]), 0, 1.try_into().unwrap()).unwrap();
    let mut host = Ram::new(4096);
    let fault = peer.advance(&mut host.cx(), 8).unwrap_err();
    assert!(fault.contains("SPI2 read +0x4"), "{fault}");
    assert_eq!(peer.advance(&mut host.cx(), 9).unwrap_err(), fault);
}

#![cfg(not(target_arch = "wasm32"))]
//! The Wi-Fi MAC at its registers: filters, acknowledgments, the receive
//! ring, and a transmitted frame's fate.
use fujimod_emulator_cpu_unicorn::rv32::Memory;
use fujimod_emulator_esp32c5::{
    SRAM,
    dma::Space,
    registers::Registers,
    wifi::{Frame, Rate, Wifi},
};

const MAC: u32 = 0x600a_4000;
const MHZ: u32 = 5745;
const OURS: [u8; 6] = [2, 0, 0, 0, 0, 5];
const PEER: [u8; 6] = [2, 0, 0, 0, 0, 9];
const NETWORK: [u8; 6] = [2, 0, 0, 0, 0, 1];
const RING: u32 = SRAM + 0x100;
const BUFFER: u32 = SRAM + 0x1000;
const OWNER: u32 = 1 << 31;

struct Bench {
    wifi: Wifi,
    regs: Registers,
    sram: Memory,
}

impl Bench {
    /// Interface 0 filters by address and network, over one receive buffer.
    fn new() -> Self {
        let mut bench = Self {
            wifi: Wifi::default(),
            regs: Registers::default(),
            sram: Memory::new(0x8000, 0),
        };
        let mut identify = |at: u32, address: [u8; 6], valid: u32| {
            let [a, b, c, d, e, f] = address;
            bench.regs.set(at, u32::from_le_bytes([a, b, c, d]));
            bench
                .regs
                .set(at + 4, u32::from_le_bytes([e, f, 0, 0]) | valid);
        };
        identify(MAC, NETWORK, 1 << 31);
        identify(MAC + 0x5c, OURS, 1 << 16);
        bench.regs.set(MAC + 0xd8, 0x285);
        bench.regs.set(MAC + 0xc40, u32::MAX);
        bench.words(RING, &[OWNER | 1024, BUFFER, 0]);
        bench.write(MAC + 0x84, RING);
        bench.regs.set(MAC + 0x80, 1 << 31);
        bench
    }

    fn words(&self, at: u32, words: &[u32]) {
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        self.sram.write((at - SRAM) as usize, &bytes).expect("SRAM");
    }

    fn write(&mut self, address: u32, value: u32) {
        self.regs.set(address, value);
        let space = Space {
            sram: &self.sram,
            flash: None,
            mmu: &[0; _],
        };
        self.wifi
            .write(address, value, 0, MHZ, &mut self.regs, &space)
            .expect("register write");
    }

    fn run(&mut self, now: u64) {
        let space = Space {
            sram: &self.sram,
            flash: None,
            mmu: &[0; _],
        };
        self.wifi
            .advance(now, MHZ, &mut self.regs, &space)
            .expect("air");
    }

    fn hear(&mut self, to: [u8; 6], network: [u8; 6], mhz: u32) {
        let bytes = data(to, PEER, network);
        self.wifi.receive(Frame {
            end: 1_000,
            mhz,
            rate: Rate::Ofdm(6),
            rssi: -40,
            bytes,
        });
        self.run(1_000);
    }

    fn filled(&self) -> Option<Vec<u8>> {
        let mut word = [0; 4];
        self.sram
            .read((RING - SRAM) as usize, &mut word)
            .expect("SRAM");
        let word = u32::from_le_bytes(word);
        (word & OWNER == 0).then(|| {
            let mut bytes = vec![0; (word >> 14 & 0x3fff) as usize];
            self.sram
                .read((BUFFER - SRAM) as usize, &mut bytes)
                .expect("SRAM");
            bytes
        })
    }

    /// Queue 0 sends a frame to the peer; the driver's status code.
    fn send(&mut self) -> u32 {
        let frame = data(PEER, OURS, NETWORK);
        let length = frame.len() as u32 + 4;
        let mut bytes = length.to_le_bytes().to_vec();
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(&frame);
        let size = bytes.len() as u32;
        self.sram
            .write((BUFFER - SRAM) as usize, &bytes)
            .expect("SRAM");
        self.words(RING, &[OWNER | 1 << 30 | size << 14 | size, BUFFER, 0]);
        // OFDM 6 Mbit/s is rate code 11.
        self.regs.set(MAC + 0x14b0, 11 << 12 | length);
        self.write(MAC + 0xd6c, 3 << 30 | RING & 0xf_ffff);
        let done = self.wifi.deadline().expect("a frame in flight");
        self.run(done - 1);
        assert!(self.wifi.sent.is_empty());
        self.run(done);
        assert_eq!(
            self.wifi.sent.pop_front().expect("a sent frame").bytes,
            frame
        );
        assert_eq!(self.regs.get(MAC + 0xcb8), 1);
        self.regs.get(MAC + 0x1518) >> 12 & 0xf
    }
}

fn data(to: [u8; 6], from: [u8; 6], network: [u8; 6]) -> Vec<u8> {
    let mut frame = vec![0x08, 0, 0, 0];
    frame.extend([to, from, network].concat());
    frame.extend([0, 0]);
    frame.extend(b"payload");
    frame
}

#[test]
fn a_frame_for_us_is_stored_and_acknowledged() {
    let mut bench = Bench::new();
    bench.hear(OURS, NETWORK, MHZ);
    let bytes = bench.filled().expect("a received frame");
    let frame = data(OURS, PEER, NETWORK);
    assert_eq!(bytes[0] as i8, -40);
    assert_eq!(bytes[3], 1 << 4, "matched interface 0");
    assert_eq!(bytes[64..64 + frame.len()], frame);
    assert_eq!(bytes.len(), 64 + frame.len() + 4);
    assert_eq!(bench.wifi.acknowledged, [(1_000, PEER)]);
    assert!(Wifi::interrupt(&bench.regs));
}

#[test]
fn another_network_is_heard_only_by_the_sniffer_and_never_acknowledged() {
    let mut bench = Bench::new();
    bench.hear(OURS, PEER, MHZ);
    assert!(bench.filled().is_none());
    bench.regs.set(MAC + 0xe4, 1 << 17);
    bench.hear(OURS, PEER, MHZ);
    assert_eq!(bench.filled().expect("a sniffed frame")[3], 1 << 7);
    assert!(bench.wifi.acknowledged.is_empty());
}

#[test]
fn another_channel_is_silent() {
    let mut bench = Bench::new();
    bench.hear(OURS, NETWORK, 5180);
    assert!(bench.filled().is_none());
    assert!(bench.wifi.acknowledged.is_empty());
}

#[test]
fn a_full_ring_loses_the_frame() {
    let mut bench = Bench::new();
    bench.hear(OURS, NETWORK, MHZ);
    bench.hear(OURS, NETWORK, MHZ);
    assert_eq!(bench.wifi.overruns, 1);
}

#[test]
fn transmission_reports_whether_the_peer_answered() {
    let mut bench = Bench::new();
    assert_eq!(bench.send(), 5, "acknowledgment timeout");
    let mut bench = Bench::new();
    bench.wifi.stations.insert(PEER);
    assert_eq!(bench.send(), 0);
}

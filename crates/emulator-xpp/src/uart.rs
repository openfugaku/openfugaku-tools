//! A 16550-compatible UART (Synopsys DesignWare APB UART) with a flash
//! microcontroller on its line.
//!
//! X-H1 2.15's UART driver supplies the register contract (static analysis):
//! +0x00 receive/transmit data, or the divisor's low byte while line control
//! bit 7 is set; +0x04 interrupt enable (bit 0 received data, bit 1 transmit
//! empty), or the divisor's high byte; +0x08 interrupt identification on a
//! read (0xc7bf00 acts on 2, 4, 6, 7 and 0xc) and FIFO control on a write;
//! +0x0c line control; +0x10 modem control; +0x14 line status (0xc7cc38
//! tests bits 5 and 6); +0x7c UART status. The driver fills the transmit
//! register while line status bit 5 is set and reads data while bit 0 is
//! set. The FIFO depth and the clock are declared.
//!
//! A character takes its programmed number of bits at the programmed
//! divisor. Received characters interrupt at the programmed FIFO trigger,
//! and after four character times without one ("character timeout"). A
//! character that arrives while the receive FIFO is full is refused rather
//! than lost.
use crate::programmer::Programmer;
use fujimod_emulator_devices::{Cx, Device};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// Register window size in bytes.
pub const WINDOW: u64 = 0x1000;
const DATA: u64 = 0;
const INTERRUPT_ENABLE: u64 = 4;
const IDENTIFICATION: u64 = 8;
const LINE_CONTROL: u64 = 0xc;
const MODEM_CONTROL: u64 = 0x10;
const LINE_STATUS: u64 = 0x14;
const STATUS: u64 = 0x7c;
const DIVISOR_LATCH: u8 = 0x80;
const RECEIVED: u8 = 1;
const EMPTY: u8 = 2;
/// With the line-status and modem-status enables, whose conditions (a line
/// error, a modem input change) the modeled line never has.
const ENABLES: u8 = 0xf;

/// Declared base, interrupt line, FIFO depth and clock.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub base: u64,
    pub irq: u32,
    pub fifo: usize,
    /// Ticks of one bit at divisor 1.
    pub bit_ticks: u64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    enable: u8,
    fifo_control: u8,
    line_control: u8,
    modem_control: u8,
    divisor: u16,
    transmit: VecDeque<u8>,
    /// The character on the line and the tick its last bit ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shifting: Option<(u8, u64)>,
    /// The transmit FIFO emptied since the driver last looked.
    emptied: bool,
    receive: VecDeque<u8>,
    /// Characters the peer sends, and the tick each arrives.
    arriving: VecDeque<(u8, u64)>,
    /// Tick the character timeout interrupts at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timeout: Option<u64>,
    timed_out: bool,
    interrupt: bool,
}

pub struct Uart {
    options: Options,
    peer: Arc<Mutex<Programmer>>,
    state: State,
}
impl Uart {
    pub fn new(options: Options, peer: Arc<Mutex<Programmer>>) -> Result<Self, String> {
        if options.base & 0xfff != 0
            || !(1..=256).contains(&options.fifo)
            || options.bit_ticks == 0
            || options.bit_ticks > 1 << 20
        {
            return Err("Invalid UART base, FIFO depth or clock".into());
        }
        Ok(Self {
            options,
            peer,
            state: State::default(),
        })
    }
    fn fifo(&self) -> bool {
        self.state.fifo_control & 1 != 0
    }
    fn depth(&self) -> usize {
        if self.fifo() { self.options.fifo } else { 1 }
    }
    /// Received characters that interrupt.
    fn trigger(&self) -> usize {
        let depth = self.options.fifo;
        match self.state.fifo_control >> 6 {
            _ if !self.fifo() => 1,
            0 => 1,
            1 => (depth / 4).max(1),
            2 => (depth / 2).max(1),
            _ => depth.saturating_sub(2).max(1),
        }
    }
    /// Ticks of one character: start, data, parity and stop bits.
    fn character(&self) -> u64 {
        let control = self.state.line_control;
        let bits = 1
            + (5 + u64::from(control & 3))
            + u64::from(control >> 3 & 1)
            + (1 + u64::from(control >> 2 & 1));
        bits * u64::from(self.state.divisor.max(1)) * self.options.bit_ticks
    }
    fn identification(&self) -> u8 {
        let state = &self.state;
        if state.enable & RECEIVED != 0 && state.receive.len() >= self.trigger() {
            4
        } else if state.enable & RECEIVED != 0 && state.timed_out {
            0xc
        } else if state.enable & EMPTY != 0 && state.emptied {
            2
        } else {
            1
        }
    }
    fn line_status(&self) -> u8 {
        let state = &self.state;
        u8::from(!state.receive.is_empty())
            | u8::from(state.transmit.is_empty()) << 5
            | u8::from(state.transmit.is_empty() && state.shifting.is_none()) << 6
    }
    fn status(&self) -> u8 {
        let state = &self.state;
        u8::from(state.shifting.is_some())
            | u8::from(state.transmit.len() < self.depth()) << 1
            | u8::from(state.transmit.is_empty()) << 2
            | u8::from(!state.receive.is_empty()) << 3
            | u8::from(state.receive.len() >= self.depth()) << 4
    }
    fn route(&mut self, cx: &mut Cx<'_>) {
        let level = self.identification() != 1;
        if level != self.state.interrupt {
            self.state.interrupt = level;
            cx.set_irq(self.options.irq, level);
        }
    }
    /// The character timeout runs again from `now`.
    fn restart_timeout(&mut self, now: u64) {
        self.state.timed_out = false;
        self.state.timeout =
            (self.fifo() && !self.state.receive.is_empty()).then(|| now + 4 * self.character());
    }
    fn shift(&mut self, now: u64) {
        if self.state.shifting.is_none()
            && let Some(byte) = self.state.transmit.pop_front()
        {
            self.state.shifting = Some((byte, now + self.character()));
            self.state.emptied |= self.state.transmit.is_empty();
        }
    }
    /// Lines and FIFOs up to now, in tick order.
    fn settle(&mut self, cx: &mut Cx<'_>) {
        let now = cx.now();
        while let Some((byte, at)) = self.state.shifting.filter(|(_, at)| *at <= now) {
            self.state.shifting = None;
            let reply = match self.peer.lock().unwrap().receive(byte) {
                Ok(reply) => reply,
                Err(error) => return cx.fail(error),
            };
            if let Some((delay, bytes)) = reply {
                let character = self.character();
                let start = self
                    .state
                    .arriving
                    .back()
                    .map_or(at, |(_, last)| at.max(*last))
                    + delay;
                self.state.arriving.extend(
                    bytes
                        .into_iter()
                        .zip(1..)
                        .map(|(byte, n)| (byte, start + n * character)),
                );
            }
            self.shift(at);
        }
        while self
            .state
            .arriving
            .front()
            .is_some_and(|(_, at)| *at <= now)
        {
            let (byte, at) = self.state.arriving.pop_front().unwrap();
            if self.state.receive.len() >= self.depth() {
                return cx.fail("UART receive FIFO overrun");
            }
            self.state.receive.push_back(byte);
            self.restart_timeout(at);
        }
        if self.state.timeout.is_some_and(|at| at <= now) {
            self.state.timeout = None;
            self.state.timed_out = true;
        }
        self.route(cx);
    }
    fn check(&self, state: &State) -> Result<(), String> {
        if state.transmit.len() > self.options.fifo || state.receive.len() > self.options.fifo {
            return Err("UART checkpoint exceeds the declared FIFO".into());
        }
        Ok(())
    }
}
impl Device for Uart {
    fn name(&self) -> &'static str {
        "xpp-uart"
    }
    fn read(&mut self, cx: &mut Cx<'_>, address: u64, size: u8) -> u64 {
        if size != 4 {
            cx.unmodeled();
            return 0;
        }
        self.settle(cx);
        let latch = self.state.line_control & DIVISOR_LATCH != 0;
        let value = match address - self.options.base {
            DATA if latch => self.state.divisor as u8,
            DATA => {
                let Some(byte) = self.state.receive.pop_front() else {
                    // The holding register is empty: the driver tests line
                    // status first, so what it holds then is not known.
                    cx.unsupported("UART data read without a received character");
                    return 0;
                };
                self.restart_timeout(cx.now());
                byte
            }
            INTERRUPT_ENABLE if latch => (self.state.divisor >> 8) as u8,
            INTERRUPT_ENABLE => self.state.enable,
            IDENTIFICATION => {
                let id = self.identification();
                if id == 2 {
                    self.state.emptied = false;
                }
                id | if self.fifo() { 0xc0 } else { 0 }
            }
            LINE_CONTROL => self.state.line_control,
            MODEM_CONTROL => self.state.modem_control,
            LINE_STATUS => self.line_status(),
            STATUS => self.status(),
            _ => {
                cx.unmodeled();
                0
            }
        };
        self.route(cx);
        value.into()
    }
    fn write(&mut self, cx: &mut Cx<'_>, address: u64, size: u8, value: u64) {
        if size != 4 || value > 0xff {
            return cx.unmodeled();
        }
        self.settle(cx);
        let value = value as u8;
        let latch = self.state.line_control & DIVISOR_LATCH != 0;
        match address - self.options.base {
            DATA if latch => self.state.divisor = self.state.divisor & 0xff00 | u16::from(value),
            DATA => {
                if self.state.transmit.len() >= self.depth() {
                    return cx.fail("UART transmit FIFO overrun");
                }
                self.state.emptied = false;
                self.state.transmit.push_back(value);
                self.shift(cx.now());
            }
            INTERRUPT_ENABLE if latch => {
                self.state.divisor = self.state.divisor & 0xff | u16::from(value) << 8;
            }
            INTERRUPT_ENABLE if value & !ENABLES == 0 => {
                // Enabling the transmit interrupt with an empty FIFO raises it.
                if value & !self.state.enable & EMPTY != 0 && self.state.transmit.is_empty() {
                    self.state.emptied = true;
                }
                self.state.enable = value;
            }
            IDENTIFICATION => {
                if value & 2 != 0 || value & 1 == 0 {
                    self.state.receive.clear();
                    self.state.timeout = None;
                    self.state.timed_out = false;
                }
                if value & 4 != 0 || value & 1 == 0 {
                    self.state.transmit.clear();
                }
                self.state.fifo_control = value & !6;
            }
            LINE_CONTROL => self.state.line_control = value,
            MODEM_CONTROL if value == 0 => self.state.modem_control = value,
            _ => return cx.unmodeled(),
        }
        self.route(cx);
    }
    fn advance(&mut self, cx: &mut Cx<'_>) {
        self.settle(cx);
    }
    fn next_deadline(&self, _now: u64) -> Option<u64> {
        [
            self.state.shifting.map(|(_, at)| at),
            self.state.arriving.front().map(|(_, at)| *at),
            self.state.timeout,
        ]
        .into_iter()
        .flatten()
        .min()
    }
    fn save(&self) -> Value {
        serde_json::json!({ "uart": self.state, "peer": self.peer.lock().unwrap().state() })
    }
    fn restore(&mut self, value: &Value) -> Result<(), String> {
        let state: State =
            serde_json::from_value(value["uart"].clone()).map_err(|e| e.to_string())?;
        let peer = serde_json::from_value(value["peer"].clone()).map_err(|e| e.to_string())?;
        self.check(&state)?;
        self.peer.lock().unwrap().restore(peer)?;
        self.state = state;
        Ok(())
    }
    fn checkpoint(&self) -> Result<fujimod_emulator_devices::checkpoint::Checkpoint, String> {
        let peer = self.peer.lock().map_err(|_| "UART peer poisoned")?;
        fujimod_emulator_devices::checkpoint::Checkpoint::encode(
            self.name(),
            &(&self.state, peer.state()),
        )
    }
    fn validate_checkpoint(
        &self,
        saved: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String> {
        let (state, peer): (State, crate::programmer::State) = saved.decode(self.name())?;
        self.check(&state)?;
        self.peer.lock().unwrap().check(&peer)
    }
    fn restore_checkpoint(
        &mut self,
        saved: &fujimod_emulator_devices::checkpoint::Checkpoint,
    ) -> Result<(), String> {
        let (state, peer): (State, crate::programmer::State) = saved.decode(self.name())?;
        self.check(&state)?;
        self.peer.lock().unwrap().restore(peer)?;
        self.state = state;
        Ok(())
    }
    fn fingerprint(&self) -> Result<Value, String> {
        Ok(self.checkpoint()?.state())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::programmer::{self, Wiring};
    use fujimod_emulator_devices::test_host::recording::RecordingHost;
    use fujimod_emulator_ip::socionext::gpio::{Gpio, Pins, SharedPins};

    const BASE: u64 = 0xfff1_d000;
    const GPIO: u64 = 0xfff0_c000;
    const IRQ: u32 = 66;

    fn write(d: &mut dyn Device, h: &mut RecordingHost, address: u64, value: u64) {
        let mut cx = Cx::new(h, 0, 0, 0);
        d.write(&mut cx, address, 4, value);
        assert_eq!(cx.refusal(), None);
    }
    fn read(d: &mut dyn Device, h: &mut RecordingHost, address: u64) -> u64 {
        let mut cx = Cx::new(h, 0, 0, 0);
        let value = d.read(&mut cx, address, 4);
        assert_eq!(cx.refusal(), None);
        value
    }
    fn setup() -> (Uart, Gpio, RecordingHost, SharedPins) {
        let pins = Pins::new([0; 16]);
        let peer = Programmer::connect(
            &pins,
            programmer::Options {
                wiring: Wiring {
                    reset: (11, 12),
                    boot: (9, 0),
                },
                blocks: 2,
                reply_ticks: 1000,
            },
        )
        .unwrap();
        let options = Options {
            base: BASE,
            irq: IRQ,
            fifo: 16,
            bit_ticks: 64,
        };
        let uart = Uart::new(options, peer).unwrap();
        let gpio = Gpio::new(GPIO, pins.clone()).unwrap();
        (uart, gpio, RecordingHost::default(), pins)
    }
    /// 0xc7cd94: 115200 baud, 8 data bits, FIFOs on.
    fn open(uart: &mut Uart, h: &mut RecordingHost) {
        write(uart, h, BASE + MODEM_CONTROL, 0);
        write(uart, h, BASE + INTERRUPT_ENABLE, 0);
        write(uart, h, BASE + LINE_CONTROL, 0x80);
        write(uart, h, BASE + INTERRUPT_ENABLE, 0);
        write(uart, h, BASE, 13);
        write(uart, h, BASE + LINE_CONTROL, 7);
        write(uart, h, BASE + IDENTIFICATION, 6);
        write(uart, h, BASE + IDENTIFICATION, 9);
    }
    /// Reset with the boot pin high: programming mode.
    fn enter(gpio: &mut Gpio, h: &mut RecordingHost) {
        let bank = |port: u64| GPIO + port * 0x40;
        write(gpio, h, bank(9), 0x1_0001);
        write(gpio, h, bank(11), 0x1000_1000);
        write(gpio, h, bank(11), 0x1000_0000);
        write(gpio, h, bank(9), 0x1_0000);
    }
    /// Sends `frame` and collects `reply` bytes as the driver's interrupt
    /// handler does.
    fn exchange(uart: &mut Uart, h: &mut RecordingHost, frame: &[u8], reply: usize) -> Vec<u8> {
        write(uart, h, BASE + INTERRUPT_ENABLE, 3);
        let (mut sent, mut got) = (0, Vec::new());
        for _ in 0..20_000 {
            match read(uart, h, BASE + IDENTIFICATION) & 0xf {
                2 if sent == frame.len() => write(uart, h, BASE + INTERRUPT_ENABLE, 1),
                2 => {
                    while sent < frame.len() && read(uart, h, BASE + LINE_STATUS) & 0x20 != 0 {
                        write(uart, h, BASE, frame[sent].into());
                        sent += 1;
                    }
                }
                4 | 0xc => {
                    while read(uart, h, BASE + LINE_STATUS) & 1 != 0 {
                        got.push(read(uart, h, BASE) as u8);
                    }
                }
                _ => {
                    let Some(at) = uart.next_deadline(h.now) else {
                        break;
                    };
                    h.now = at;
                    let mut cx = Cx::new(h, 0, 0, 0);
                    uart.advance(&mut cx);
                    assert_eq!(cx.refusal(), None);
                }
            }
        }
        write(uart, h, BASE + INTERRUPT_ENABLE, 0);
        assert_eq!((sent, got.len()), (frame.len(), reply));
        got
    }
    fn data(byte: u8, last: bool) -> Vec<u8> {
        let mut page = [0; 256];
        page[0] = byte;
        programmer::frame(2, &page, if last { 3 } else { 0x17 })
    }

    #[test]
    fn the_update_programs_and_verifies_a_block() {
        let (mut uart, mut gpio, mut h, _) = setup();
        open(&mut uart, &mut h);
        enter(&mut gpio, &mut h);
        let mut send = |frame: &[u8], reply: usize| exchange(&mut uart, &mut h, frame, reply);
        let ok = vec![2, 1, 6, 0xf9, 3];
        assert_eq!(
            send(&[1, 3, 0x9a, 0, 0x21, 0x42, 3], 7),
            [2, 3, 6, 0, 0, 0xf7, 3]
        );
        assert_eq!(send(&[1, 1, 0, 0xff, 3], 5), ok);
        let blank = [1, 8, 0x32, 0, 0, 0, 0xff, 3, 0, 0, 0xc4, 3];
        assert_eq!(send(&blank, 5), [2, 1, 0x1b, 0xe4, 3]);
        assert_eq!(send(&[1, 4, 0x22, 0, 0, 0, 0xda, 3], 5), ok);
        assert_eq!(send(&blank, 5), ok);
        assert_eq!(send(&[1, 7, 0x40, 0, 0, 0, 0xff, 3, 0, 0xb7, 3], 5), ok);
        let part = [2, 2, 6, 6, 0xf2, 3];
        for (byte, last) in [(0x11, false), (0x22, false), (0x33, false)] {
            assert_eq!(send(&data(byte, last), 6), part);
        }
        assert_eq!(send(&data(0x44, true), 11), [&part[..], &ok].concat());
        assert_eq!(send(&[1, 7, 0x13, 0, 0, 0, 0xff, 3, 0, 0xe4, 3], 5), ok);
        for (byte, last) in [(0x11, false), (0x22, false), (0x33, false)] {
            assert_eq!(send(&data(byte, last), 6), part);
        }
        // Another byte than was written: the second status is a verify error.
        assert_eq!(send(&data(0x45, true), 6)[..4], [2, 2, 6, 0x0f]);
        // Level interrupts only: every rise has its fall.
        assert_eq!(h.irqs.iter().filter(|(line, _)| *line != IRQ).count(), 0);
        assert!(!uart.state.interrupt);
    }
    #[test]
    fn a_character_takes_its_bits_at_the_programmed_divisor() {
        let (mut uart, mut gpio, mut h, _) = setup();
        open(&mut uart, &mut h);
        enter(&mut gpio, &mut h);
        write(&mut uart, &mut h, BASE, 1);
        // The line-status enable (0xc7d210) raises nothing on a clean line.
        write(&mut uart, &mut h, BASE + INTERRUPT_ENABLE, 4);
        assert!(!uart.state.interrupt);
        // Start, 8 data and 2 stop bits of 13 * 64 ticks: 115200 baud.
        assert_eq!(uart.next_deadline(0), Some(11 * 13 * 64));
        assert_eq!(read(&mut uart, &mut h, BASE + LINE_STATUS), 0x20);
        assert_eq!(read(&mut uart, &mut h, BASE + STATUS), 7);
    }

    #[test]
    fn characters_need_programming_mode() {
        let (mut uart, _, mut h, _) = setup();
        open(&mut uart, &mut h);
        write(&mut uart, &mut h, BASE, 1);
        h.now = 1 << 20;
        let mut cx = Cx::new(&mut h, 0, 0, 0);
        uart.advance(&mut cx);
        assert!(cx.refusal().is_some());
    }

    #[test]
    fn checkpoints_keep_the_line_and_the_chip() {
        let (mut uart, mut gpio, mut h, _) = setup();
        open(&mut uart, &mut h);
        enter(&mut gpio, &mut h);
        for byte in [1, 1, 0, 0xff, 3] {
            write(&mut uart, &mut h, BASE, byte);
        }
        let saved = uart.checkpoint().unwrap();
        let (mut other, ..) = setup();
        other.restore_checkpoint(&saved).unwrap();
        assert_eq!(other.fingerprint().unwrap(), uart.fingerprint().unwrap());
        assert_eq!(exchange(&mut other, &mut h, &[], 5), [2, 1, 6, 0xf9, 3]);
    }
}

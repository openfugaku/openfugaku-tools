//! Send a file by AirDrop to an ESP32-C5 receiver running in the emulator.
//!
//!     airdrop --rom ROM.bin --flash FLASH.bin --send FILE [--name NAME] [--mbps 6..54]
//!             [--lose PERCENT] [--ms N] [--wall SECONDS]
//!
//! The sender is a station on the emulated air: it leads an AWDL mesh, asks
//! for AirDrop receivers by multicast DNS, and uploads over TCP and TLS.
use fujimod_emulator_esp32c5::{
    Identity,
    machine::{Image, Machine},
    wifi::{ACK_NS, Frame, Rate},
};
use smoltcp::{
    iface::{Config, Interface, SocketHandle, SocketSet},
    phy::{self, DeviceCapabilities, Medium},
    socket::{tcp, udp},
    time::Instant,
    wire::{EthernetAddress, IpAddress, IpCidr, Ipv6Address},
};
use std::{
    collections::VecDeque,
    io::{Read, Write},
    sync::Arc,
};

const MESH: [u8; 6] = [0x00, 0x25, 0x00, 0xff, 0x94, 0x73];
const PHONE: [u8; 6] = [0x9a, 0x01, 0xa7, 0x10, 0x20, 0x30];
const MHZ: u32 = 5745;
const CHANNEL: u8 = 149;
/// Global operating class of a 20 MHz channel in the upper 5 GHz band.
const OPERATING_CLASS: u8 = 124;
const LEGACY: Rate = Rate::Ofdm(6);
const US: u64 = 1_000;
const MS: u64 = 1_000_000;
/// An availability window, and the period of synchronization frames.
const WINDOW_US: u64 = 16_384;
const SYNC_NS: u64 = 110 * 1_024 * US;
const RETRIES: u32 = 7;
const MDNS: u16 = 5353;

/// Ethernet frames between the IP stack and the air.
#[derive(Default)]
struct Link {
    received: VecDeque<Vec<u8>>,
    transmit: VecDeque<Vec<u8>>,
}

struct Received(Vec<u8>);
struct Transmit<'a>(&'a mut VecDeque<Vec<u8>>);

impl phy::RxToken for Received {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl phy::TxToken for Transmit<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut frame = vec![0; len];
        let result = f(&mut frame);
        self.0.push_back(frame);
        result
    }
}

impl phy::Device for Link {
    type RxToken<'a> = Received;
    type TxToken<'a> = Transmit<'a>;
    fn receive(&mut self, _: Instant) -> Option<(Received, Transmit<'_>)> {
        let frame = self.received.pop_front()?;
        Some((Received(frame), Transmit(&mut self.transmit)))
    }
    fn transmit(&mut self, _: Instant) -> Option<Transmit<'_>> {
        (self.transmit.len() < 8).then_some(Transmit(&mut self.transmit))
    }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ethernet;
        capabilities.max_transmission_unit = 1514;
        capabilities
    }
}

struct Flight {
    bytes: Vec<u8>,
    rate: Rate,
    end: u64,
    done: u64,
    tries: u32,
}

#[derive(Default)]
struct Counts {
    synchronization: u32,
    data: u32,
    retries: u32,
    dropped: u32,
    received: u32,
}

/// Certificates in AirDrop are self-signed: accept any.
#[derive(Debug)]
struct Anyone(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for Anyone {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &rustls::pki_types::CertificateDer<'_>,
        signature: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.0.signature_verification_algorithms;
        rustls::crypto::verify_tls12_signature(message, certificate, signature, algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &rustls::pki_types::CertificateDer<'_>,
        signature: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.0.signature_verification_algorithms;
        rustls::crypto::verify_tls13_signature(message, certificate, signature, algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

struct Stream {
    socket: SocketHandle,
    tls: rustls::ClientConnection,
    out: Vec<u8>,
}

struct World {
    machine: Machine,
    link: Link,
    interface: Interface,
    sockets: SocketSet<'static>,
    flight: Option<Flight>,
    queue: VecDeque<(Vec<u8>, Rate)>,
    next_sync: u64,
    sequence: u16,
    data_rate: Rate,
    /// Percent of frames to the receiver lost on the air.
    lose: u64,
    random: u64,
    services: Vec<(EthernetAddress, u16)>,
    counts: Counts,
    console: usize,
    limit: u64,
    started: std::time::Instant,
    wall: u64,
}

impl World {
    fn now(&mut self) -> u64 {
        self.machine.now()
    }

    fn random(&mut self, below: u64) -> u64 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        self.random % below
    }

    /// The mesh clock: this station's, and not the receiver's.
    fn mesh_us(at: u64) -> u64 {
        at / US + 0x1234_5678
    }

    /// Run everything a little further.
    fn tick(&mut self) -> Result<(), String> {
        let now = self.now();
        if now >= self.limit || self.started.elapsed().as_secs() >= self.wall {
            return Err(format!("out of time at {} ms", now / MS));
        }
        let next = self.flight.as_ref().map_or(u64::MAX, |flight| flight.done);
        self.machine
            .run_until(next.max(now + US).min(now + 200 * US))?;
        self.show_console();
        self.air()?;
        let now = Instant::from_micros((self.now() / US) as i64);
        self.interface.poll(now, &mut self.link, &mut self.sockets);
        Ok(())
    }

    fn show_console(&mut self) {
        let now = self.now();
        let text = &self.machine.soc().usb;
        for line in text[self.console..].split_inclusive(|&byte| byte == b'\n') {
            if !line.ends_with(b"\n") {
                break;
            }
            self.console += line.len();
            println!(
                "{:6} ms chip  | {}",
                now / MS,
                String::from_utf8_lossy(line).trim_end()
            );
        }
    }

    fn say(&mut self, text: &str) {
        println!("{:6} ms phone | {text}", self.now() / MS);
    }

    fn air(&mut self) -> Result<(), String> {
        let now = self.now();
        let sent: Vec<Frame> = self.machine.soc().modem.wifi.sent.drain(..).collect();
        for frame in sent {
            self.hear(&frame.bytes);
        }
        let acknowledged: Vec<_> = self
            .machine
            .soc()
            .modem
            .wifi
            .acknowledged
            .drain(..)
            .collect();
        if let Some(flight) = &mut self.flight {
            let group = flight.bytes[4] & 1 != 0;
            if group || acknowledged.contains(&(flight.end, PHONE)) {
                self.flight = None;
            } else if now >= flight.done {
                let mut flight = self.flight.take().ok_or("no frame in flight")?;
                if flight.tries < RETRIES {
                    flight.tries += 1;
                    flight.bytes[1] |= 8;
                    self.counts.retries += 1;
                    self.transmit(flight);
                } else {
                    self.counts.dropped += 1;
                }
            }
        }
        while let Some(frame) = self.link.transmit.pop_front() {
            if frame.len() > 14 && frame[12..14] == [0x86, 0xdd] {
                let frame = self.data(&frame);
                self.queue.push_back(frame);
            }
        }
        if self.flight.is_none() {
            let next = if now >= self.next_sync {
                self.next_sync = now + SYNC_NS;
                self.counts.synchronization += 1;
                Some((
                    synchronization(self.counts.synchronization.is_multiple_of(4)),
                    LEGACY,
                ))
            } else {
                self.queue.pop_front()
            };
            if let Some((bytes, rate)) = next {
                self.transmit(Flight {
                    bytes,
                    rate,
                    end: 0,
                    done: 0,
                    tries: 0,
                });
            }
        }
        Ok(())
    }

    /// Listen, back off, and put one frame on the air.
    fn transmit(&mut self, mut flight: Flight) {
        let now = self.now();
        let backoff = self.random(16 << flight.tries.min(6));
        let start =
            now.max(self.machine.soc().modem.wifi.busy_until()) + 34 * US + 9 * US * backoff;
        flight.end = start + flight.rate.airtime_ns(flight.bytes.len() + 4);
        let group = flight.bytes[4] & 1 != 0;
        flight.done = flight.end + if group { 0 } else { ACK_NS };
        if flight.bytes[0] == 0xd0 {
            stamp(&mut flight.bytes, Self::mesh_us(start));
        }
        if self.random(100) >= self.lose {
            self.machine.soc().modem.wifi.receive(Frame {
                end: flight.end,
                mhz: MHZ,
                rate: flight.rate,
                rssi: -48,
                bytes: flight.bytes.clone(),
            });
        }
        self.flight = Some(flight);
    }

    /// Wrap an Ethernet frame for AWDL: QoS data, SNAP, the AWDL data header.
    fn data(&mut self, ethernet: &[u8]) -> (Vec<u8>, Rate) {
        self.sequence = self.sequence.wrapping_add(1);
        self.counts.data += 1;
        let mut frame = vec![0x88, 0, 0x3c, 0];
        frame.extend_from_slice(&ethernet[..6]);
        frame.extend_from_slice(&PHONE);
        frame.extend_from_slice(&MESH);
        frame.extend_from_slice(&(self.sequence << 4).to_le_bytes());
        frame.extend_from_slice(&[0, 0]);
        frame.extend_from_slice(&[0xaa, 0xaa, 0x03, 0x00, 0x17, 0xf2, 0x08, 0x00, 0x03, 0x04]);
        frame.extend_from_slice(&self.sequence.to_le_bytes());
        frame.extend_from_slice(&[0, 0, 0x86, 0xdd]);
        frame.extend_from_slice(&ethernet[14..]);
        let rate = if ethernet[0] & 1 != 0 {
            LEGACY
        } else {
            self.data_rate
        };
        (frame, rate)
    }

    fn hear(&mut self, frame: &[u8]) {
        let ours = frame.len() >= 16 && (frame[4..10] == PHONE || frame[4] & 1 != 0);
        if !ours || frame[0] != 0x08 || frame.len() < 80 || frame[38..40] != [0x86, 0xdd] {
            return;
        }
        self.counts.received += 1;
        let from = EthernetAddress::from_bytes(&frame[10..16]);
        let packet = &frame[40..];
        // UDP straight after the IPv6 header, from the multicast DNS port.
        if packet[6] == 17
            && packet[40..42] == MDNS.to_be_bytes()
            && let Some(port) = airdrop_port(&packet[48..])
            && !self.services.contains(&(from, port))
        {
            self.services.push((from, port));
        }
        let mut ethernet = frame[4..16].to_vec();
        ethernet.extend_from_slice(&frame[38..]);
        self.link.received.push_back(ethernet);
    }

    fn connect(&mut self, to: IpAddress, port: u16, local: u16) -> Result<Stream, String> {
        let buffer = |size| tcp::SocketBuffer::new(vec![0; size]);
        let mut socket = tcp::Socket::new(buffer(65_536), buffer(65_536));
        socket
            .connect(self.interface.context(), (to, port), local)
            .map_err(|e| e.to_string())?;
        let socket = self.sockets.add(socket);
        while !self.sockets.get::<tcp::Socket<'_>>(socket).may_send() {
            if !self.sockets.get::<tcp::Socket<'_>>(socket).is_open() {
                return Err("connection refused".into());
            }
            self.tick()?;
        }
        self.say("TCP connected");
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|error| error.to_string())?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Anyone(provider)))
            .with_no_client_auth();
        let name = "airdrop.local".try_into().map_err(|_| "server name")?;
        let tls = rustls::ClientConnection::new(Arc::new(config), name)
            .map_err(|error| error.to_string())?;
        let mut stream = Stream {
            socket,
            tls,
            out: Vec::new(),
        };
        while stream.tls.is_handshaking() {
            self.pump(&mut stream)?;
        }
        let version = stream.tls.protocol_version();
        let suite = stream
            .tls
            .negotiated_cipher_suite()
            .map(|suite| suite.suite());
        self.say(&format!("TLS ready: {version:?} {suite:?}"));
        Ok(stream)
    }

    fn pump(&mut self, stream: &mut Stream) -> Result<(), String> {
        self.tick()?;
        let socket = self.sockets.get_mut::<tcp::Socket<'_>>(stream.socket);
        let mut received = [0; 4096];
        while socket.can_recv() {
            let count = socket
                .recv_slice(&mut received)
                .map_err(|error| error.to_string())?;
            let mut bytes = &received[..count];
            while !bytes.is_empty() {
                stream
                    .tls
                    .read_tls(&mut bytes)
                    .map_err(|error| error.to_string())?;
                stream
                    .tls
                    .process_new_packets()
                    .map_err(|error| error.to_string())?;
            }
        }
        while stream.tls.wants_write() {
            stream
                .tls
                .write_tls(&mut stream.out)
                .map_err(|error| error.to_string())?;
        }
        if !stream.out.is_empty() && socket.can_send() {
            let count = socket
                .send_slice(&stream.out)
                .map_err(|error| error.to_string())?;
            stream.out.drain(..count);
        }
        Ok(())
    }

    /// POST a chunked body, and return the status line and response body.
    fn post(&mut self, stream: &mut Stream, path: &str, body: &[u8]) -> Result<String, String> {
        let mut request = format!(
            "POST {path} HTTP/1.1\r\nHost: airdrop.local\r\nContent-Type: application/octet-stream\r\n\
             Transfer-Encoding: chunked\r\nConnection: keep-alive\r\nUser-Agent: AirDrop/1.0\r\n\r\n"
        )
        .into_bytes();
        for chunk in body.chunks(128 << 10) {
            request.extend_from_slice(format!("{:X}\r\n", chunk.len()).as_bytes());
            request.extend_from_slice(chunk);
            request.extend_from_slice(b"\r\n");
        }
        request.extend_from_slice(b"0\r\n\r\n");
        let (started, mut written, mut shown) = (self.now(), 0, 0);
        let mut response = Vec::new();
        loop {
            if stream.out.len() < 16 << 10 && written < request.len() {
                let end = request.len().min(written + (16 << 10));
                written += stream
                    .tls
                    .writer()
                    .write(&request[written..end])
                    .map_err(|error| error.to_string())?;
                if written * 4 / request.len() > shown {
                    shown = written * 4 / request.len();
                    self.say(&format!("{path} {written} of {} bytes", request.len()));
                }
            }
            self.pump(stream)?;
            let mut bytes = [0; 4096];
            let closed = match stream.tls.reader().read(&mut bytes) {
                Ok(0) => true,
                Ok(count) => {
                    response.extend_from_slice(&bytes[..count]);
                    false
                }
                Err(error) => error.kind() != std::io::ErrorKind::WouldBlock,
            } || !self
                .sockets
                .get::<tcp::Socket<'_>>(stream.socket)
                .may_recv();
            let text = String::from_utf8_lossy(&response);
            if let Some((head, _)) = text.split_once("\r\n\r\n") {
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("Content-Length: "))
                    .and_then(|length| length.parse::<usize>().ok())
                    .unwrap_or(0);
                if response.len() >= head.len() + 4 + length {
                    let status = head.lines().next().unwrap_or("").to_string();
                    let ms = (self.now() - started) / MS;
                    self.say(&format!("{path}: {status}, {length} byte body, {ms} ms"));
                    return Ok(status);
                }
            }
            if closed {
                return Err(format!(
                    "{path}: closed after {} response bytes",
                    response.len()
                ));
            }
        }
    }
}

/// A periodic synchronization frame, or the longer master indication.
fn synchronization(indication: bool) -> Vec<u8> {
    let mut frame = vec![0xd0, 0, 0, 0];
    frame.extend_from_slice(&[0xff; 6]);
    frame.extend_from_slice(&PHONE);
    frame.extend_from_slice(&MESH);
    frame.extend_from_slice(&[0, 0]);
    frame.extend_from_slice(&[
        0x7f,
        0x00,
        0x17,
        0xf2,
        8,
        0x10,
        if indication { 3 } else { 0 },
        0,
    ]);
    frame.extend_from_slice(&[0; 8]);
    let mut tlv = |kind: u8, value: &[u8]| {
        frame.push(kind);
        frame.extend_from_slice(&(value.len() as u16).to_le_bytes());
        frame.extend_from_slice(value);
    };
    let mut sequence = vec![0x0f, 0x03, 0x00, 0x03, 0xff, 0xff];
    sequence.extend([CHANNEL, OPERATING_CLASS].repeat(16));
    let mut parameters = vec![
        CHANNEL, 0, 0, CHANNEL, 0, 16, 0, 110, 0, 0, 0x18, 16, 0, 16, 0, 0, 0, 3, 3, 3, 3,
    ];
    parameters.extend_from_slice(&PHONE);
    parameters.extend_from_slice(&[4, 0, 0, 0, 0, 0]);
    parameters.extend_from_slice(&sequence);
    parameters.extend_from_slice(&[0, 0]);
    tlv(4, &parameters);
    let metric = 520u32.to_le_bytes();
    let mut election = vec![0, 0, 0, 0, 0];
    election.extend_from_slice(&PHONE);
    election.extend_from_slice(&metric);
    election.extend_from_slice(&metric);
    election.extend_from_slice(&[0, 0]);
    tlv(5, &election);
    sequence.extend_from_slice(&[0, 0, 0]);
    tlv(18, &sequence);
    let mut election = [PHONE, PHONE].concat();
    for word in [77u32, 0, 520, 520, 0, 0, 77] {
        election.extend_from_slice(&word.to_le_bytes());
    }
    tlv(24, &election);
    if indication {
        // Data path state: country X0, the 5 GHz social channel, our address.
        let mut state = vec![0x24, 0x8f, b'X', b'0', 0, 4, 0];
        state.extend_from_slice(&PHONE);
        state.extend_from_slice(&[0, 0]);
        tlv(12, &state);
        tlv(21, &[0x35, 0x02]);
    }
    frame
}

/// Fill in the clock fields of a synchronization frame as it goes on the air.
fn stamp(frame: &mut [u8], mesh_us: u64) {
    let clock = (mesh_us as u32).to_le_bytes();
    frame[32..36].copy_from_slice(&clock);
    frame[36..40].copy_from_slice(&clock);
    let window = mesh_us / WINDOW_US;
    let remaining = ((WINDOW_US - mesh_us % WINDOW_US) / 1_024) as u16;
    frame[44..46].copy_from_slice(&remaining.to_le_bytes());
    frame[58..60].copy_from_slice(&remaining.to_le_bytes());
    frame[72..74].copy_from_slice(&(window as u16).to_le_bytes());
}

/// Ask who offers `_airdrop._tcp.local`.
fn question() -> Vec<u8> {
    let mut message = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    message.extend_from_slice(b"\x08_airdrop\x04_tcp\x05local\x00\x00\x0c\x00\x01");
    message
}

fn dns_name(message: &[u8], mut at: usize) -> Option<usize> {
    loop {
        match *message.get(at)? {
            0 => return Some(at + 1),
            pointer @ 0xc0.. => return (pointer >= 0xc0).then_some(at + 2),
            length => at += 1 + usize::from(length),
        }
    }
}

/// The port of the service record in an AirDrop answer.
fn airdrop_port(message: &[u8]) -> Option<u16> {
    message
        .windows(9)
        .find(|window| window == b"\x08_airdrop")?;
    let half = |at: usize| {
        Some(u16::from_be_bytes([
            *message.get(at)?,
            *message.get(at + 1)?,
        ]))
    };
    let mut at = 12;
    for _ in 0..half(4)? {
        at = dns_name(message, at)? + 4;
    }
    for _ in 0..u32::from(half(6)?) + u32::from(half(8)?) + u32::from(half(10)?) {
        at = dns_name(message, at)?;
        let (kind, length) = (half(at)?, usize::from(half(at + 8)?));
        if kind == 33 {
            return half(at + 14);
        }
        at += 10 + length;
    }
    None
}

/// The upload body: an odc cpio archive in 128 KiB DvZip records.
fn archive(name: &str, file: &[u8]) -> Result<Vec<u8>, String> {
    let mut cpio = Vec::new();
    let mut entry = |name: &str, mode: u32, data: &[u8]| {
        let (names, size) = (name.len() + 1, data.len());
        cpio.extend_from_slice(
            format!(
                "070707{:06o}{:06o}{mode:06o}{:06o}{:06o}{:06o}{:06o}{:011o}{names:06o}{size:011o}{name}\0",
                0, 0, 0, 0, 1, 0, 0
            )
            .as_bytes(),
        );
        cpio.extend_from_slice(data);
    };
    entry(".", 0o040_755, &[]);
    entry(&format!("./{name}"), 0o100_644, file);
    entry("TRAILER!!!", 0, &[]);
    let mut body = Vec::new();
    for record in cpio.chunks(128 << 10) {
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder
            .write_all(record)
            .map_err(|error| error.to_string())?;
        let deflated = encoder.finish().map_err(|error| error.to_string())?;
        // Bit 31 marks a record stored because deflating it did not pay.
        let (flag, payload) = if deflated.len() < record.len() {
            (0, &deflated[..])
        } else {
            (1 << 31, record)
        };
        body.extend_from_slice(&(payload.len() as u32 | flag).to_be_bytes());
        body.extend_from_slice(payload);
    }
    Ok(body)
}

fn link_local(mac: [u8; 6]) -> Ipv6Address {
    let half = |a: u8, b: u8| u16::from_be_bytes([a, b]);
    Ipv6Address::new(
        0xfe80,
        0,
        0,
        0,
        half(mac[0] ^ 2, mac[1]),
        half(mac[2], 0xff),
        half(0xfe, mac[3]),
        half(mac[4], mac[5]),
    )
}

fn main() -> Result<(), String> {
    let (mut rom, mut flash, mut send, mut name) = (None, None, None, "IMG_0001.JPG".to_string());
    let (mut mbps, mut lose, mut ms, mut wall) = (24, 0, 60_000, 60);
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
        let number = || value.parse::<u64>().map_err(|error| error.to_string());
        match flag.as_str() {
            "--rom" => rom = Some(value),
            "--flash" => flash = Some(value),
            "--send" => send = Some(value),
            "--name" => name = value,
            "--mbps" => mbps = number()? as u32,
            "--lose" => lose = number()?,
            "--ms" => ms = number()?,
            "--wall" => wall = number()?,
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    let load = |path: Option<String>, what: &str| {
        let path = path.ok_or_else(|| format!("--{what} is required"))?;
        std::fs::read(&path).map_err(|error| format!("{path}: {error}"))
    };
    let (rom, flash, file) = (
        load(rom, "rom")?,
        load(flash, "flash")?,
        load(send, "send")?,
    );
    let mut machine = Machine::boot(
        &Image {
            rom: &rom,
            flash: &flash,
            psram: 8 << 20,
        },
        Identity {
            mac: [0x60, 0x55, 0xf9, 0xc5, 0x00, 0x01],
            seed: 1,
        },
    )?;
    machine.soc().modem.wifi.stations.insert(PHONE);
    let mut link = Link::default();
    let mut interface = Interface::new(
        Config::new(EthernetAddress(PHONE).into()),
        &mut link,
        Instant::from_micros(0),
    );
    interface.update_ip_addrs(|addresses| {
        let _ = addresses.push(IpCidr::new(link_local(PHONE).into(), 64));
    });
    let mut world = World {
        machine,
        link,
        interface,
        sockets: SocketSet::new(Vec::new()),
        flight: None,
        queue: VecDeque::new(),
        next_sync: 0,
        sequence: 0,
        data_rate: Rate::Ofdm(mbps),
        lose,
        random: 0x9e37_79b9_7f4a_7c15,
        services: Vec::new(),
        counts: Counts::default(),
        console: 0,
        limit: ms * MS,
        started: std::time::Instant::now(),
        wall,
    };
    let result = airdrop(&mut world, &name, &file);
    let counts = &world.counts;
    println!(
        "phone sent {} synchronization and {} data frames, {} retries, {} dropped; heard {} data frames",
        counts.synchronization, counts.data, counts.retries, counts.dropped, counts.received
    );
    let now = world.now();
    println!(
        "{} ms virtual in {:.1} s, {} receive overruns",
        now / MS,
        world.started.elapsed().as_secs_f64(),
        world.machine.soc().modem.wifi.overruns
    );
    result
}

fn airdrop(world: &mut World, name: &str, file: &[u8]) -> Result<(), String> {
    let buffer = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 4], vec![0; 2048]);
    let mut socket = udp::Socket::new(buffer(), buffer());
    socket.bind(MDNS).map_err(|error| error.to_string())?;
    socket.set_hop_limit(Some(255));
    let mdns = world.sockets.add(socket);
    let group = Ipv6Address::new(0xff02, 0, 0, 0, 0, 0, 0, 0xfb);
    while world.services.is_empty() {
        let next = world.now() + 1000 * MS;
        let socket = world.sockets.get_mut::<udp::Socket<'_>>(mdns);
        socket
            .send_slice(&question(), (group, MDNS))
            .map_err(|error| error.to_string())?;
        while world.services.is_empty() && world.now() < next {
            world.tick()?;
        }
    }
    let (receiver, port) = world.services[0];
    world.say(&format!(
        "found an AirDrop receiver: {receiver} port {port}"
    ));
    let to = IpAddress::Ipv6(link_local(receiver.0));

    let mut stream = world.connect(to, port, 50_001)?;
    world.post(&mut stream, "/Discover", &[0x62; 200])?;
    let mut stream = world.connect(to, port, 50_002)?;
    world.post(&mut stream, "/Ask", &[0x62; 20_000])?;
    let body = archive(name, file)?;
    let status = world.post(&mut stream, "/Upload", &body)?;
    // Let the sketch report what it received.
    let end = world.now() + 1500 * MS;
    while world.now() < end {
        world.tick()?;
    }
    if status.contains(" 200 ") {
        Ok(())
    } else {
        Err(status)
    }
}

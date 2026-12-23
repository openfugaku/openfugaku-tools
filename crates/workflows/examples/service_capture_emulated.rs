//! Run the real capture code against a modelled X-Pro2 service camera whose memory is a
//! snapshot of the emulator. This tests the host side end to end (ff80 framing, the gate
//! write, code checks, 248-byte reads, files, manifest) at full size. It cannot test the
//! camera's own behaviour: the model below is written from the firmware disassembly and the
//! real-camera log, not taken from hardware.
//!
//!     service_capture_emulated FACTS.json RANGES.json MEMORY_DIR OUTPUT_DIR
//!         [--only NAME,..|--group runtime|image] [--camera normal|gate-ignored|stall=0xADDR]
//!
//! MEMORY_DIR holds NAME.bin for every range, taken from the emulator snapshot.
//! The model refuses memory reads while configuration byte 0xF7 is 0 (status 1/0xffff, as the
//! real camera's log shows), serves configuration RAM from the mirror whose pointer it reads
//! from memory at 0xea7eb8 as the firmware does, and records every command it receives. A
//! read that is unmapped, over 248 bytes, or at the `stall` address never completes, like a
//! hung session.
use fujimod_usb::{
    connection::{Connection, InterfaceSelection, TransferOptions},
    emulator::{
        Completion, ControlRequest, EndpointAddress, EndpointDescriptor, EndpointFuture,
        EndpointKind, EndpointProvider, Endpoints, InterfaceDescriptor, PacketSize, TransferError,
    },
};
use fujimod_workflows::service_capture::{Facts, Region};
use std::{
    collections::BTreeMap,
    fs,
    num::NonZeroU32,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

#[path = "support/capture.rs"]
mod capture;
use capture::{Extent, Failure, Ranges, capture};

const SELECTION: InterfaceSelection = InterfaceSelection {
    configuration: 1,
    interface: 0,
    alternate: 0,
};
const POINTER_WORD: u32 = 0xea7eb8;
const READ_LIMIT: u32 = 248;
const SESSION: u16 = 42;

#[derive(Clone, Copy, PartialEq)]
enum Camera {
    Normal,
    /// Accepts the gate write but keeps byte 0xF7 at 0.
    GateIgnored,
    /// Hangs on any read touching this address.
    Stall(u32),
}

struct Model {
    camera: Camera,
    memory: Vec<(u32, Vec<u8>)>,
    reply: Vec<u8>,
    hang: bool,
    commands: BTreeMap<String, u64>,
    writes: Vec<String>,
    violations: Vec<String>,
}
impl Model {
    fn locate(&self, address: u32, length: u32) -> Option<(usize, usize)> {
        let end = u64::from(address) + u64::from(length);
        self.memory
            .iter()
            .position(|(base, data)| {
                address >= *base && end <= u64::from(*base) + data.len() as u64
            })
            .map(|i| (i, (address - self.memory[i].0) as usize))
    }
    fn mirror(&self) -> Option<u32> {
        let (i, at) = self.locate(POINTER_WORD, 4)?;
        Some(u32::from_le_bytes(
            self.memory[i].1[at..at + 4].try_into().unwrap(),
        ))
    }
    fn refuse(request: &[u8], primary: u32, secondary: u32) -> Vec<u8> {
        let mut reply = request[..36.min(request.len())].to_vec();
        reply[4..8].copy_from_slice(&primary.to_le_bytes());
        reply[8..12].copy_from_slice(&secondary.to_le_bytes());
        reply
    }
    fn handle(&mut self, request: &[u8]) {
        let word = |at: usize| u32::from_le_bytes(request[at..at + 4].try_into().unwrap());
        let command = word(0);
        let function = if request.len() >= 20 { word(16) } else { 0 };
        *self
            .commands
            .entry(format!("{command:#x} function {function}"))
            .or_default() += 1;
        match command {
            0x150000 => {
                let text = match word(16) {
                    4 => "X-Pro2",
                    8 => "2.45",
                    other => {
                        self.violations
                            .push(format!("device info selector {other:#x}"));
                        return;
                    }
                };
                let mut reply = vec![0; 128];
                reply[..4].copy_from_slice(&command.to_le_bytes());
                for (pair, unit) in reply[16..].chunks_mut(2).zip(text.encode_utf16()) {
                    pair.copy_from_slice(&unit.to_le_bytes());
                }
                self.reply = reply;
            }
            0x1a0002 => self.configuration(request, function),
            0x200001 if function == 2 => self.read_memory(request),
            _ => {
                self.violations.push(format!(
                    "unexpected command {command:#x} function {function}"
                ));
                self.hang = true;
            }
        }
    }
    fn configuration(&mut self, request: &[u8], function: u32) {
        let word = |at: usize| u32::from_le_bytes(request[at..at + 4].try_into().unwrap());
        let (view, page, offset, length) = (word(20), word(24), word(28), word(32));
        let Some(mirror) = self.mirror() else {
            self.violations.push("mirror pointer unreadable".into());
            self.hang = true;
            return;
        };
        if view != 1 || page != 0 {
            self.violations
                .push(format!("configuration view {view} page {page}"));
            self.hang = true;
            return;
        }
        let Some((i, at)) = self.locate(mirror + offset, length) else {
            self.violations.push("configuration outside mirror".into());
            self.hang = true;
            return;
        };
        let mut reply = request[..36].to_vec();
        match function {
            2 => reply.extend_from_slice(&self.memory[i].1[at..at + length as usize]),
            3 => {
                self.writes
                    .push(format!("config RAM[{offset:#x}] <- {:?}", &request[36..]));
                if self.camera != Camera::GateIgnored {
                    self.memory[i].1[at..at + length as usize].copy_from_slice(&request[36..]);
                }
            }
            _ => {
                self.violations
                    .push(format!("configuration function {function}"));
                self.hang = true;
            }
        }
        self.reply = reply;
    }
    fn read_memory(&mut self, request: &[u8]) {
        let word = |at: usize| u32::from_le_bytes(request[at..at + 4].try_into().unwrap());
        let (address, length) = (word(28), word(32));
        if let Some(mirror) = self.mirror()
            && let Some((i, at)) = self.locate(mirror + 0xf7, 1)
            && self.memory[i].1[at] == 0
        {
            self.reply = Self::refuse(request, 1, 0xffff);
            return;
        }
        if length > READ_LIMIT {
            self.violations
                .push(format!("read of {length} bytes at {address:#x}"));
            self.hang = true;
            return;
        }
        if let Camera::Stall(at) = self.camera
            && (address..address + length).contains(&at)
        {
            self.violations.push(format!("stalled at {at:#x}"));
            self.hang = true;
            return;
        }
        let Some((i, at)) = self.locate(address, length) else {
            self.violations
                .push(format!("unmapped read {address:#x}+{length:#x}"));
            self.hang = true;
            return;
        };
        let mut reply = request[..36].to_vec();
        reply.extend_from_slice(&self.memory[i].1[at..at + length as usize]);
        self.reply = reply;
    }
}

struct Provider {
    descriptors: Vec<InterfaceDescriptor>,
    model: Arc<Mutex<Model>>,
}
impl EndpointProvider for Provider {
    fn interfaces(&self) -> &[InterfaceDescriptor] {
        &self.descriptors
    }
    fn claim(
        &mut self,
        _: InterfaceSelection,
    ) -> EndpointFuture<'_, Result<Box<dyn Endpoints>, TransferError>> {
        let endpoints = Port(self.model.clone());
        Box::pin(async move { Ok(Box::new(endpoints) as Box<dyn Endpoints>) })
    }
}
struct Port(Arc<Mutex<Model>>);
fn done(transferred: usize) -> Completion {
    Completion {
        transferred,
        status: Ok(()),
    }
}
impl Endpoints for Port {
    fn control_out<'a>(
        &'a mut self,
        _: ControlRequest,
        data: &'a [u8],
    ) -> EndpointFuture<'a, Completion> {
        Box::pin(async move {
            let mut model = self.0.lock().unwrap();
            match data[0] {
                0xc0 => {
                    let mut reply = vec![0; 8];
                    reply[0] = SESSION as u8;
                    reply[6] = 1; // advertised packet bytes, big endian: 256, as the real X-Pro2 serves
                    model.reply = reply;
                }
                0xd0 => model.reply.clear(),
                0xd1 => {}
                other => {
                    model.violations.push(format!("control request {other:#x}"));
                    return Completion {
                        transferred: 0,
                        status: Err(TransferError::Stall),
                    };
                }
            }
            done(data.len())
        })
    }
    fn bulk_out<'a>(
        &'a mut self,
        _: EndpointAddress,
        data: &'a [u8],
    ) -> EndpointFuture<'a, Completion> {
        Box::pin(async move {
            self.0.lock().unwrap().handle(data);
            done(data.len())
        })
    }
    fn bulk_in<'a>(
        &'a mut self,
        _: EndpointAddress,
        data: &'a mut [u8],
    ) -> EndpointFuture<'a, Completion> {
        Box::pin(async move {
            let reply = {
                let model = self.0.lock().unwrap();
                (!model.hang).then(|| model.reply.clone())
            };
            let Some(reply) = reply else {
                return std::future::pending().await;
            };
            let length = data.len().min(reply.len());
            data[..length].copy_from_slice(&reply[..length]);
            done(length)
        })
    }
    fn release(&mut self) -> EndpointFuture<'_, Result<(), TransferError>> {
        Box::pin(async { Ok(()) })
    }
}

fn main() -> Result<(), Failure> {
    futures_lite::future::block_on(run())
}

async fn run() -> Result<(), Failure> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut option = |name: &str| -> Result<Option<String>, Failure> {
        let Some(at) = args.iter().position(|a| a == name) else {
            return Ok(None);
        };
        args.remove(at);
        if at >= args.len() {
            return Err(format!("{name} needs a value").into());
        }
        Ok(Some(args.remove(at)))
    };
    let only = option("--only")?;
    let group = option("--group")?;
    let camera = match option("--camera")?.as_deref() {
        None | Some("normal") => Camera::Normal,
        Some("gate-ignored") => Camera::GateIgnored,
        Some(other) => Camera::Stall(u32::from_str_radix(
            other
                .strip_prefix("stall=0x")
                .ok_or("--camera normal|gate-ignored|stall=0xADDR")?,
            16,
        )?),
    };
    let [facts_path, ranges_path, memory_dir, output] = args.as_slice() else {
        return Err(
            "usage: service_capture_emulated FACTS RANGES MEMORY_DIR OUTPUT [options]".into(),
        );
    };
    let facts = Facts::from_json(&fs::read_to_string(facts_path)?)?;
    let ranges: Ranges = serde_json::from_str(&fs::read_to_string(ranges_path)?)?;
    if ranges.firmware_id != facts.firmware_id || ranges.firmware_sha256 != facts.firmware_sha256 {
        return Err("The ranges and the facts name different firmware".into());
    }
    let wanted: Vec<Extent> = ranges
        .ranges
        .iter()
        .filter(|e| {
            only.as_ref()
                .is_none_or(|names| names.split(',').any(|n| n == e.name))
                && group.as_ref().is_none_or(|g| *g == e.group)
        })
        .cloned()
        .collect();
    // The camera's memory is every range, not only the wanted ones: the model reads its
    // mirror pointer from bss-5 whether or not that range is being captured.
    let mut memory = Vec::new();
    for e in &ranges.ranges {
        let bytes = fs::read(PathBuf::from(memory_dir).join(format!("{}.bin", e.name)))?;
        if bytes.len() != e.size as usize {
            return Err(format!("{}: memory file is {} bytes", e.name, bytes.len()).into());
        }
        memory.push((e.address, bytes));
    }
    let model = Arc::new(Mutex::new(Model {
        camera,
        memory,
        reply: Vec::new(),
        hang: false,
        commands: BTreeMap::new(),
        writes: Vec::new(),
        violations: Vec::new(),
    }));
    let mut provider = Provider {
        descriptors: vec![InterfaceDescriptor {
            selection: SELECTION,
            endpoints: [0x83, 0x04]
                .into_iter()
                .map(|address| EndpointDescriptor {
                    address: EndpointAddress::new(address).unwrap(),
                    kind: EndpointKind::Bulk,
                    packet_size: PacketSize::new(512).unwrap(),
                })
                .collect(),
        }],
        model: model.clone(),
    };
    let ids = facts.service_usb.clone().ok_or("facts lack service ids")?;
    let plans = wanted
        .iter()
        .map(|e| {
            facts
                .with_ram(Region {
                    address: e.address,
                    size: e.size,
                })
                .validate()
        })
        .collect::<Result<Vec<_>, _>>()?;
    let connection = Connection::open_emulated(
        &mut provider,
        SELECTION,
        TransferOptions {
            timeout: Duration::from_secs(2),
            max_reply_bytes: NonZeroU32::new(1 << 20).unwrap(),
        },
    )
    .await?;
    let mut session = connection.begin_session(None).await?;
    fs::create_dir(output)?;
    let outcome = capture(&mut session, &ids, &wanted, plans, &PathBuf::from(output)).await;

    let model = model.lock().unwrap();
    println!("\n--- what the modelled camera received");
    for (command, count) in &model.commands {
        println!("{count:>8} x {command}");
    }
    println!("writes: {:?}", model.writes);
    println!("violations: {:?}", model.violations);
    let mut all_equal = true;
    for e in &wanted {
        let Ok(got) = fs::read(PathBuf::from(output).join(format!("{}.bin", e.name))) else {
            println!("{:<22} NOT CAPTURED", e.name);
            all_equal = false;
            continue;
        };
        let mut expected = fs::read(PathBuf::from(memory_dir).join(format!("{}.bin", e.name)))?;
        let mirror = model.mirror().unwrap_or(0);
        if e.address == mirror && camera == Camera::Normal {
            expected[0xf7] = 1; // the one byte the run is allowed to change
        }
        let same = got == expected;
        all_equal &= same;
        println!(
            "{:<22} {:#010x}+{:#09x} {}",
            e.name,
            e.address,
            e.size,
            if same {
                "identical to emulator memory"
            } else {
                "DIFFERS"
            }
        );
    }
    println!(
        "result: {}",
        match (&outcome, all_equal, model.violations.is_empty()) {
            (Ok(()), true, true) => "PASS".to_string(),
            (Ok(()), ..) => "FAIL (dump differs or the camera model saw a violation)".to_string(),
            (Err(e), ..) => format!("stopped: {e}"),
        }
    );
    Ok(())
}

//! Boot an ESP32-C5 flash image and print its consoles.
//!
//!     esp32c5 --rom ROM.bin --flash FLASH.bin [--psram MIB] [--ms N] [--wall SECONDS]
//!             [--discover] [--trace] [--read HEX_ADDRESS:WORDS]...
#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<(), String> {
    use fujimod_emulator_esp32c5::{
        Identity,
        machine::{Image, Machine},
    };
    let (mut rom, mut flash, mut psram, mut ms) = (None, None, 8, 1000);
    let mut wall = u64::MAX;
    let (mut trace, mut discover) = (false, false);
    let mut peeks = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{flag} needs a value"));
        let number = |text: String| text.parse::<u64>().map_err(|error| error.to_string());
        match flag.as_str() {
            "--rom" => rom = Some(value()?),
            "--flash" => flash = Some(value()?),
            "--psram" => psram = number(value()?)?,
            "--ms" => ms = number(value()?)?,
            "--wall" => wall = number(value()?)?,
            "--read" => {
                let text = value()?;
                let (address, words) = text.split_once(':').ok_or("--read HEX_ADDRESS:WORDS")?;
                let address =
                    u32::from_str_radix(address, 16).map_err(|error| error.to_string())?;
                peeks.push((address, number(words.into())? as u32));
            }
            "--trace" => trace = true,
            "--discover" => discover = true,
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    let load = |path: Option<String>, what: &str| {
        let path = path.ok_or_else(|| format!("--{what} is required"))?;
        std::fs::read(&path).map_err(|error| format!("{path}: {error}"))
    };
    let (rom, flash) = (load(rom, "rom")?, load(flash, "flash")?);
    let mut machine = Machine::boot(
        &Image {
            rom: &rom,
            flash: &flash,
            psram: (psram as usize) << 20,
        },
        Identity {
            mac: [0x60, 0x55, 0xf9, 0xc5, 0x00, 0x01],
            seed: 1,
        },
    )?;
    if discover {
        machine.soc().regs.discovered = Some(Default::default());
    }
    let started = std::time::Instant::now();
    let mut shown = [0, 0];
    let mut outcome = Ok(());
    for step in 1..=ms {
        outcome = machine.run_until(step * 1_000_000);
        let soc = machine.soc();
        for (index, text) in [&soc.uart, &soc.usb].into_iter().enumerate() {
            // Both consoles carry the same early log; tag which one speaks.
            for line in text[shown[index]..].split_inclusive(|&byte| byte == b'\n') {
                if outcome.is_ok() && !line.ends_with(b"\n") {
                    break;
                }
                shown[index] += line.len();
                let tag = ["uart", "usb "][index];
                println!(
                    "{step:6} ms {tag} | {}",
                    String::from_utf8_lossy(line).trim_end()
                );
            }
        }
        for frame in machine.soc().modem.wifi.sent.drain(..) {
            let hex: String = frame
                .bytes
                .iter()
                .take(48)
                .map(|byte| format!("{byte:02x}"))
                .collect();
            println!(
                "{:6} ms air  | {} MHz {:?} {} bytes {hex}",
                frame.end / 1_000_000,
                frame.mhz,
                frame.rate,
                frame.bytes.len()
            );
        }
        if outcome.is_err() || started.elapsed().as_secs() >= wall {
            break;
        }
    }
    let now = machine.now();
    let cpu = machine.cpu();
    println!(
        "stopped at {}.{:06} ms virtual, {} instructions, pc {:#x}, {:.2} s wall",
        now / 1_000_000,
        now % 1_000_000,
        cpu.retired(),
        cpu.pc(),
        started.elapsed().as_secs_f64()
    );
    for (address, words) in peeks {
        for address in (address..address + 4 * words).step_by(4) {
            let value = if (0x6000_0000..0x600d_0000).contains(&address) {
                machine.soc().regs.get(address)
            } else {
                let mut bytes = [0; 4];
                machine.cpu().read(address, &mut bytes)?;
                u32::from_le_bytes(bytes)
            };
            println!("read {address:#010x} {value:#010x}");
        }
    }
    let cpu = machine.cpu();
    if trace {
        for (name, index) in [
            ("ra", 1),
            ("sp", 2),
            ("a0", 10),
            ("a1", 11),
            ("a2", 12),
            ("a5", 15),
        ] {
            println!("{name} {:#010x}", cpu.x(index)?);
        }
        for (address, (reads, writes)) in machine.soc().regs.discovered.iter().flatten() {
            println!("undocumented {address:#x} r{reads} w{writes}");
        }
        for (address, (reads, writes)) in &machine.soc().modem.touched {
            println!("modem {address:#x} r{reads} w{writes}");
        }
    }
    outcome
}

//! X-Processor Pro graph assembly from the selected SoC profile and body reset inputs.
//!
//! The SoC profile owns register addresses, interrupt routes and model timing;
//! the body's hardware inputs own what is attached to them. Devices without a
//! declared map get no node, so a strict run stops at their first access.
//! Firmware images, the flash backing and the processor reset state stay with
//! the caller.

use crate::graph::{self, ProcessorStart};
use fujimod_catalog::{
    profiles::{BlockOverride, BodyBoard, RegisterIdleBits, RegisterLayouts, XppSdHost},
    reference::{
        AProfileState, Body, ConnectionSignal, MemoryKind, MemoryRegion, RegionSize, Soc, SocBlock,
    },
    soc::BlockDevice,
};
use fujimod_catalog_configuration::RunInstructionRate;
use fujimod_catalog_resolution::ResolvedConfiguration;
use fujimod_catalog_run_inputs::hardware_inputs::{HardwareReset, SdCardDetect, SdSlotCard};
use fujimod_emulator::board::factory;
use fujimod_emulator_cpu::Register;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Performance-counter cycles per board tick of each application core.
const CYCLES_PER_TICK: u64 = 64;
/// MPIDR multiprocessor-extension bit; the affinity is the core index.
const MPIDR_MULTIPROCESSOR: u64 = 0x8000_0000;

/// A checked X-Processor Pro board: the execution graph and the device
/// graph that `fujimod_emulator_xpp::board::build` accepts.
pub struct Assembly {
    pub execution: factory::Graph,
    pub devices: Value,
    /// Instructions per board tick, as numerator and denominator.
    pub rate: (u64, u64),
    /// Flash backing asset the flash node reads, supplied by the caller.
    pub flash_asset: &'static str,
    /// GPIO bank and pin of the USB cable's VBUS contact, when a cable is declared.
    pub usb_vbus: Option<(u64, u64)>,
}

/// Caller-owned inputs that the catalog does not hold.
pub struct Inputs<'a> {
    /// Reset state of each application core, from the firmware being started.
    pub starts: &'a [ProcessorStart],
    /// Sub-CPU registers added to the declared ones, such as a user-profile header.
    pub sub_cpu_registers: &'a [(u8, u8)],
    /// Configuration assets by name; declared statistics buffers are read from here.
    pub assets: &'a BTreeMap<String, Vec<u8>>,
    /// Host RGB image the declared sensor frame writes instead of its virtual
    /// scene, such as a local picture that is not a catalog input.
    pub sensor_image: Option<&'a SensorImage>,
}

/// A caller-owned RGB picture: `width` x `height` rows of red, green and blue bytes.
pub struct SensorImage {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    /// The light the picture's channels carry.
    pub light: SensorImageLight,
}

/// The light a caller's picture carries, as the declared sensor frame writes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SensorImageLight {
    /// Display-referred sRGB at the declared wall's light (the default).
    /// It keeps the established, warm-wall path byte for byte: a neutral
    /// picture develops as the wall does, under the wall's AUTO gains. Camera
    /// raw would become the default once callers rely on neutral pictures
    /// developing neutral at any light, and its radiance has a measured basis.
    #[default]
    Rendered,
    /// The camera's own linear light per site, unbalanced: each channel is a
    /// light ratio against the live-view film's declared `camera_raw_radiance`,
    /// so development applies the programmed white balance absolutely.
    CameraRaw,
}

impl SensorImageLight {
    /// The light kind a language binding or configuration names.
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "rendered" => Ok(Self::Rendered),
            "camera-raw" => Ok(Self::CameraRaw),
            other => Err(format!("unknown sensor picture light {other}")),
        }
    }
}

fn bits(bits: &RegisterIdleBits) -> Value {
    json!([bits.offset, bits.mask])
}

/// A declared white-balance reference with its green value in all three
/// channels: programmed gains then act on the light absolutely, by their ratio
/// to green, instead of relative to a scene that renders neutral.
fn flat_reference(reference: [u32; 3]) -> [u32; 3] {
    [reference[1]; 3]
}

/// How the board's picture, a daylight photo, becomes the camera's light:
/// the live-view film's declared conversion and camera-raw radiance. A
/// caller's sensor picture takes its own path instead.
fn picture_daylight(reset: &HardwareReset, inputs: &Inputs) -> Result<Option<Value>, String> {
    let Some(film) = reset
        .live_view_image
        .as_ref()
        .and_then(|image| image.film.as_ref())
    else {
        return Ok(None);
    };
    let Some(daylight) = film
        .daylight
        .as_ref()
        .filter(|_| inputs.sensor_image.is_none())
    else {
        return Ok(None);
    };
    let radiance = film
        .camera_raw_radiance
        .as_ref()
        .ok_or("a daylight picture needs a declared camera-raw radiance")?;
    if radiance.radiance.contains(&0) {
        return Err("a camera-raw radiance needs light in every channel".into());
    }
    Ok(Some(json!({
        "color_matrix": daylight.color_matrix,
        "white": daylight.white,
        "radiance": radiance.radiance,
    })))
}

/// The body's board.
fn body_board(resolved: &ResolvedConfiguration) -> Result<&BodyBoard, String> {
    resolved.board().ok_or_else(|| {
        format!(
            "body {} declares no board for X-Processor Pro assembly",
            resolved.reference.body.id
        )
    })
}

/// The device model of a block, after the selected body's overrides; the last
/// override naming the block wins.
fn device_for<'a>(block: &'a SocBlock, overrides: &'a [BlockOverride]) -> Option<&'a BlockDevice> {
    overrides
        .iter()
        .rev()
        .find(|item| item.block_id == block.id)
        .map(|item| &item.device)
        .or(block.device.as_ref())
}

/// Build the register layout the legacy board builder consumes from the
/// processor blocks, applying the selected body's device overrides.
fn block_register_layouts(
    soc: &Soc,
    overrides: &[BlockOverride],
) -> Result<RegisterLayouts, String> {
    use fujimod_catalog::profiles::*;

    let blocks: BTreeMap<&str, &SocBlock> = soc
        .blocks
        .iter()
        .map(|block| (block.id.as_str(), block))
        .collect();
    for override_ in overrides {
        if !blocks.contains_key(override_.block_id.as_str()) {
            return Err(format!(
                "body override names absent SoC {} block {}",
                soc.id, override_.block_id
            ));
        }
    }
    let first_irq = |block: &SocBlock| block.interrupts.first().map(|item| item.line as u64);
    let named_irq = |block: &SocBlock, output: &str| {
        block
            .interrupts
            .iter()
            .find(|item| item.output == output)
            .map(|item| item.line as u64)
    };
    let irqs = |block: &SocBlock| {
        block
            .interrupts
            .iter()
            .map(|item| item.line as u64)
            .collect::<Vec<_>>()
    };

    let mut maps = RegisterLayouts::default();
    let mut sd_clocks = Vec::new();
    let mut control_requests = Vec::new();
    let mut display_outputs = Vec::new();
    let mut register_blocks = Vec::new();
    let mut lcdc = Vec::new();
    let mut movdc = Vec::new();
    let mut sd_hosts = Vec::new();
    let mut serial_bases = Vec::new();
    let mut spi = BTreeMap::new();
    let mut i2c = Vec::new();
    let mut usb_core = None;
    let mut usb_phy = None;

    for block in &soc.blocks {
        let Some(device) = device_for(block, overrides) else {
            continue;
        };
        match device {
            BlockDevice::ControlBus { offsets, modes } => {
                maps.control_bus0 = Some(PrimaryBusRegisters {
                    base: block.base,
                    irq: first_irq(block).unwrap_or_default(),
                    modes: modes.clone(),
                    offsets: offsets.clone(),
                });
            }
            BlockDevice::SecondaryBus {} => {
                maps.control_bus1 = Some(SecondaryBusRegistersAddress {
                    base: block.base,
                    irq: first_irq(block).unwrap_or_default(),
                });
            }
            BlockDevice::Nand {} => maps.nand = Some(LoaderDma { base: block.base }),
            BlockDevice::LoaderDma {} => maps.loader_dma = Some(LoaderDma { base: block.base }),
            BlockDevice::Decompressor { basis } => {
                maps.decompressor = Some(Decompressor {
                    base: block.base,
                    basis: basis.clone(),
                    irq_route: first_irq(block),
                });
            }
            BlockDevice::Usb { basis } => usb_core = Some((block, basis.clone())),
            BlockDevice::UsbPhy { basis } => {
                usb_phy = Some((block, basis.clone()));
            }
            BlockDevice::SdHostClock {
                settle_ticks,
                basis,
            } => {
                sd_clocks.push((block.base, *settle_ticks, basis.clone()));
            }
            BlockDevice::Gpio { basis } => {
                maps.gpio = Some(Gpio {
                    base: block.base,
                    basis: basis.clone(),
                    size: block.size,
                });
            }
            BlockDevice::Adc {
                sample_ticks,
                basis,
            } => {
                let value = Adc {
                    base: block.base,
                    basis: basis.clone(),
                    sample_ticks: *sample_ticks,
                    size: block.size,
                };
                if block.id == "temperature" {
                    maps.temperature = Some(value);
                } else {
                    maps.adc = Some(value);
                }
            }
            BlockDevice::Dmp { basis } => {
                maps.dmp = Some(Dmp {
                    base: block.base,
                    basis: basis.clone(),
                    irq_route: first_irq(block).unwrap_or_default(),
                    size: block.size,
                });
            }
            BlockDevice::Movdc { reset_ticks, .. } => movdc.push(Movdc {
                base: block.base,
                irq: first_irq(block).unwrap_or_default(),
                reset_ticks: *reset_ticks,
            }),
            BlockDevice::ControlRequest {
                ack_ticks,
                request_offset,
                basis,
            } => {
                control_requests.push((block.base + *request_offset, *ack_ticks, basis.clone()));
            }
            BlockDevice::IoGroups { basis } => {
                maps.io_groups = Some(IoGroups {
                    base: block.base,
                    basis: basis.clone(),
                });
            }
            BlockDevice::Spi {
                parent_clock_ticks,
                basis,
            } => {
                if let Some(name) = block.id.strip_prefix("spi") {
                    spi.insert(
                        name.into(),
                        Spi {
                            base: block.base,
                            basis: basis.clone(),
                            parent_clock_ticks: *parent_clock_ticks,
                        },
                    );
                }
            }
            BlockDevice::SerialFlash {
                aperture_block_id,
                aperture_size,
                timing,
                native_dependencies,
                basis,
            } => {
                let aperture = blocks.get(aperture_block_id.as_str()).ok_or_else(|| {
                    format!(
                        "serial flash {} names absent aperture {}",
                        block.id, aperture_block_id
                    )
                })?;
                let size = aperture_size.unwrap_or(aperture.size);
                if timing.is_some() || !native_dependencies.is_empty() {
                    maps.serial_flash = Some(SerialFlash {
                        aperture: aperture.base,
                        base: block.base,
                        basis: basis.clone().unwrap_or_default(),
                        irq_route: first_irq(block).unwrap_or_default(),
                        native_dependencies: native_dependencies.clone(),
                        size,
                        timing: timing.clone().unwrap_or_default(),
                    });
                } else {
                    maps.flash_controller = Some(FlashController {
                        aperture: aperture.base,
                        base: block.base,
                        basis: basis.clone().unwrap_or_default(),
                        irq_route: first_irq(block),
                        size,
                    });
                }
            }
            BlockDevice::Dma {
                channels,
                request_mux_block_id,
                timing,
                native_dependencies,
                basis,
            } => {
                let mux = blocks.get(request_mux_block_id.as_str()).ok_or_else(|| {
                    format!(
                        "DMA {} names absent request mux {}",
                        block.id, request_mux_block_id
                    )
                })?;
                maps.dma = Some(Dma {
                    base: block.base,
                    basis: basis.clone().unwrap_or_default(),
                    channels: u64::from(*channels),
                    irq_routes: irqs(block),
                    native_dependencies: native_dependencies.clone(),
                    request_mux: mux.base,
                    timing: timing.clone().unwrap_or_default(),
                });
            }
            BlockDevice::IntervalTimer {
                layout,
                clock,
                basis,
            } => {
                maps.interval_timer = Some(IntervalTimer {
                    base: block.base,
                    basis: basis.clone(),
                    clock: clock.clone(),
                    layout: *layout,
                    routes: irqs(block)
                        .into_iter()
                        .enumerate()
                        .map(|(channel, irq)| TimerRoute {
                            channel: channel as u64,
                            irq,
                        })
                        .collect(),
                });
            }
            BlockDevice::RegisterBlock {
                idle_bits,
                fixed_words,
                commands,
                frames,
                job,
                basis,
                order,
                ..
            } => {
                let frames = frames.as_ref().map(|frames| RegisterBlockFrames {
                    recording_output: frames.recording_output,
                    start: frames.start.clone(),
                    stopped: frames.stopped.clone(),
                    irq_route: first_irq(block).unwrap_or_default() as u32,
                    period_ticks: frames.period_ticks,
                });
                let job = job.as_ref().map(|job| RegisterBlockJob {
                    resize_profile: job.resize_profile.clone(),
                    start: job.start.clone(),
                    status: job.status.clone(),
                    stop: job.stop.clone(),
                    completion: job.completion,
                    irq_route: first_irq(block).unwrap_or_default() as u32,
                    ticks: job.ticks,
                });
                register_blocks.push((
                    order.unwrap_or(u32::MAX),
                    RegisterBlock {
                        base: block.base,
                        basis: basis.clone(),
                        idle_bits: idle_bits.clone(),
                        frames,
                        job,
                        fixed_words: fixed_words.clone(),
                        commands: commands.clone(),
                        size: block.size,
                    },
                ));
            }
            BlockDevice::Pl330 {
                setup_ticks,
                bytes_per_tick,
                timing,
                basis,
            } => {
                maps.pl330 = Some(Pl330 {
                    base: block.base,
                    irq_routes: irqs(block),
                    setup_ticks: *setup_ticks,
                    bytes_per_tick: *bytes_per_tick,
                    timing: timing.clone(),
                    basis: basis.clone(),
                });
            }
            BlockDevice::SerialPort { basis } => serial_bases.push((block.base, basis.clone())),
            BlockDevice::JpegCodec {
                run_ticks, basis, ..
            } => {
                let value = JpegCodec {
                    base: block.base,
                    basis: basis.clone(),
                    irq_route: first_irq(block).unwrap_or_default() as u32,
                    run_ticks: *run_ticks,
                    size: block.size,
                };
                if block.id.contains("decoder") {
                    maps.jpeg_decoder = Some(value);
                } else {
                    maps.jpeg_encoder = Some(value);
                }
            }
            BlockDevice::FaceDetection { run_ticks, basis } => {
                maps.face_detection = Some(FaceDetection {
                    base: block.base,
                    basis: basis.clone(),
                    irq_route: first_irq(block).unwrap_or_default() as u32,
                    run_ticks: *run_ticks,
                    size: block.size,
                });
            }
            BlockDevice::SdHost {
                capabilities,
                capabilities_2,
                clock_ticks,
                slot_and_version,
                transfer_ticks,
                vendor_offsets,
                basis,
                ..
            } => {
                sd_hosts.push(SdHost {
                    base: block.base,
                    basis: basis.clone(),
                    capabilities: *capabilities,
                    capabilities_2: *capabilities_2,
                    clock_ticks: *clock_ticks,
                    irq_route: first_irq(block).map(|line| line as u32),
                    size: block.size,
                    slot_and_version: *slot_and_version,
                    transfer_ticks: *transfer_ticks,
                    vendor_offsets: vendor_offsets.clone(),
                });
            }
            BlockDevice::XppUsb {
                command_ticks,
                transaction_ticks,
                basis,
            } => {
                maps.xpp_usb = Some(XppUsb {
                    base: block.base,
                    basis: basis.clone(),
                    command_ticks: *command_ticks,
                    irq_route: first_irq(block).unwrap_or_default() as u32,
                    size: block.size,
                    transaction_ticks: *transaction_ticks,
                });
            }
            BlockDevice::DisplayOutput {
                set_bits,
                clear_bits,
                handshake_ticks,
                scanout,
                basis,
                order,
            } => {
                display_outputs.push((
                    order.unwrap_or(u32::MAX),
                    DisplayOutput {
                        handshake_ticks: *handshake_ticks,
                        base: block.base,
                        basis: basis.clone(),
                        clear_bits: clear_bits.clone(),
                        set_bits: set_bits.clone(),
                        size: block.size,
                        scanout: scanout.clone(),
                    },
                ));
            }
            BlockDevice::PllClocks { lock_ticks, basis } => {
                maps.pll_clocks = Some(PllClocks {
                    base: block.base,
                    basis: basis.clone(),
                    lock_ticks: *lock_ticks,
                    size: block.size,
                });
            }
            BlockDevice::ImagingControl {
                readout,
                cleaning,
                basis,
            } => {
                maps.imaging_control = Some(ImagingControl {
                    base: block.base,
                    basis: basis.clone(),
                    readout: readout.as_ref().map(|readout| SensorReadout {
                        basis: readout.basis.clone(),
                        irq_route: named_irq(block, "readout").unwrap_or_default() as u32,
                        offset: readout.offset,
                        ticks: readout.ticks,
                        starts_on_frame: readout.starts_on_frame,
                    }),
                    cleaning: cleaning.as_ref().map(|cleaning| SensorCleaning {
                        basis: cleaning.basis.clone(),
                        irq_route: named_irq(block, "cleaning").unwrap_or_default() as u32,
                        ticks: cleaning.ticks,
                    }),
                    size: block.size,
                });
            }
            BlockDevice::ImagingStatistics {
                period_ticks,
                basis,
            } => {
                maps.imaging_statistics = Some(ImagingStatistics {
                    base: block.base,
                    basis: basis.clone(),
                    irq_route: first_irq(block).unwrap_or_default() as u32,
                    period_ticks: *period_ticks,
                    size: block.size,
                });
            }
            BlockDevice::HdmiTx { basis } => {
                maps.hdmi_tx = Some(HdmiTransmitter {
                    base: block.base,
                    basis: basis.clone(),
                    size: block.size,
                });
            }
            BlockDevice::FrameSync {
                interrupts,
                period_ticks,
                sources,
                basis,
                reads_set_after_clear,
            } => {
                maps.frame_sync = Some(FrameSync {
                    base: block.base,
                    basis: basis.clone(),
                    interrupts: *interrupts,
                    period_ticks: *period_ticks,
                    reads_set_after_clear: *reads_set_after_clear,
                    size: block.size,
                    sources: sources
                        .iter()
                        .map(|source| FrameSource {
                            irq_route: named_irq(
                                block,
                                &format!("frame-status-{}", source.status_bit),
                            )
                            .or_else(|| first_irq(block))
                            .unwrap_or_default() as u32,
                            status_bit: source.status_bit,
                        })
                        .collect(),
                });
            }
            BlockDevice::ResetGates { basis } => {
                maps.reset_gates = Some(ResetGates {
                    base: block.base,
                    basis: basis.clone(),
                    size: block.size,
                });
            }
            BlockDevice::DramController { basis } => {
                maps.dram_controller = Some(DramController {
                    base: block.base,
                    basis: basis.clone(),
                    size: block.size,
                });
            }
            BlockDevice::PowerControl { basis } => {
                maps.power_control = Some(PowerControl {
                    base: block.base,
                    basis: basis.clone(),
                    size: block.size,
                });
            }
            BlockDevice::I2c {
                fifo_depth,
                clock_hz,
                tick_hz,
                basis,
            } => i2c.push((
                block.base,
                basis.clone(),
                *clock_hz,
                *fifo_depth,
                first_irq(block).unwrap_or_default() as u32,
                block.size,
                *tick_hz,
            )),
            BlockDevice::XppSd {
                register_offset,
                update_offset,
                reset_channel,
                transfer_ticks,
                clock_ticks,
                reset_ticks,
                basis,
            } => {
                maps.xpp_sd_hosts.push(XppSdHost {
                    base: block.base,
                    basis: basis.clone(),
                    clock_ticks: *clock_ticks,
                    irq_route: first_irq(block)
                        .filter(|irq| (32..512).contains(irq))
                        .ok_or("X-Processor Pro SD host requires a shared interrupt")?
                        as u32,
                    register_offset: *register_offset,
                    reset_channel: *reset_channel,
                    reset_ticks: *reset_ticks,
                    size: block.size,
                    transfer_ticks: *transfer_ticks,
                    update_offset: *update_offset,
                });
            }
            BlockDevice::InputCapture {
                channels,
                transmit_requests,
                panel,
                ..
            } => {
                if !block.base.is_multiple_of(0x1000)
                    || block.size != 0x1000
                    || !(1..=5).contains(channels)
                    || !transmit_requests.is_empty()
                    || panel.is_some()
                {
                    return Err(
                        "invalid X-Processor Pro input-capture bank or unsupported DMA wiring"
                            .into(),
                    );
                }
                maps.input_capture_banks.push((block.base, *channels));
            }
            BlockDevice::H264Encoder { run_ticks, basis } => {
                maps.h264_encoder = Some(H264Encoder {
                    base: block.base,
                    basis: basis.clone(),
                    irq_route: first_irq(block).unwrap_or_default() as u32,
                    run_ticks: *run_ticks,
                    size: block.size,
                });
            }
            BlockDevice::I2s {
                sample_rate_hz,
                tick_hz,
                basis,
            } => {
                maps.i2s = Some(I2sPort {
                    base: block.base,
                    basis: basis.clone(),
                    sample_rate_hz: *sample_rate_hz,
                    tick_hz: *tick_hz,
                    size: block.size,
                });
            }
            BlockDevice::XppMovieCodec {
                samples_per_tick,
                basis,
            }
            | BlockDevice::XppImageConverter {
                samples_per_tick,
                basis,
            }
            | BlockDevice::XppPictureMapper {
                samples_per_tick,
                basis,
            } => {
                let unit = Some(XppPictureUnit {
                    base: block.base,
                    basis: basis.clone(),
                    irq_route: first_irq(block).unwrap_or_default() as u32,
                    samples_per_tick: *samples_per_tick,
                    size: block.size,
                });
                match device {
                    BlockDevice::XppMovieCodec { .. } => maps.xpp_movie_codec = unit,
                    BlockDevice::XppImageConverter { .. } => maps.xpp_image_converter = unit,
                    _ => maps.xpp_picture_mapper = unit,
                }
            }
            BlockDevice::SensorCommand {
                command_ticks,
                reset_ticks,
                basis,
                ..
            } => {
                let _ = (command_ticks, reset_ticks, basis);
            }
            BlockDevice::ImagingReceiver { basis } => {
                let _ = basis;
            }
            BlockDevice::Display {
                picture_layout,
                video_layout,
                overlay_layout,
                pixel_clock_ticks,
                basis,
                frame_basis,
                period_ticks,
                timing,
                set_bits,
                clear_bits,
                handshake_ticks,
                scanout,
                order,
                ..
            } => {
                if let Some(pixel_clock_ticks) = pixel_clock_ticks {
                    lcdc.push(Lcdc {
                        base: block.base,
                        basis: basis.clone().unwrap_or_default(),
                        irq_routes: irqs(block),
                        picture_layout: picture_layout.as_ref().map(|_| "abgr8888-straight".into()),
                        pixel_clock_ticks: *pixel_clock_ticks,
                        video_layout: video_layout.as_ref().map(|_| "yycbcr422".into()),
                        overlay_layout: overlay_layout.as_ref().map(|_| "yycbcr422".into()),
                    });
                }
                if let Some(period_ticks) = period_ticks {
                    maps.display_frames = Some(DisplayFrames {
                        timing: timing.clone(),
                        basis: frame_basis.clone().unwrap_or_default(),
                        irq_routes: irqs(block),
                        period_ticks: *period_ticks,
                    });
                }
                if !set_bits.is_empty()
                    || !clear_bits.is_empty()
                    || scanout.is_some()
                    || handshake_ticks.is_some()
                {
                    display_outputs.push((
                        order.unwrap_or(u32::MAX),
                        DisplayOutput {
                            handshake_ticks: *handshake_ticks,
                            base: block.base,
                            basis: basis.clone().unwrap_or_default(),
                            clear_bits: clear_bits.clone(),
                            set_bits: set_bits.clone(),
                            size: block.size,
                            scanout: scanout.clone(),
                        },
                    ));
                }
            }
            BlockDevice::ImagingInputBuffer {
                reset_ticks, basis, ..
            } => {
                let _ = (reset_ticks, basis);
            }
            BlockDevice::SerialDma { .. }
            | BlockDevice::CompanionDma { .. }
            | BlockDevice::GicV2 { .. }
            | BlockDevice::GicV3 { .. }
            | BlockDevice::StillEngine { .. }
            | BlockDevice::FilterEngine { .. }
            | BlockDevice::KbEngine { .. }
            | BlockDevice::Dsp { .. }
            | BlockDevice::CountdownTimer { .. }
            | BlockDevice::ControlGroup { .. }
            | BlockDevice::UsbCondition { .. }
            | BlockDevice::Xp5Timer { .. }
            | BlockDevice::Xp5TimerExtended { .. }
            | BlockDevice::SerialFlashAperture { .. }
            | BlockDevice::SerialFlashController { .. }
            | BlockDevice::FlashStorageDma { .. }
            | BlockDevice::Gates { .. }
            | BlockDevice::ClockBanks { .. }
            | BlockDevice::PanelPll { .. }
            | BlockDevice::GeneralDma { .. }
            | BlockDevice::AudioDma { .. }
            | BlockDevice::Xp5Gpio { .. }
            | BlockDevice::Xp5Adc { .. }
            | BlockDevice::Temperature { .. }
            | BlockDevice::InterprocessorMailbox { .. }
            | BlockDevice::AudioSerial { .. }
            | BlockDevice::MemoryConfiguration { .. }
            | BlockDevice::DdrPhy { .. }
            | BlockDevice::CableStatus { .. }
            | BlockDevice::HdmiTransmitter { .. }
            | BlockDevice::SdInterface { .. }
            | BlockDevice::SdhciUhs2 { .. }
            | BlockDevice::DisplayOutputLink { .. }
            | BlockDevice::Renderer { .. }
            | BlockDevice::ImagingPhy { .. }
            | BlockDevice::ImagingInput { .. }
            | BlockDevice::ImagingResize { .. }
            | BlockDevice::ImagingPaf { .. }
            | BlockDevice::ImagingPreview { .. }
            | BlockDevice::ImagingRifpIo { .. }
            | BlockDevice::ImagingRifp { .. }
            | BlockDevice::ImagingTnr { .. }
            | BlockDevice::ImagingFcnv { .. }
            | BlockDevice::ImagingFilterScaler { .. }
            | BlockDevice::ImagingRzl2 { .. }
            | BlockDevice::ImagingResz { .. }
            | BlockDevice::Pl011 { .. }
            | BlockDevice::Pl022 { .. }
            | BlockDevice::Completion { .. }
            | BlockDevice::VideoCodec { .. }
            | BlockDevice::ImagingBuffer { .. }
            | BlockDevice::BootControl { .. }
            | BlockDevice::Xp5ImagingStatistics { .. }
            | BlockDevice::ImagingDsp { .. }
            | BlockDevice::ByteI2c { .. }
            | BlockDevice::UnmodeledBusDrain { .. }
            | BlockDevice::BankCommand { .. }
            | BlockDevice::PowerHold { .. }
            | BlockDevice::RegisterStorage { .. } => {}
        }
    }

    if let Some((block, basis)) = usb_core {
        let phy_base = usb_phy.map(|(phy, _)| phy.base).unwrap_or_default();
        maps.usb = Some(UsbRegisters {
            basis,
            core: block.base,
            dma_irq: named_irq(block, "host").unwrap_or_default(),
            irq: named_irq(block, "device").unwrap_or_default(),
            phy: phy_base,
        });
    }
    if let Some((_, _, basis)) = sd_clocks.first() {
        maps.sd_host_clocks = Some(SdHostClocks {
            basis: basis.clone(),
            settle_ticks: sd_clocks.first().map(|item| item.1).unwrap_or_default(),
            words: sd_clocks.iter().map(|item| item.0).collect(),
        });
    }
    if let Some((ack_ticks, basis)) = control_requests
        .first()
        .map(|item| (item.1, item.2.clone()))
    {
        control_requests.sort_by_key(|item| item.0);
        maps.control_requests = Some(ControlRequests {
            ack_ticks,
            basis,
            registers: control_requests.into_iter().map(|item| item.0).collect(),
        });
    }
    display_outputs.sort_by_key(|item| item.0);
    if !display_outputs.is_empty() {
        maps.display_outputs = Some(display_outputs.into_iter().map(|item| item.1).collect());
    }
    register_blocks.sort_by_key(|item| item.0);
    maps.register_blocks = register_blocks.into_iter().map(|item| item.1).collect();
    lcdc.sort_by_key(|item| item.base);
    if !lcdc.is_empty() {
        maps.lcdc = Some(lcdc);
    }
    movdc.sort_by_key(|item| item.base);
    if !movdc.is_empty() {
        maps.movdc = Some(movdc);
    }
    sd_hosts.sort_by_key(|item| item.base);
    maps.sd_hosts = sd_hosts;
    serial_bases.sort_by_key(|item| item.0);
    if !serial_bases.is_empty() {
        maps.serial_ports = Some(SerialPorts {
            bases: serial_bases.iter().map(|item| item.0).collect(),
            basis: serial_bases
                .first()
                .map(|item| item.1.clone())
                .unwrap_or_default(),
        });
    }
    if !spi.is_empty() {
        maps.spi = Some(spi);
    }
    i2c.sort_by_key(|item| item.0);
    maps.xpp_i2c = i2c.first().map(|first| XppI2cBuses {
        base: first.0,
        basis: first.1.clone(),
        clock_hz: first.2,
        fifo_depth: first.3,
        irq_routes: i2c.iter().map(|item| item.4).collect(),
        size: first.5,
        stride: i2c
            .get(1)
            .map(|second| second.0 - first.0)
            .unwrap_or(first.5),
        tick_hz: first.6,
    });
    Ok(maps)
}

/// The GIC node of the selected SoC: the distributor block that carries the
/// GICv2 device, the CPU-interface block it names and its implemented lines.
fn gic_node(soc: &Soc) -> Result<Value, String> {
    let controller = soc.blocks.iter().find_map(|block| match &block.device {
        Some(BlockDevice::GicV2 {
            cpu_interface_block_id,
            lines,
            ..
        }) => Some((block, cpu_interface_block_id, lines)),
        _ => None,
    });
    let Some((distributor, cpu_interface_block_id, lines)) = controller else {
        let gicv3 = soc
            .blocks
            .iter()
            .any(|block| matches!(block.device, Some(BlockDevice::GicV3 { .. })));
        return Err(if gicv3 {
            "X-Processor Pro assembly requires a GICv2 interrupt controller".to_string()
        } else {
            "X-Processor Pro assembly requires an interrupt controller".to_string()
        });
    };
    let cpu_interface = soc
        .blocks
        .iter()
        .find(|block| block.id == *cpu_interface_block_id)
        .map(|block| block.base)
        .ok_or_else(|| {
            format!("interrupt controller names absent block {cpu_interface_block_id}")
        })?;
    Ok(json!({
        "distributor": distributor.base,
        "cpu_interface": cpu_interface,
        "lines": lines,
    }))
}

/// Command-dial encoder nodes of the selected body profile. Each declaration
/// names a body connection whose two GPIO signals are the dial's phase pads, so
/// the pads come from the body record and only the edge pacing is model policy.
fn encoder_nodes(body: &Body, profile: &BodyBoard) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for declaration in profile.encoders.iter().flatten() {
        let connection = body
            .connections
            .iter()
            .find(|connection| connection.id == declaration.name)
            .ok_or_else(|| {
                format!(
                    "command-dial encoder {} is not a declared body connection",
                    declaration.name
                )
            })?;
        let signals: Vec<(u8, u8)> = connection
            .signals
            .iter()
            .filter_map(|signal| match signal {
                ConnectionSignal::Gpio { port, pin, .. } => Some((*port, *pin)),
                _ => None,
            })
            .collect();
        let declared: Vec<(u8, u8)> = declaration
            .options
            .pins
            .iter()
            .flatten()
            .map(|pin| (pin.port, pin.pin))
            .collect();
        if declared.len() != 2 || signals != declared {
            return Err(format!(
                "command-dial encoder {} pins differ from its connection's two GPIO signals",
                declaration.name
            ));
        }
        if declaration.options.phase_ticks == 0 || declaration.options.rest_phase > 3 {
            return Err(format!(
                "command-dial encoder {} needs a positive edge period and a two-bit rest phase",
                declaration.name
            ));
        }
        out.push(json!({
            "name": declaration.name,
            "model": {
                "kind": "encoder",
                "options": {
                    "pins": declared.iter()
                        .map(|&(port, pin)| json!({ "port": port, "pin": pin }))
                        .collect::<Vec<_>>(),
                    "phase_ticks": declaration.options.phase_ticks,
                    "rest_phase": declaration.options.rest_phase,
                },
                "counter": declaration.counter,
            },
        }));
    }
    Ok(out)
}

pub(crate) fn hex_bytes(text: &str, label: &str) -> Result<Vec<u8>, String> {
    if !text.is_ascii() || !text.len().is_multiple_of(2) {
        return Err(format!("{label} is not whole bytes of hexadecimal"));
    }
    (0..text.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&text[i..i + 2], 16)
                .map_err(|_| format!("{label} is not hexadecimal"))
        })
        .collect()
}

/// The words of a declared statistics buffer, checked for complete words.
fn buffer_words(assets: &BTreeMap<String, Vec<u8>>, asset: &str) -> Result<Vec<u32>, String> {
    let data = assets
        .get(asset)
        .ok_or_else(|| format!("statistics buffer asset {asset} was not supplied"))?;
    if data.is_empty() || data.len() % 4 != 0 {
        return Err(format!(
            "statistics buffer asset {asset} must contain complete words"
        ));
    }
    Ok(data
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| u32::from_le_bytes([word[0], word[1], word[2], word[3]]))
        .collect())
}

/// Hexadecimal rows of a declared live-view host image with the declared size.
fn host_image(
    assets: &BTreeMap<String, Vec<u8>>,
    image: &fujimod_catalog_run_inputs::hardware_inputs::LiveViewHostImage,
) -> Result<String, String> {
    let asset = &image.asset;
    let data = assets
        .get(asset)
        .ok_or_else(|| format!("live-view image asset {asset} was not supplied"))?;
    let size = u64::from(image.width)
        .checked_mul(u64::from(image.height))
        .and_then(|pixels| pixels.checked_mul(3))
        .filter(|size| *size > 0)
        .ok_or_else(|| format!("live-view image asset {asset} dimensions are invalid"))?;
    if data.len() as u64 != size {
        return Err(format!("live-view image asset {asset} size differs"));
    }
    Ok(data.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn serial_nodes(
    maps: &RegisterLayouts,
    reset: &HardwareReset,
    extra: &[(u8, u8)],
) -> Result<Vec<Value>, String> {
    let Some(ports) = &maps.serial_ports else {
        if reset.sub_cpu.is_some()
            || reset.battery_gauge.is_some()
            || reset.lens.is_some()
            || reset.stepper_driver.is_some()
            || reset.stabilizer.is_some()
            || !reset.idle_serial_ports.is_empty()
        {
            return Err("serial peers require the serial port map".into());
        }
        return Ok(Vec::new());
    };
    let mut claimed = Vec::new();
    let mut claim = |port: u64, label: &str| {
        if !ports.bases.contains(&port) {
            return Err(format!("{label} port {port:#x} is not a serial port"));
        }
        if claimed.contains(&port) {
            return Err(format!(
                "{label} port {port:#x} is already claimed by another serial peer"
            ));
        }
        claimed.push(port);
        Ok(())
    };
    if let Some(lens) = &reset.lens {
        claim(lens.port, "lens")?;
    }
    if let Some(stepper) = &reset.stepper_driver {
        claim(stepper.port, "stepper driver")?;
    }
    // A stepper driver behind a chip select shares its port with that port's peer.
    let shared = |port: u64| {
        reset
            .stepper_driver
            .as_ref()
            .is_some_and(|stepper| stepper.select.is_some() && stepper.port == port)
    };
    if let Some(sub_cpu) = &reset.sub_cpu
        && !shared(sub_cpu.port)
    {
        claim(sub_cpu.port, "sub-CPU")?;
    }
    if let Some(gauge) = &reset.battery_gauge
        && !reset
            .sub_cpu
            .as_ref()
            .is_some_and(|sub_cpu| sub_cpu.port == gauge.port)
        && !shared(gauge.port)
    {
        claim(gauge.port, "battery gauge")?;
    }
    for idle in &reset.idle_serial_ports {
        if !shared(idle.port) {
            claim(idle.port, "idle serial")?;
        }
    }
    if let Some(stabilizer) = &reset.stabilizer {
        claim(stabilizer.port, "stabilizer")?;
    }
    if !extra.is_empty() && reset.sub_cpu.is_none() {
        return Err("sub-CPU registers require a declared sub-CPU".into());
    }
    let mut nodes = Vec::new();
    for (n, &base) in ports.bases.iter().enumerate() {
        if reset.lens.as_ref().is_some_and(|lens| lens.port == base)
            || reset
                .stabilizer
                .as_ref()
                .is_some_and(|stabilizer| stabilizer.port == base)
        {
            continue;
        }
        if reset
            .stepper_driver
            .as_ref()
            .is_some_and(|stepper| stepper.port == base)
        {
            continue;
        }
        let peer = serial_peer(reset, extra, base)?;
        nodes.push(json!({
            "name": format!("serial{n}"),
            "model": { "kind": "serial-port", "base": base, "peer": peer },
        }));
    }
    Ok(nodes)
}

/// Let the body's serial status connections drive their registers on the
/// register-file peer behind the named serial controller, such as a switch the
/// sub-CPU reports in one of its registers.
fn declare_serial_status(nodes: &mut [Value], body: &Body, soc: &Soc) -> Result<(), String> {
    let mut wired: BTreeMap<u64, BTreeSet<u8>> = BTreeMap::new();
    for connection in &body.connections {
        for signal in &connection.signals {
            let ConnectionSignal::SerialStatus {
                block_id, register, ..
            } = signal
            else {
                continue;
            };
            let block = soc
                .blocks
                .iter()
                .find(|block| block.id == *block_id)
                .ok_or_else(|| {
                    format!(
                        "serial status connection {} names an absent SoC block: {block_id}",
                        connection.id
                    )
                })?;
            wired.entry(block.base).or_default().insert(*register);
        }
    }
    for (base, registers) in wired {
        let mut peers = nodes.iter_mut().filter(|node| {
            node["model"]["kind"] == "serial-port"
                && node["model"]["base"].as_u64() == Some(base)
                && node["model"]["peer"]["kind"] == "registers"
        });
        let (Some(node), None) = (peers.next(), peers.next()) else {
            return Err(format!(
                "serial status registers at {base:#x} need one register-file peer"
            ));
        };
        node["model"]["peer"]["status"] = json!(registers);
    }
    Ok(())
}

/// The declared peer of the serial port at `base`.
fn serial_peer(reset: &HardwareReset, extra: &[(u8, u8)], base: u64) -> Result<Value, String> {
    let gauge_registers = reset
        .battery_gauge
        .as_ref()
        .filter(|gauge| gauge.port == base)
        .map(|gauge| {
            gauge
                .registers
                .iter()
                .map(|r| (r.register, r.value))
                .collect::<Vec<_>>()
        });
    let gauge_frame_bytes = reset
        .battery_gauge
        .as_ref()
        .filter(|gauge| gauge.port == base)
        .and_then(|gauge| gauge.frame_bytes);
    let peer = if let Some(sub_cpu) = reset.sub_cpu.as_ref().filter(|s| s.port == base) {
        let mut registers: Vec<Value> = sub_cpu
            .registers
            .iter()
            .map(|r| json!([r.register, r.value]))
            .collect();
        registers.extend(extra.iter().map(|&(r, v)| json!([r, v])));
        let mut peer = json!({
            "kind": "registers",
            "registers": registers,
            "clock": sub_cpu.clock.as_ref().map(|c| json!({
                "first": c.first, "hold": c.hold,
                "seconds": c.seconds, "ticks_per_second": c.ticks_per_second,
            })),
        });
        if let Some(registers) = gauge_registers {
            if gauge_frame_bytes.is_some() {
                return Err("battery gauge frame length is not supported on a sub-CPU port".into());
            }
            peer["frames"] = json!(registers);
        }
        peer
    } else if let Some(registers) = gauge_registers {
        let mut peer = json!({
            "kind": "frames",
            "registers": registers,
        });
        if let Some(select) = reset.battery_gauge.as_ref().and_then(|g| g.select.as_ref()) {
            peer["select"] = json!({
                "port": select.port, "pin": select.pin,
                "active_high": select.active_high,
            });
        }
        if let Some(bytes) = gauge_frame_bytes {
            peer["frame_bytes"] = json!(bytes);
        }
        peer
    } else if reset.idle_serial_ports.iter().any(|idle| idle.port == base) {
        json!({ "kind": "idle" })
    } else {
        json!({ "kind": "none" })
    };
    Ok(peer)
}

/// Whether an SD host's update port is one the device accepts: an aligned word
/// between the reset word and the SDHCI bank that is not a vendor register.
///
/// `fujimod_emulator_xpp::sd::valid_update_offset` owns this rule. That crate is
/// linked only where a board is built (the `xp5-startup` feature, never
/// WebAssembly), and this module is compiled everywhere, so it keeps a copy.
/// `sd_update_offset_rule_is_the_device_s` holds the two equal.
fn valid_sd_update_offset(register_offset: u64, update_offset: u64) -> bool {
    const VENDOR: [u64; 3] = [0x20, 0x24, 0xec];
    update_offset != 0
        && update_offset & 3 == 0
        && update_offset < register_offset
        && !VENDOR.contains(&update_offset)
}

fn selected_sd_hosts<'a>(
    hosts: &'a [XppSdHost],
    slots: &'a [SdSlotCard],
) -> Result<Vec<(&'a XppSdHost, &'a SdSlotCard)>, String> {
    let mut hosts_by_base = BTreeMap::new();
    let mut reset_channels = BTreeSet::new();
    for host in hosts {
        let channel = host.reset_channel;
        if hosts_by_base.insert(host.base, host).is_some() {
            return Err(format!(
                "Duplicate X-Processor Pro SD host at {:#x}",
                host.base
            ));
        }
        if !reset_channels.insert(channel) {
            return Err(format!(
                "Duplicate X-Processor Pro SD reset channel {channel}"
            ));
        }
        if channel > 2
            || host.base != 0xfff92000 + 0x1000 * channel
            || host.size != 0x1000
            || host.register_offset != if channel == 0 { 0x200 } else { 0x100 }
            || !valid_sd_update_offset(host.register_offset, host.update_offset)
            || [host.transfer_ticks, host.clock_ticks, host.reset_ticks]
                .iter()
                .any(|ticks| !(1..=1 << 32).contains(ticks))
        {
            return Err(format!(
                "Unsupported X-Processor Pro SD host at {:#x}",
                host.base
            ));
        }
    }
    let mut selected = BTreeMap::new();
    for slot in slots {
        let host = hosts_by_base.get(&slot.host_base).ok_or_else(|| {
            format!(
                "SD card input references undeclared host at {:#x}",
                slot.host_base
            )
        })?;
        if selected.insert(host.reset_channel, (*host, slot)).is_some() {
            return Err(format!(
                "Duplicate SD card input for host at {:#x}",
                slot.host_base
            ));
        }
    }
    if reset_channels.contains(&0) && !selected.contains_key(&0) {
        return Err("Missing SD card input for the primary X-Processor Pro SD host".into());
    }
    Ok(selected.into_values().collect())
}

/// The board node of SD host channel `channel`: `sd` for channel 0, `sd<n>` otherwise.
fn sd_channel_node(channel: u64) -> String {
    if channel == 0 {
        "sd".into()
    } else {
        format!("sd{channel}")
    }
}

/// The board node of the SD host that holds a slot's card; hosts sit at
/// 0xfff92000 + 0x1000 * channel, which assembly checks.
pub(crate) fn sd_node(slot: &SdSlotCard) -> String {
    sd_channel_node(slot.host_base.wrapping_sub(0xfff92000) / 0x1000)
}

/// The GPIO input words with each declared card-detect pin at the level its
/// slot's card presence gives.
fn card_detect_levels<'a>(
    levels: &[u64],
    detects: impl IntoIterator<Item = (&'a SdCardDetect, bool)>,
) -> Result<Vec<u64>, String> {
    let mut levels = levels.to_vec();
    let mut pins = BTreeSet::new();
    for (detect, present) in detects {
        let word = levels
            .get_mut(usize::from(detect.port))
            .filter(|_| detect.pin < 16)
            .ok_or_else(|| {
                format!(
                    "SD card-detect pin {}-{} is outside the GPIO input words",
                    detect.port, detect.pin
                )
            })?;
        if !pins.insert((detect.port, detect.pin)) {
            return Err(format!(
                "SD card-detect pin {}-{} serves two slots",
                detect.port, detect.pin
            ));
        }
        let bit = 1 << detect.pin;
        if present == detect.present_level {
            *word |= bit;
        } else {
            *word &= !bit;
        }
    }
    Ok(levels)
}

/// Graph nodes for the declared X-Processor Pro register maps and body inputs,
/// in construction order: GPIO and reset gates precede the SD slots, lens,
/// shutter and key lines that take their lines.
fn nodes(
    maps: &RegisterLayouts,
    reset: &HardwareReset,
    ram_bytes: u64,
    ram_banks: &[(u64, u64)],
    inputs: &Inputs<'_>,
) -> Result<Vec<Value>, String> {
    let paired = |map: bool, input: bool, label: &str| {
        if map != input {
            return Err(format!(
                "{label} map and body input must be declared together"
            ));
        }
        Ok(())
    };
    paired(maps.gpio.is_some(), reset.gpio_input.is_some(), "GPIO")?;
    paired(maps.adc.is_some(), reset.adc_input.is_some(), "ADC")?;
    let sd_hosts = selected_sd_hosts(&maps.xpp_sd_hosts, &reset.sd_cards)?;
    if !sd_hosts.is_empty() && maps.reset_gates.is_none() {
        return Err("X-Processor Pro SD hosts require reset gates".into());
    }
    paired(maps.xpp_usb.is_some(), reset.usb_cable.is_some(), "USB")?;
    paired(
        maps.dram_controller.is_some(),
        reset.dram_refresh.is_some(),
        "DRAM controller",
    )?;
    paired(
        maps.flash_controller.is_some(),
        reset.flash_aperture.is_some(),
        "flash",
    )?;
    paired(
        maps.flash_controller.is_some(),
        maps.pl330.is_some(),
        "flash DMA",
    )?;
    // The imaging pipeline's frame period, when declared, replaces each
    // imaging law's own period; display frames keep theirs.
    let frame_period = |declared: u64| {
        reset
            .imaging_frames
            .as_ref()
            .map_or(declared, |frames| frames.period_ticks)
    };
    let mut out = Vec::new();
    let mut node = |name: String, model: Value| out.push(json!({ "name": name, "model": model }));

    // A declared DMA endpoint (`capture`) brings its own model of the bank page
    // with the flash PL330, so the idle bank at that base is not also mapped.
    let endpoint = reset.capture.as_ref().map(|capture| capture.base);
    for (n, (base, channels)) in maps.input_capture_banks.iter().enumerate() {
        if Some(*base) == endpoint {
            continue;
        }
        node(
            format!("capture{n}"),
            json!({ "kind": "input-capture", "base": base, "channels": channels }),
        );
    }
    if let Some(timer) = &maps.interval_timer {
        let mut model = json!({
            "kind": "timer", "base": timer.base,
            "routes": timer.routes.iter().map(|r| json!([r.channel, r.irq])).collect::<Vec<_>>(),
        });
        // A motor can drive a quadrature encoder or a separate pulse counter.
        let motors = reset
            .stepper_driver
            .iter()
            .flat_map(|stepper| &stepper.motors);
        let mut inputs: Vec<Value> = motors
            .clone()
            .filter_map(|m| m.encoder.as_ref())
            .flat_map(|e| &e.counters)
            .map(|c| json!([c.channel, c.rule]))
            .collect();
        inputs.extend(
            motors
                .filter_map(|m| m.step_counter)
                .map(|(channel, _)| json!([channel, "pulse"])),
        );
        if !inputs.is_empty() {
            model["inputs"] = json!(inputs);
        }
        if let Some(pads) = &reset.pulse_pads {
            model["outputs"] = json!(pads.outputs.iter().map(|o| o.0).collect::<Vec<_>>());
        }
        node("timers".into(), model);
    }
    let detected = sd_hosts
        .iter()
        .filter_map(|(_, slot)| slot.detect.as_ref().map(|detect| (detect, slot.present)));
    if let (Some(gpio), Some(levels)) = (&maps.gpio, &reset.gpio_input) {
        let levels = card_detect_levels(&levels.levels, detected)?;
        node(
            "gpio".into(),
            json!({ "kind": "gpio", "base": gpio.base, "options": { "input_levels": levels } }),
        );
    } else if detected.count() != 0 {
        return Err("an SD card-detect switch requires the GPIO bank".into());
    }
    if let Some(clocks) = &maps.pll_clocks {
        node(
            "clocks".into(),
            json!({ "kind": "clock-control", "options": {
                "base": clocks.base, "lock_ticks": clocks.lock_ticks,
                "running": reset.pll_input.as_ref().map_or(Vec::new(), |p| p.running.clone()),
            }}),
        );
    } else if reset.pll_input.is_some() {
        return Err("running PLLs require the clock bank".into());
    }
    if let Some(gates) = &maps.reset_gates {
        node(
            "resets".into(),
            json!({ "kind": "reset-gates", "base": gates.base }),
        );
    }
    if let (Some(flash), Some(dma), Some(backing)) =
        (&maps.flash_controller, &maps.pl330, &reset.flash_aperture)
    {
        if backing.contents != "registered-update" {
            return Err("X-Processor Pro flash backing must be the registered update".into());
        }
        node(
            "flash".into(),
            json!({
                "kind": "flash", "controller": flash.base, "aperture": flash.aperture,
                "size": flash.size, "asset": "flash", "irq": flash.irq_route,
                "dma": dma.base, "irq_routes": dma.irq_routes,
                "setup_ticks": dma.setup_ticks, "bytes_per_tick": dma.bytes_per_tick,
                "transfer_ticks": 1,
                "capture": reset.capture.as_ref().map(|capture| json!({
                    "base": capture.base, "channel": capture.channel,
                    "irq": capture.irq, "completion_ticks": capture.completion_ticks,
                })),
                "nor": backing.nor.iter().map(|nor| json!({
                    "chip_select": nor.chip_select,
                    "options": {
                        "enhanced_volatile_reset": nor.enhanced_volatile_reset,
                        "write_ticks": nor.register_write_ticks,
                        "identification": nor.identification,
                    },
                    "array": {
                        "page_bytes": nor.page_bytes, "erase_ticks": nor.erase_ticks,
                        "page_ticks": nor.page_ticks,
                    },
                })).collect::<Vec<_>>(),
            }),
        );
    }
    for serial in serial_nodes(maps, reset, inputs.sub_cpu_registers)? {
        out.push(serial);
    }
    let mut node = |name: String, model: Value| out.push(json!({ "name": name, "model": model }));
    if let (Some(adc), Some(samples)) = (&maps.adc, &reset.adc_input) {
        node(
            "adc".into(),
            json!({
                "kind": "adc", "base": adc.base,
                "options": { "samples": samples.samples, "conversion_ticks": adc.sample_ticks },
            }),
        );
    }
    let image = reset.live_view_image.as_ref();
    if let Some(image) = image
        && !maps
            .register_blocks
            .iter()
            .any(|block| block.base == image.unit && block.frames.is_some())
    {
        return Err("the live-view image unit must be a register block with frames".into());
    }
    let development = reset.still_development.as_ref();
    if let Some(development) = development
        && [development.developer, development.resizer]
            .iter()
            .chain(&development.color)
            .any(|&unit| !maps.register_blocks.iter().any(|block| block.base == unit))
    {
        return Err("still development units must be register blocks with jobs".into());
    }
    // A camera-raw picture holds the camera's own light per site, not light
    // rendered under the declared wall: the wall's camera-space radiance is its
    // reference (zone sums and the film's uniform light), and both white-balance
    // references go flat so the programmed gains act on it absolutely.
    let camera_raw_radiance = match inputs
        .sensor_image
        .filter(|picture| picture.light == SensorImageLight::CameraRaw)
    {
        None => None,
        Some(_) => {
            let radiance = image
                .and_then(|image| image.film.as_ref())
                .and_then(|film| film.camera_raw_radiance.as_ref())
                .map(|declared| declared.radiance)
                .ok_or("a camera-raw sensor picture needs a declared camera-raw radiance")?;
            if radiance.contains(&0) {
                return Err("a camera-raw radiance needs light in every channel".into());
            }
            Some(radiance)
        }
    };
    for (n, block) in maps.register_blocks.iter().enumerate() {
        let mut model = json!({
            "kind": "register-block", "base": block.base, "size": block.size,
            "idle": block.idle_bits.iter().map(bits).collect::<Vec<_>>(),
            "frames": block.frames.as_ref().map(|f| json!({
                "start": bits(&f.start), "stopped": bits(&f.stopped),
                "irq": f.irq_route, "period_ticks": frame_period(f.period_ticks),
            })),
        });
        model["job"] = json!(block.job.as_ref().map(|job| json!({
            "start": bits(&job.start), "status": job.status.as_ref().map(bits),
            "stop": job.stop.as_ref().map(bits), "irq": job.irq_route, "ticks": job.ticks,
        })));
        if let Some(completion) = block.job.as_ref().and_then(|job| job.completion) {
            model["job"]["completion"] = json!(completion);
        }
        model["fixed"] = json!(
            block
                .fixed_words
                .iter()
                .map(|w| json!([w.offset, w.value]))
                .collect::<Vec<_>>()
        );
        model["commands"] = json!(block
            .commands
            .iter()
            .map(|c| json!({
                "word": c.word, "value": c.value, "status": c.status, "mask": c.mask, "state": c.state,
            }))
            .collect::<Vec<_>>());
        // The playback resizer operates even on boards with no still
        // development model. A board's full development profile takes precedence.
        if let Some(profile) = block
            .job
            .as_ref()
            .and_then(|job| job.resize_profile.as_ref())
        {
            model["work"] = json!({ "law": "resize", "profile": profile });
        }
        if let Some(development) = development {
            let law = if block.base == development.developer {
                let mut law = json!({ "law": "develop", "profile": development.profile,
                                      "phase": development.source_phase });
                if let Some(color) = development.color {
                    law["color"] = json!(color);
                    law["white_balance"] = json!(match camera_raw_radiance {
                        Some(_) => development.white_balance_reference.map(flat_reference),
                        None => development.white_balance_reference,
                    });
                }
                if let Some(tone) = development.tone {
                    if development.color.is_none() {
                        return Err("a still tone unit needs the still color unit".into());
                    }
                    law["tone"] = json!(tone);
                }
                if let Some(ycbcr) = development.ycbcr {
                    if development.tone.is_none() {
                        return Err("a still YCbCr unit needs the still tone unit".into());
                    }
                    law["ycbcr"] = json!(ycbcr);
                }
                Some(law)
            } else if block.base == development.resizer {
                Some(json!({ "law": "resize", "profile": development.profile }))
            } else {
                None
            };
            if let Some(law) = law {
                if block.job.is_none() {
                    return Err("still development units must be register blocks with jobs".into());
                }
                model["work"] = law;
            }
        }
        // Both output units develop the same scene, each at its own geometry.
        let recording = block.frames.as_ref().is_some_and(|f| f.recording_output);
        if let Some(image) = image.filter(|image| image.unit == block.base || recording) {
            model["live_view_image"] =
                json!({ "lines": image.lines, "ycbcr": image.ycbcr, "scene": image.scene });
            if let Some(film) = &image.film {
                if image.scene.is_some() || image.host_image.is_some() {
                    return Err("a live-view film has no scene or host image".into());
                }
                let still_color = development.and_then(|d| d.color);
                if film.color.is_none() && still_color.is_none() {
                    return Err("a live-view film needs a color unit".into());
                }
                model["live_view_image"]["film"] = json!({
                    "linear_rgb": camera_raw_radiance.unwrap_or(film.linear_rgb),
                    "white_balance_reference": match camera_raw_radiance {
                        Some(_) => flat_reference(film.white_balance_reference),
                        None => film.white_balance_reference,
                    },
                });
                if let Some(color) = film.color {
                    if still_color.is_some_and(|other| other != color)
                        || !maps.register_blocks.iter().any(|block| block.base == color)
                    {
                        return Err(
                            "the live-view film must use the shared color register block".into(),
                        );
                    }
                    model["live_view_image"]["film"]["color"] = json!(color);
                }
                // The sensor's host picture is the scene the film develops in live view.
                if let Some(picture) = inputs.sensor_image {
                    model["live_view_image"]["film"]["picture"] = json!({
                        "width": picture.width, "height": picture.height,
                        "rgb": picture.rgb.iter().map(|byte| format!("{byte:02x}")).collect::<String>(),
                    });
                }
            }
            if let Some(host) = &image.host_image {
                model["live_view_image"]["host_image"] = json!({
                    "width": host.width, "height": host.height,
                    "rgb": host_image(inputs.assets, host)?,
                });
            }
        }
        node(format!("block{n}"), model);
    }
    let scene = reset.zone_statistics.as_ref();
    if let Some(statistics) = &maps.imaging_statistics {
        let mut model = json!({
            "kind": "statistics", "base": statistics.base, "irq": statistics.irq_route,
            "period_ticks": frame_period(statistics.period_ticks),
        });
        if let Some(scene) = scene {
            model["scene"] = json!(scene.zone_sums);
            if let Some(exposure) = &scene.exposure {
                if maps.imaging_control.is_none() {
                    return Err("a zone-sum exposure requires the imaging control page".into());
                }
                model["exposure_reference"] = json!(exposure.reference);
            }
            model["buffers"] = scene
                .buffers
                .iter()
                .map(|b| Ok(json!([b.output, buffer_words(inputs.assets, &b.asset)?])))
                .collect::<Result<Value, String>>()?;
            let light_words: Vec<Value> = scene
                .buffers
                .iter()
                .filter(|b| !b.light_words.is_empty())
                .map(|b| json!([b.output, b.light_words]))
                .collect();
            if !light_words.is_empty() {
                model["buffer_light_words"] = json!(light_words);
            }
        }
        node("statistics".into(), model);
    } else if scene.is_some() {
        return Err("a statistics scene requires the statistics engine".into());
    }
    if let Some(face) = &maps.face_detection {
        node(
            "face".into(),
            json!({
                "kind": "face", "base": face.base, "irq": face.irq_route, "run_ticks": face.run_ticks,
            }),
        );
    }
    for (name, kind, codec) in [
        ("jpeg-encoder", "jpeg", &maps.jpeg_encoder),
        ("jpeg-decoder", "jpeg-decoder", &maps.jpeg_decoder),
    ] {
        if let Some(codec) = codec {
            node(
                name.into(),
                json!({
                    "kind": kind, "base": codec.base, "irq": codec.irq_route,
                    "run_ticks": codec.run_ticks,
                }),
            );
        }
    }
    if let Some(codec) = &maps.h264_encoder {
        node(
            "h264-encoder".into(),
            json!({
                "kind": "h264", "base": codec.base, "irq": codec.irq_route,
                "run_ticks": codec.run_ticks,
            }),
        );
    }
    if let Some(port) = &maps.i2s {
        node(
            "i2s".into(),
            json!({
                "kind": "i2s", "base": port.base,
                "sample_rate_hz": port.sample_rate_hz, "tick_hz": port.tick_hz,
            }),
        );
    }
    for (name, unit) in [
        ("movie-codec", &maps.xpp_movie_codec),
        ("image-converter", &maps.xpp_image_converter),
        ("picture-mapper", &maps.xpp_picture_mapper),
    ] {
        if let Some(unit) = unit {
            node(
                name.into(),
                json!({
                    "kind": name, "base": unit.base, "irq": unit.irq_route,
                    "samples_per_tick": unit.samples_per_tick,
                }),
            );
        }
    }
    if let Some(hdmi) = &maps.hdmi_tx {
        node("hdmi".into(), json!({ "kind": "hdmi", "base": hdmi.base }));
    }
    if let Some(power) = &maps.power_control {
        node(
            "power".into(),
            json!({ "kind": "power", "base": power.base }),
        );
    }
    if let (Some(usb), Some(cable)) = (&maps.xpp_usb, &reset.usb_cable) {
        let speed = match cable.speed.as_str() {
            "high" => 0,
            "super" => 4,
            other => return Err(format!("unsupported USB link speed {other}")),
        };
        node(
            "usb".into(),
            json!({ "kind": "usb", "config": {
                "base": usb.base, "irq": usb.irq_route, "command_ticks": usb.command_ticks,
                "transaction_ticks": usb.transaction_ticks, "speed": speed,
            }, "vbus": { "bank": cable.vbus_bank, "pin": cable.vbus_pin }}),
        );
    }
    if let (Some(dram), Some(refresh)) = (&maps.dram_controller, &reset.dram_refresh) {
        node(
            "dram".into(),
            json!({ "kind": "dram", "base": dram.base, "refresh_level": refresh.level }),
        );
    }
    if let Some(buses) = &maps.xpp_i2c {
        if let Some(part) = reset
            .i2c_parts
            .iter()
            .find(|part| part.bus as usize >= buses.irq_routes.len())
        {
            return Err(format!("I2C part {:#x} names an absent bus", part.address));
        }
        for (bus, &irq) in buses.irq_routes.iter().enumerate() {
            let touch_parts: Vec<_> = reset
                .i2c_parts
                .iter()
                .filter(|part| part.bus as usize == bus && part.touch_panel.is_some())
                .collect();
            if touch_parts.len() > 1 {
                return Err(format!("I2C bus {bus} has multiple touch-panel models"));
            }
            let parts: Vec<Value> = reset
                .i2c_parts
                .iter()
                .filter(|part| part.bus as usize == bus && part.touch_panel.is_none())
                .map(|part| {
                    json!({
                        "address": part.address, "select_mask": part.select_mask,
                        "width": part.width, "little_endian": part.little_endian,
                        "registers": part.registers.iter()
                            .map(|(r, v)| (r.to_string(), json!(v)))
                            .collect::<serde_json::Map<_, _>>(),
                    })
                })
                .collect();
            let options = json!({
                "base": buses.base + bus as u64 * buses.stride, "irq": irq,
                "fifo_depth": buses.fifo_depth, "clock_hz": buses.clock_hz, "tick_hz": buses.tick_hz,
            });
            if let Some(part) = touch_parts.first() {
                let touch = part
                    .touch_panel
                    .as_ref()
                    .ok_or("touch model options are absent")?;
                node(
                    format!("i2c{bus}"),
                    json!({ "kind": "xt20-touch-i2c", "options": options, "parts": parts,
                        "touch": {
                            "address": part.address,
                            "report_register": touch.report_register,
                            "input_ready_irq": touch.input_ready_irq,
                            "ticks_per_second": buses.tick_hz,
                        }
                    }),
                );
            } else {
                node(
                    format!("i2c{bus}"),
                    json!({ "kind": "i2c", "options": options, "parts": parts }),
                );
            }
        }
    } else if !reset.i2c_parts.is_empty() {
        return Err("I2C parts require the I2C buses".into());
    }
    // Display timing banks, when declared, own their pages inside any display
    // output window.
    let timing_banks = maps
        .display_frames
        .as_ref()
        .and_then(|f| f.timing.as_ref())
        .map(|t| t.bases);
    for (n, output) in maps.display_outputs.iter().flatten().enumerate() {
        let status = |rows: &[fujimod_catalog::profiles::DisplayStatusBits]| {
            rows.iter()
                .map(|b| json!([b.offset, b.mask]))
                .collect::<Vec<_>>()
        };
        node(format!("display{n}"), {
            let mut model = json!({
                "kind": "display-output", "base": output.base, "size": output.size,
                "set_bits": status(&output.set_bits), "clear_bits": status(&output.clear_bits),
                "scanout": output.scanout.as_ref().map(|s| json!([s.output, s.period_ticks])),
            });
            let holes = timing_banks
                .into_iter()
                .flatten()
                .filter(|bank| (output.base..output.base + output.size).contains(bank))
                .collect::<Vec<_>>();
            if !holes.is_empty() {
                model["holes"] = json!(holes);
            }
            if let Some(ticks) = output.handshake_ticks {
                model["handshake_ticks"] = json!(ticks);
            }
            model
        });
    }
    if let Some(frames) = &maps.display_frames {
        node(
            "display-frames".into(),
            json!({
                "kind": "display-frames", "irqs": frames.irq_routes, "period_ticks": frames.period_ticks,
                "timing": frames.timing.as_ref().map(|t| json!([t.bases, t.stop_ticks])),
            }),
        );
    }
    if inputs.sensor_image.is_some() && reset.sensor_frame.is_none() {
        return Err("a sensor host image requires a declared sensor frame".into());
    }
    if let Some(image) = inputs.sensor_image {
        let size = u64::from(image.width) * u64::from(image.height) * 3;
        if size == 0 || image.rgb.len() as u64 != size {
            return Err("sensor host image size differs from its rows".into());
        }
    }
    if let Some(control) = &maps.imaging_control {
        if reset.sensor_frame.is_some() && control.readout.is_none() {
            return Err("a sensor frame requires the sensor read-out unit".into());
        }
        // A read-out that starts on a frame takes the frame sync's period.
        let readout_frames = match (&control.readout, &maps.frame_sync) {
            (Some(r), Some(sync)) if r.starts_on_frame => Some(frame_period(sync.period_ticks)),
            (Some(r), None) if r.starts_on_frame => {
                return Err("a read-out that starts on a frame requires the frame sync".into());
            }
            _ => None,
        };
        node(
            "imaging".into(),
            json!({
                "kind": "imaging-control", "base": control.base,
                "hole": maps.frame_sync.as_ref().map(|sync| sync.interrupts),
                "readout": control.readout.as_ref().map(|r| json!({
                    "offset": r.offset, "irq": r.irq_route, "ticks": r.ticks,
                    "frame_period": readout_frames,
                })),
                "cleaning": control.cleaning.as_ref().map(|c| json!({
                    "irq": c.irq_route, "ticks": c.ticks,
                })),
                "sensor_frame": reset.sensor_frame.as_ref().map(|frame| &frame.profile),
                "tile_phase": reset.sensor_frame.as_ref().map(|frame| frame.tile_phase),
                "sensor_image": inputs.sensor_image.map(|image| json!({
                    "width": image.width, "height": image.height,
                    "rgb": image.rgb.iter().map(|byte| format!("{byte:02x}")).collect::<String>(),
                })),
                "integration": reset
                    .zone_statistics
                    .as_ref()
                    .and_then(|scene| scene.exposure.as_ref())
                    .map(|e| json!([e.select, e.low, e.high])),
            }),
        );
    } else if reset.sensor_frame.is_some() {
        return Err("a sensor frame requires the imaging control page".into());
    }
    if let Some(sync) = &maps.frame_sync {
        node(
            "frame-sync".into(),
            json!({
                "kind": "frame-sync", "base": sync.base, "interrupts": sync.interrupts,
                "frame_lines": sync.sources.iter()
                    .map(|s| json!([s.status_bit / 8, s.irq_route])).collect::<Vec<_>>(),
                "period_ticks": frame_period(sync.period_ticks),
                "reads_set_after_clear": sync.reads_set_after_clear,
            }),
        );
    }
    for (sd, slot) in sd_hosts {
        let card = &slot.card;
        if card.format.filesystem != "fat32" {
            return Err("the SD card input must be a FAT32 card".into());
        }
        let name = sd_channel_node(sd.reset_channel);
        node(
            name,
            json!({
                "kind": "sd",
                "options": {
                    "base": sd.base, "register_offset": sd.register_offset, "update_offset": sd.update_offset,
                    "transfer_ticks": sd.transfer_ticks, "clock_ticks": sd.clock_ticks,
                    "reset_ticks": sd.reset_ticks, "rca": card.rca, "ram_bytes": ram_bytes,
                    "high_speed": card.high_speed, "ram_banks": ram_banks,
                },
                "format": {
                    "sectors": card.sectors, "max_dirty_sectors": 1 << 21,
                    "partition_start": card.format.partition_start,
                    "sectors_per_cluster": card.format.sectors_per_cluster,
                    "label": card.format.label,
                },
                "files": {}, "irq": sd.irq_route, "reset_channel": sd.reset_channel,
                "card_absent": !slot.present,
            }),
        );
    }
    if let Some(decompressor) = &maps.decompressor {
        let irq = decompressor
            .irq_route
            .ok_or("the X-Processor Pro decompressor requires its interrupt route")?;
        node(
            "decompressor".into(),
            json!({ "kind": "decompressor", "base": decompressor.base, "irq": irq }),
        );
    }
    if let Some(dmp) = &maps.dmp {
        node(
            "renderer".into(),
            json!({ "kind": "renderer", "base": dmp.base, "irq": dmp.irq_route }),
        );
    }
    if let Some(lens) = &reset.lens {
        node(
            "lens".into(),
            json!({
                "kind": "lens", "port": lens.port, "page": hex_bytes(&lens.page, "lens page")?,
                "replies": lens.replies, "power": lens.power, "ready": lens.ready, "line": lens.line,
                "contacts": lens.contacts, "ready_ticks": lens.ready_ticks,
                "release_ticks": lens.release_ticks, "drive_ticks": lens.drive_ticks,
                "poll_ticks": lens.poll_ticks,
            }),
        );
    }
    if let Some(stabilizer) = &reset.stabilizer {
        stabilizer.validate()?;
        let replies = stabilizer
            .replies
            .iter()
            .map(|&(id, data)| {
                Ok::<_, String>((
                    u32::try_from(id).map_err(|error| error.to_string())?,
                    u16::try_from(data).map_err(|error| error.to_string())?,
                ))
            })
            .collect::<Result<Vec<_>, String>>()?;
        node(
            "stabilizer".into(),
            json!({
                "kind": "stabilizer", "port": stabilizer.port,
                "replies": replies, "power": stabilizer.power, "ready": stabilizer.ready,
                "line": stabilizer.line, "ready_ticks": stabilizer.ready_ticks,
                "release_ticks": stabilizer.release_ticks, "poll_ticks": stabilizer.poll_ticks,
            }),
        );
    }
    for (name, shutter) in [
        ("shutter", &reset.shutter),
        ("shutter-2", &reset.second_shutter_motor),
    ] {
        let Some(shutter) = shutter else { continue };
        node(
            name.into(),
            json!({
                "kind": "shutter", "mode": shutter.mode, "motor": shutter.motor,
                "sensors": shutter.sensors, "line": shutter.line, "positions": shutter.positions,
                "step_ticks": shutter.step_ticks, "poll_ticks": shutter.poll_ticks,
            }),
        );
    }
    if let Some(stepper) = &reset.stepper_driver {
        if maps.interval_timer.is_none() && stepper.motors.iter().any(|m| m.step_counter.is_some())
        {
            return Err("a step counter needs the interval timer".into());
        }
        let mut model = json!({
            "kind": "stepper", "port": stepper.port, "step_ticks": stepper.step_ticks,
            "motors": stepper.motors.iter().map(|m| {
                let mut motor = json!({
                    "command": m.command, "busy": m.busy, "sensor": m.sensor, "home": m.home,
                });
                if let Some(counter) = m.step_counter {
                    motor["step_counter"] = json!(counter);
                }
                motor
            }).collect::<Vec<_>>(),
        });
        let mut encoders = stepper
            .motors
            .iter()
            .enumerate()
            .filter_map(|(n, m)| m.encoder.as_ref().map(|e| (n, e)));
        if let Some((motor, encoder)) = encoders.next() {
            if encoders.next().is_some() {
                return Err("a stepper driver turns at most one encoder".into());
            }
            if maps.interval_timer.is_none() {
                return Err("a stepper encoder needs the interval timer".into());
            }
            model["encoder"] = json!({
                "motor": motor, "phases": encoder.phases, "steps_per_edge": encoder.steps_per_edge,
            });
        }
        if let Some(select) = stepper.select {
            model["select"] = json!(select);
            model["peer"] = serial_peer(reset, inputs.sub_cpu_registers, stepper.port)?;
        }
        node("stepper-driver".into(), model);
    }
    if let Some(pads) = &reset.pulse_pads {
        if maps.interval_timer.is_none() {
            return Err("timer pulse pads need the interval timer".into());
        }
        node(
            "pulse-pads".into(),
            json!({ "kind": "pulse-pads", "outputs": pads.outputs }),
        );
    }
    if let Some(keys) = &reset.key_lines {
        node(
            "key-lines".into(),
            json!({
                "kind": "key-lines", "lines": keys.lines, "poll_ticks": keys.poll_ticks,
            }),
        );
    }
    Ok(out)
}

/// Assemble the X-Processor Pro execution and device graphs of a resolved run.
/// DRAM regions of fixed size beside the body DRAM at 0, which DMA
/// engines such as the SD host reach.
fn ram_banks(regions: &[MemoryRegion]) -> Vec<(u64, u64)> {
    regions
        .iter()
        .filter_map(|region| match region.size {
            RegionSize::Bytes { bytes } if region.base != 0 && region.kind == MemoryKind::Dram => {
                Some((region.base, bytes))
            }
            _ => None,
        })
        .collect()
}

pub fn assemble(resolved: &ResolvedConfiguration, inputs: &Inputs<'_>) -> Result<Assembly, String> {
    let selection = &resolved.reference;
    let emulation = resolved.processor_emulation()?;
    if emulation.runtime_abi != "armv7a-unicorn-v1" || emulation.cpu_model != "Cortex-A7" {
        return Err(format!(
            "SoC profile of {} is not an ARMv7-A Cortex-A7 application profile",
            selection.soc.id
        ));
    }
    let reset = resolved
        .hardware_inputs()
        .cloned()
        .ok_or("X-Processor Pro assembly requires hardware inputs")?;
    let body = &selection.body;
    let profile = body_board(resolved)?;
    let maps = block_register_layouts(&selection.soc, &profile.block_overrides)?;
    let gic = gic_node(&selection.soc)?;
    // The body's execution clock overrides the processor's declared rate.
    let (numerator, denominator) = match (&reset.execution_clock, &emulation.instructions_per_tick)
    {
        (Some(clock), _) => clock.instructions_per_tick,
        (None, Some(rate)) => (rate.numerator, rate.denominator),
        (None, None) => {
            return Err(
                "neither the processor emulation nor the body declares an instruction rate".into(),
            );
        }
    };
    let dram_address_space_limit_bytes = resolved.dram_address_space_limit_bytes()?;
    let execution = graph::assemble_with_starts(
        selection,
        dram_address_space_limit_bytes,
        RunInstructionRate {
            numerator,
            denominator,
        },
        None,
        resolved.configuration.cpu_backend(),
        inputs.starts,
    )?;
    let cores = execution.processors.len();
    let mut cpus = Vec::with_capacity(cores);
    for core in 0..cores {
        let processor = selection.soc.processors.get(core).ok_or_else(|| {
            format!(
                "X-Processor Pro assembly starts core {core}; the SoC declares {} processors",
                selection.soc.processors.len()
            )
        })?;
        let Some(AProfileState::Armv7a {
            configuration_base,
            caches,
        }) = &processor.aprofile
        else {
            return Err(format!(
                "X-Processor Pro assembly requires ARMv7-A application hardware on processor {}",
                processor.id
            ));
        };
        cpus.push(json!({
            "mpidr": MPIDR_MULTIPROCESSOR | core as u64,
            "configuration_base": configuration_base,
            "cycles_per_tick": CYCLES_PER_TICK,
            "cache_sizes": [caches.l1_data_bytes, caches.l1_instruction_bytes, caches.l2_bytes],
        }));
    }
    let mut node_list = nodes(
        &maps,
        &reset,
        dram_address_space_limit_bytes,
        &ram_banks(&selection.soc.memory_regions),
        inputs,
    )?;
    declare_serial_status(&mut node_list, body, &selection.soc)?;
    // Command dials last: they take GPIO pads the bank node declares.
    node_list.extend(encoder_nodes(body, profile)?);
    let mut devices = json!({
        "kind": "xpp",
        "cpus": cpus,
        "gic": gic,
        "nodes": node_list,
    });
    if let Some(daylight) = picture_daylight(&reset, inputs)? {
        devices["picture_daylight"] = daylight;
    }
    Ok(Assembly {
        execution,
        devices,
        rate: (numerator, denominator),
        flash_asset: "flash",
        usb_vbus: reset
            .usb_cable
            .as_ref()
            .map(|cable| (cable.vbus_bank, cable.vbus_pin)),
    })
}

/// The assembled graphs of a bundled run configuration as JSON, for language
/// bindings: `execution` in the shape `factory::Graph` accepts, `devices`,
/// the flash asset name and the USB VBUS pin. `registers` holds each
/// application core's reset registers, in SoC processor order; every core is
/// released.
pub fn definition(
    configuration_id: &str,
    overlays: &[String],
    registers: Value,
    sub_cpu_registers: &[(u8, u8)],
    assets: &BTreeMap<String, Vec<u8>>,
    sensor_image: Option<&SensorImage>,
) -> Result<Value, String> {
    let resolved = ResolvedConfiguration::with_overlays(configuration_id, overlays)?;
    let registers: Vec<Vec<(Register, u64)>> =
        serde_json::from_value(registers).map_err(|error| error.to_string())?;
    let processors = &resolved.reference.soc.processors;
    if registers.len() != processors.len() {
        return Err(format!(
            "reset registers name {} cores; SoC {} has {}",
            registers.len(),
            resolved.reference.soc.id,
            processors.len()
        ));
    }
    let starts: Vec<ProcessorStart> = processors
        .iter()
        .zip(registers)
        .map(|(processor, registers)| ProcessorStart {
            processor_id: processor.id.clone(),
            released: true,
            parked_until_sgi: false,
            registers,
        })
        .collect();
    let assembly = assemble(
        &resolved,
        &Inputs {
            starts: &starts,
            sub_cpu_registers,
            assets,
            sensor_image,
        },
    )?;
    let (numerator, denominator) = assembly.rate;
    Ok(json!({
        "execution": graph::value(
            &resolved.reference,
            &assembly.execution,
            RunInstructionRate { numerator, denominator },
        ),
        "devices": assembly.devices,
        "flash_asset": assembly.flash_asset,
        "usb_vbus": assembly.usb_vbus,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fujimod_emulator::board::bus::Mode;
    use fujimod_emulator_xpp::board::{Spec, build, build_at_epoch};
    use std::path::Path;

    fn starts() -> Vec<ProcessorStart> {
        ["core0", "core1"]
            .map(|id| ProcessorStart {
                processor_id: id.into(),
                released: true,
                parked_until_sgi: false,
                registers: vec![(Register::Pc, 0), (Register::Pstate, 0xd3)],
            })
            .into()
    }

    fn assets() -> BTreeMap<String, Vec<u8>> {
        let name = "xt20-211-statistics-window";
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../configurations/emulator/assets")
            .join(format!("{name}.bin"));
        BTreeMap::from([(name.to_string(), std::fs::read(path).unwrap())])
    }

    fn xt20(assets: &BTreeMap<String, Vec<u8>>) -> Result<Assembly, String> {
        let resolved = ResolvedConfiguration::bundled("xt20-211")?;
        assemble(
            &resolved,
            &Inputs {
                starts: &starts(),
                sub_cpu_registers: &[],
                assets,
                sensor_image: None,
            },
        )
    }

    fn node<'a>(devices: &'a Value, name: &str) -> &'a Value {
        devices["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["name"] == name)
            .map(|node| &node["model"])
            .unwrap_or_else(|| panic!("no node {name}"))
    }

    #[test]
    fn sd_update_offset_rule_is_the_device_s() {
        for register_offset in [0x100, 0x200] {
            for update_offset in 0..=register_offset + 8 {
                assert_eq!(
                    valid_sd_update_offset(register_offset, update_offset),
                    fujimod_emulator_xpp::sd::valid_update_offset(register_offset, update_offset),
                    "register bank at {register_offset:#x}, update port at {update_offset:#x}"
                );
            }
        }
    }

    /// Band `n` of the synthetic X-Pro2 shutter speed dial (ADC 6), rising.
    fn xpro2_dial_band(n: usize) -> (u16, u16) {
        (30 + 45 * n as u16, 74 + 45 * n as u16)
    }

    /// Band `n` of the synthetic X-Pro2 sensitivity ring (ADC 5), falling.
    fn xpro2_ring_band(n: usize) -> (u16, u16) {
        (975 - 45 * n as u16, 1019 - 45 * n as u16)
    }

    /// The X-Pro2 panel compiled over a synthetic configuration block: 22
    /// contiguous bands of 45 levels on the shutter speed dial and the
    /// sensitivity ring; 40-level bands rising from level 30 in offset order
    /// on the ADC 3 buttons, below the rest level the body declares; and
    /// 48-level bands falling from the top of the range on the exposure
    /// compensation dial's twenty thirds of a stop, so the body's resting
    /// ADC 7 sample reads the seventh band, 0 EV, as it does in the stock
    /// configuration.
    fn xpro2_controls() -> fujimod_emulator_controls::Controls {
        use fujimod_catalog_controls::AdcInterval;
        use fujimod_catalog_wiring::WireKind;
        let resolved = ResolvedConfiguration::bundled("xpro2-511").unwrap();
        let located = fujimod_catalog_wiring::locate(&resolved.reference).unwrap();
        let mut calibration = vec![0u8; 0x3900];
        let mut put = |offset: usize, value: u16| {
            calibration[offset..offset + 2].copy_from_slice(&value.to_le_bytes())
        };
        for n in 0..22 {
            let (low, high) = xpro2_dial_band(n);
            put(0x36c2 + 4 * n, low);
            put(0x36c0 + 4 * n, high);
            let (low, high) = xpro2_ring_band(n);
            put(0x376a + 4 * n, low);
            put(0x3768 + 4 * n, high);
        }
        let mut ladders: BTreeMap<u8, BTreeSet<(u32, u32)>> = BTreeMap::new();
        for wire in located
            .controls
            .iter()
            .flat_map(|control| control.input.values().flatten())
        {
            if let WireKind::Adc {
                channel, intervals, ..
            } = &wire.kind
            {
                for interval in intervals {
                    if let AdcInterval::ConfigurationU16 { lower, upper, .. } = interval {
                        ladders
                            .entry(*channel)
                            .or_default()
                            .insert((*lower, *upper));
                    }
                }
            }
        }
        assert_eq!(
            ladders.keys().copied().collect::<Vec<_>>(),
            [3, 6, 7],
            "ladders read from the configuration"
        );
        for (n, (lower, upper)) in ladders[&3].iter().enumerate() {
            put(*lower as usize, 30 + 40 * n as u16);
            put(*upper as usize, 69 + 40 * n as u16);
        }
        for (n, (lower, upper)) in ladders[&7].iter().enumerate() {
            put(*lower as usize, 976 - 48 * n as u16);
            put(*upper as usize, 1023 - 48 * n as u16);
        }
        let registers = json!([
            [["Pc", 0x40000], ["Pstate", 0xd3]],
            [["Pc", 0x40000], ["Pstate", 0xd3]],
        ]);
        let definition = definition("xpro2-511", &[], registers, &[], &assets(), None).unwrap();
        fujimod_emulator_controls::compile(&located, &definition, Some(&calibration), 54_000_000)
            .unwrap()
    }

    /// With a configuration that gives every ladder its bands, the X-Pro2
    /// panel compiles in one piece and offers every control that has an
    /// electrical input. The ADC 3 ladder holds the focus stick's press
    /// while the stick's directions are GPIO contacts, so the buttons, the
    /// selector and the stick form one component of 2^15 raw combinations.
    /// The contact driver refuses a pose with more than 128 observations or
    /// an observation over 64 bytes. The sensitivity ring's poses check both
    /// ladders' 44 bands: one observation per band was 176 and kept the
    /// firmware's calibrated panel from connecting.
    #[test]
    fn xpro2_panel_poses_fit_the_contact_driver() {
        let controls = xpro2_controls();
        for actuator in &controls.confirmation.actuators {
            for pose in &actuator.states {
                let observations = pose.ready.iter().chain(&pose.expected);
                assert!(
                    pose.ready.len() + pose.expected.len() <= 128,
                    "{} {}",
                    actuator.id,
                    pose.position
                );
                assert!(
                    observations
                        .into_iter()
                        .all(|check| check.bytes.len() <= 64)
                );
            }
        }
    }

    #[test]
    fn xpro2_panel_offers_every_wired_control() {
        let controls = xpro2_controls();
        let offered: BTreeSet<&str> = controls
            .confirmation
            .catalog
            .iter()
            .filter(|input| input.supported)
            .map(|input| input.id.as_str())
            .collect();
        let expected = BTreeSet::from([
            "ae_lock_button",
            "af_lock_button",
            "bright_frame_simulation_button",
            "delete_button",
            "disp_back_button",
            "exposure_compensation_dial",
            "focus_mode_selector",
            "focus_stick.down",
            "focus_stick.left",
            "focus_stick.press",
            "focus_stick.right",
            "focus_stick.up",
            "front_command_dial",
            "menu_ok_button",
            "metering_button",
            "movie_record_button",
            "playback_button",
            "power_switch",
            "quick_menu_button",
            "rear_command_dial",
            "selector.down",
            "selector.left",
            "selector.right",
            "selector.up",
            "sensitivity_dial",
            "shutter_button",
            "shutter_speed_dial",
            "view_mode_button",
            "viewfinder_selector.toward-grip",
            "viewfinder_selector.toward-lens",
        ]);
        assert_eq!(offered, expected);
        // The command dials turn through their encoders. One firmware step
        // is a whole phase cycle; the same positive cycle posts the front
        // dial's decrease (CMD2_L) and the rear dial's increase (CMD_RIGHT).
        let rotary: BTreeMap<&str, (&str, i32)> = controls
            .confirmation
            .interfaces
            .iter()
            .filter_map(|interface| match interface {
                fujimod_emulator_session::contact_driver::Interface::Rotary {
                    id,
                    node,
                    edges_per_step,
                } => Some((id.as_str(), (node.as_str(), *edges_per_step))),
                _ => None,
            })
            .collect();
        assert_eq!(
            rotary,
            BTreeMap::from([
                ("front_command_dial", ("controls-encoder-front", -4)),
                ("rear_command_dial", ("controls-encoder-rear", 4)),
            ])
        );
        for dial in ["front_command_dial", "rear_command_dial"] {
            let input = controls
                .confirmation
                .catalog
                .iter()
                .find(|input| input.id == dial)
                .unwrap();
            assert_eq!(input.relative, Some(true), "{dial}");
        }
        let unwired: BTreeSet<&str> = controls
            .problems
            .iter()
            .map(|problem| problem.control.as_str())
            .collect();
        assert_eq!(
            unwired,
            BTreeSet::from([
                "battery_chamber_cover_latch",
                "battery_latch",
                "dial_lock_release",
                "diopter_adjustment_control",
                "lens_release_button",
            ])
        );
    }

    /// The sub-CPU reports the ON/OFF switch in bit 0 of its register 0x60,
    /// which the firmware reads as ON while clear. The switch drives that bit
    /// on the serial port's register-file peer, and only that bit.
    #[test]
    fn xpro2_power_switch_drives_the_sub_cpu_power_bit() {
        use fujimod_emulator_devices::parts::switch_panel::{Signal, SwitchPanel};
        let resolved = ResolvedConfiguration::bundled("xpro2-511").unwrap();
        let assembly = assemble(
            &resolved,
            &Inputs {
                starts: &starts(),
                sub_cpu_registers: &[],
                assets: &assets(),
                sensor_image: None,
            },
        )
        .unwrap();
        let peers: Vec<(&str, &Value)> = assembly.devices["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|node| node["model"]["peer"]["status"].is_array())
            .map(|node| (node["name"].as_str().unwrap(), &node["model"]))
            .collect();
        let [(name, model)] = peers.as_slice() else {
            panic!("{peers:?}");
        };
        assert_eq!(model["base"], 0xfff2a000_u64);
        assert_eq!(model["peer"]["status"], json!([0x60]));
        let controls = xpro2_controls();
        let status = |panel: &SwitchPanel| {
            panel
                .signals()
                .unwrap()
                .into_iter()
                .filter_map(|signal| match signal {
                    Signal::SerialStatus {
                        node,
                        route,
                        register,
                        mask,
                        value,
                    } => Some((node, route, register, mask, value)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let on = SwitchPanel::new(controls.wiring).unwrap();
        assert_eq!(status(&on), [(name.to_string(), 0, 0x60, 1, 0)]);
        let off = on.transition("power_switch", "OFF").unwrap();
        assert_eq!(status(&off), [(name.to_string(), 0, 0x60, 1, 1)]);
        let on = off.transition("power_switch", "ON").unwrap();
        assert_eq!(status(&on), [(name.to_string(), 0, 0x60, 1, 0)]);
    }

    /// The X-Pro2 reads its sensitivity dial as table 0xd91850 at the ring's
    /// ADC 5 band index minus the shutter speed dial's ADC 6 band index,
    /// modulo 22. Whatever the shutter speed dial's position, every
    /// sensitivity position compiles to levels the firmware reads as it.
    #[test]
    fn xpro2_sensitivity_dial_reads_against_the_shutter_speed_dial() {
        use fujimod_emulator_devices::parts::switch_panel::{Signal, SwitchPanel};
        const RING: [u8; 22] = [
            106, 127, 126, 125, 124, 123, 122, 121, 120, 119, 118, 117, 116, 115, 114, 113, 112,
            111, 110, 109, 108, 107,
        ];
        const DIAL: [u8; 22] = [
            88, 89, 90, 91, 92, 93, 94, 96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 105, 105, 88,
            88, 88,
        ];
        let band = |bands: fn(usize) -> (u16, u16), level: u16| {
            (0..22)
                .find(|&n| (bands(n).0..=bands(n).1).contains(&level))
                .unwrap_or_else(|| panic!("level {level} is in no band"))
        };
        let controls = xpro2_controls();
        for control in ["sensitivity_dial", "shutter_speed_dial"] {
            assert!(
                !controls
                    .problems
                    .iter()
                    .any(|problem| problem.control == control),
                "{control} is not offered"
            );
        }
        // Physical keys of the sensitivity positions, in controls.json order.
        let positions: Vec<(&str, u8)> = [
            "A", "200", "250", "320", "400", "500", "640", "800", "1000", "1250", "1600", "2000",
            "2500", "3200", "4000", "5000", "6400", "8000", "10000", "12800", "H", "L",
        ]
        .into_iter()
        .zip([
            106, 108, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123,
            124, 125, 126, 127, 107,
        ])
        .collect();
        let mut panel = SwitchPanel::new(controls.wiring).unwrap();
        for (dial, dial_key) in [("A", 88), ("4000", 90), ("60", 97), ("B", 105)] {
            panel = panel.transition("shutter_speed_dial", dial).unwrap();
            for (position, key) in &positions {
                let next = panel.transition("sensitivity_dial", position).unwrap();
                let mut levels = BTreeMap::new();
                for signal in next.signals().unwrap() {
                    if let Signal::Analog { channel, value, .. } = signal {
                        levels.insert(channel, value);
                    }
                }
                let dial_index = band(xpro2_dial_band, levels[&6]);
                let ring_index = band(xpro2_ring_band, levels[&5]);
                assert_eq!(DIAL[dial_index], dial_key, "dial {dial}, ISO {position}");
                assert_eq!(
                    RING[(ring_index + 22 - dial_index) % 22],
                    *key,
                    "dial {dial}, ISO {position}"
                );
                panel = next;
            }
        }
    }

    #[test]
    fn an_empty_xpro2_slot_two_opens_its_contacts_and_raises_its_card_detect_pin() {
        let assembled = |present: bool| {
            let mut resolved = ResolvedConfiguration::bundled("xpro2-511").unwrap();
            let reset = resolved
                .reference
                .body
                .hardware
                .as_mut()
                .and_then(|hardware| hardware.reset_inputs.as_mut())
                .unwrap();
            reset.sd_cards[1].present = present;
            assemble(
                &resolved,
                &Inputs {
                    starts: &starts(),
                    sub_cpu_registers: &[],
                    assets: &assets(),
                    sensor_image: None,
                },
            )
            .unwrap()
        };
        let full = assembled(true);
        assert_eq!(
            node(&full.devices, "gpio")["options"]["input_levels"][10],
            0x280
        );
        assert_eq!(node(&full.devices, "sd1")["card_absent"], false);
        let empty = assembled(false);
        assert_eq!(
            node(&empty.devices, "gpio")["options"]["input_levels"][10],
            0x380
        );
        assert_eq!(node(&empty.devices, "sd")["card_absent"], false);
        assert_eq!(node(&empty.devices, "sd1")["card_absent"], true);
        let spec: Spec = serde_json::from_value(empty.devices).unwrap();
        let flash = BTreeMap::from([(empty.flash_asset.to_string(), vec![0xff; 0x1000])]);
        let built = build(
            empty.execution,
            spec,
            &flash,
            Mode::Strict,
            fujimod_catalog_configuration::RunEngine::Unicorn,
        )
        .unwrap();
        assert!(built.contacts["sd"].present());
        assert!(!built.contacts["sd1"].present());
    }

    #[test]
    fn xpro2_slot_two_files_reach_the_second_sd_host() {
        let resolved = ResolvedConfiguration::bundled("xpro2-511").unwrap();
        let slots = &resolved.hardware_inputs().unwrap().sd_cards;
        assert_eq!(sd_node(&slots[0]), "sd");
        assert_eq!(sd_node(&slots[1]), "sd1");
        let assembly = assemble(
            &resolved,
            &Inputs {
                starts: &starts(),
                sub_cpu_registers: &[],
                assets: &assets(),
                sensor_image: None,
            },
        )
        .unwrap();
        let spec: Spec = serde_json::from_value(assembly.devices).unwrap();
        let flash = BTreeMap::from([(assembly.flash_asset.to_string(), vec![0xff; 0x1000])]);
        let mut session = build(
            assembly.execution,
            spec,
            &flash,
            Mode::Strict,
            fujimod_catalog_configuration::RunEngine::Unicorn,
        )
        .unwrap()
        .into_session(json!({}))
        .unwrap();
        let file = (
            "DCIM/100_FUJI/DSCF0001.JPG".to_string(),
            b"slot two".to_vec(),
        );
        session
            .install_card_files(&sd_node(&slots[1]), None, std::slice::from_ref(&file))
            .unwrap();
        assert_eq!(session.card_read("sd1", &file.0, None, 64).unwrap(), file.1);
        assert!(session.card_read("sd", &file.0, None, 64).is_err());
    }

    #[test]
    fn card_detect_pins_follow_presence_once_each() {
        let detect = |port, pin, present_level| SdCardDetect {
            basis: String::new(),
            port,
            pin,
            present_level,
        };
        let low = detect(1, 4, false);
        let high = detect(1, 8, true);
        assert_eq!(
            card_detect_levels(&[0, 0x0110], [(&low, false), (&high, false)]).unwrap(),
            [0, 0x0010]
        );
        assert_eq!(
            card_detect_levels(&[0, 0], [(&low, true), (&high, true)]).unwrap(),
            [0, 0x0100]
        );
        assert_eq!(
            card_detect_levels(&[0, 0], [(&low, true), (&low, false)]).unwrap_err(),
            "SD card-detect pin 1-4 serves two slots"
        );
        for outside in [detect(2, 0, false), detect(1, 16, false)] {
            assert_eq!(
                card_detect_levels(&[0, 0], [(&outside, true)]).unwrap_err(),
                format!(
                    "SD card-detect pin {}-{} is outside the GPIO input words",
                    outside.port, outside.pin
                )
            );
        }
    }

    #[test]
    fn xpro2_declares_independent_sd_hosts() {
        let resolved = ResolvedConfiguration::bundled("xpro2-511").unwrap();
        let assembly = assemble(
            &resolved,
            &Inputs {
                starts: &starts(),
                sub_cpu_registers: &[],
                assets: &assets(),
                sensor_image: None,
            },
        )
        .unwrap();
        for (name, base, offset, update, irq, reset) in [
            ("sd", 0xfff92000_u64, 0x200, 0x10, 83, 0),
            ("sd1", 0xfff93000, 0x100, 0xb0, 84, 1),
        ] {
            let sd = node(&assembly.devices, name);
            assert_eq!(sd["options"]["base"], base);
            assert_eq!(sd["options"]["register_offset"], offset);
            assert_eq!(sd["options"]["update_offset"], update);
            assert_eq!(sd["irq"], irq);
            assert_eq!(sd["reset_channel"], reset);
        }
        let spec: Spec = serde_json::from_value(assembly.devices).unwrap();
        let flash = BTreeMap::from([(assembly.flash_asset.to_string(), vec![0xff; 0x1000])]);
        let built = build(
            assembly.execution,
            spec,
            &flash,
            Mode::Strict,
            fujimod_catalog_configuration::RunEngine::Unicorn,
        )
        .unwrap();
        assert_ne!(built.nodes["sd"], built.nodes["sd1"]);
        assert!(built.contacts["sd"].present() && built.contacts["sd1"].present());
        built.contacts["sd1"].set(false, false);
        assert!(built.contacts["sd"].present());
        assert!(!built.contacts["sd1"].present());
    }

    #[test]
    fn xpro2_board_builds_for_a_power_cycle_epoch() {
        // A cold epoch starts late on the timeline; every device clock must
        // begin there, not at tick 0.
        let resolved = ResolvedConfiguration::bundled("xpro2-511").unwrap();
        let assembly = assemble(
            &resolved,
            &Inputs {
                starts: &starts(),
                sub_cpu_registers: &[],
                assets: &assets(),
                sensor_image: None,
            },
        )
        .unwrap();
        let spec: Spec = serde_json::from_value(assembly.devices).unwrap();
        let flash = BTreeMap::from([(assembly.flash_asset.to_string(), vec![0xff; 0x1000])]);
        let tick = 918_000_123;
        let built = build_at_epoch(
            assembly.execution,
            spec,
            &flash,
            Mode::Strict,
            fujimod_catalog_configuration::RunEngine::Unicorn,
            Some((tick, vec![0, 0])),
        )
        .unwrap();
        assert_eq!(built.board.now(), tick);
    }

    #[test]
    fn xpro2_power_supply_names_assembled_nodes() {
        use fujimod_catalog::reference::DurableMedium;
        let resolved = ResolvedConfiguration::bundled("xpro2-511").unwrap();
        let body = &resolved.reference.body;
        let supply = body.power_supply.as_ref().unwrap();
        let switch = supply.switch.as_ref().unwrap();
        assert_eq!(
            (switch.control.as_str(), switch.on.as_str()),
            ("power_switch", "ON")
        );
        let assembly = assemble(
            &resolved,
            &Inputs {
                starts: &starts(),
                sub_cpu_registers: &[],
                assets: &assets(),
                sensor_image: None,
            },
        )
        .unwrap();
        assert_eq!(node(&assembly.devices, &supply.resource)["kind"], "power");
        for medium in &body.durable_media {
            let (resource, kind) = match medium {
                DurableMedium::Card { resource } => (resource, "sd"),
                DurableMedium::Flash { resource } => (resource, "flash"),
                other => panic!("{other:?}"),
            };
            assert_eq!(node(&assembly.devices, resource)["kind"], kind);
        }
    }

    #[test]
    fn xpp_sd_hosts_require_a_unique_matching_input() {
        let resolved = ResolvedConfiguration::bundled("xpro2-511").unwrap();
        let maps = block_register_layouts(
            &resolved.reference.soc,
            &body_board(&resolved).unwrap().block_overrides,
        )
        .unwrap();
        let mut hosts = maps.xpp_sd_hosts;
        let mut slots = resolved.hardware_inputs().unwrap().sd_cards.clone();
        assert_eq!(selected_sd_hosts(&hosts, &slots).unwrap().len(), 2);
        let primary = slots.remove(0);
        assert!(
            selected_sd_hosts(&hosts, &slots)
                .unwrap_err()
                .contains("Missing")
        );
        slots.push(primary);
        let mut slot = slots[0].clone();
        slots.push(slot.clone());
        assert!(
            selected_sd_hosts(&hosts, &slots)
                .unwrap_err()
                .contains("Duplicate SD card")
        );
        slots.pop();
        slot.host_base += 0x10000;
        slots.push(slot);
        assert!(
            selected_sd_hosts(&hosts, &slots)
                .unwrap_err()
                .contains("undeclared host")
        );
        slots.pop();
        hosts.push(hosts[0].clone());
        assert!(
            selected_sd_hosts(&hosts, &slots)
                .unwrap_err()
                .contains("Duplicate X-Processor Pro SD host")
        );
    }

    #[test]
    fn only_xpro2_declares_the_input_capture_reset_input() {
        for (configuration, expected) in [
            ("xpro2-511", Some((0xfff2_f000u64, 2u8, 90u64))),
            ("xt20-211", None),
            ("xt2-441", None),
            ("gfx50r-311", None),
        ] {
            let resolved = ResolvedConfiguration::bundled(configuration).unwrap();
            let capture = resolved
                .hardware_inputs()
                .unwrap()
                .capture
                .as_ref()
                .map(|capture| (capture.base, capture.channel, capture.irq));
            assert_eq!(capture, expected, "{configuration}");
        }
        let resolved = ResolvedConfiguration::bundled("xpro2-511").unwrap();
        let assembly = assemble(
            &resolved,
            &Inputs {
                starts: &starts(),
                sub_cpu_registers: &[],
                assets: &assets(),
                sensor_image: None,
            },
        )
        .unwrap();
        assert_eq!(
            node(&assembly.devices, "flash")["capture"],
            json!({"base": 0xfff2_f000_u64, "channel": 2, "irq": 90, "completion_ticks": 9_000})
        );
    }

    #[test]
    fn the_declared_capture_endpoint_takes_the_x_pro2_bank_page() {
        let resolved = ResolvedConfiguration::bundled("xpro2-511").unwrap();
        let devices = assemble(
            &resolved,
            &Inputs {
                starts: &starts(),
                sub_cpu_registers: &[],
                assets: &assets(),
                sensor_image: None,
            },
        )
        .unwrap()
        .devices;
        // The PL330's channel-2 endpoint models the page, so the idle bank at
        // the same base is not mapped beside it.
        assert!(
            devices["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .all(|node| node["model"]["kind"] != "input-capture"),
            "the idle bank overlaps the declared endpoint"
        );
        assert_eq!(
            node(&devices, "flash")["capture"],
            json!({"base": 0xfff2_f000_u64, "channel": 2, "irq": 90, "completion_ticks": 9_000})
        );
    }

    #[test]
    fn xpp_input_capture_refuses_invalid_windows_and_dma_wiring() {
        let resolved = ResolvedConfiguration::bundled("xpro2-511").unwrap();
        let validate = |base, size, channel_count, dma| {
            let mut soc = resolved.reference.soc.clone();
            let window = soc
                .blocks
                .iter_mut()
                .find(|block| block.id == "capture0")
                .unwrap();
            window.base = base;
            window.size = size;
            let mut transmit_requests = Vec::new();
            if dma {
                transmit_requests.push(fujimod_catalog::soc::CaptureTransmit {
                    channel: 2,
                    request: 32,
                });
            }
            let overrides = vec![BlockOverride {
                block_id: "capture0".to_string(),
                device: BlockDevice::InputCapture {
                    channels: channel_count,
                    transmit_requests,
                    panel: None,
                    basis: "test".to_string(),
                },
            }];
            block_register_layouts(&soc, &overrides)
        };
        for (base, size, channels, dma) in [
            (0xfff2f000, 0x1000, 0, false),
            (0xfff2f000, 0x1000, 6, false),
            (0xfff2f004, 0x1000, 5, false),
            (0xfff2f000, 0x0100, 5, false),
            (0xfff2f000, 0x1000, 5, true),
        ] {
            assert!(
                validate(base, size, channels, dma)
                    .unwrap_err()
                    .contains("input-capture bank")
            );
        }
    }

    #[test]
    fn picture_units_are_shared_and_h264_front_ends_follow_the_board() {
        for (configuration, encoder) in [
            ("gfx50r-311", false),
            ("x100f-212", true),
            ("xh1-215", false),
            ("xpro2-511", false),
            ("xt2-441", false),
            ("xt20-211", true),
        ] {
            let resolved = ResolvedConfiguration::bundled(configuration).unwrap();
            let maps = block_register_layouts(
                &resolved.reference.soc,
                &body_board(&resolved).unwrap().block_overrides,
            )
            .unwrap();
            assert_eq!(
                maps.h264_encoder.is_some(),
                encoder,
                "{configuration} H.264 encoder"
            );
            assert_eq!(
                maps.register_blocks
                    .iter()
                    .any(|block| block.base == 0xfff5_b000),
                encoder,
                "{configuration} H.264 idle block"
            );
            for (unit, base, irq) in [
                (maps.xpp_movie_codec, 0xfffc_c000, 137),
                (maps.xpp_picture_mapper, 0xfffd_4000, 142),
                (maps.xpp_image_converter, 0xfffd_5000, 143),
            ] {
                let unit =
                    unit.unwrap_or_else(|| panic!("{configuration} has no unit at {base:#x}"));
                assert_eq!((unit.base, unit.irq_route), (base, irq), "{configuration}");
            }
            let recording: Vec<_> = maps
                .register_blocks
                .iter()
                .filter(|block| block.frames.as_ref().is_some_and(|f| f.recording_output))
                .map(|block| block.base)
                .collect();
            assert_eq!(recording, [0xfff5_5000], "{configuration}");
        }
    }

    #[test]
    fn only_the_two_declared_register_jobs_override_completion() {
        let assets = assets();
        for configuration in ["x100f-212", "xt20-211"] {
            let resolved = ResolvedConfiguration::bundled(configuration).unwrap();
            let assembly = assemble(
                &resolved,
                &Inputs {
                    starts: &starts(),
                    sub_cpu_registers: &[],
                    assets: &assets,
                    sensor_image: None,
                },
            )
            .unwrap();
            let overrides: BTreeMap<_, _> = assembly.devices["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|node| {
                    let block = &node["model"];
                    let completion = block["job"]["completion"].as_str()?;
                    Some((block["base"].as_u64().unwrap(), completion))
                })
                .collect();
            assert_eq!(
                overrides,
                BTreeMap::from([
                    (0xfff7_0000, "clear_start_on_status"),
                    (0xfffe_0000, "hold_irq_until_reset"),
                ]),
                "{configuration}"
            );
        }
    }

    #[test]
    fn gfx50r_shutter_and_display_timing_support_movie_mode() {
        let resolved = ResolvedConfiguration::bundled("gfx50r-311").unwrap();
        let assembly = assemble(
            &resolved,
            &Inputs {
                starts: &starts(),
                sub_cpu_registers: &[],
                assets: &BTreeMap::new(),
                sensor_image: None,
            },
        )
        .unwrap();
        let a = node(&assembly.devices, "shutter");
        let b = node(&assembly.devices, "shutter-2");
        assert_eq!(a["motor"], json!([0, 1]));
        assert_eq!(a["sensors"], json!([[0, 3], [10, 2]]));
        assert_eq!(a["line"], 3);
        assert_eq!(b["motor"], json!([2, 3]));
        assert_eq!(b["sensors"], json!([[0, 6]]));
        assert_eq!(b["line"], 6);
        let resizer = assembly.devices["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|node| &node["model"])
            .find(|model| model["base"] == 0xfffc_3000u64)
            .unwrap();
        assert_eq!(resizer["work"]["law"], "resize");
        assert_eq!(
            resizer["work"]["profile"],
            "xpp-declared-xtrans-nearest-srgb-jfif-422-v1"
        );
        // The audio meter runs on a display interrupt. Its callback must
        // leave time for the movie task to refill the audio ring.
        let frames = node(&assembly.devices, "display-frames");
        assert_eq!(frames["period_ticks"], 800_000);
        // Sensor output runs at the default 29.97 fps movie cadence.
        for name in ["frame-sync", "statistics"] {
            assert_eq!(node(&assembly.devices, name)["period_ticks"], 1_601_600);
        }
        let outputs = assembly.devices["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| &n["model"])
            .filter(|m| m["kind"] == "register-block" && !m["frames"].is_null())
            .collect::<Vec<_>>();
        assert_eq!(outputs.len(), 2);
        assert!(
            resolved
                .hardware_inputs()
                .unwrap()
                .still_development
                .is_none()
        );
        for output in outputs {
            assert_eq!(output["frames"]["period_ticks"], 1_601_600);
            let film = &output["live_view_image"]["film"];
            assert_eq!(film["color"], 0xfff4_7000_u64);
            assert_eq!(film["white_balance_reference"], json!([552, 302, 566]));
            assert!(film.get("picture").is_none());
        }
        assert_eq!(
            node(&assembly.devices, "key-lines")["lines"],
            json!([[0, 0, 0], [1, 0, 1]])
        );
    }

    #[test]
    fn x_t20_graph_is_built_from_the_catalog_and_body_inputs() {
        let assets = assets();
        let assembly = xt20(&assets).unwrap();
        let devices = &assembly.devices;
        let names: Vec<_> = devices["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|node| node["name"].as_str().unwrap())
            .collect();
        // Construction order: the lines' owners precede the lens, shutter and keys.
        let position = |name| names.iter().position(|n| *n == name).unwrap();
        assert!(position("gpio") < position("resets"));
        assert!(position("resets") < position("sd"));
        assert!(position("sd") < position("lens"));
        assert_eq!(
            names[names.len() - 5..],
            [
                "lens",
                "shutter",
                "key-lines",
                "controls-encoder-front",
                "controls-encoder-rear"
            ]
        );
        assert_eq!(devices["cpus"].as_array().unwrap().len(), 2);
        assert_eq!(devices["cpus"][1]["mpidr"], 0x8000_0001_u64);
        assert_eq!(devices["cpus"][0]["configuration_base"], 0xffff_0000_u64);
        assert_eq!(node(devices, "h264-encoder")["base"], 0xfff5_c000_u64);
        assert!(
            devices["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|node| node["model"]["base"] == 0xfff5_b000_u64),
            "the body adds the 0xfff5b000 idle register block"
        );

        // Command dials: one encoder node per declared body connection, its pads
        // taken from the connection and its edge pacing from the body profile.
        assert!(position("gpio") < position("controls-encoder-front"));
        assert_eq!(
            node(devices, "controls-encoder-front")["options"],
            json!({
                "pins": [{"port": 1, "pin": 4}, {"port": 1, "pin": 5}],
                "phase_ticks": 240000,
                "rest_phase": 2,
            })
        );
        assert_eq!(
            node(devices, "controls-encoder-rear")["options"]["pins"],
            json!([{"port": 1, "pin": 2}, {"port": 1, "pin": 3}])
        );
        assert_eq!(
            node(devices, "controls-encoder-rear")["counter"],
            Value::Null
        );

        // The AF-S imaging block's job law, from the SoC profile.
        let blocks = devices["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| &n["model"]);
        let job = blocks
            .clone()
            .find(|m| m["base"] == 0xfff7_f000_u64)
            .unwrap();
        assert_eq!(
            job["job"],
            json!({"start": [4, 1], "status": [0x44, 1], "stop": null, "irq": 128, "ticks": 880000})
        );
        // Still capture: development engines, the second DRAM controller's
        // commands, the read-out unit, the JPEG codecs and the second DRAM bank.
        let engine = |base: u64| blocks.clone().find(|m| m["base"] == base).unwrap();
        // Sound goes out at the audio port's sample rate.
        assert_eq!(
            node(devices, "i2s")["base"],
            0xfff1_b000_u64,
            "the audio port"
        );
        // Movie preview, recording and playback.
        assert_eq!(
            *engine(0xfffd_4000),
            json!({"kind": "picture-mapper", "base": 0xfffd_4000_u64, "irq": 142, "samples_per_tick": 16})
        );
        assert_eq!(
            *engine(0xfffc_c000),
            json!({"kind": "movie-codec", "base": 0xfffc_c000_u64, "irq": 137, "samples_per_tick": 8})
        );
        assert_eq!(
            *engine(0xfffd_5000),
            json!({"kind": "image-converter", "base": 0xfffd_5000_u64, "irq": 143, "samples_per_tick": 16})
        );
        assert_eq!(
            engine(0xfff9_8000)["job"],
            json!({"start": [4, 5], "status": null, "stop": [0, 1], "irq": 130, "ticks": 144000})
        );
        assert_eq!(engine(0xfff7_e000)["fixed"], json!([[0x1c, 0x0100_0100]]));
        assert_eq!(
            engine(0xfff0_f000)["commands"][0],
            json!({"word": 0xb8, "value": 0x6a02_0202, "status": 0xbc, "mask": 0x3f, "state": 0x27})
        );
        assert_eq!(
            node(devices, "imaging")["readout"],
            json!({"offset": 0xc0, "irq": 98, "ticks": 2_605_440, "frame_period": 880_000})
        );
        assert_eq!(
            node(devices, "imaging")["cleaning"],
            json!({"irq": 104, "ticks": 115_200_000})
        );
        assert_eq!(node(devices, "jpeg-encoder")["kind"], "jpeg");
        assert_eq!(node(devices, "jpeg-decoder")["irq"], 135);
        assert_eq!(
            node(devices, "sd")["options"]["ram_banks"],
            json!([[0x8000_0000_u64, 0x4000_0000_u64]])
        );
        // The imaging frame period replaces each imaging law's period; display frames keep theirs.
        assert_eq!(node(devices, "frame-sync")["period_ticks"], 880000);
        assert_eq!(node(devices, "statistics")["period_ticks"], 880000);
        assert_eq!(node(devices, "display-frames")["period_ticks"], 800000);
        let unit = blocks
            .clone()
            .find(|m| m["base"] == 0xfff5_6000_u64)
            .unwrap();
        assert_eq!(unit["frames"]["period_ticks"], 880000);
        assert_eq!(unit["live_view_image"]["lines"], 480);
        let movie = blocks
            .clone()
            .find(|m| m["base"] == 0xfff5_5000_u64)
            .unwrap();
        assert_eq!(movie["live_view_image"], unit["live_view_image"]);
        assert_eq!(movie["frames"]["irq"], 107);
        // Measured statistics scene and the window buffer from its asset.
        let statistics = node(devices, "statistics");
        assert_eq!(statistics["scene"], json!([144736, 383321, 33695]));
        assert_eq!(statistics["buffers"][0][0], 0x1d0);
        assert_eq!(statistics["buffers"][0][1].as_array().unwrap().len(), 80);
        // The declared light sums of that buffer reach the node.
        assert_eq!(statistics["buffer_light_words"][0][0], 0x1d0);
        assert_eq!(
            statistics["buffer_light_words"][0][1],
            json!([
                0, 2, 4, 8, 10, 12, 16, 18, 20, 24, 26, 28, 32, 34, 36, 40, 42, 44, 48, 50, 52, 56,
                58, 60, 64, 66, 68
            ])
        );
        // Serial peers: the lens port has its own node; sub-CPU, gauge frames, idle channel 3.
        assert!(!names.contains(&"serial0"));
        assert_eq!(node(devices, "serial2")["peer"]["kind"], "registers");
        assert_eq!(node(devices, "serial3")["peer"], json!({"kind": "idle"}));
        assert_eq!(node(devices, "serial4")["peer"]["kind"], "frames");
        assert_eq!(node(devices, "serial1")["peer"], json!({"kind": "none"}));
        // The fuel gauge at 0x36 on I2C bus 1.
        let gauge = node(devices, "i2c1")["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["address"] == 0x36)
            .unwrap();
        assert_eq!(gauge["registers"]["4"], 0x5440);
        assert_eq!(
            node(devices, "key-lines")["lines"],
            json!([[0, 0, 0], [1, 0, 1]])
        );
        assert!(assembly.usb_vbus.is_some());
        assert_eq!(
            node(&assembly.devices, "usb")["vbus"],
            json!({"bank": assembly.usb_vbus.unwrap().0, "pin": assembly.usb_vbus.unwrap().1})
        );

        // CPU side from the catalog: DRAM, its read-only alias and the peripheral window.
        let execution = &assembly.execution;
        assert_eq!(execution.processors.len(), 2);
        assert!(
            execution
                .mappings
                .iter()
                .any(|m| m.address == 0x4000_0000 && m.permissions == 1)
        );
        assert!(
            execution
                .peripherals
                .iter()
                .all(|p| p.address == 0xf000_0000 && p.size == 0x1000_0000)
        );
    }

    #[test]
    fn x_t20_graph_builds_a_strict_board() {
        let assets = assets();
        let assembly = xt20(&assets).unwrap();
        let spec: Spec = serde_json::from_value(assembly.devices).unwrap();
        let flash = BTreeMap::from([(assembly.flash_asset.to_string(), vec![0xff; 0x1000])]);
        let built = build(
            assembly.execution,
            spec,
            &flash,
            Mode::Strict,
            fujimod_catalog_configuration::RunEngine::Unicorn,
        )
        .unwrap();
        for name in [
            "gpio",
            "resets",
            "flash",
            "statistics",
            "key-lines",
            "lens",
            "shutter",
            "usb",
            "sd",
        ] {
            assert!(built.nodes.contains_key(name), "missing node {name}");
        }
        assert!(!built.contacts.contains_key("sd1"));
    }

    #[cfg(feature = "xp5-startup")]
    #[test]
    fn xpp_application_drives_the_adc_ladder() {
        use crate::application::Board;

        let assembly = xt20(&assets()).unwrap();
        let definition = assembly.devices;
        let spec: Spec = serde_json::from_value(definition.clone()).unwrap();
        let flash = BTreeMap::from([(assembly.flash_asset.to_string(), vec![0xff; 0x1000])]);
        let session = build(
            assembly.execution,
            spec,
            &flash,
            Mode::Strict,
            fujimod_catalog_configuration::RunEngine::Unicorn,
        )
        .unwrap()
        .into_session(definition)
        .unwrap();
        let before = session.adc_samples("adc").unwrap();
        let mut board = Board::Shared(Box::new(session));
        board.adc_input(3, 389).unwrap();
        assert!(board.adc_input(3, 1024).is_err());
        assert!(board.adc_input(12, 0).is_err());
        let Board::Shared(session) = board;
        let mut expected = before;
        expected[3] = 389;
        assert_eq!(session.adc_samples("adc").unwrap(), expected);
    }

    #[test]
    fn a_live_view_film_defaults_to_the_still_color_unit() {
        let resolved = ResolvedConfiguration::bundled("xt20-211").unwrap();
        let maps = block_register_layouts(
            &resolved.reference.soc,
            &body_board(&resolved).unwrap().block_overrides,
        )
        .unwrap();
        let selection = &resolved.reference;
        let banks = ram_banks(&selection.soc.memory_regions);
        let reset = resolved.hardware_inputs().unwrap().clone();
        let unit = reset.live_view_image.as_ref().unwrap().unit;
        let (starts, assets) = (starts(), assets());
        let built = |reset: &HardwareReset| {
            let inputs = Inputs {
                starts: &starts,
                sub_cpu_registers: &[],
                assets: &assets,
                sensor_image: None,
            };
            nodes(
                &maps,
                reset,
                selection.body.dram_bytes.unwrap(),
                &banks,
                &inputs,
            )
        };
        let find = |nodes: &[Value]| {
            nodes
                .iter()
                .map(|node| node["model"].clone())
                .find(|model| model["base"] == unit)
                .unwrap()
        };
        // The X-T20 declares its wall as film light developed with the color unit.
        let film = reset
            .live_view_image
            .as_ref()
            .unwrap()
            .film
            .clone()
            .unwrap();
        assert_eq!(film.linear_rgb, [1015, 764, 577]);
        assert!(serde_json::to_value(&film).unwrap().get("color").is_none());
        let block = find(&built(&reset).unwrap());
        assert_eq!(
            block["live_view_image"]["film"],
            json!({"linear_rgb": [1015, 764, 577], "white_balance_reference": [1138, 604, 1096]})
        );
        let mut without = reset.clone();
        without.still_development = None;
        assert_eq!(
            built(&without).unwrap_err(),
            "a live-view film needs a color unit"
        );
        let mut conflict = reset.clone();
        conflict
            .live_view_image
            .as_mut()
            .unwrap()
            .film
            .as_mut()
            .unwrap()
            .color = Some(0xfffa_c000);
        assert_eq!(
            built(&conflict).unwrap_err(),
            "the live-view film must use the shared color register block"
        );
        let mut scene = reset.clone();
        scene.live_view_image.as_mut().unwrap().scene =
            Some("declared-rgb-bars-ramp-moving-square-bt601-limited-v1".into());
        assert_eq!(
            built(&scene).err().unwrap(),
            "a live-view film has no scene or host image"
        );
    }

    #[test]
    fn asset_words_and_host_image_dimensions_are_checked_directly() {
        use fujimod_catalog_run_inputs::hardware_inputs::LiveViewHostImage;
        let mut assets = BTreeMap::from([("input".into(), vec![0x78, 0x56, 0x34, 0x12])]);
        assert_eq!(buffer_words(&assets, "input").unwrap(), [0x1234_5678]);
        let mut image = LiveViewHostImage {
            asset: "input".into(),
            basis: "test".into(),
            width: 1,
            height: 1,
            sha256: "unused cache key".into(),
        };
        assert!(host_image(&assets, &image).unwrap_err().contains("size"));
        assets.get_mut("input").unwrap().pop();
        assert_eq!(host_image(&assets, &image).unwrap(), "785634");
        for (width, height) in [(0, 1), (1, 0), (u32::MAX, u32::MAX)] {
            image.width = width;
            image.height = height;
            assert!(
                host_image(&assets, &image)
                    .unwrap_err()
                    .contains("dimensions")
            );
        }
        assets.clear();
        assert!(
            host_image(&assets, &image)
                .unwrap_err()
                .contains("not supplied")
        );
    }

    #[test]
    fn a_live_view_host_image_is_checked_and_passed_to_its_unit() {
        use fujimod_catalog_run_inputs::hardware_inputs::LiveViewHostImage;
        let resolved = ResolvedConfiguration::bundled("xt20-211").unwrap();
        let maps = block_register_layouts(
            &resolved.reference.soc,
            &body_board(&resolved).unwrap().block_overrides,
        )
        .unwrap();
        let selection = &resolved.reference;
        let banks = ram_banks(&selection.soc.memory_regions);
        let mut reset = resolved.hardware_inputs().unwrap().clone();
        let image = reset.live_view_image.as_mut().unwrap();
        let unit = image.unit;
        image.film = None;
        image.host_image = Some(LiveViewHostImage {
            asset: "host".into(),
            basis: "test".into(),
            width: 2,
            height: 1,
            sha256: "0".repeat(64),
        });
        let starts = starts();
        let mut assets = assets();
        let pixels = vec![255, 0, 0, 0, 0, 255];
        assets.insert("host".into(), pixels.clone());
        let built = |reset: &HardwareReset, assets: &BTreeMap<String, Vec<u8>>| {
            let inputs = Inputs {
                starts: &starts,
                sub_cpu_registers: &[],
                assets,
                sensor_image: None,
            };
            nodes(
                &maps,
                reset,
                selection.body.dram_bytes.unwrap(),
                &banks,
                &inputs,
            )
        };
        assets.get_mut("host").unwrap().pop();
        assert_eq!(
            built(&reset, &assets).err().unwrap(),
            "live-view image asset host size differs"
        );
        assets.insert("host".into(), pixels);
        let nodes = built(&reset, &assets).unwrap();
        let block = nodes
            .iter()
            .map(|node| &node["model"])
            .find(|model| model["base"] == unit)
            .unwrap();
        assert_eq!(
            block["live_view_image"]["host_image"],
            json!({"width": 2, "height": 1, "rgb": "ff00000000ff"})
        );
    }

    #[test]
    fn a_caller_sensor_image_needs_a_declared_frame_and_matching_rows() {
        use fujimod_catalog_run_inputs::hardware_inputs::SensorFrame;
        let resolved = ResolvedConfiguration::bundled("xt20-211").unwrap();
        let maps = block_register_layouts(
            &resolved.reference.soc,
            &body_board(&resolved).unwrap().block_overrides,
        )
        .unwrap();
        let selection = &resolved.reference;
        let banks = ram_banks(&selection.soc.memory_regions);
        let starts = starts();
        let assets = assets();
        let built = |reset: &HardwareReset, image: &SensorImage| {
            let inputs = Inputs {
                starts: &starts,
                sub_cpu_registers: &[],
                assets: &assets,
                sensor_image: Some(image),
            };
            nodes(
                &maps,
                reset,
                resolved.dram_address_space_limit_bytes().unwrap(),
                &banks,
                &inputs,
            )
        };
        let mut reset = resolved.hardware_inputs().unwrap().clone();
        let image = SensorImage {
            width: 2,
            height: 1,
            rgb: vec![255, 0, 0, 0, 0, 255],
            light: SensorImageLight::Rendered,
        };
        reset.sensor_frame = None;
        assert_eq!(
            built(&reset, &image).err().unwrap(),
            "a sensor host image requires a declared sensor frame"
        );
        reset.sensor_frame = Some(SensorFrame {
            profile: fujimod_emulator_xpp::imaging::SENSOR_PROFILE.into(),
            basis: "test".into(),
            tile_phase: (2, 0),
        });
        let short = SensorImage {
            width: 2,
            height: 2,
            rgb: image.rgb.clone(),
            light: SensorImageLight::Rendered,
        };
        assert!(built(&reset, &short).is_err());
        let nodes = built(&reset, &image).unwrap();
        let imaging = nodes
            .iter()
            .find(|node| node["model"]["kind"] == "imaging-control")
            .unwrap();
        assert_eq!(
            imaging["model"]["sensor_image"],
            json!({"width": 2, "height": 1, "rgb": "ff00000000ff"})
        );
    }

    /// The graph nodes of one reset with an optional camera picture.
    fn picture_test(
        resolved: &ResolvedConfiguration,
        reset: &HardwareReset,
        picture: Option<&SensorImage>,
    ) -> Result<Vec<Value>, String> {
        let maps = block_register_layouts(
            &resolved.reference.soc,
            &body_board(resolved).unwrap().block_overrides,
        )
        .unwrap();
        let selection = &resolved.reference;
        let banks = ram_banks(&selection.soc.memory_regions);
        let (starts, assets) = (starts(), assets());
        nodes(
            &maps,
            reset,
            resolved.dram_address_space_limit_bytes().unwrap(),
            &banks,
            &Inputs {
                starts: &starts,
                sub_cpu_registers: &[],
                assets: &assets,
                sensor_image: picture,
            },
        )
    }

    fn model_of(nodes: &[Value], base: u64) -> Value {
        nodes
            .iter()
            .find(|node| node["model"]["base"] == base)
            .unwrap()["model"]
            .clone()
    }

    fn picture() -> SensorImage {
        SensorImage {
            width: 2,
            height: 1,
            rgb: vec![255, 0, 0, 0, 0, 255],
            light: SensorImageLight::Rendered,
        }
    }

    #[test]
    fn the_board_reads_its_picture_through_the_declared_daylight_conversion() {
        let resolved = ResolvedConfiguration::bundled("xt20-211").unwrap();
        let mut reset = resolved.hardware_inputs().unwrap().clone();
        let (starts, assets) = (starts(), assets());
        let inputs = |image: Option<&'static SensorImage>| Inputs {
            starts: &starts,
            sub_cpu_registers: &[],
            assets: &assets,
            sensor_image: image,
        };
        assert_eq!(
            picture_daylight(&reset, &inputs(None)).unwrap(),
            Some(json!({
                "color_matrix": [11434, -4948, -1210, -3746, 12042, 1903, -666, 1479, 5235],
                "white": 9666,
                "radiance": [721, 764, 168],
            }))
        );
        // A caller's sensor picture takes its own path.
        let image: &'static SensorImage = Box::leak(Box::new(picture()));
        assert_eq!(
            picture_daylight(&reset, &inputs(Some(image))).unwrap(),
            None
        );
        let film = reset
            .live_view_image
            .as_mut()
            .unwrap()
            .film
            .as_mut()
            .unwrap();
        film.camera_raw_radiance = None;
        assert_eq!(
            picture_daylight(&reset, &inputs(None)).unwrap_err(),
            "a daylight picture needs a declared camera-raw radiance"
        );
        reset
            .live_view_image
            .as_mut()
            .unwrap()
            .film
            .as_mut()
            .unwrap()
            .daylight = None;
        assert_eq!(picture_daylight(&reset, &inputs(None)).unwrap(), None);
    }

    #[test]
    fn a_rendered_sensor_picture_keeps_the_declared_film_and_still_references() {
        let resolved = ResolvedConfiguration::bundled("xt20-211").unwrap();
        let reset = resolved.hardware_inputs().unwrap().clone();
        let unit = reset.live_view_image.as_ref().unwrap().unit;
        let developer = reset.still_development.as_ref().unwrap().developer;
        let without = picture_test(&resolved, &reset, None).unwrap();
        let rendered = picture_test(&resolved, &reset, Some(&picture())).unwrap();
        // The default light leaves the still law and the film light as declared.
        let declared_law = json!([734, 604, 2284]);
        assert_eq!(
            model_of(&without, developer)["work"]["white_balance"],
            declared_law
        );
        assert_eq!(
            model_of(&rendered, developer)["work"]["white_balance"],
            declared_law
        );
        let mut film = model_of(&rendered, unit)["live_view_image"]["film"].clone();
        assert_eq!(
            film["picture"],
            json!({"width": 2, "height": 1, "rgb": "ff00000000ff"})
        );
        film.as_object_mut().unwrap().remove("picture");
        assert_eq!(film, model_of(&without, unit)["live_view_image"]["film"]);
        assert_eq!(
            film,
            json!({"linear_rgb": [1015, 764, 577], "white_balance_reference": [1138, 604, 1096]})
        );
    }

    #[test]
    fn a_camera_raw_sensor_picture_takes_the_wall_radiance_and_flat_gains() {
        let resolved = ResolvedConfiguration::bundled("xt20-211").unwrap();
        let reset = resolved.hardware_inputs().unwrap().clone();
        let unit = reset.live_view_image.as_ref().unwrap().unit;
        let developer = reset.still_development.as_ref().unwrap().developer;
        let radiance = reset
            .live_view_image
            .as_ref()
            .unwrap()
            .film
            .as_ref()
            .unwrap()
            .camera_raw_radiance
            .as_ref()
            .unwrap()
            .radiance;
        assert_eq!(radiance, [721, 764, 168]);
        let raw = SensorImage {
            light: SensorImageLight::CameraRaw,
            ..picture()
        };
        let nodes = picture_test(&resolved, &reset, Some(&raw)).unwrap();
        assert_eq!(
            model_of(&nodes, unit)["live_view_image"]["film"],
            json!({
                "linear_rgb": [721, 764, 168],
                "white_balance_reference": [604, 604, 604],
                "picture": {"width": 2, "height": 1, "rgb": "ff00000000ff"},
            })
        );
        assert_eq!(
            model_of(&nodes, developer)["work"]["white_balance"],
            json!([604, 604, 604])
        );
        let imaging = nodes
            .iter()
            .find(|node| node["model"]["kind"] == "imaging-control")
            .unwrap();
        assert_eq!(imaging["model"]["sensor_image"]["rgb"], "ff00000000ff");
    }

    #[test]
    fn a_camera_raw_sensor_picture_needs_the_declared_radiance_and_a_known_kind() {
        use fujimod_catalog_run_inputs::hardware_inputs::CameraRawRadiance;
        assert_eq!(
            SensorImageLight::parse("rendered"),
            Ok(SensorImageLight::Rendered)
        );
        assert_eq!(
            SensorImageLight::parse("camera-raw"),
            Ok(SensorImageLight::CameraRaw)
        );
        assert_eq!(
            SensorImageLight::parse("balanced"),
            Err("unknown sensor picture light balanced".into())
        );
        let resolved = ResolvedConfiguration::bundled("xt20-211").unwrap();
        let raw = SensorImage {
            light: SensorImageLight::CameraRaw,
            ..picture()
        };
        let mut reset = resolved.hardware_inputs().unwrap().clone();
        let film = reset
            .live_view_image
            .as_mut()
            .unwrap()
            .film
            .as_mut()
            .unwrap();
        film.camera_raw_radiance = None;
        assert_eq!(
            picture_test(&resolved, &reset, Some(&raw)).err().unwrap(),
            "a camera-raw sensor picture needs a declared camera-raw radiance"
        );
        let mut reset = resolved.hardware_inputs().unwrap().clone();
        let film = reset
            .live_view_image
            .as_mut()
            .unwrap()
            .film
            .as_mut()
            .unwrap();
        film.camera_raw_radiance = Some(CameraRawRadiance {
            basis: "test".into(),
            radiance: [721, 764, 0],
        });
        assert_eq!(
            picture_test(&resolved, &reset, Some(&raw)).err().unwrap(),
            "a camera-raw radiance needs light in every channel"
        );
    }

    #[test]
    fn a_declared_zone_exposure_reaches_the_imaging_and_statistics_nodes() {
        let resolved = ResolvedConfiguration::bundled("xt20-211").unwrap();
        let maps = block_register_layouts(
            &resolved.reference.soc,
            &body_board(&resolved).unwrap().block_overrides,
        )
        .unwrap();
        let reset = resolved.hardware_inputs().unwrap().clone();
        let (starts, assets) = (starts(), assets());
        let inputs = Inputs {
            starts: &starts,
            sub_cpu_registers: &[],
            assets: &assets,
            sensor_image: None,
        };
        let banks = ram_banks(&resolved.reference.soc.memory_regions);
        let nodes = nodes(
            &maps,
            &reset,
            resolved.dram_address_space_limit_bytes().unwrap(),
            &banks,
            &inputs,
        )
        .unwrap();
        let named = |name: &str| nodes.iter().find(|node| node["name"] == name).unwrap();
        assert_eq!(
            named("imaging")["model"]["integration"],
            json!([4, 0x1d, 0x1e])
        );
        assert_eq!(named("statistics")["model"]["exposure_reference"], 3207);
    }

    #[test]
    fn a_declared_sensor_frame_reaches_the_read_out_unit() {
        use fujimod_catalog_run_inputs::hardware_inputs::SensorFrame;
        let resolved = ResolvedConfiguration::bundled("xt20-211").unwrap();
        let maps = block_register_layouts(
            &resolved.reference.soc,
            &body_board(&resolved).unwrap().block_overrides,
        )
        .unwrap();
        let mut reset = resolved.hardware_inputs().unwrap().clone();
        reset.sensor_frame = Some(SensorFrame {
            basis: "test".into(),
            profile: "declared".into(),
            tile_phase: (3, 1),
        });
        let (starts, assets) = (starts(), assets());
        let inputs = Inputs {
            starts: &starts,
            sub_cpu_registers: &[],
            assets: &assets,
            sensor_image: None,
        };
        let banks = ram_banks(&resolved.reference.soc.memory_regions);
        let nodes = nodes(
            &maps,
            &reset,
            resolved.dram_address_space_limit_bytes().unwrap(),
            &banks,
            &inputs,
        )
        .unwrap();
        let imaging = nodes.iter().find(|node| node["name"] == "imaging").unwrap();
        assert_eq!(imaging["model"]["sensor_frame"], "declared");
        assert_eq!(imaging["model"]["tile_phase"], json!([3, 1]));
        let mut maps = maps.clone();
        maps.imaging_control.as_mut().unwrap().readout = None;
        assert_eq!(
            super::nodes(&maps, &reset, 0, &banks, &inputs)
                .err()
                .unwrap(),
            "a sensor frame requires the sensor read-out unit"
        );
    }

    #[test]
    fn declared_still_development_reaches_the_developer_and_the_resizer() {
        use fujimod_catalog_run_inputs::hardware_inputs::StillDevelopment;
        let resolved = ResolvedConfiguration::bundled("xt20-211").unwrap();
        let maps = block_register_layouts(
            &resolved.reference.soc,
            &body_board(&resolved).unwrap().block_overrides,
        )
        .unwrap();
        let mut reset = resolved.hardware_inputs().unwrap().clone();
        reset.live_view_image.as_mut().unwrap().film = None;
        reset.still_development = Some(StillDevelopment {
            basis: "test".into(),
            profile: "declared".into(),
            developer: 0xfff9_8000,
            resizer: 0xfffc_3000,
            source_phase: (2, 2),
            color: None,
            tone: None,
            ycbcr: None,
            white_balance_reference: None,
        });
        let (starts, assets) = (starts(), assets());
        let inputs = Inputs {
            starts: &starts,
            sub_cpu_registers: &[],
            assets: &assets,
            sensor_image: None,
        };
        let banks = ram_banks(&resolved.reference.soc.memory_regions);
        let nodes = nodes(&maps, &reset, 0, &banks, &inputs).unwrap();
        let block = |base: u64| {
            nodes
                .iter()
                .find(|node| node["model"]["base"] == base)
                .unwrap()
                .clone()
        };
        assert_eq!(
            block(0xfff9_8000)["model"]["work"],
            json!({ "law": "develop", "profile": "declared", "phase": [2, 2] })
        );
        assert_eq!(
            block(0xfffc_3000)["model"]["work"],
            json!({ "law": "resize", "profile": "declared" })
        );
        assert!(block(0xfff7_e000)["model"].get("work").is_none());
        reset.still_development.as_mut().unwrap().color = Some(0xfff4_7000);
        let nodes = super::nodes(&maps, &reset, 0, &banks, &inputs).unwrap();
        let developer = nodes
            .iter()
            .find(|node| node["model"]["base"] == 0xfff9_8000u64)
            .unwrap();
        assert_eq!(developer["model"]["work"]["color"], 0xfff4_7000u64);
        reset.still_development.as_mut().unwrap().tone = Some(0xfffa_c000);
        let nodes = super::nodes(&maps, &reset, 0, &banks, &inputs).unwrap();
        let developer = nodes
            .iter()
            .find(|node| node["model"]["base"] == 0xfff9_8000u64)
            .unwrap();
        assert_eq!(developer["model"]["work"]["tone"], 0xfffa_c000u64);
        reset.still_development.as_mut().unwrap().ycbcr = Some(0xfffa_d000);
        let nodes = super::nodes(&maps, &reset, 0, &banks, &inputs).unwrap();
        let developer = nodes
            .iter()
            .find(|node| node["model"]["base"] == 0xfff9_8000u64)
            .unwrap();
        assert_eq!(developer["model"]["work"]["ycbcr"], 0xfffa_d000u64);
        reset.still_development.as_mut().unwrap().tone = None;
        assert_eq!(
            super::nodes(&maps, &reset, 0, &banks, &inputs)
                .err()
                .unwrap(),
            "a still YCbCr unit needs the still tone unit"
        );
        reset.still_development.as_mut().unwrap().tone = Some(0xfffa_c000);
        reset.still_development.as_mut().unwrap().ycbcr = None;
        reset.still_development.as_mut().unwrap().color = None;
        assert_eq!(
            super::nodes(&maps, &reset, 0, &banks, &inputs)
                .err()
                .unwrap(),
            "a still tone unit needs the still color unit"
        );
        reset.still_development.as_mut().unwrap().color = Some(0xfff4_8000);
        reset.still_development.as_mut().unwrap().tone = None;
        assert!(super::nodes(&maps, &reset, 0, &banks, &inputs).is_err());
        reset.still_development.as_mut().unwrap().color = None;
        reset.still_development.as_mut().unwrap().resizer = 0xfff7_f004;
        assert_eq!(
            super::nodes(&maps, &reset, 0, &banks, &inputs)
                .err()
                .unwrap(),
            "still development units must be register blocks with jobs"
        );
    }

    #[test]
    fn assembly_refuses_missing_or_mismatched_inputs() {
        fn error(assets: &BTreeMap<String, Vec<u8>>) -> String {
            xt20(assets).err().unwrap()
        }
        assert_eq!(
            error(&BTreeMap::new()),
            "statistics buffer asset xt20-211-statistics-window was not supplied"
        );
        for bytes in [vec![], vec![0; 3], vec![0; 319]] {
            let wrong = BTreeMap::from([("xt20-211-statistics-window".to_string(), bytes)]);
            assert_eq!(
                error(&wrong),
                "statistics buffer asset xt20-211-statistics-window must contain complete words"
            );
        }
        let changed = BTreeMap::from([("xt20-211-statistics-window".to_string(), vec![0; 320])]);
        let assembly = xt20(&changed).unwrap();
        assert_eq!(
            node(&assembly.devices, "statistics")["buffers"][0][1],
            json!(vec![0u32; 80])
        );
        let (starts, assets) = (starts(), assets());
        // Profile-header registers need the declared sub-CPU; with it they are appended.
        let resolved = ResolvedConfiguration::bundled("xt20-211").unwrap();
        let inputs = Inputs {
            starts: &starts,
            sub_cpu_registers: &[(0x70, 0xa5)],
            assets: &assets,
            sensor_image: None,
        };
        let devices = assemble(&resolved, &inputs).unwrap().devices;
        let registers = node(&devices, "serial2")["peer"]["registers"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(registers.last().unwrap(), &json!([0x70, 0xa5]));
    }

    #[test]
    fn xh1_graph_declares_the_stabilizer_and_a_selected_gauge() {
        let resolved = ResolvedConfiguration::bundled("xh1-215").unwrap();
        let maps = block_register_layouts(
            &resolved.reference.soc,
            &body_board(&resolved).unwrap().block_overrides,
        )
        .unwrap();
        let reset = resolved.hardware_inputs().unwrap().clone();
        let serials = super::serial_nodes(&maps, &reset, &[]).unwrap();
        // Serial4 belongs to the stabilizer, so no serial-port node claims it.
        assert!(
            serials
                .iter()
                .all(|node| node["model"]["base"] != 4294098944u64)
        );
        let gauge = serials
            .iter()
            .find(|node| node["model"]["base"] == 4294086656u64)
            .unwrap();
        assert_eq!(gauge["model"]["peer"]["kind"], "frames");
        assert_eq!(
            gauge["model"]["peer"]["select"],
            json!({ "port": 12, "pin": 5, "active_high": true })
        );
        let starts = starts();
        let assets = BTreeMap::from([(
            "xh1-215-statistics-window".to_string(),
            include_bytes!("../../../configurations/emulator/assets/xh1-215-statistics-window.bin")
                .to_vec(),
        )]);
        let inputs = Inputs {
            starts: &starts,
            sub_cpu_registers: &[],
            assets: &assets,
            sensor_image: None,
        };
        let banks = ram_banks(&resolved.reference.soc.memory_regions);
        let nodes = super::nodes(
            &maps,
            &reset,
            resolved.dram_address_space_limit_bytes().unwrap(),
            &banks,
            &inputs,
        )
        .unwrap();
        let stabilizer = nodes
            .iter()
            .find(|node| node["name"] == "stabilizer")
            .unwrap();
        assert_eq!(stabilizer["model"]["kind"], "stabilizer");
        assert_eq!(stabilizer["model"]["port"], 4294098944u64);
        assert_eq!(stabilizer["model"]["line"], 9);
        assert_eq!(stabilizer["model"]["ready"], json!([0, 9]));
        let _: fujimod_emulator_xpp::board::Node =
            serde_json::from_value(stabilizer.clone()).unwrap();
    }

    #[test]
    fn xh1_command_dials_rest_in_phase_three() {
        // Both X-H1 command dials declare rest phase 3, the state the body
        // drives at initialization; the X-T20 declaration above is unchanged.
        let resolved = ResolvedConfiguration::bundled("xh1-215").unwrap();
        let assets = BTreeMap::from([(
            "xh1-215-statistics-window".to_string(),
            include_bytes!("../../../configurations/emulator/assets/xh1-215-statistics-window.bin")
                .to_vec(),
        )]);
        let assembly = assemble(
            &resolved,
            &Inputs {
                starts: &starts(),
                sub_cpu_registers: &[],
                assets: &assets,
                sensor_image: None,
            },
        )
        .unwrap();
        for name in ["controls-encoder-front", "controls-encoder-rear"] {
            assert_eq!(
                node(&assembly.devices, name)["options"]["rest_phase"],
                json!(3),
                "{name}"
            );
        }
    }

    #[test]
    fn the_xh1_first_run_window_is_a_register_block_only_on_xh1() {
        // The X-H1 pairing screen, reached on a first-run boot, writes and
        // reads the window at 0xfff1e000; only the X-H1 body declares it.
        for (configuration, expected) in [("xh1-215", true), ("xt20-211", false)] {
            let resolved = ResolvedConfiguration::bundled(configuration).unwrap();
            let maps = block_register_layouts(
                &resolved.reference.soc,
                &body_board(&resolved).unwrap().block_overrides,
            )
            .unwrap();
            assert_eq!(
                maps.register_blocks
                    .iter()
                    .any(|block| block.base == 0xfff1_e000),
                expected,
                "{configuration} window 0xfff1e000"
            );
        }
    }

    #[test]
    fn serial_graph_can_share_a_port_between_the_sub_cpu_and_gauge() {
        let resolved = ResolvedConfiguration::bundled("xt20-211").unwrap();
        let maps = block_register_layouts(
            &resolved.reference.soc,
            &body_board(&resolved).unwrap().block_overrides,
        )
        .unwrap();
        let mut reset = resolved.hardware_inputs().unwrap().clone();
        let mut separate = super::serial_nodes(&maps, &reset, &[]).unwrap();
        reset.battery_gauge.as_mut().unwrap().port = reset.sub_cpu.as_ref().unwrap().port;
        let shared = super::serial_nodes(&maps, &reset, &[]).unwrap();
        let slot =
            |nodes: &[Value], name| nodes.iter().position(|node| node["name"] == name).unwrap();
        let sub_cpu = slot(&shared, "serial2");
        let gauge = slot(&shared, "serial4");
        let frames = separate[gauge]["model"]["peer"]["registers"].take();
        separate[sub_cpu]["model"]["peer"]["frames"] = frames;
        assert_eq!(shared[sub_cpu], separate[sub_cpu]);
        assert_eq!(shared[gauge]["model"]["peer"]["kind"], "none");
        let _: fujimod_emulator_xpp::board::Node =
            serde_json::from_value(shared[sub_cpu].clone()).unwrap();
    }

    #[test]
    fn definition_json_reads_back_as_the_board_graphs() {
        let registers = json!([
            [["Pc", 0x40000], ["Pstate", 0xd3], [{"Arm32": {"R": 0}}, 7]],
            [["Pc", 0x40000], ["Pstate", 0xd3], [{"Arm32": {"R": 1}}, 9]],
        ]);
        let value = definition("xt20-211", &[], registers, &[], &assets(), None).unwrap();
        let execution: factory::Graph = serde_json::from_value(value["execution"].clone()).unwrap();
        assert_eq!(
            execution.processors[1].registers[2],
            (
                Register::Arm32(fujimod_emulator_cpu::arm::Register::R(1)),
                9
            )
        );
        let _: Spec = serde_json::from_value(value["devices"].clone()).unwrap();
        assert_eq!(value["flash_asset"], "flash");
        let error = definition("xt20-211", &[], json!([[]]), &[], &assets(), None).err();
        assert_eq!(
            error.unwrap(),
            "reset registers name 1 cores; SoC xpp has 2"
        );
    }
}
